//! Integration tests for `/api/usage` aggregation across Main Session turns and Agent Team
//! workers.

use std::path::Path;
use std::time::Duration;

use braid_core::now_ms;
use braid_core::storage::{Storage, StorageConfig};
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

async fn seed_project_thread(storage: &Storage, project_id: &str, thread_id: &str) {
    let now = now_ms();
    storage
        .execute_write(&format!(
            "INSERT INTO proj_projects \
             (project_id, name, root_path, default_branch, created_at, updated_at, hidden) \
             VALUES ({}, 'Alpha', {}, 'main', {now}, {now}, 0)",
            sql_text(project_id),
            sql_text(&format!("/repos/{project_id}")),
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
            sql_text(&format!("/repos/{project_id}")),
        ))
        .await
        .expect("insert workspace");
    storage
        .execute_write(&format!(
            "INSERT INTO proj_threads \
             (thread_id, project_id, workspace_id, title, status, provider, model, \
              permission_mode, interaction_mode, updated_at) \
             VALUES ({}, {}, {}, 'thread', 'idle', 'codex', 'model-a', 'supervised', 'normal', {now})",
            sql_text(thread_id),
            sql_text(project_id),
            sql_text(&format!("ws-{project_id}")),
        ))
        .await
        .expect("insert thread");
}

fn usage(tokens: u64, cost: Option<f64>) -> TurnUsage {
    TurnUsage {
        input_tokens: tokens / 2,
        output_tokens: tokens - tokens / 2,
        total_tokens: tokens,
        cost_usd: cost,
        generation_ms: None,
    }
}

async fn add_turn(
    storage: &Storage,
    ids: (&str, &str),
    ordinal: i64,
    provider: &str,
    model: &str,
    usage: Option<TurnUsage>,
    created_at: i64,
) {
    let (turn_id, thread_id) = ids;
    let usage_json = usage
        .map(|usage| sql_text(&serde_json::to_string(&usage).expect("serialize usage")))
        .unwrap_or_else(|| "NULL".to_owned());
    storage
        .execute_write(&format!(
            "INSERT INTO proj_turns \
             (turn_id, thread_id, ordinal, status, provider, model, user_message_json, \
              usage_json, created_at, finished_at) \
             VALUES ({}, {}, {ordinal}, 'completed', {}, {}, \
             '{{\"text\":\"x\",\"attachments\":[]}}', {usage_json}, {created_at}, {created_at})",
            sql_text(turn_id),
            sql_text(thread_id),
            sql_text(provider),
            sql_text(model),
        ))
        .await
        .expect("insert turn");
}

async fn add_worker(
    storage: &Storage,
    ids: (&str, &str, &str),
    agent_id: Option<&str>,
    provider: &str,
    model: &str,
    total_usage: Option<TurnUsage>,
    created_at: i64,
) {
    let (worker_id, thread_id, workspace_id) = ids;
    let total_usage_json = total_usage
        .map(|usage| sql_text(&serde_json::to_string(&usage).expect("serialize usage")))
        .unwrap_or_else(|| "NULL".to_owned());
    let agent_id_sql = agent_id.map(sql_text).unwrap_or_else(|| "NULL".to_owned());
    storage
        .execute_write(&format!(
            "INSERT INTO proj_agent_team_workers \
             (worker_id, short_id, parent_thread_id, trigger_source, agent_id, title, provider, \
              model, permission_policy, isolation_mode, workspace_id, task_packet_json, status, \
              total_usage_json, created_at) \
             VALUES ({}, 'short', {}, 'lead_mcp', {agent_id_sql}, 'worker', {}, {}, \
              'read_only', 'shared_read', {}, '{{}}', 'completed', {total_usage_json}, {created_at})",
            sql_text(worker_id),
            sql_text(thread_id),
            sql_text(provider),
            sql_text(model),
            sql_text(workspace_id),
        ))
        .await
        .expect("insert worker");
}

async fn usage_summary(storage: &Storage, days: i64) -> Value {
    let summary = storage
        .usage_summary(days)
        .await
        .expect("usage should succeed");
    serde_json::to_value(summary).expect("serialize usage")
}

fn find_group<'a>(summary: &'a Value, field: &str, key: &str) -> &'a Value {
    summary[field]
        .as_array()
        .unwrap_or_else(|| panic!("{field} must be an array"))
        .iter()
        .find(|group| group["key"] == json!(key))
        .unwrap_or_else(|| panic!("missing {field} group {key}"))
}

fn approx(actual: f64, expected: f64) -> bool {
    (actual - expected).abs() < 1e-9
}

