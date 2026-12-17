//! Behavior coverage for the persisted per-turn failure message (AC-3).

use std::path::Path;
use std::time::Duration;

use braid_core::error::CoreError;
use braid_core::storage::{Storage, StorageConfig};
use braid_protocol::domain::TurnStatus;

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

fn sql_text(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

async fn insert_project_row(storage: &Storage, project_id: &str, created_at: i64) {
    storage
        .execute_write(&format!(
            "INSERT INTO proj_projects \
             (project_id, name, root_path, default_branch, created_at, updated_at) \
             VALUES ({}, {}, {}, 'main', {created_at}, {created_at})",
            sql_text(project_id),
            sql_text("Error message project"),
            sql_text(&format!("/repos/{project_id}")),
        ))
        .await
        .expect("insert project row");
}

async fn insert_workspace_row(
    storage: &Storage,
    workspace_id: &str,
    project_id: &str,
    created_at: i64,
) {
    storage
        .execute_write(&format!(
            "INSERT INTO proj_workspaces \
             (workspace_id, project_id, kind, status, branch_name, worktree_path, created_at, \
              updated_at) \
             VALUES ({}, {}, 'main', 'active', 'main', {}, {created_at}, {created_at})",
            sql_text(workspace_id),
            sql_text(project_id),
            sql_text(&format!("/repos/{project_id}")),
        ))
        .await
        .expect("insert workspace row");
}

async fn insert_thread_row(
    storage: &Storage,
    thread_id: &str,
    project_id: &str,
    workspace_id: &str,
    updated_at: i64,
) {
    storage
        .execute_write(&format!(
            "INSERT INTO proj_threads \
             (thread_id, project_id, workspace_id, title, status, provider, \
              provider_session_id, model, reasoning_effort, permission_mode, interaction_mode, \
              queue_held, last_event_seq, updated_at) \
             VALUES ({}, {}, {}, 'Error message thread', 'working', 'claude', {}, \
             'claude-sonnet-4', 'high', 'supervised', 'plan', 1, 7, {updated_at})",
            sql_text(thread_id),
            sql_text(project_id),
            sql_text(workspace_id),
            sql_text(&format!("session-{thread_id}")),
        ))
        .await
        .expect("insert thread row");
}

async fn insert_turn_row(
    storage: &Storage,
    turn_id: &str,
    thread_id: &str,
    ordinal: i64,
    status: &str,
    created_at: i64,
) {
    storage
        .execute_write(&format!(
            "INSERT INTO proj_turns \
             (turn_id, thread_id, ordinal, status, provider, model, reasoning_effort, \
              user_message_json, usage_json, error_code, created_at, finished_at) \
             VALUES ({}, {}, {ordinal}, {}, 'codex', 'gpt-5', 'medium', \
             '{{\"text\":\"please summarize\",\"attachments\":[]}}', NULL, NULL, \
             {created_at}, NULL)",
            sql_text(turn_id),
            sql_text(thread_id),
            sql_text(status),
        ))
        .await
        .expect("insert turn row");
}

async fn seed_thread(storage: &Storage) {
    let created = 1_000;
    insert_project_row(storage, "project-error-message", created).await;
    insert_workspace_row(
        storage,
        "ws-error-message",
        "project-error-message",
        created,
    )
    .await;
    insert_thread_row(
        storage,
        "thread-error-message",
        "project-error-message",
        "ws-error-message",
        created,
    )
    .await;
}

#[tokio::test]
async fn update_turn_outputs_persists_first_token_at() {
    let dir = tempfile::tempdir().expect("temp dir");
    let storage = open_storage(dir.path()).await;
    seed_thread(&storage).await;
    let turn_id = "turn-first-token";
    insert_turn_row(
        &storage,
        turn_id,
        "thread-error-message",
        0,
        "running",
        1_000,
    )
    .await;
    let mut transaction = storage
        .write_pool()
        .begin()
        .await
        .expect("begin transaction");
    let updated = Storage::update_turn_outputs_in_tx(
        &mut transaction,
        turn_id,
        TurnStatus::Completed,
        Some("answer"),
        None,
        None,
        &[],
        &[],
        None,
        None,
        Some(1_240),
        2_000,
    )
    .await
    .expect("complete turn");
    assert_eq!(updated.first_token_at, Some(1_240));
    transaction.commit().await.expect("commit transaction");

    let fetched = storage
        .get_turn(turn_id)
        .await
        .expect("get turn")
        .expect("turn exists");
    assert_eq!(fetched.first_token_at, Some(1_240));
}

#[tokio::test]
async fn set_turn_error_message_in_tx_records_message_on_failed_turn() {
    let dir = tempfile::tempdir().expect("temp dir");
    let storage = open_storage(dir.path()).await;
    seed_thread(&storage).await;
    let turn_id = "turn-failed";
    insert_turn_row(
        &storage,
        turn_id,
        "thread-error-message",
        0,
        "running",
        1_000,
    )
    .await;

    let message = "provider exited with status 1: model unavailable";
    let mut transaction = storage
        .write_pool()
        .begin()
        .await
        .expect("begin transaction");
    Storage::update_turn_outputs_in_tx(
        &mut transaction,
        turn_id,
        TurnStatus::Failed,
        None,
        None,
        None,
        &[],
        &[],
        None,
        Some("provider_error"),
        None,
        2_000,
    )
    .await
    .expect("mark turn failed");
    let updated = Storage::set_turn_error_message_in_tx(&mut transaction, turn_id, Some(message))
        .await
        .expect("record failure message");
    assert_eq!(updated.status, TurnStatus::Failed);
    assert_eq!(updated.error_code.as_deref(), Some("provider_error"));
    assert_eq!(updated.error_message.as_deref(), Some(message));
    transaction.commit().await.expect("commit transaction");

    let fetched = storage
        .get_turn(turn_id)
        .await
        .expect("get turn")
        .expect("failed turn must exist");
    assert_eq!(fetched.status, TurnStatus::Failed);
    assert_eq!(fetched.error_message.as_deref(), Some(message));

    let listed = storage
        .list_turns("thread-error-message")
        .await
        .expect("list turns");
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0], fetched);
    assert_eq!(listed[0].error_message.as_deref(), Some(message));
}

