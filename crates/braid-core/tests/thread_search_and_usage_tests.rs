//! Behavior coverage for bounded thread search and turn usage aggregation.
//! Traceability: REQ-003/AC-004, REQ-003/AC-005, REQ-010/AC-013.

use std::path::Path;
use std::time::Duration;

use braid_core::now_ms;
use braid_core::storage::{NO_PROJECT_ID, Storage, StorageConfig};
use braid_protocol::domain::TurnUsage;
use serde_json::{Value, json};
use tempfile::TempDir;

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

async fn add_project(storage: &Storage, project_id: &str, name: &str, hidden: bool) {
    let now = now_ms();
    storage
        .execute_write(&format!(
            "INSERT INTO proj_projects \
             (project_id, name, root_path, default_branch, created_at, updated_at, hidden) \
             VALUES ({}, {}, {}, 'main', {now}, {now}, {})",
            sql_text(project_id),
            sql_text(name),
            sql_text(&format!("/repos/{project_id}")),
            i64::from(hidden)
        ))
        .await
        .expect("insert project");
    storage
        .execute_write(&format!(
            "INSERT INTO proj_workspaces \
             (workspace_id, project_id, kind, status, branch_name, worktree_path, created_at, updated_at) \
             VALUES ({}, {}, 'main', 'active', 'main', {}, {now}, {now})",
            sql_text(&format!("ws-{project_id}")),
            sql_text(project_id),
            sql_text(&format!("/repos/{project_id}"))
        ))
        .await
        .expect("insert workspace");
}

async fn add_thread(
    storage: &Storage,
    thread_id: &str,
    project_id: &str,
    title: &str,
    updated_at: i64,
    archived: bool,
) {
    let archived_at = archived.then(now_ms);
    storage
        .execute_write(&format!(
            "INSERT INTO proj_threads \
             (thread_id, project_id, workspace_id, title, status, provider, model, \
              permission_mode, interaction_mode, queue_held, last_event_seq, updated_at, archived_at) \
             VALUES ({}, {}, {}, {}, 'completed', 'codex', 'model-a', 'supervised', 'normal', \
             0, 0, {}, {})",
            sql_text(thread_id),
            sql_text(project_id),
            sql_text(&format!("ws-{project_id}")),
            sql_text(title),
            updated_at,
            archived_at.map(|v| v.to_string()).unwrap_or_else(|| "NULL".to_owned())
        ))
        .await
        .expect("insert thread");
}

#[derive(Default)]
struct TurnExtras<'a> {
    assistant: Option<&'a str>,
    usage: Option<TurnUsage>,
}

async fn add_turn(
    storage: &Storage,
    turn_id: &str,
    thread_id: &str,
    ordinal: i64,
    text: &str,
    extras: TurnExtras<'_>,
    created_at: i64,
) {
    let usage_json = extras
        .usage
        .map(|usage| sql_text(&serde_json::to_string(&usage).expect("serialize usage")))
        .unwrap_or_else(|| "NULL".to_owned());
    let assistant_json = extras
        .assistant
        .map(sql_text)
        .unwrap_or_else(|| "NULL".to_owned());
    storage
        .execute_write(&format!(
            "INSERT INTO proj_turns \
             (turn_id, thread_id, ordinal, status, provider, model, user_message_json, \
              assistant_message, usage_json, created_at, finished_at) \
             VALUES ({}, {}, {}, 'completed', 'codex', 'model-a', {}, {}, {}, {created_at}, {created_at})",
            sql_text(turn_id),
            sql_text(thread_id),
            ordinal,
            sql_text(&serde_json::to_string(&json!({"text": text, "attachments": []})).expect("message")),
            assistant_json,
            usage_json
        ))
        .await
        .expect("insert turn");
}

async fn search(storage: &Storage, query: &str, project_ids: &[String], limit: i64) -> Vec<Value> {
    let response = storage
        .search_threads(query, project_ids, limit)
        .await
        .expect("search should succeed");
    serde_json::to_value(response).expect("serialize search response")["results"]
        .as_array()
        .expect("results array")
        .clone()
}

