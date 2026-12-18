//! Behavior coverage for subagent persistence, parent snapshots, ordered history and cascade.
//!
//! Traceability: REQ-015 / AC-021 (snapshot and cascade), REQ-017 / AC-033 (child approval
//! persistence and a late decision), REQ-024 / AC-031 (additive migration on old rows).

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use braid_core::blob_store::BlobStore;
use braid_core::now_ms;
use braid_core::ports::ProviderRegistry;
use braid_core::runtime::{Runtime, RuntimeConfig, RuntimeHandle};
use braid_core::storage::{Storage, StorageConfig};
use braid_core::testing::MockRegistry;
use braid_protocol::domain::{ApprovalDecision, ApprovalOutcome, WorkspaceKind};
use braid_protocol::rpc::{Command, CommandEnvelope, CommandResponse, CommandStatus};
use serde_json::{Value, json};

const CHILD_CAPABILITIES: &str = concat!(
    r#"{"native_child_events":true,"steer":true,"cancel":true,"#,
    r#""child_approval":true,"session_fork":false}"#
);

fn config(dir: &Path) -> StorageConfig {
    StorageConfig {
        data_dir: dir.to_path_buf(),
        read_timeout: Duration::from_secs(5),
        receipt_ttl: Duration::from_secs(7 * 24 * 60 * 60),
    }
}

async fn open_storage(dir: &Path) -> Storage {
    Storage::open(config(dir))
        .await
        .expect("storage should open")
}

async fn open_thread(storage: &Storage) -> (String, String, String) {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let label = NEXT.fetch_add(1, Ordering::Relaxed);
    let project = storage
        .create_project(
            &format!("Demo {label}"),
            &format!("/tmp/braid-subagent-{label}"),
            "main",
        )
        .await
        .expect("project should be created");
    let workspace_id = storage
        .list_workspaces(&project.project_id)
        .await
        .expect("workspaces")
        .into_iter()
        .find(|workspace| workspace.kind == WorkspaceKind::Main)
        .expect("main workspace")
        .workspace_id;
    let thread_id = format!("thread-{label}-{}", now_ms());
    sqlx::query(
        "INSERT INTO proj_threads \
         (thread_id, project_id, workspace_id, title, status, provider, model, \
          permission_mode, interaction_mode, updated_at) \
         VALUES (?, ?, ?, 'Subagent thread', 'idle', 'opencode', 'gpt-5', \
          'supervised', 'normal', ?)",
    )
    .bind(&thread_id)
    .bind(&project.project_id)
    .bind(&workspace_id)
    .bind(now_ms())
    .execute(storage.write_pool())
    .await
    .expect("insert thread row");
    (project.project_id, workspace_id, thread_id)
}

async fn insert_turn(storage: &Storage, turn_id: &str, thread_id: &str, ordinal: i64) {
    sqlx::query(
        "INSERT INTO proj_turns \
         (turn_id, thread_id, ordinal, status, provider, model, user_message_json, created_at) \
         VALUES (?, ?, ?, 'completed', 'opencode', 'gpt-5', \
          '{\"text\":\"launch two subagents\",\"attachments\":[]}', ?)",
    )
    .bind(turn_id)
    .bind(thread_id)
    .bind(ordinal)
    .bind(now_ms())
    .execute(storage.write_pool())
    .await
    .expect("insert parent turn");
}

/// Seed one run with the fields the snapshot must expose. Optional strings stay nullable.
#[allow(clippy::too_many_arguments)]
async fn insert_subagent_run(
    storage: &Storage,
    subagent_id: &str,
    thread_id: &str,
    parent_turn_id: &str,
    status: &str,
    progress: Option<&str>,
    result_preview: Option<&str>,
    error_code: Option<&str>,
    item_count: i64,
    last_sequence: i64,
) {
    sqlx::query(
        "INSERT INTO proj_subagents \
         (subagent_id, thread_id, parent_turn_id, parent_tool_call_id, provider, model, \
          title, prompt, status, progress, result_preview, error_code, started_at, finished_at, \
          capabilities_json, item_count, last_sequence) \
         VALUES (?, ?, ?, 'call-launch', 'opencode', 'gpt-5', 'Explore', \
          'Inspect the parser', ?, ?, ?, ?, ?, NULL, ?, ?, ?)",
    )
    .bind(subagent_id)
    .bind(thread_id)
    .bind(parent_turn_id)
    .bind(status)
    .bind(progress)
    .bind(result_preview)
    .bind(error_code)
    .bind(now_ms())
    .bind(CHILD_CAPABILITIES)
    .bind(item_count)
    .bind(last_sequence)
    .execute(storage.write_pool())
    .await
    .expect("insert subagent run");
}

