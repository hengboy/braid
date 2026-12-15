use std::fs::OpenOptions;
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use braid_core::storage::{Storage, StorageConfig};

fn config(dir: &Path) -> StorageConfig {
    StorageConfig {
        data_dir: dir.to_path_buf(),
        read_timeout: Duration::from_millis(5_000),
        receipt_ttl: Duration::from_secs(7 * 24 * 60 * 60),
    }
}

async fn open_storage(dir: &Path) -> Storage {
    Storage::open(config(dir))
        .await
        .expect("storage should open")
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock")
        .as_millis() as i64
}

fn sql_text(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

fn backdate_mtime(path: &Path, age: Duration) {
    use std::fs::FileTimes;

    let file = OpenOptions::new()
        .write(true)
        .open(path)
        .expect("open file for mtime update");
    let modified = SystemTime::now()
        .checked_sub(age)
        .expect("timestamp in range");
    file.set_times(FileTimes::new().set_modified(modified))
        .expect("set mtime");
}

async fn seed_thread_table(storage: &Storage, base: i64) {
    storage
        .execute_write(&format!(
            "INSERT INTO proj_projects (project_id, name, root_path, default_branch, created_at, updated_at) \
             VALUES ('gc-project', 'GC', '/repos/gc', 'main', {base}, {base})"
        ))
        .await
        .expect("insert project");
    storage
        .execute_write(&format!(
            "INSERT INTO proj_workspaces \
             (workspace_id, project_id, kind, status, branch_name, worktree_path, created_at, updated_at) \
             VALUES ('gc-ws', 'gc-project', 'main', 'active', 'main', '/repos/gc', {base}, {base})"
        ))
        .await
        .expect("insert workspace");
    storage
        .execute_write(&format!(
            "INSERT INTO proj_threads \
             (thread_id, project_id, workspace_id, title, status, provider, provider_session_id, \
              model, reasoning_effort, permission_mode, interaction_mode, queue_held, last_event_seq, updated_at) \
             VALUES ('gc-thread', 'gc-project', 'gc-ws', 'GC', 'idle', 'codex', NULL, \
              'gpt-5', 'high', 'supervised', 'plan', 0, 0, {base})"
        ))
        .await
        .expect("insert thread");
}

#[tokio::test]
async fn maintenance_keeps_blobs_referenced_by_background_tasks_subagent_items_and_turn_items() {
    let dir = tempfile::tempdir().expect("temp dir");
    let storage = open_storage(dir.path()).await;
    let base = now_ms();
    seed_thread_table(&storage, base).await;

    let blob_store = storage.blob_store();
    let background_sha = blob_store
        .put(b"background task output")
        .await
        .expect("background blob");
    let subagent_sha = blob_store
        .put(b"subagent item output")
        .await
        .expect("subagent blob");
    let item_sha = blob_store
        .put(b"turn item output")
        .await
        .expect("turn item blob");
    let unreferenced_sha = blob_store
        .put(b"nothing references this")
        .await
        .expect("unreferenced blob");

    let old = Duration::from_secs(60 * 60);
    for sha in [&background_sha, &subagent_sha, &item_sha, &unreferenced_sha] {
        backdate_mtime(&blob_store.path_for(sha).expect("blob path"), old);
    }

    storage
        .execute_write(&format!(
            "INSERT INTO proj_background_tasks \
             (task_id, thread_id, turn_id, kind, source, status, title, output_blob_sha256, \
              started_at, updated_at) \
             VALUES ('bg-1', 'gc-thread', 'gc-turn', 'provider_tool', 'provider_tool', \
              'completed', 'task', {}, {base}, {base})",
            sql_text(&background_sha),
        ))
        .await
        .expect("insert background task");
    storage
        .execute_write(&format!(
            "INSERT INTO proj_subagents \
             (subagent_id, thread_id, provider, model, title, prompt, status, started_at, \
              capabilities_json) \
             VALUES ('sa-1', 'gc-thread', 'codex', 'gpt-5', 'run', 'prompt', 'completed', \
              {base}, '{{}}')"
        ))
        .await
        .expect("insert subagent");
    storage
        .execute_write(&format!(
            "INSERT INTO proj_subagent_items \
             (item_id, subagent_id, ordinal, sequence, kind, text, text_truncated, blob_sha256, \
              created_at) \
             VALUES ('si-1', 'sa-1', 0, 1, 'assistant', 'truncated', 1, {}, {base})",
            sql_text(&subagent_sha),
        ))
        .await
        .expect("insert subagent item");
    let items_json = serde_json::json!([{
        "item_id": "item-1",
        "ordinal": 0,
        "kind": "tool_call",
        "blob_sha256": item_sha,
        "created_at": base,
    }])
    .to_string();
    storage
        .execute_write(&format!(
            "INSERT INTO proj_turns \
             (turn_id, thread_id, ordinal, status, provider, model, user_message_json, \
              tool_calls_json, items_json, created_at) \
             VALUES ('gc-turn', 'gc-thread', 0, 'completed', 'codex', 'gpt-5', \
              {}, '[]', {}, {base})",
            sql_text(r#"{"text":"hi","attachments":[]}"#),
            sql_text(&items_json),
        ))
        .await
        .expect("insert turn");

    let report = storage.maintenance().await.expect("maintenance");
    assert_eq!(
        report.blobs_purged, 1,
        "only the truly unreferenced blob is purged"
    );
    for sha in [&background_sha, &subagent_sha, &item_sha] {
        assert!(
            blob_store.path_for(sha).expect("path").exists(),
            "referenced blob {sha} must survive"
        );
    }
    assert!(
        !blob_store
            .path_for(&unreferenced_sha)
            .expect("path")
            .exists(),
        "unreferenced blob must be removed"
    );
}

#[tokio::test]
async fn maintenance_never_deletes_fresh_unreferenced_blobs_without_live_turns() {
    let dir = tempfile::tempdir().expect("temp dir");
    let storage = open_storage(dir.path()).await;
    let base = now_ms();
    seed_thread_table(&storage, base).await;

    let blob_store = storage.blob_store();
    let fresh_sha = blob_store
        .put(b"fresh upload waiting for its row")
        .await
        .expect("fresh blob");
    let old_sha = blob_store
        .put(b"old unreferenced blob")
        .await
        .expect("old blob");
    backdate_mtime(
        &blob_store.path_for(&old_sha).expect("old path"),
        Duration::from_secs(60 * 60),
    );

    let report = storage.maintenance().await.expect("maintenance");
    assert_eq!(report.blobs_purged, 1, "only the aged blob is purged");
    assert!(
        blob_store.path_for(&fresh_sha).expect("path").exists(),
        "fresh unreferenced blob must survive the unconditional grace window"
    );
    assert!(
        !blob_store.path_for(&old_sha).expect("path").exists(),
        "aged unreferenced blob must be removed"
    );
}

#[tokio::test]
async fn maintenance_removes_only_stale_blob_temp_files() {
    let dir = tempfile::tempdir().expect("temp dir");
    let storage = open_storage(dir.path()).await;
    let blob_dir = storage.blob_store().dir().to_path_buf();
    std::fs::create_dir_all(&blob_dir).expect("blob dir");

    let stale = blob_dir.join(".deadbeef.tmp-stale");
    let fresh = blob_dir.join(".deadbeef.tmp-fresh");
    std::fs::write(&stale, b"stale").expect("write stale temp");
    std::fs::write(&fresh, b"fresh").expect("write fresh temp");
    backdate_mtime(&stale, Duration::from_secs(60 * 60));

    let report = storage.maintenance().await.expect("maintenance");
    assert_eq!(report.temp_files_purged, 1, "only stale temp file removed");
    assert!(!stale.exists(), "stale temp file must be removed");
    assert!(fresh.exists(), "fresh temp file must be kept");
}