fn thread_ids(results: &[Value]) -> Vec<String> {
    results
        .iter()
        .map(|row| row["thread_id"].as_str().expect("thread_id").to_owned())
        .collect()
}

#[tokio::test]
async fn search_matches_trimmed_titles_user_text_and_assistant_text() {
    let dir = TempDir::new().expect("temp dir");
    let storage = open_storage(dir.path()).await;
    add_project(&storage, "p-1", "Alpha", false).await;
    add_thread(&storage, "t-title", "p-1", "Quasar ledger", 100, false).await;
    add_thread(&storage, "t-user", "p-1", "Unrelated", 90, false).await;
    add_thread(&storage, "t-assistant", "p-1", "Also unrelated", 80, false).await;
    add_turn(
        &storage,
        "turn-user",
        "t-user",
        1,
        "  quasar ledger  ",
        TurnExtras::default(),
        90,
    )
    .await;
    add_turn(
        &storage,
        "turn-assistant",
        "t-assistant",
        1,
        "seed",
        TurnExtras {
            assistant: Some("The quasar ledger balances"),
            ..TurnExtras::default()
        },
        80,
    )
    .await;

    let results = search(&storage, "  quasar ledger  ", &[], 50).await;
    assert_eq!(
        thread_ids(&results),
        vec!["t-title", "t-user", "t-assistant"]
    );
    assert_eq!(results[0]["match_kind"], json!("title"));
    assert_eq!(results[1]["match_kind"], json!("message"));
}

#[tokio::test]
async fn search_matches_user_message_text_but_not_its_json_field_names() {
    let dir = TempDir::new().expect("temp dir");
    let storage = open_storage(dir.path()).await;
    add_project(&storage, "p-1", "Alpha", false).await;
    add_thread(&storage, "t-json", "p-1", "Unrelated title", 100, false).await;
    add_turn(
        &storage,
        "turn-json",
        "t-json",
        1,
        "hello",
        TurnExtras::default(),
        100,
    )
    .await;

    assert!(
        search(&storage, "attachments", &[], 50).await.is_empty(),
        "the user_message_json field name must not match"
    );
    assert!(
        search(&storage, "text", &[], 50).await.is_empty(),
        "the user_message_json field name must not match"
    );
    assert_eq!(
        thread_ids(&search(&storage, "hello", &[], 50).await),
        vec!["t-json"],
        "the stored user message text must still match"
    );
}

#[tokio::test]
async fn search_bounds_results_and_clamps_the_limit() {
    let dir = TempDir::new().expect("temp dir");
    let storage = open_storage(dir.path()).await;
    add_project(&storage, "p-1", "Alpha", false).await;
    for index in 0..55 {
        add_thread(
            &storage,
            &format!("t-{index:02}"),
            "p-1",
            &format!("needle {index:02}"),
            100 - index,
            false,
        )
        .await;
    }

    assert_eq!(search(&storage, "needle", &[], 50).await.len(), 50);
    assert_eq!(search(&storage, "needle", &[], 10_000).await.len(), 50);
    assert_eq!(search(&storage, "needle", &[], 0).await.len(), 1);
    assert_eq!(search(&storage, "needle", &[], -5).await.len(), 1);
}

#[tokio::test]
async fn search_keeps_archived_markers_filters_projects_and_includes_no_project() {
    let dir = TempDir::new().expect("temp dir");
    let storage = open_storage(dir.path()).await;
    add_project(&storage, "p-1", "Alpha", false).await;
    add_project(&storage, NO_PROJECT_ID, "No Project", true).await;
    add_thread(&storage, "t-active", "p-1", "needle active", 300, false).await;
    add_thread(&storage, "t-archived", "p-1", "needle archived", 200, true).await;
    add_thread(
        &storage,
        "t-hidden",
        NO_PROJECT_ID,
        "needle scratch",
        100,
        false,
    )
    .await;
    add_turn(
        &storage,
        "turn-both",
        "t-active",
        1,
        "needle in message",
        TurnExtras::default(),
        300,
    )
    .await;

    let all = search(&storage, "needle", &[], 50).await;
    assert_eq!(thread_ids(&all), vec!["t-active", "t-archived", "t-hidden"]);
    assert!(all[1]["archived_at"].as_i64().is_some());
    assert!(all[0]["archived_at"].is_null());
    assert_eq!(
        all.iter()
            .filter(|row| row["thread_id"] == json!("t-active"))
            .count(),
        1,
        "a thread matching title and message appears once"
    );

    let filtered = search(&storage, "needle", &["p-1".to_owned()], 50).await;
    assert_eq!(thread_ids(&filtered), vec!["t-active", "t-archived"]);
    let hidden = search(&storage, "needle", &[NO_PROJECT_ID.to_owned()], 50).await;
    assert_eq!(thread_ids(&hidden), vec!["t-hidden"]);
}