#[allow(clippy::too_many_arguments)]
async fn insert_subagent_item(
    storage: &Storage,
    item_id: &str,
    subagent_id: &str,
    ordinal: i64,
    sequence: i64,
    kind: &str,
    text: &str,
    text_truncated: bool,
    blob_sha256: Option<&str>,
) {
    sqlx::query(
        "INSERT INTO proj_subagent_items \
         (item_id, subagent_id, ordinal, sequence, kind, text, text_truncated, blob_sha256, created_at) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(item_id)
    .bind(subagent_id)
    .bind(ordinal)
    .bind(sequence)
    .bind(kind)
    .bind(text)
    .bind(i64::from(text_truncated))
    .bind(blob_sha256)
    .bind(now_ms())
    .execute(storage.write_pool())
    .await
    .expect("insert subagent item");
}

async fn insert_child_approval(
    storage: &Storage,
    approval_id: &str,
    thread_id: &str,
    turn_id: &str,
    subagent_id: &str,
) {
    sqlx::query(
        "INSERT INTO proj_approvals \
         (approval_id, thread_id, turn_id, kind, status, request_json, subagent_id, created_at) \
         VALUES (?, ?, ?, 'tool', 'pending', '{\"tool_name\":\"shell\"}', ?, ?)",
    )
    .bind(approval_id)
    .bind(thread_id)
    .bind(turn_id)
    .bind(subagent_id)
    .bind(now_ms())
    .execute(storage.write_pool())
    .await
    .expect("insert child approval");
}

async fn columns_of(storage: &Storage, table: &str) -> Vec<String> {
    storage
        .read_string_column(&format!("SELECT name FROM pragma_table_info('{table}')"))
        .await
        .expect("table columns")
}

async fn spawn_runtime(storage: &Storage, dir: &Path) -> RuntimeHandle {
    let registry: Arc<dyn ProviderRegistry> = Arc::new(MockRegistry::new(Vec::new()));
    let blobs = BlobStore::new(dir.join("blobs"));
    Runtime::spawn(storage.clone(), registry, blobs, RuntimeConfig::default())
        .await
        .expect("runtime should spawn")
}

async fn submit_json(handle: &RuntimeHandle, id: &str, frame: Value) -> CommandResponse {
    let command: Command = serde_json::from_value(frame).expect("command should decode");
    handle
        .submit(CommandEnvelope {
            command_id: id.to_owned(),
            command,
        })
        .await
        .expect("runtime should answer")
}

async fn scalar(storage: &Storage, sql: &str) -> i64 {
    storage.read_scalar_i64(sql).await.expect("scalar query")
}

/// REQ-015 / REQ-024: the additive migration creates the run and item tables plus a nullable
/// child-approval column, so an approval written before the change still reads as unlinked.
#[tokio::test]
async fn migration_adds_subagent_tables_and_nullable_child_approval_column() {
    let dir = tempfile::tempdir().expect("temp dir");
    let storage = open_storage(dir.path()).await;

    let tables = storage
        .read_string_column("SELECT name FROM sqlite_master WHERE type='table'")
        .await
        .expect("table list");
    assert!(
        tables.iter().any(|name| name == "proj_subagents"),
        "the run table must exist: {tables:?}"
    );
    assert!(
        tables.iter().any(|name| name == "proj_subagent_items"),
        "the item table must exist: {tables:?}"
    );

    let approval_columns = columns_of(&storage, "proj_approvals").await;
    assert!(
        approval_columns.iter().any(|name| name == "subagent_id"),
        "proj_approvals must carry a nullable subagent link: {approval_columns:?}"
    );

    let (_project, _workspace, thread_id) = open_thread(&storage).await;
    insert_turn(&storage, "turn-legacy", &thread_id, 0).await;
    sqlx::query(
        "INSERT INTO proj_approvals \
         (approval_id, thread_id, turn_id, kind, status, request_json, created_at) \
         VALUES ('ap-legacy', ?, 'turn-legacy', 'tool', 'pending', '{}', ?)",
    )
    .bind(&thread_id)
    .bind(now_ms())
    .execute(storage.write_pool())
    .await
    .expect("a pre-change approval row must stay insertable");

    let unlinked = scalar(
        &storage,
        "SELECT COUNT(*) FROM proj_approvals WHERE approval_id = 'ap-legacy' AND subagent_id IS NULL",
    )
    .await;
    assert_eq!(unlinked, 1, "a legacy approval must read as unlinked");
}

/// REQ-015 / AC-021: a parent subscription lists both runs with parent links, state, progress,
/// result previews and capabilities, and carries the child approval against the parent thread.
#[tokio::test]
async fn snapshot_lists_both_runs_with_parent_links_and_capabilities() {
    let dir = tempfile::tempdir().expect("temp dir");
    let storage = open_storage(dir.path()).await;
    let (_project, _workspace, thread_id) = open_thread(&storage).await;
    insert_turn(&storage, "turn-launch", &thread_id, 0).await;
    insert_subagent_run(
        &storage,
        "sa-done",
        &thread_id,
        "turn-launch",
        "completed",
        None,
        Some("parser boundary found"),
        None,
        2,
        2,
    )
    .await;
    insert_subagent_run(
        &storage,
        "sa-live",
        &thread_id,
        "turn-launch",
        "running",
        Some("reading files"),
        None,
        None,
        1,
        1,
    )
    .await;
    insert_child_approval(&storage, "ap-child", &thread_id, "turn-launch", "sa-done").await;

    let runtime = spawn_runtime(&storage, dir.path()).await;
    let snapshot = runtime
        .subscribe_thread(&thread_id, 0)
        .await
        .expect("subscription should open");
    let value = serde_json::to_value(&snapshot).expect("snapshot serializes");

    let runs = value["subagents"]
        .as_array()
        .expect("the snapshot must carry an additive subagent summary list");
    assert_eq!(runs.len(), 2, "both launched runs must be listed: {value}");
    let done = runs
        .iter()
        .find(|run| run["subagent_id"] == json!("sa-done"))
        .expect("completed run");
    assert_eq!(done["parent_turn_id"], json!("turn-launch"));
    assert_eq!(done["parent_tool_call_id"], json!("call-launch"));
    assert_eq!(done["thread_id"], json!(thread_id));
    assert_eq!(done["status"], json!("completed"));
    assert_eq!(done["result_preview"], json!("parser boundary found"));
    assert_eq!(done["capabilities"]["child_approval"], json!(true));

    let live = runs
        .iter()
        .find(|run| run["subagent_id"] == json!("sa-live"))
        .expect("running run");
    assert_eq!(live["status"], json!("running"));
    assert_eq!(live["progress"], json!("reading files"));

    let approvals = value["approvals"].as_array().expect("approval list");
    let child = approvals
        .iter()
        .find(|approval| approval["approval_id"] == json!("ap-child"))
        .expect("child approval must be in the parent snapshot");
    assert_eq!(child["subagent_id"], json!("sa-done"));
    assert_eq!(child["thread_id"], json!(thread_id));

    runtime.shutdown().await;
}

/// A snapshot projects each run's own write tools by `subagent_id`, ignoring non-write evidence and
/// leaving a read-only run empty no matter what a parent tool-call link says.
#[tokio::test]
async fn snapshot_projects_each_runs_own_changed_files() {
    let dir = tempfile::tempdir().expect("temp dir");
    let storage = open_storage(dir.path()).await;
    let (_project, _workspace, thread_id) = open_thread(&storage).await;
    insert_turn(&storage, "turn-launch", &thread_id, 0).await;
    insert_subagent_run(
        &storage,
        "sa-writer",
        &thread_id,
        "turn-launch",
        "completed",
        None,
        None,
        None,
        2,
        2,
    )
    .await;
    insert_subagent_run(
        &storage,
        "sa-reviewer",
        &thread_id,
        "turn-launch",
        "completed",
        None,
        None,
        None,
        1,
        1,
    )
    .await;
    insert_subagent_item(
        &storage,
        "item-write",
        "sa-writer",
        0,
        1,
        "tool",
        r#"create_file {"file_path":"src/generated.rs","content":"one\ntwo"}"#,
        false,
        None,
    )
    .await;
    insert_subagent_item(
        &storage,
        "item-edit",
        "sa-writer",
        1,
        2,
        "tool",
        r#"edit {"file_path":"src/lib.rs","oldString":"old","newString":"new"}"#,
        false,
        None,
    )
    .await;
    insert_subagent_item(
        &storage,
        "item-read",
        "sa-reviewer",
        0,
        1,
        "tool",
        r#"read {"file_path":"src/lib.rs"}"#,
        false,
        None,
    )
    .await;

    let runtime = spawn_runtime(&storage, dir.path()).await;
    let snapshot = runtime
        .subscribe_thread(&thread_id, 0)
        .await
        .expect("subscription should open");
    let value = serde_json::to_value(&snapshot).expect("snapshot serializes");
    let runs = value["subagents"].as_array().expect("subagent list");

    let writer = runs
        .iter()
        .find(|run| run["subagent_id"] == json!("sa-writer"))
        .expect("writer run");
    let files = writer["changed_files"].as_array().expect("changed files");
    assert_eq!(files.len(), 2, "both written paths must be projected");
    assert!(
        files
            .iter()
            .any(|file| file["path"] == json!("src/generated.rs") && file["is_new"] == json!(true)),
        "a create_file projects a new file"
    );
    assert!(
        files.iter().any(|file| file["path"] == json!("src/lib.rs")
            && file["additions"] == json!(1)
            && file["deletions"] == json!(1)),
        "an edit projects its line counts"
    );

    let reviewer = runs
        .iter()
        .find(|run| run["subagent_id"] == json!("sa-reviewer"))
        .expect("reviewer run");
    assert_eq!(
        reviewer["changed_files"].as_array().map(Vec::len),
        Some(0),
        "a read-only run answers an explicit empty file list"
    );

    runtime.shutdown().await;
}

/// REQ-015: history returns the authoritative run and its items in ordinal order, and an
/// `after_sequence` selector returns the run summary plus only items missing from a client.
#[tokio::test]
async fn subagent_history_returns_ordered_items_and_only_missing_after_sequence() {
    let dir = tempfile::tempdir().expect("temp dir");
    let storage = open_storage(dir.path()).await;
    let (_project, _workspace, thread_id) = open_thread(&storage).await;
    insert_turn(&storage, "turn-history", &thread_id, 0).await;
    insert_subagent_run(
        &storage,
        "sa-history",
        &thread_id,
        "turn-history",
        "completed",
        None,
        Some("done"),
        None,
        3,
        3,
    )
    .await;
    // Insert out of ordinal order so row order cannot masquerade as item order.
    insert_subagent_item(
        &storage,
        "item-3",
        "sa-history",
        2,
        3,
        "tool",
        "item three",
        false,
        None,
    )
    .await;
    insert_subagent_item(
        &storage,
        "item-1",
        "sa-history",
        0,
        1,
        "message",
        "item one",
        false,
        None,
    )
    .await;
    insert_subagent_item(
        &storage,
        "item-2",
        "sa-history",
        1,
        2,
        "reasoning",
        "item two",
        false,
        None,
    )
    .await;

    let runtime = spawn_runtime(&storage, dir.path()).await;

    let full = submit_json(
        &runtime,
        "history-full",
        json!({
            "method": "subagent_history",
            "thread_id": thread_id,
            "subagent_id": "sa-history"
        }),
    )
    .await;
    assert_eq!(full.status, CommandStatus::Accepted, "{full:?}");
    assert_eq!(full.data["run"]["subagent_id"], json!("sa-history"));
    assert_eq!(full.data["run"]["last_sequence"], json!(3));
    let items = full.data["items"]
        .as_array()
        .expect("history must carry the ordered items");
    assert_eq!(items.len(), 3);
    let ordinals: Vec<i64> = items
        .iter()
        .map(|item| item["ordinal"].as_i64().expect("ordinal"))
        .collect();
    assert_eq!(ordinals, vec![0, 1, 2], "items must be ordinal-ordered");
    let sequences: Vec<i64> = items
        .iter()
        .map(|item| item["sequence"].as_i64().expect("sequence"))
        .collect();
    assert_eq!(sequences, vec![1, 2, 3], "item sequences must be monotonic");

    let partial = submit_json(
        &runtime,
        "history-partial",
        json!({
            "method": "subagent_history",
            "thread_id": thread_id,
            "subagent_id": "sa-history",
            "after_sequence": 2
        }),
    )
    .await;
    assert_eq!(partial.status, CommandStatus::Accepted, "{partial:?}");
    assert_eq!(
        partial.data["run"]["last_sequence"],
        json!(3),
        "the bounded run summary stays authoritative on a partial read"
    );
    let missing = partial.data["items"]
        .as_array()
        .expect("partial history items");
    assert_eq!(missing.len(), 1, "only the missing item is returned");
    assert_eq!(missing[0]["sequence"], json!(3));

    let caught_up = submit_json(
        &runtime,
        "history-caught-up",
        json!({
            "method": "subagent_history",
            "thread_id": thread_id,
            "subagent_id": "sa-history",
            "after_sequence": 3
        }),
    )
    .await;
    assert_eq!(caught_up.status, CommandStatus::Accepted, "{caught_up:?}");
    assert_eq!(
        caught_up.data["items"],
        json!([]),
        "a delta already present in the snapshot must not be replayed"
    );

    runtime.shutdown().await;
}

/// REQ-023 / AC-021: long item text stays bounded in the read path and carries its truncation or
/// blob marker instead of growing the snapshot without a limit.
#[tokio::test]
async fn history_bounds_long_item_text_with_a_truncation_marker() {
    let dir = tempfile::tempdir().expect("temp dir");
    let storage = open_storage(dir.path()).await;
    let (_project, _workspace, thread_id) = open_thread(&storage).await;
    insert_turn(&storage, "turn-long", &thread_id, 0).await;
    insert_subagent_run(
        &storage,
        "sa-long",
        &thread_id,
        "turn-long",
        "running",
        None,
        None,
        None,
        1,
        1,
    )
    .await;
    let stored = "x".repeat(200 * 1024);
    let blob = "a".repeat(64);
    insert_subagent_item(
        &storage,
        "item-long",
        "sa-long",
        0,
        1,
        "tool",
        &stored,
        true,
        Some(&blob),
    )
    .await;

    let runtime = spawn_runtime(&storage, dir.path()).await;
    let history = submit_json(
        &runtime,
        "history-long",
        json!({
            "method": "subagent_history",
            "thread_id": thread_id,
            "subagent_id": "sa-long"
        }),
    )
    .await;
    assert_eq!(history.status, CommandStatus::Accepted, "{history:?}");
    let item = &history.data["items"][0];
    let text = item["text"].as_str().expect("item text");
    assert!(
        text.len() < stored.len(),
        "a long item must not return its full text in the snapshot ({} bytes)",
        text.len()
    );
    assert_eq!(
        item["text_truncated"],
        json!(true),
        "a bounded item must keep its truncation marker"
    );
    assert_eq!(
        item["blob_sha256"],
        json!(blob),
        "the complete text must stay addressable by digest"
    );

    runtime.shutdown().await;
}

/// REQ-015 / AC-021: deleting a parent thread removes its runs, items and child approvals while
/// another thread's subagent state stays intact.
#[tokio::test]
async fn deleting_thread_cascades_runs_items_and_child_approvals() {
    let dir = tempfile::tempdir().expect("temp dir");
    let storage = open_storage(dir.path()).await;
    let (_project, _workspace, doomed) = open_thread(&storage).await;
    let (_project, _workspace, kept) = open_thread(&storage).await;
    insert_turn(&storage, "turn-doomed", &doomed, 0).await;
    insert_subagent_run(
        &storage,
        "sa-doomed",
        &doomed,
        "turn-doomed",
        "completed",
        None,
        Some("done"),
        None,
        2,
        2,
    )
    .await;
    insert_subagent_item(
        &storage,
        "item-doomed-1",
        "sa-doomed",
        0,
        1,
        "message",
        "one",
        false,
        None,
    )
    .await;
    insert_subagent_item(
        &storage,
        "item-doomed-2",
        "sa-doomed",
        1,
        2,
        "tool",
        "two",
        false,
        None,
    )
    .await;
    insert_child_approval(&storage, "ap-doomed", &doomed, "turn-doomed", "sa-doomed").await;

    // A sibling thread with its own run and child approval must survive the deletion.
    insert_turn(&storage, "turn-kept", &kept, 0).await;
    insert_subagent_run(
        &storage,
        "sa-kept",
        &kept,
        "turn-kept",
        "completed",
        None,
        Some("kept"),
        None,
        1,
        1,
    )
    .await;
    insert_subagent_item(
        &storage,
        "item-kept",
        "sa-kept",
        0,
        1,
        "message",
        "kept",
        false,
        None,
    )
    .await;
    insert_child_approval(&storage, "ap-kept", &kept, "turn-kept", "sa-kept").await;

    storage.delete_thread(&doomed).await.expect("delete thread");

    assert_eq!(
        scalar(
            &storage,
            &format!(
                "SELECT COUNT(*) FROM proj_subagents WHERE thread_id = '{}'",
                doomed.replace('\'', "''")
            ),
        )
        .await,
        0,
        "no run row may survive its thread"
    );
    assert_eq!(
        scalar(
            &storage,
            &format!(
                "SELECT COUNT(*) FROM proj_subagent_items WHERE subagent_id = '{}'",
                "sa-doomed"
            ),
        )
        .await,
        0,
        "no item row may survive its run"
    );
    assert_eq!(
        scalar(
            &storage,
            &format!(
                "SELECT COUNT(*) FROM proj_approvals WHERE thread_id = '{}'",
                doomed.replace('\'', "''")
            ),
        )
        .await,
        0,
        "the child approval must be deleted with the thread"
    );

    assert_eq!(
        scalar(
            &storage,
            &format!(
                "SELECT COUNT(*) FROM proj_subagents WHERE thread_id = '{}'",
                kept.replace('\'', "''")
            ),
        )
        .await,
        1,
        "a sibling thread's run must not be touched"
    );
    assert_eq!(
        scalar(
            &storage,
            "SELECT COUNT(*) FROM proj_subagent_items WHERE subagent_id = 'sa-kept'",
        )
        .await,
        1,
        "a sibling thread's item must not be touched"
    );
    assert_eq!(
        scalar(
            &storage,
            &format!(
                "SELECT COUNT(*) FROM proj_approvals WHERE approval_id = '{}'",
                "ap-kept"
            ),
        )
        .await,
        1,
        "a sibling thread's approval must not be touched"
    );
}

/// REQ-017 / AC-033: a decision for a run that already ended is persisted as cancelled/no longer
/// actionable and leaves the finished run and its items unchanged.
#[tokio::test]
async fn late_child_approval_decision_is_cancelled_without_changing_the_run() {
    let dir = tempfile::tempdir().expect("temp dir");
    let storage = open_storage(dir.path()).await;
    let (_project, _workspace, thread_id) = open_thread(&storage).await;
    insert_turn(&storage, "turn-ended", &thread_id, 0).await;
    insert_subagent_run(
        &storage,
        "sa-ended",
        &thread_id,
        "turn-ended",
        "completed",
        None,
        Some("finished before the decision"),
        None,
        1,
        1,
    )
    .await;
    insert_subagent_item(
        &storage,
        "item-ended",
        "sa-ended",
        0,
        1,
        "message",
        "final report",
        false,
        None,
    )
    .await;
    insert_child_approval(&storage, "ap-late", &thread_id, "turn-ended", "sa-ended").await;

    let runtime = spawn_runtime(&storage, dir.path()).await;
    let response = runtime
        .submit(CommandEnvelope {
            command_id: "late-child-decision".to_owned(),
            command: Command::ApprovalRespond {
                thread_id: thread_id.clone(),
                approval_id: "ap-late".to_owned(),
                decision: ApprovalDecision {
                    outcome: ApprovalOutcome::Approved,
                    modified_input: None,
                    answer: None,
                    answers: None,
                    answers_grouped: None,
                    path_grant_decision: None,
                },
                client_id: None,
            },
        })
        .await
        .expect("approval response should be accepted by the runtime");
    assert_eq!(response.status, CommandStatus::Accepted, "{response:?}");

    let statuses = storage
        .read_string_column("SELECT status FROM proj_approvals WHERE approval_id = 'ap-late'")
        .await
        .expect("approval status");
    assert_eq!(
        statuses.first().map(String::as_str),
        Some("cancelled"),
        "a late decision must be recorded as cancelled"
    );
    let decisions = storage
        .read_string_column(
            "SELECT COALESCE(decision_json, '') FROM proj_approvals WHERE approval_id = 'ap-late'",
        )
        .await
        .expect("approval decision");
    assert!(
        decisions
            .first()
            .is_some_and(|decision| decision.contains("cancelled")),
        "the persisted decision must report cancelled/no-longer-actionable: {decisions:?}"
    );

    let run_status = storage
        .read_string_column("SELECT status FROM proj_subagents WHERE subagent_id = 'sa-ended'")
        .await
        .expect("run status");
    assert_eq!(
        run_status.first().map(String::as_str),
        Some("completed"),
        "a late decision must not change the ended run state"
    );
    assert_eq!(
        scalar(
            &storage,
            "SELECT COUNT(*) FROM proj_subagent_items WHERE subagent_id = 'sa-ended'",
        )
        .await,
        1,
        "a late decision must not touch the run items"
    );

    runtime.shutdown().await;
}
