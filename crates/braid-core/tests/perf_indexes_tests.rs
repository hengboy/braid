use std::path::Path;
use std::time::Duration;

use braid_core::runtime::event_bus::EventBus;
use braid_core::storage::{Storage, StorageConfig};
use braid_protocol::domain::{Activity, ActivityKind, ServerEvent};
use sqlx::Row;

const DAY_MS: i64 = 24 * 60 * 60 * 1_000;

async fn open_storage(dir: &Path) -> Storage {
    Storage::open(StorageConfig {
        data_dir: dir.to_path_buf(),
        read_timeout: Duration::from_millis(5_000),
        receipt_ttl: Duration::from_secs(7 * 24 * 60 * 60),
    })
    .await
    .expect("storage should open")
}

async fn plan(storage: &Storage, sql: &'static str) -> String {
    let rows = sqlx::query(sql)
        .fetch_all(storage.read_pool())
        .await
        .expect("query plan");
    rows.iter()
        .map(|row| row.try_get::<String, _>("detail").unwrap_or_default())
        .collect::<Vec<_>>()
        .join("\n")
}

fn sql_text(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

async fn seed_project(storage: &Storage) -> (String, String) {
    let project = storage
        .create_project("Perf", "/tmp/braid-perf-indexes", "main")
        .await
        .expect("create project");
    let workspace_id = storage
        .list_workspaces(&project.project_id)
        .await
        .expect("list workspaces")
        .into_iter()
        .next()
        .expect("main workspace")
        .workspace_id;
    (project.project_id, workspace_id)
}

async fn seed_thread(
    storage: &Storage,
    project_id: &str,
    workspace_id: &str,
    thread_id: &str,
    status: &str,
    last_event_seq: i64,
) {
    storage
        .execute_write(&format!(
            "INSERT INTO proj_threads \
             (thread_id, project_id, workspace_id, title, status, provider, model, \
              permission_mode, interaction_mode, last_event_seq, updated_at) \
             VALUES ({}, {}, {}, 'perf', {}, 'codex', 'gpt-5', 'supervised', 'normal', {}, 1)",
            sql_text(thread_id),
            sql_text(project_id),
            sql_text(workspace_id),
            sql_text(status),
            last_event_seq,
        ))
        .await
        .expect("insert thread");
}

async fn insert_event(
    storage: &Storage,
    event_id: &str,
    thread_id: &str,
    event_type: &str,
    payload_json: &str,
    created_at: i64,
) {
    storage
        .execute_write(&format!(
            "INSERT INTO events (event_id, stream_id, event_type, payload_json, created_at) \
             VALUES ({}, {}, {}, {}, {created_at})",
            sql_text(event_id),
            sql_text(&format!("thread:{thread_id}")),
            sql_text(event_type),
            sql_text(payload_json),
        ))
        .await
        .expect("insert event");
}

async fn insert_event_with_seq(
    storage: &Storage,
    seq: i64,
    event_id: &str,
    thread_id: &str,
    event_type: &str,
    payload_json: &str,
    created_at: i64,
) {
    storage
        .execute_write(&format!(
            "INSERT INTO events (seq, event_id, stream_id, event_type, payload_json, created_at) \
             VALUES ({seq}, {}, {}, {}, {}, {created_at})",
            sql_text(event_id),
            sql_text(&format!("thread:{thread_id}")),
            sql_text(event_type),
            sql_text(payload_json),
        ))
        .await
        .expect("insert event");
}

fn resync_payload(thread_id: &str) -> String {
    serde_json::to_string(&ServerEvent::ThreadResyncRequired {
        thread_id: thread_id.to_owned(),
    })
    .expect("resync payload")
}

fn activity_payload(thread_id: &str, activity_id: &str, created_at: i64) -> String {
    serde_json::to_string(&ServerEvent::Activity {
        activity: Activity {
            activity_id: activity_id.to_owned(),
            thread_id: thread_id.to_owned(),
            turn_id: None,
            kind: ActivityKind::System,
            summary: "boundary".to_owned(),
            payload: serde_json::json!({}),
            created_at,
        },
    })
    .expect("activity payload")
}

#[tokio::test]
async fn perf_indexes_cover_retention_activity_and_thread_listing() {
    let dir = tempfile::tempdir().expect("temp dir");
    let storage = open_storage(dir.path()).await;

    let indexes = storage
        .read_string_column("SELECT name FROM sqlite_master WHERE type='index'")
        .await
        .expect("index list");
    for index in [
        "idx_threads_archived_updated",
        "idx_threads_workspace_updated",
        "idx_threads_auth_required",
        "idx_turns_created_at",
        "idx_approvals_thread_status_created",
        "idx_attachments_thread_created",
        "idx_subagents_parent_turn",
        "idx_pull_requests_thread_stack",
        "idx_events_created_at",
        "idx_events_stream_type_seq",
    ] {
        assert!(indexes.iter().any(|name| name == index), "missing {index}");
    }

    let events_plan = plan(
        &storage,
        "EXPLAIN QUERY PLAN SELECT seq FROM events WHERE created_at < 0",
    )
    .await;
    assert!(
        events_plan.contains("idx_events_created_at"),
        "event retention must use idx_events_created_at: {events_plan}"
    );

    let activities_plan = plan(
        &storage,
        "EXPLAIN QUERY PLAN SELECT payload_json FROM events \
         WHERE stream_id = 'thread:t' AND event_type = 'activity' ORDER BY seq",
    )
    .await;
    assert!(
        activities_plan.contains("idx_events_stream_type_seq")
            || activities_plan.contains("idx_events_stream"),
        "activity reads must use an events index: {activities_plan}"
    );

    let thread_plan = plan(
        &storage,
        "EXPLAIN QUERY PLAN SELECT thread_id FROM proj_threads \
         WHERE archived_at IS NULL ORDER BY updated_at DESC, thread_id LIMIT 20",
    )
    .await;
    assert!(
        thread_plan.contains("idx_threads_archived_updated"),
        "recent thread listing must use idx_threads_archived_updated: {thread_plan}"
    );
}

#[tokio::test]
async fn tiered_event_retention_preserves_activity_and_active_threads() {
    let dir = tempfile::tempdir().expect("temp dir");
    let storage = open_storage(dir.path()).await;
    let (project_id, workspace_id) = seed_project(&storage).await;
    seed_thread(
        &storage,
        &project_id,
        &workspace_id,
        "idle-thread",
        "idle",
        99,
    )
    .await;
    seed_thread(
        &storage,
        &project_id,
        &workspace_id,
        "busy-thread",
        "working",
        99,
    )
    .await;

    let now = braid_core::now_ms();
    let old_45d = now - 45 * DAY_MS;
    let old_8d = now - 8 * DAY_MS;
    let recent = now - 2 * DAY_MS;
    let within_30d = now - 29 * DAY_MS;

    let activity_json = activity_payload("idle-thread", "act-1", old_45d);
    let resync_idle = resync_payload("idle-thread");
    let resync_busy = resync_payload("busy-thread");

    insert_event(
        &storage,
        "idle-activity-45d",
        "idle-thread",
        "activity",
        &activity_json,
        old_45d,
    )
    .await;
    insert_event(
        &storage,
        "idle-completed-45d",
        "idle-thread",
        "turn_completed",
        &resync_idle,
        old_45d,
    )
    .await;
    insert_event(
        &storage,
        "idle-delta-8d",
        "idle-thread",
        "subagent_delta",
        "{}",
        old_8d,
    )
    .await;
    insert_event(
        &storage,
        "idle-completed-29d",
        "idle-thread",
        "turn_completed",
        &resync_idle,
        within_30d,
    )
    .await;
    insert_event(
        &storage,
        "idle-completed-2d",
        "idle-thread",
        "turn_completed",
        &resync_idle,
        recent,
    )
    .await;
    insert_event(
        &storage,
        "busy-completed-45d",
        "busy-thread",
        "turn_completed",
        &resync_busy,
        old_45d,
    )
    .await;
    insert_event(
        &storage,
        "busy-delta-8d",
        "busy-thread",
        "subagent_delta",
        "{}",
        old_8d,
    )
    .await;

    assert_eq!(
        storage
            .prune_old_events(now, 0)
            .await
            .expect("disabled retention"),
        0,
        "retention_days = 0 disables historical event cleanup"
    );
    assert_eq!(
        storage
            .read_scalar_i64("SELECT COUNT(*) FROM events")
            .await
            .expect("event count"),
        7,
        "disabled retention must delete nothing"
    );

    let report = storage
        .maintenance_with_event_retention_days(30)
        .await
        .expect("maintenance");
    assert_eq!(report.streaming_events_purged, 1, "only idle 8-day noise");
    assert_eq!(report.events_purged, 1, "only idle 45-day non-activity");
    assert!(
        storage
            .read_string_column("SELECT event_id FROM events ORDER BY event_id")
            .await
            .expect("remaining events")
            .contains(&"idle-activity-45d".to_string()),
        "activity is permanently retained"
    );

    let remaining = storage
        .read_string_column("SELECT event_id FROM events ORDER BY event_id")
        .await
        .expect("remaining events");
    assert_eq!(
        remaining,
        vec![
            "busy-completed-45d".to_string(),
            "busy-delta-8d".to_string(),
            "idle-activity-45d".to_string(),
            "idle-completed-29d".to_string(),
            "idle-completed-2d".to_string(),
        ],
        "activity, active-thread events and events inside the window survive"
    );

    let activities = storage
        .list_thread_activities("idle-thread")
        .await
        .expect("list activities");
    assert_eq!(activities.len(), 1);
    assert_eq!(activities[0].activity_id, "act-1");
}

#[tokio::test]
async fn historical_event_retention_is_batched() {
    let dir = tempfile::tempdir().expect("temp dir");
    let storage = open_storage(dir.path()).await;
    let (project_id, workspace_id) = seed_project(&storage).await;
    seed_thread(&storage, &project_id, &workspace_id, "bulk", "idle", 0).await;

    storage
        .execute_write(
            "WITH RECURSIVE cnt(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM cnt WHERE x < 5005) \
             INSERT INTO events (event_id, stream_id, event_type, payload_json, created_at) \
             SELECT 'bulk-' || x, 'thread:bulk', 'turn_completed', '{}', 1 FROM cnt",
        )
        .await
        .expect("seed bulk events");

    let now = braid_core::now_ms();
    let first = storage
        .prune_old_events(now, 30)
        .await
        .expect("first batch");
    assert_eq!(first, 5_000, "one pass deletes at most the batch limit");
    let second = storage
        .prune_old_events(now, 30)
        .await
        .expect("second batch");
    assert_eq!(second, 5, "the next pass drains the remainder");
    assert_eq!(
        storage
            .read_scalar_i64("SELECT COUNT(*) FROM events")
            .await
            .expect("event count"),
        0
    );
}

#[tokio::test]
async fn committed_seq_is_monotonic_when_all_events_are_deleted() {
    let dir = tempfile::tempdir().expect("temp dir");
    let storage = open_storage(dir.path()).await;
    let (project_id, workspace_id) = seed_project(&storage).await;
    seed_thread(
        &storage,
        &project_id,
        &workspace_id,
        "watermark",
        "idle",
        42,
    )
    .await;

    let payload = resync_payload("watermark");
    insert_event_with_seq(
        &storage,
        50,
        "wm-50",
        "watermark",
        "turn_completed",
        &payload,
        1,
    )
    .await;
    assert_eq!(
        storage
            .committed_seq("watermark")
            .await
            .expect("committed seq"),
        50,
        "the stored event sequence wins while it is newer than the thread watermark"
    );

    storage
        .execute_write("DELETE FROM events")
        .await
        .expect("delete all events");
    assert_eq!(
        storage
            .committed_seq("watermark")
            .await
            .expect("committed seq after delete"),
        42,
        "deleting every event must fall back to last_event_seq, not regress to zero"
    );
}

#[tokio::test]
async fn stale_cursor_replay_truncated_after_pruning_and_across_reopen() {
    let dir = tempfile::tempdir().expect("temp dir");
    let storage = open_storage(dir.path()).await;
    let (project_id, workspace_id) = seed_project(&storage).await;
    seed_thread(&storage, &project_id, &workspace_id, "cursor", "idle", 3).await;

    let now = braid_core::now_ms();
    let old = now - 45 * DAY_MS;
    let recent = now - 60 * 1_000;
    let payload = resync_payload("cursor");
    insert_event_with_seq(
        &storage,
        1,
        "evt-1",
        "cursor",
        "turn_completed",
        &payload,
        old,
    )
    .await;
    insert_event_with_seq(
        &storage,
        2,
        "evt-2",
        "cursor",
        "turn_completed",
        &payload,
        old,
    )
    .await;
    insert_event_with_seq(
        &storage,
        3,
        "evt-3",
        "cursor",
        "turn_completed",
        &payload,
        recent,
    )
    .await;

    let report = storage
        .maintenance_with_event_retention_days(30)
        .await
        .expect("maintenance");
    assert_eq!(report.events_purged, 2);
    assert_eq!(
        storage.min_retained_seq().await.expect("retention floor"),
        3
    );

    let (events, truncated) = storage
        .events_after_bounded("thread:cursor", 1, 3, 100, &[])
        .await
        .expect("bounded replay");
    assert_eq!(
        events.iter().map(|event| event.seq).collect::<Vec<_>>(),
        vec![3],
        "only the retained tail replays"
    );
    assert!(
        truncated,
        "a cursor older than the retention floor must report truncation"
    );

    let (_, fresh_truncated) = storage
        .events_after_bounded("thread:cursor", 0, 3, 100, &[])
        .await
        .expect("fresh bounded replay");
    assert!(
        !fresh_truncated,
        "after_seq = 0 is a fresh snapshot subscribe, not a stale cursor"
    );

    let (_, current_truncated) = storage
        .events_after_bounded("thread:cursor", 3, 3, 100, &[])
        .await
        .expect("current cursor replay");
    assert!(
        !current_truncated,
        "a cursor at or beyond the floor is not stale"
    );

    let bus = EventBus::new();
    let bounded = bus
        .open_subscription_bounded(&storage, "cursor", 1, 256, false)
        .await
        .expect("bounded subscription");
    assert!(bounded.replay_truncated);

    let unbounded = bus
        .open_subscription(&storage, "cursor", 1)
        .await
        .expect("unbounded subscription");
    assert!(unbounded.replay_truncated);

    drop(storage);
    let reopened = open_storage(dir.path()).await;
    assert_eq!(
        reopened.min_retained_seq().await.expect("persisted floor"),
        3,
        "the retention floor must survive a reopen"
    );
    let (_, truncated_after_reopen) = reopened
        .events_after_bounded("thread:cursor", 1, 3, 100, &[])
        .await
        .expect("replay after reopen");
    assert!(truncated_after_reopen);
}