#[tokio::test]
async fn usage_splits_main_session_and_agent_team_sources_and_groups_by_agent() {
    let dir = TempDir::new().expect("temp dir");
    let storage = open_storage(dir.path()).await;
    seed_project_thread(&storage, "p-1", "t-1").await;
    let now = now_ms();
    add_turn(
        &storage,
        ("turn-main", "t-1"),
        1,
        "codex",
        "model-a",
        Some(usage(50, Some(0.5))),
        now,
    )
    .await;
    add_worker(
        &storage,
        ("worker-impl", "t-1", "ws-p-1"),
        Some("implementer"),
        "claude",
        "claude-sonnet-4",
        Some(usage(100, Some(1.0))),
        now,
    )
    .await;
    add_worker(
        &storage,
        ("worker-reviewer", "t-1", "ws-p-1"),
        Some("reviewer"),
        "gemini",
        "gemini-pro",
        Some(usage(25, None)),
        now,
    )
    .await;

    let summary = usage_summary(&storage, 30).await;
    assert_eq!(summary["days"], json!(30));
    assert_eq!(summary["totals"]["total_tokens"], json!(175));
    assert_eq!(summary["totals"]["input_tokens"], json!(87));
    assert_eq!(summary["totals"]["output_tokens"], json!(88));
    // Mixed costed and uncosted records omit complete total but keep reported coverage.
    assert!(summary["totals"]["cost_usd"].is_null());
    assert!(approx(
        summary["cost"]["reported_usd"]
            .as_f64()
            .expect("reported cost"),
        1.5
    ));
    assert_eq!(summary["cost"]["reported_turns"], json!(2));
    assert_eq!(summary["cost"]["missing_turns"], json!(1));

    let sources = summary["sources"].as_array().expect("sources");
    assert_eq!(sources.len(), 2);
    assert_eq!(sources[0]["source"], json!("main_session"));
    assert_eq!(sources[0]["usage"]["total_tokens"], json!(50));
    assert_eq!(sources[0]["usage"]["cost_usd"], json!(0.5));
    assert_eq!(sources[0]["cost"]["reported_turns"], json!(1));
    assert_eq!(sources[0]["cost"]["missing_turns"], json!(0));
    assert_eq!(sources[1]["source"], json!("agent_team"));
    assert_eq!(sources[1]["usage"]["total_tokens"], json!(125));
    assert!(sources[1]["usage"]["cost_usd"].is_null());
    assert!(approx(
        sources[1]["cost"]["reported_usd"]
            .as_f64()
            .expect("agent reported cost"),
        1.0
    ));
    assert_eq!(sources[1]["cost"]["reported_turns"], json!(1));
    assert_eq!(sources[1]["cost"]["missing_turns"], json!(1));

    let implementer = find_group(&summary, "by_agent", "implementer");
    assert_eq!(implementer["usage"]["total_tokens"], json!(100));
    assert_eq!(implementer["usage"]["cost_usd"], json!(1.0));
    assert_eq!(implementer["cost"]["reported_turns"], json!(1));
    assert_eq!(implementer["cost"]["missing_turns"], json!(0));

    let main = find_group(&summary, "by_agent", "main_session");
    assert_eq!(main["usage"]["total_tokens"], json!(50));
    assert_eq!(main["usage"]["cost_usd"], json!(0.5));

    let reviewer = find_group(&summary, "by_agent", "reviewer");
    assert_eq!(reviewer["usage"]["total_tokens"], json!(25));
    assert!(reviewer["usage"]["cost_usd"].is_null());
    assert_eq!(reviewer["cost"]["missing_turns"], json!(1));

    assert_eq!(
        find_group(&summary, "providers", "claude")["usage"]["total_tokens"],
        json!(100)
    );
    assert_eq!(
        find_group(&summary, "models", "gemini-pro")["usage"]["total_tokens"],
        json!(25)
    );
    let project = find_group(&summary, "projects", "p-1");
    assert_eq!(project["usage"]["total_tokens"], json!(175));
    assert_eq!(project["cost"]["missing_turns"], json!(1));

    let daily = summary["daily"].as_array().expect("daily");
    assert_eq!(daily.len(), 30);
    let daily_tokens: u64 = daily
        .iter()
        .map(|bucket| {
            bucket["usage"]["total_tokens"]
                .as_u64()
                .expect("bucket tokens")
        })
        .sum();
    assert_eq!(daily_tokens, 175);
    let weekly = summary["weekly"].as_array().expect("weekly");
    let weekly_tokens: u64 = weekly
        .iter()
        .map(|bucket| {
            bucket["usage"]["total_tokens"]
                .as_u64()
                .expect("bucket tokens")
        })
        .sum();
    assert_eq!(weekly_tokens, 175);
    let weekly_missing: u64 = weekly
        .iter()
        .map(|bucket| {
            bucket["cost"]["missing_turns"]
                .as_u64()
                .expect("missing turns")
        })
        .sum();
    assert_eq!(weekly_missing, 1);
}