#[tokio::test]
async fn search_rejects_empty_queries_and_treats_like_metacharacters_literally() {
    let dir = TempDir::new().expect("temp dir");
    let storage = open_storage(dir.path()).await;
    add_project(&storage, "p-1", "Alpha", false).await;
    add_thread(&storage, "t-percent", "p-1", "100% complete", 100, false).await;
    add_thread(&storage, "t-underscore", "p-1", "a_b", 90, false).await;
    add_thread(&storage, "t-backslash", "p-1", r"path\to", 80, false).await;
    add_thread(&storage, "t-other", "p-1", "axb", 70, false).await;

    assert!(search(&storage, "", &[], 50).await.is_empty());
    assert!(search(&storage, "   \t  ", &[], 50).await.is_empty());
    assert_eq!(
        thread_ids(&search(&storage, "%", &[], 50).await),
        vec!["t-percent"]
    );
    assert_eq!(
        thread_ids(&search(&storage, "_", &[], 50).await),
        vec!["t-underscore"]
    );
    assert_eq!(
        thread_ids(&search(&storage, r"\", &[], 50).await),
        vec!["t-backslash"]
    );
    let long = "n".repeat(10_000);
    assert!(search(&storage, &long, &[], 50).await.is_empty());
}

#[tokio::test]
async fn search_never_returns_deleted_threads() {
    let dir = TempDir::new().expect("temp dir");
    let storage = open_storage(dir.path()).await;
    add_project(&storage, "p-1", "Alpha", false).await;
    add_thread(&storage, "t-live", "p-1", "needle live", 100, false).await;
    add_thread(&storage, "t-deleted", "p-1", "needle deleted", 90, false).await;
    storage
        .delete_thread("t-deleted")
        .await
        .expect("delete thread");

    assert_eq!(
        thread_ids(&search(&storage, "needle", &[], 50).await),
        vec!["t-live"]
    );
}

fn usage(tokens: u64, cost: Option<f64>) -> TurnUsage {
    TurnUsage {
        input_tokens: tokens / 2,
        output_tokens: tokens - tokens / 2,
        total_tokens: tokens,
        cost_usd: cost,
    }
}

async fn usage_summary(storage: &Storage, days: i64) -> Value {
    let summary = storage
        .usage_summary(days)
        .await
        .expect("usage should succeed");
    serde_json::to_value(summary).expect("serialize usage")
}

#[tokio::test]
async fn usage_aggregates_selected_periods_and_groups() {
    let dir = TempDir::new().expect("temp dir");
    let storage = open_storage(dir.path()).await;
    add_project(&storage, "p-1", "Alpha", false).await;
    add_thread(&storage, "t-1", "p-1", "one", now_ms(), false).await;
    let now = now_ms();
    let day = 86_400_000_i64;
    add_turn(
        &storage,
        "turn-3d",
        "t-1",
        1,
        "x",
        TurnExtras {
            usage: Some(usage(30, Some(0.3))),
            ..TurnExtras::default()
        },
        now - 3 * day,
    )
    .await;
    add_turn(
        &storage,
        "turn-15d",
        "t-1",
        2,
        "x",
        TurnExtras {
            usage: Some(usage(50, Some(0.5))),
            ..TurnExtras::default()
        },
        now - 15 * day,
    )
    .await;
    add_turn(
        &storage,
        "turn-60d",
        "t-1",
        3,
        "x",
        TurnExtras {
            usage: Some(usage(70, Some(0.7))),
            ..TurnExtras::default()
        },
        now - 60 * day,
    )
    .await;

    let seven = usage_summary(&storage, 7).await;
    assert_eq!(seven["days"], json!(7));
    assert_eq!(seven["totals"]["total_tokens"], json!(30));
    let thirty = usage_summary(&storage, 30).await;
    assert_eq!(thirty["totals"]["total_tokens"], json!(80));
    assert_eq!(thirty["totals"]["cost_usd"], json!(0.8));
    assert_eq!(thirty["providers"][0]["key"], json!("codex"));
    assert_eq!(thirty["models"][0]["key"], json!("model-a"));
    assert_eq!(thirty["projects"][0]["key"], json!("p-1"));
    let ninety = usage_summary(&storage, 90).await;
    assert_eq!(ninety["totals"]["total_tokens"], json!(150));
}

#[tokio::test]
async fn usage_omits_cost_when_a_group_mixes_costed_and_uncosted_turns() {
    let dir = TempDir::new().expect("temp dir");
    let storage = open_storage(dir.path()).await;
    add_project(&storage, "p-1", "Alpha", false).await;
    add_thread(&storage, "t-1", "p-1", "one", now_ms(), false).await;
    let now = now_ms();
    add_turn(
        &storage,
        "turn-cost",
        "t-1",
        1,
        "x",
        TurnExtras {
            usage: Some(usage(10, Some(0.1))),
            ..TurnExtras::default()
        },
        now,
    )
    .await;
    add_turn(
        &storage,
        "turn-free",
        "t-1",
        2,
        "x",
        TurnExtras {
            usage: Some(usage(20, None)),
            ..TurnExtras::default()
        },
        now,
    )
    .await;
    add_turn(
        &storage,
        "turn-missing",
        "t-1",
        3,
        "x",
        TurnExtras::default(),
        now,
    )
    .await;

    let summary = usage_summary(&storage, 30).await;
    assert_eq!(summary["totals"]["total_tokens"], json!(30));
    assert!(summary["totals"]["cost_usd"].is_null());
    for key in ["providers", "models", "projects"] {
        let groups = summary[key].as_array().expect("groups");
        assert_eq!(groups.len(), 1);
        assert!(
            groups[0]["usage"]["cost_usd"].is_null(),
            "{key} must omit cost"
        );
        assert_eq!(groups[0]["usage"]["total_tokens"], json!(30));
    }
    let raw = summary.to_string();
    assert!(!raw.contains("NaN"), "no NaN may reach the wire: {raw}");
}

#[tokio::test]
async fn usage_handles_empty_periods_and_clamps_days() {
    let dir = TempDir::new().expect("temp dir");
    let storage = open_storage(dir.path()).await;
    add_project(&storage, "p-1", "Alpha", false).await;
    add_thread(&storage, "t-1", "p-1", "one", now_ms(), false).await;
    let now = now_ms();
    add_turn(
        &storage,
        "turn-old",
        "t-1",
        1,
        "x",
        TurnExtras {
            usage: Some(usage(42, Some(0.4))),
            ..TurnExtras::default()
        },
        now - 100 * 86_400_000,
    )
    .await;

    for days in [0, -7] {
        let summary = usage_summary(&storage, days).await;
        assert_eq!(summary["days"], json!(1));
    }
    let max = usage_summary(&storage, 10_000).await;
    assert_eq!(max["days"], json!(365));
    assert_eq!(max["totals"]["total_tokens"], json!(42));

    let empty_dir = TempDir::new().expect("empty temp dir");
    let empty_storage = open_storage(empty_dir.path()).await;
    let empty = usage_summary(&empty_storage, 7).await;
    assert_eq!(empty["totals"]["total_tokens"], json!(0));
    assert!(empty["providers"].as_array().expect("providers").is_empty());
    assert!(empty["models"].as_array().expect("models").is_empty());
    assert!(empty["projects"].as_array().expect("projects").is_empty());
}