#[tokio::test]
async fn set_turn_error_message_in_tx_with_none_clears_message() {
    let dir = tempfile::tempdir().expect("temp dir");
    let storage = open_storage(dir.path()).await;
    seed_thread(&storage).await;
    let turn_id = "turn-cleared";
    insert_turn_row(
        &storage,
        turn_id,
        "thread-error-message",
        0,
        "failed",
        1_000,
    )
    .await;

    let mut transaction = storage
        .write_pool()
        .begin()
        .await
        .expect("begin transaction");
    let recorded =
        Storage::set_turn_error_message_in_tx(&mut transaction, turn_id, Some("temporary failure"))
            .await
            .expect("record failure message");
    assert_eq!(recorded.error_message.as_deref(), Some("temporary failure"));
    transaction.commit().await.expect("commit transaction");

    let mut transaction = storage
        .write_pool()
        .begin()
        .await
        .expect("begin transaction");
    let cleared = Storage::set_turn_error_message_in_tx(&mut transaction, turn_id, None)
        .await
        .expect("clear failure message");
    assert_eq!(cleared.error_message, None);
    transaction.commit().await.expect("commit transaction");

    let fetched = storage
        .get_turn(turn_id)
        .await
        .expect("get turn")
        .expect("turn must exist");
    assert_eq!(fetched.error_message, None);
    let listed = storage
        .list_turns("thread-error-message")
        .await
        .expect("list turns");
    assert_eq!(listed[0].error_message, None);
}

#[tokio::test]
async fn turn_without_error_message_reads_back_none() {
    let dir = tempfile::tempdir().expect("temp dir");
    let storage = open_storage(dir.path()).await;
    seed_thread(&storage).await;
    let turn_id = "turn-legacy";
    insert_turn_row(
        &storage,
        turn_id,
        "thread-error-message",
        0,
        "running",
        1_000,
    )
    .await;

    let fetched = storage
        .get_turn(turn_id)
        .await
        .expect("get turn")
        .expect("turn must exist");
    assert_eq!(fetched.error_message, None);
    let listed = storage
        .list_turns("thread-error-message")
        .await
        .expect("list turns");
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].error_message, None);
}

#[tokio::test]
async fn set_turn_error_message_in_tx_returns_not_found_for_unknown_turn() {
    let dir = tempfile::tempdir().expect("temp dir");
    let storage = open_storage(dir.path()).await;
    let mut transaction = storage
        .write_pool()
        .begin()
        .await
        .expect("begin transaction");
    let error = Storage::set_turn_error_message_in_tx(&mut transaction, "missing-turn", None)
        .await
        .expect_err("unknown turn must fail");
    assert!(matches!(error, CoreError::NotFound));
}