#[tokio::test]
async fn usage_agent_team_only_complete_cost_and_zero_cost_count_as_reported() {
    let dir = TempDir::new().expect("temp dir");
    let storage = open_storage(dir.path()).await;
    seed_project_thread(&storage, "p-1", "t-1").await;
    let now = now_ms();
    add_worker(
        &storage,
        ("worker-zero", "t-1", "ws-p-1"),
        Some("implementer"),
        "claude",
        "claude-sonnet-4",
        Some(usage(10, Some(0.0))),
        now,
    )
    .await;
    add_worker(
        &storage,
        ("worker-cost", "t-1", "ws-p-1"),
        Some("implementer"),
        "claude",
        "claude-sonnet-4",
        Some(usage(20, Some(0.25))),
        now,
    )
    .await;

    let summary = usage_summary(&storage, 7).await;
    assert_eq!(summary["totals"]["total_tokens"], json!(30));
    assert_eq!(summary["totals"]["cost_usd"], json!(0.25));
    assert_eq!(summary["cost"]["reported_turns"], json!(2));
    assert_eq!(summary["cost"]["missing_turns"], json!(0));

    let sources = summary["sources"].as_array().expect("sources");
    assert_eq!(sources.len(), 1);
    assert_eq!(sources[0]["source"], json!("agent_team"));
    assert_eq!(sources[0]["usage"]["cost_usd"], json!(0.25));
    assert_eq!(sources[0]["cost"]["reported_turns"], json!(2));

    let by_agent = summary["by_agent"].as_array().expect("by_agent");
    assert_eq!(by_agent.len(), 1);
    assert_eq!(by_agent[0]["key"], json!("implementer"));
    assert_eq!(by_agent[0]["usage"]["total_tokens"], json!(30));
    assert_eq!(by_agent[0]["usage"]["cost_usd"], json!(0.25));
}

#[tokio::test]
async fn usage_counts_followup_total_once_filters_period_and_handles_missing_worker_usage() {
    let dir = TempDir::new().expect("temp dir");
    let storage = open_storage(dir.path()).await;
    seed_project_thread(&storage, "p-1", "t-1").await;
    let now = now_ms();
    let day = 86_400_000_i64;
    // One worker whose cumulative follow-up usage is 300 tokens and costed completely.
    add_worker(
        &storage,
        ("worker-followup", "t-1", "ws-p-1"),
        Some("implementer"),
        "claude",
        "claude-sonnet-4",
        Some(usage(300, Some(0.3))),
        now - 3 * day,
    )
    .await;
    // An older worker outside the selected period must not contribute.
    add_worker(
        &storage,
        ("worker-old", "t-1", "ws-p-1"),
        Some("implementer"),
        "claude",
        "claude-sonnet-4",
        Some(usage(900, Some(0.9))),
        now - 60 * day,
    )
    .await;

    let seven = usage_summary(&storage, 7).await;
    assert_eq!(seven["totals"]["total_tokens"], json!(300));
    assert_eq!(seven["totals"]["cost_usd"], json!(0.3));
    assert_eq!(seven["cost"]["reported_turns"], json!(1));
    assert_eq!(seven["cost"]["missing_turns"], json!(0));
    let sources = seven["sources"].as_array().expect("sources");
    assert_eq!(sources.len(), 1);
    assert_eq!(sources[0]["source"], json!("agent_team"));
    assert_eq!(sources[0]["usage"]["total_tokens"], json!(300));

    let ninety = usage_summary(&storage, 90).await;
    assert_eq!(ninety["totals"]["total_tokens"], json!(1200));
    assert_eq!(ninety["totals"]["cost_usd"], json!(1.2));
    assert_eq!(
        find_group(&ninety, "by_agent", "implementer")["usage"]["total_tokens"],
        json!(1200)
    );

    // A worker without cumulative usage still counts as one missing-cost usage record, and a
    // legacy worker without an agent id groups under `unknown`.
    add_worker(
        &storage,
        ("worker-missing", "t-1", "ws-p-1"),
        None,
        "codex",
        "model-a",
        None,
        now,
    )
    .await;
    let mixed = usage_summary(&storage, 7).await;
    assert_eq!(mixed["totals"]["total_tokens"], json!(300));
    assert!(mixed["totals"]["cost_usd"].is_null());
    assert_eq!(mixed["cost"]["reported_turns"], json!(1));
    assert_eq!(mixed["cost"]["missing_turns"], json!(1));
    let agent_source = mixed["sources"]
        .as_array()
        .expect("sources")
        .iter()
        .find(|source| source["source"] == json!("agent_team"))
        .expect("agent_team source");
    assert_eq!(agent_source["usage"]["total_tokens"], json!(300));
    assert!(agent_source["usage"]["cost_usd"].is_null());
    assert_eq!(agent_source["cost"]["reported_turns"], json!(1));
    assert_eq!(agent_source["cost"]["missing_turns"], json!(1));
    let unknown = find_group(&mixed, "by_agent", "unknown");
    assert_eq!(unknown["usage"]["total_tokens"], json!(0));
    assert!(unknown["usage"]["cost_usd"].is_null());
    assert_eq!(unknown["cost"]["missing_turns"], json!(1));
}
