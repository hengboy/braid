//! Integration tests for Agent Team session SQLite migrations and storage operations.

use std::path::Path;
use std::time::Duration;

use braid_core::error::CoreError;
use braid_core::storage::{AgentTeamRoleProfileField, AgentTeamRunPatch, Storage, StorageConfig};
use braid_protocol::agent_team::{
    AgentTeamIsolationMode, AgentTeamItemKind, AgentTeamPermissionPolicy, AgentTeamPolicy,
    AgentTeamRoleUpsertInput, AgentTeamRunStatus, AgentTeamRunSummary, AgentTeamTaskPacket,
    AgentTeamTriggerSource, AgentTeamVerdict, AgentTeamWorktreeMergeState,
};
use braid_protocol::domain::{MergeConflict, ToolFileChange, TurnUsage, WorkspaceKind};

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
) -> (String, String) {
    let project = storage
        .create_project("AgentTeamDemo", root_path, "main")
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
    (project.project_id, workspace_id)
}

fn sample_run(
    run_id: &str,
    parent_thread_id: &str,
    workspace_id: &str,
    status: AgentTeamRunStatus,
    created_at: i64,
) -> AgentTeamRunSummary {
    AgentTeamRunSummary {
        run_id: run_id.to_owned(),
        parent_thread_id: parent_thread_id.to_owned(),
        parent_turn_id: Some("turn-parent-1".to_owned()),
        trigger_source: AgentTeamTriggerSource::LeadMcp,
        role_id: Some("reviewer".to_owned()),
        title: format!("Run {run_id}"),
        provider: "claude".to_owned(),
        provider_session_id: Some(format!("sess-{run_id}")),
        model: "claude-sonnet-4".to_owned(),
        reasoning_effort: Some("high".to_owned()),
        permission_policy: AgentTeamPermissionPolicy::ReadOnly,
        isolation_mode: AgentTeamIsolationMode::SharedRead,
        workspace_id: workspace_id.to_owned(),
        worktree_branch: None,
        worktree_merge_state: AgentTeamWorktreeMergeState::None,
        merge_conflict: None,
        task_packet: AgentTeamTaskPacket {
            goal: "Audit storage layer".to_owned(),
            read_scope: vec!["crates/braid-core/src/storage".to_owned()],
            write_scope: Vec::new(),
            anchor_refs: vec!["crates/braid-core/src/storage/agent_team.rs".to_owned()],
            verify_commands: vec!["cargo test -p braid-core".to_owned()],
            expected_verdict: Some("approved".to_owned()),
        },
        status,
        verdict: None,
        result_summary: None,
        error_code: None,
        error_message: None,
        usage: None,
        changed_files: Vec::new(),
        review_round: 0,
        summarized_to_lead: false,
        item_count: 0,
        last_sequence: 0,
        created_at,
        started_at: None,
        finished_at: None,
        parent_run_id: None,
        depth: 0,
        auto_feedback: false,
    }
}

#[tokio::test]
async fn migration_creates_agent_team_tables_indexes_and_columns() {
    let temp = tempfile::tempdir().expect("tempdir should exist");
    let storage = open_storage(temp.path()).await;

    let tables = storage
        .read_string_column(
            "SELECT name FROM sqlite_master WHERE type = 'table' \
             AND name IN ('agent_team_role_profiles', 'proj_agent_team_runs', 'proj_agent_team_items') \
             ORDER BY name",
        )
        .await
        .expect("tables query should succeed");
    assert_eq!(
        tables,
        vec![
            "agent_team_role_profiles".to_owned(),
            "proj_agent_team_items".to_owned(),
            "proj_agent_team_runs".to_owned(),
        ]
    );

    let indexes = storage
        .read_string_column(
            "SELECT name FROM sqlite_master WHERE type = 'index' \
             AND name IN ('idx_proj_agent_team_runs_parent', 'idx_proj_agent_team_runs_parent_run', \
             'idx_proj_agent_team_runs_status') \
             ORDER BY name",
        )
        .await
        .expect("indexes query should succeed");
    assert_eq!(
        indexes,
        vec![
            "idx_proj_agent_team_runs_parent".to_owned(),
            "idx_proj_agent_team_runs_parent_run".to_owned(),
            "idx_proj_agent_team_runs_status".to_owned(),
        ]
    );

    let run_cols = storage
        .read_string_column("SELECT name FROM pragma_table_info('proj_agent_team_runs')")
        .await
        .expect("proj_agent_team_runs columns should load");
    for column in ["parent_run_id", "depth", "auto_feedback"] {
        assert!(
            run_cols.contains(&column.to_owned()),
            "missing proj_agent_team_runs column {column}"
        );
    }

    let approval_cols = storage
        .read_string_column("SELECT name FROM pragma_table_info('proj_approvals')")
        .await
        .expect("proj_approvals columns should load");
    assert!(approval_cols.contains(&"agent_team_run_id".to_owned()));

    let role_cols = storage
        .read_string_column(
            "SELECT name FROM pragma_table_info('agent_team_role_profiles') ORDER BY cid",
        )
        .await
        .expect("agent_team_role_profiles columns should load");
    assert_eq!(
        role_cols,
        vec![
            "role_id".to_owned(),
            "display_name".to_owned(),
            "provider".to_owned(),
            "model".to_owned(),
            "reasoning_effort".to_owned(),
            "permission_policy".to_owned(),
            "prefer_heterogeneous".to_owned(),
            "system_prompt".to_owned(),
            "updated_at".to_owned(),
        ]
    );

    let policy_cols = storage
        .read_string_column("SELECT name FROM pragma_table_info('agent_team_policy') ORDER BY cid")
        .await
        .expect("agent_team_policy columns should load");
    assert_eq!(
        policy_cols,
        vec![
            "id".to_owned(),
            "max_concurrency".to_owned(),
            "auto_merge_if_clean".to_owned(),
            "review_rounds_limit".to_owned(),
            "auto_feedback_to_lead".to_owned(),
            "updated_at".to_owned(),
        ]
    );
    let policy = storage
        .get_agent_team_policy()
        .await
        .expect("default policy should load");
    assert_eq!(policy, AgentTeamPolicy::default());
    assert_eq!(policy.max_concurrency, 4);
    assert_eq!(policy.review_rounds_limit, 2);
    assert!(!policy.auto_merge_if_clean);
    assert!(policy.auto_feedback_to_lead);

    let thread_cols = storage
        .read_string_column("SELECT name FROM pragma_table_info('proj_threads')")
        .await
        .expect("proj_threads columns should load");
    assert!(thread_cols.contains(&"agent_team_policy_json".to_owned()));
    assert!(thread_cols.contains(&"agent_team_review_rounds_used".to_owned()));
}

#[tokio::test]
async fn migration_cleans_scoped_role_rows_builtin_prompt_overrides_and_thread_policies() {
    let temp = tempfile::tempdir().expect("tempdir should exist");
    let storage = open_storage(temp.path()).await;
    let (_, workspace_id) =
        seed_project_and_threads(&storage, "/tmp/braid-agent-team-legacy", &["t-legacy"]).await;

    // Roll the schema back to the pre-0040 shape and clear its migration record.
    storage
        .execute_write("DROP TABLE agent_team_policy")
        .await
        .expect("drop global policy table");
    storage
        .execute_write("DROP TABLE agent_team_role_profiles")
        .await
        .expect("drop new role profiles table");
    storage
        .execute_write(
            "CREATE TABLE agent_team_role_profiles (\
             scope_kind TEXT NOT NULL, scope_id TEXT NOT NULL DEFAULT '', role_id TEXT NOT NULL, \
             display_name TEXT, provider TEXT, model TEXT, reasoning_effort TEXT, \
             permission_policy TEXT, prefer_heterogeneous INTEGER, system_prompt TEXT, \
             updated_at INTEGER NOT NULL, PRIMARY KEY (scope_kind, scope_id, role_id))",
        )
        .await
        .expect("create legacy role profiles table");
    storage
        .execute_write("ALTER TABLE proj_threads DROP COLUMN agent_team_review_rounds_used")
        .await
        .expect("drop review rounds column");
    storage
        .execute_write(
            "UPDATE proj_threads SET agent_team_policy_json = \
             '{\"max_concurrency\":9,\"review_rounds_limit\":7,\"auto_merge_if_clean\":true,\"review_rounds_used\":4,\"auto_feedback_to_lead\":false}' \
             WHERE thread_id = 't-legacy'",
        )
        .await
        .expect("seed legacy thread policy");
    storage
        .execute_write("DELETE FROM _sqlx_migrations WHERE version = 40")
        .await
        .expect("clear migration 40 record");

    // Legacy mixed data: global built-in overrides (some prompt-only, some model), global custom
    // role with prompt, project and thread rows.
    storage
        .execute_write(
            "INSERT INTO agent_team_role_profiles \
             (scope_kind, scope_id, role_id, display_name, provider, model, reasoning_effort, \
              permission_policy, prefer_heterogeneous, system_prompt, updated_at) VALUES \
             ('global', '', 'reviewer', 'Global Reviewer', 'claude_code', 'claude-opus-4-6', 'high', \
              'read_only', 1, 'overridden reviewer prompt', 100), \
             ('global', '', 'scout', NULL, NULL, NULL, NULL, NULL, NULL, 'overridden scout prompt', 110), \
             ('global', '', 'sec_auditor', 'Security Auditor', 'claude_code', NULL, NULL, \
              'read_only', 1, 'Inspect auth boundaries.', 120), \
             ('global', '', 'minimal_custom', NULL, NULL, NULL, NULL, NULL, NULL, NULL, 121), \
             ('project', 'proj-1', 'reviewer', NULL, NULL, 'gpt-5', NULL, NULL, NULL, \
              'project reviewer prompt', 200), \
             ('thread', 't-legacy', 'reviewer', NULL, NULL, NULL, NULL, NULL, NULL, \
              'thread reviewer prompt', 300), \
             ('thread', 't-legacy', 'thread_bot', 'Thread Bot', NULL, NULL, NULL, NULL, NULL, \
              'thread only', 310)",
        )
        .await
        .expect("seed legacy role rows");

    drop(storage);
    let storage = open_storage(temp.path()).await;

    let records = storage
        .list_agent_team_role_profiles()
        .await
        .expect("migrated role profiles should load");
    assert_eq!(
        records.len(),
        3,
        "global custom rows remain even when sparse and only global built-in prompt-only rows are dropped"
    );
    let reviewer = records
        .iter()
        .find(|record| record.role_id == "reviewer")
        .expect("reviewer row");
    assert_eq!(reviewer.display_name.as_deref(), Some("Global Reviewer"));
    assert_eq!(reviewer.provider.as_deref(), Some("claude_code"));
    assert_eq!(reviewer.model.as_deref(), Some("claude-opus-4-6"));
    assert_eq!(reviewer.reasoning_effort.as_deref(), Some("high"));
    assert_eq!(
        reviewer.permission_policy,
        Some(AgentTeamPermissionPolicy::ReadOnly)
    );
    assert_eq!(reviewer.prefer_heterogeneous, Some(true));
    assert_eq!(reviewer.system_prompt, None);
    assert_eq!(reviewer.updated_at, 100);

    let auditor = records
        .iter()
        .find(|record| record.role_id == "sec_auditor")
        .expect("custom role row");
    assert_eq!(auditor.display_name.as_deref(), Some("Security Auditor"));
    assert_eq!(
        auditor.system_prompt.as_deref(),
        Some("Inspect auth boundaries.")
    );
    let minimal = records
        .iter()
        .find(|record| record.role_id == "minimal_custom")
        .expect("sparse global custom row must be preserved");
    assert_eq!(minimal.display_name, None);
    assert_eq!(minimal.system_prompt, None);
    assert!(
        records
            .iter()
            .all(|record| record.role_id != "scout" && record.role_id != "thread_bot")
    );

    let policy = storage
        .get_agent_team_policy()
        .await
        .expect("migrated global policy");
    assert_eq!(
        policy,
        AgentTeamPolicy {
            max_concurrency: 4,
            auto_merge_if_clean: false,
            review_rounds_limit: 2,
            auto_feedback_to_lead: true,
        }
    );
    let policy_rows = storage
        .read_scalar_i64("SELECT COUNT(*) FROM agent_team_policy")
        .await
        .expect("policy row count");
    assert_eq!(policy_rows, 1);
    let legacy_json = storage
        .read_string_column(
            "SELECT COALESCE(agent_team_policy_json, '<null>') FROM proj_threads \
             WHERE thread_id = 't-legacy'",
        )
        .await
        .expect("legacy policy json should load");
    assert_eq!(legacy_json, vec!["<null>".to_owned()]);
    assert_eq!(
        storage
            .get_thread_agent_team_review_rounds_used("t-legacy")
            .await
            .expect("review rounds used"),
        0
    );
    let _ = workspace_id;
}

#[tokio::test]
async fn agent_team_role_profiles_global_sparse_crud_and_reset() {
    let temp = tempfile::tempdir().expect("tempdir should exist");
    let storage = open_storage(temp.path()).await;

    let empty = storage
        .upsert_agent_team_role_profile(
            &AgentTeamRoleUpsertInput {
                role_id: "  ".to_owned(),
                ..AgentTeamRoleUpsertInput::default()
            },
            10,
        )
        .await;
    assert!(matches!(empty, Err(CoreError::InvalidInput(_))));

    let reviewer = storage
        .upsert_agent_team_role_profile(
            &AgentTeamRoleUpsertInput {
                role_id: "reviewer".to_owned(),
                display_name: Some("Ignored Reviewer".to_owned()),
                provider: Some("claude".to_owned()),
                model: Some("claude-sonnet-4".to_owned()),
                permission_policy: Some(AgentTeamPermissionPolicy::AutoWrite),
                prefer_heterogeneous: Some(true),
                system_prompt: Some("Should never persist".to_owned()),
                ..AgentTeamRoleUpsertInput::default()
            },
            100,
        )
        .await
        .expect("builtin profile upsert should succeed");
    assert_eq!(reviewer.provider.as_deref(), Some("claude"));
    assert_eq!(reviewer.model.as_deref(), Some("claude-sonnet-4"));
    assert_eq!(reviewer.prefer_heterogeneous, Some(true));
    assert_eq!(reviewer.display_name, None);
    assert_eq!(reviewer.permission_policy, None);
    assert_eq!(reviewer.system_prompt, None);

    // Sparse update on the same row preserves unspecified fields.
    let updated = storage
        .upsert_agent_team_role_profile(
            &AgentTeamRoleUpsertInput {
                role_id: "reviewer".to_owned(),
                reasoning_effort: Some("high".to_owned()),
                ..AgentTeamRoleUpsertInput::default()
            },
            150,
        )
        .await
        .expect("sparse update should succeed");
    assert_eq!(updated.provider.as_deref(), Some("claude"));
    assert_eq!(updated.model.as_deref(), Some("claude-sonnet-4"));
    assert_eq!(updated.reasoning_effort.as_deref(), Some("high"));
    assert_eq!(updated.updated_at, 150);

    let custom = storage
        .upsert_agent_team_role_profile(
            &AgentTeamRoleUpsertInput {
                role_id: "sec_auditor".to_owned(),
                display_name: Some("Security Auditor".to_owned()),
                model: Some("gpt-5".to_owned()),
                system_prompt: Some("Audit auth boundaries.".to_owned()),
                ..AgentTeamRoleUpsertInput::default()
            },
            200,
        )
        .await
        .expect("custom profile upsert should succeed");
    assert_eq!(
        custom.system_prompt.as_deref(),
        Some("Audit auth boundaries.")
    );
    assert_eq!(custom.display_name.as_deref(), Some("Security Auditor"));

    let all = storage
        .list_agent_team_role_profiles()
        .await
        .expect("list all profiles should succeed");
    assert_eq!(
        all.iter()
            .map(|record| record.role_id.as_str())
            .collect::<Vec<_>>(),
        vec!["reviewer", "sec_auditor"]
    );

    // Resetting one field keeps the row when another override field remains.
    let reset_count = storage
        .reset_agent_team_role_field_or_row(
            Some("reviewer"),
            Some(AgentTeamRoleProfileField::Model),
            350,
        )
        .await
        .expect("single-field reset should succeed");
    assert_eq!(reset_count, 1);
    let after_partial_reset = storage
        .list_agent_team_role_profiles()
        .await
        .expect("list after partial reset should succeed");
    let reviewer = after_partial_reset
        .iter()
        .find(|record| record.role_id == "reviewer")
        .expect("reviewer remains");
    assert_eq!(reviewer.model, None);
    assert_eq!(reviewer.provider.as_deref(), Some("claude"));

    // Resetting the final remaining fields prunes the now-empty sparse row once all are cleared.
    for (field, at) in [
        (AgentTeamRoleProfileField::Provider, 360),
        (AgentTeamRoleProfileField::ReasoningEffort, 370),
        (AgentTeamRoleProfileField::PreferHeterogeneous, 380),
    ] {
        storage
            .reset_agent_team_role_field_or_row(Some("reviewer"), Some(field), at)
            .await
            .expect("field reset should succeed");
    }
    assert!(
        storage
            .list_agent_team_role_profiles()
            .await
            .expect("list after prune")
            .iter()
            .all(|record| record.role_id != "reviewer")
    );

    // Delete single row and verify idempotency.
    assert!(
        storage
            .delete_agent_team_role_profile("sec_auditor")
            .await
            .expect("delete should succeed")
    );
    assert!(
        !storage
            .delete_agent_team_role_profile("sec_auditor")
            .await
            .expect("second delete should return false")
    );

    // Reset with no role_id wipes built-in rows only.
    storage
        .upsert_agent_team_role_profile(
            &AgentTeamRoleUpsertInput {
                role_id: "reviewer".to_owned(),
                provider: Some("claude".to_owned()),
                ..AgentTeamRoleUpsertInput::default()
            },
            400,
        )
        .await
        .expect("reviewer upsert");
    let wiped = storage
        .reset_agent_team_role_field_or_row(None, None, 410)
        .await
        .expect("builtin reset should succeed");
    assert_eq!(wiped, 1);
    assert!(
        storage
            .list_agent_team_role_profiles()
            .await
            .expect("all profiles should now be empty")
            .is_empty()
    );
}

#[tokio::test]
async fn agent_team_runs_insert_update_status_filters_and_cascade_delete() {
    let temp = tempfile::tempdir().expect("tempdir should exist");
    let storage = open_storage(temp.path()).await;
    let (_, workspace_id) =
        seed_project_and_threads(&storage, "/tmp/braid-agent-team-runs", &["t-1", "t-2"]).await;

    let run_queued = sample_run(
        "run-1",
        "t-1",
        &workspace_id,
        AgentTeamRunStatus::Queued,
        10,
    );
    let run_running = sample_run(
        "run-2",
        "t-1",
        &workspace_id,
        AgentTeamRunStatus::Running,
        20,
    );
    let run_waiting = sample_run(
        "run-3",
        "t-1",
        &workspace_id,
        AgentTeamRunStatus::WaitingApproval,
        30,
    );
    let run_done = sample_run(
        "run-4",
        "t-1",
        &workspace_id,
        AgentTeamRunStatus::Completed,
        40,
    );
    let run_other_thread = sample_run(
        "run-5",
        "t-2",
        &workspace_id,
        AgentTeamRunStatus::Running,
        50,
    );

    for run in [
        &run_queued,
        &run_running,
        &run_waiting,
        &run_done,
        &run_other_thread,
    ] {
        storage
            .insert_agent_team_run(run)
            .await
            .expect("agent_team run insert should succeed");
    }

    let fetched = storage
        .get_agent_team_run("run-2")
        .await
        .expect("get_agent_team_run should succeed")
        .expect("run-2 should exist");
    assert_eq!(fetched, run_running);

    let all_t1 = storage
        .list_agent_team_runs("t-1")
        .await
        .expect("list_agent_team_runs should succeed");
    assert_eq!(
        all_t1
            .iter()
            .map(|run| run.run_id.as_str())
            .collect::<Vec<_>>(),
        vec!["run-1", "run-2", "run-3", "run-4"]
    );

    let active_t1 = storage
        .list_active_agent_team_runs("t-1")
        .await
        .expect("list_active_agent_team_runs should succeed");
    assert_eq!(
        active_t1
            .iter()
            .map(|run| run.run_id.as_str())
            .collect::<Vec<_>>(),
        vec!["run-2", "run-3"]
    );

    let queued_t1 = storage
        .list_queued_agent_team_runs("t-1")
        .await
        .expect("list_queued_agent_team_runs should succeed");
    assert_eq!(
        queued_t1
            .iter()
            .map(|run| run.run_id.as_str())
            .collect::<Vec<_>>(),
        vec!["run-1"]
    );

    let patched = storage
        .update_agent_team_run(
            "run-2",
            &AgentTeamRunPatch {
                status: Some(AgentTeamRunStatus::Completed),
                verdict: Some(Some(AgentTeamVerdict::Approved)),
                result_summary: Some(Some("All checks passed".to_owned())),
                worktree_branch: Some(Some("agent_team/run-2".to_owned())),
                worktree_merge_state: Some(AgentTeamWorktreeMergeState::Conflict),
                merge_conflict: Some(Some(MergeConflict {
                    target_branch: "main".to_owned(),
                    at: 999,
                })),
                usage: Some(Some(TurnUsage {
                    input_tokens: 120,
                    output_tokens: 45,
                    total_tokens: 165,
                    cost_usd: Some(0.02),
                    generation_ms: Some(500),
                })),
                changed_files: Some(vec![ToolFileChange {
                    path: "src/lib.rs".to_owned(),
                    additions: Some(10),
                    deletions: Some(2),
                    diff: Some("@@ -1,2 +1,10 @@".to_owned()),
                    is_new: Some(false),
                    edit_count: Some(1),
                }]),
                review_round: Some(1),
                summarized_to_lead: Some(true),
                started_at: Some(Some(25)),
                finished_at: Some(Some(95)),
                ..AgentTeamRunPatch::default()
            },
        )
        .await
        .expect("update_agent_team_run should succeed")
        .expect("run-2 should be returned");
    assert_eq!(patched.status, AgentTeamRunStatus::Completed);
    assert_eq!(patched.verdict, Some(AgentTeamVerdict::Approved));
    assert_eq!(patched.result_summary.as_deref(), Some("All checks passed"));
    assert_eq!(patched.worktree_branch.as_deref(), Some("agent_team/run-2"));
    assert_eq!(
        patched.worktree_merge_state,
        AgentTeamWorktreeMergeState::Conflict
    );
    assert_eq!(
        patched.merge_conflict,
        Some(MergeConflict {
            target_branch: "main".to_owned(),
            at: 999,
        })
    );
    assert_eq!(patched.changed_files.len(), 1);
    assert_eq!(patched.review_round, 1);
    assert!(patched.summarized_to_lead);
    assert_eq!(patched.started_at, Some(25));
    assert_eq!(patched.finished_at, Some(95));

    // Explicitly clearing nullable fields via Some(None) persists NULL.
    let cleared = storage
        .update_agent_team_run(
            "run-2",
            &AgentTeamRunPatch {
                merge_conflict: Some(None),
                error_code: Some(None),
                ..AgentTeamRunPatch::default()
            },
        )
        .await
        .expect("clearing nullable fields should succeed")
        .expect("run-2 should exist");
    assert_eq!(cleared.merge_conflict, None);

    assert!(
        storage
            .update_agent_team_run("run-missing", &AgentTeamRunPatch::default())
            .await
            .expect("missing run patch should not error")
            .is_none()
    );

    // Append items to runs on both threads, then delete t-1 and confirm cascade cleanup.
    storage
        .append_agent_team_item("run-2", AgentTeamItemKind::AssistantText, "done", None, 100)
        .await
        .expect("item on t-1 run should append");
    storage
        .append_agent_team_item(
            "run-5",
            AgentTeamItemKind::AssistantText,
            "still live",
            None,
            101,
        )
        .await
        .expect("item on t-2 run should append");

    storage
        .delete_thread("t-1")
        .await
        .expect("delete_thread should succeed");

    assert!(
        storage
            .list_agent_team_runs("t-1")
            .await
            .expect("list runs for deleted thread should succeed")
            .is_empty()
    );
    assert_eq!(
        storage
            .read_scalar_i64("SELECT COUNT(*) FROM proj_agent_team_items WHERE run_id = 'run-2'")
            .await
            .expect("count query should succeed"),
        0
    );
    assert!(
        storage
            .get_agent_team_run("run-5")
            .await
            .expect("sibling thread run should remain")
            .is_some()
    );
    assert_eq!(
        storage
            .read_scalar_i64("SELECT COUNT(*) FROM proj_agent_team_items WHERE run_id = 'run-5'")
            .await
            .expect("sibling thread items should remain"),
        1
    );
}

#[tokio::test]
async fn append_agent_team_item_increments_counters_and_paginates_has_more_boundaries() {
    let temp = tempfile::tempdir().expect("tempdir should exist");
    let storage = open_storage(temp.path()).await;
    let (_, workspace_id) =
        seed_project_and_threads(&storage, "/tmp/braid-agent-team-items", &["t-items"]).await;

    let run = sample_run(
        "run-page",
        "t-items",
        &workspace_id,
        AgentTeamRunStatus::Running,
        1,
    );
    storage
        .insert_agent_team_run(&run)
        .await
        .expect("run insert should succeed");

    let missing = storage
        .append_agent_team_item(
            "run-unknown",
            AgentTeamItemKind::SystemNote,
            "nope",
            None,
            1,
        )
        .await;
    assert!(matches!(missing, Err(CoreError::NotFound)));

    for index in 1..=5_i64 {
        let item = storage
            .append_agent_team_item(
                "run-page",
                if index % 2 == 0 {
                    AgentTeamItemKind::ToolCall
                } else {
                    AgentTeamItemKind::AssistantText
                },
                &format!("entry-{index}"),
                (index % 2 == 0).then_some("read_file"),
                1_000 + index,
            )
            .await
            .expect("append_agent_team_item should succeed");
        assert_eq!(item.sequence, index);
    }

    let refreshed = storage
        .get_agent_team_run("run-page")
        .await
        .expect("get_agent_team_run should succeed")
        .expect("run should exist");
    assert_eq!(refreshed.item_count, 5);
    assert_eq!(refreshed.last_sequence, 5);

    let (page1, has_more_1) = storage
        .list_agent_team_items("run-page", 0, 2)
        .await
        .expect("page 1 should succeed");
    assert_eq!(
        page1.iter().map(|item| item.sequence).collect::<Vec<_>>(),
        vec![1, 2]
    );
    assert_eq!(page1[1].tool_name.as_deref(), Some("read_file"));
    assert!(has_more_1);

    let (page2, has_more_2) = storage
        .list_agent_team_items("run-page", 2, 2)
        .await
        .expect("page 2 should succeed");
    assert_eq!(
        page2.iter().map(|item| item.sequence).collect::<Vec<_>>(),
        vec![3, 4]
    );
    assert!(has_more_2);

    let (page3, has_more_3) = storage
        .list_agent_team_items("run-page", 4, 2)
        .await
        .expect("page 3 should succeed");
    assert_eq!(
        page3.iter().map(|item| item.sequence).collect::<Vec<_>>(),
        vec![5]
    );
    assert!(!has_more_3);

    // Exact boundary: remaining items (4, 5) equal the page limit (2) => has_more must be false.
    let (exact_page, exact_more) = storage
        .list_agent_team_items("run-page", 3, 2)
        .await
        .expect("exact boundary page should succeed");
    assert_eq!(
        exact_page
            .iter()
            .map(|item| item.sequence)
            .collect::<Vec<_>>(),
        vec![4, 5]
    );
    assert!(!exact_more);

    let (empty_page, empty_more) = storage
        .list_agent_team_items("run-page", 5, 2)
        .await
        .expect("past-end page should succeed");
    assert!(empty_page.is_empty());
    assert!(!empty_more);
}

#[tokio::test]
async fn approval_agent_team_run_id_and_subscription_snapshot_round_trip() {
    let temp = tempfile::tempdir().expect("tempdir should exist");
    let storage = open_storage(temp.path()).await;
    let (_, workspace_id) =
        seed_project_and_threads(&storage, "/tmp/braid-agent-team-snapshot", &["t-snap"]).await;

    // Default global policy before explicit persistence.
    let default_policy = storage
        .get_agent_team_policy()
        .await
        .expect("default policy should load");
    assert_eq!(default_policy, AgentTeamPolicy::default());

    let initial_snapshot = storage
        .read_thread_subscription_snapshot("t-snap", None, 0, 128, &[])
        .await
        .expect("initial snapshot should load");
    assert!(initial_snapshot.agent_team_runs.is_empty());
    assert_eq!(
        initial_snapshot.agent_team_policy,
        Some(default_policy.clone())
    );

    // Persist explicit global policy and agent_team runs.
    let custom_policy = AgentTeamPolicy {
        max_concurrency: 2,
        auto_merge_if_clean: true,
        review_rounds_limit: 3,
        auto_feedback_to_lead: false,
    };
    storage
        .set_agent_team_policy(&custom_policy, 123)
        .await
        .expect("set_agent_team_policy should succeed");
    assert_eq!(
        storage
            .get_agent_team_policy()
            .await
            .expect("updated policy should load"),
        custom_policy
    );

    // Per-thread review round budget is stored separately from the global policy.
    assert_eq!(
        storage
            .get_thread_agent_team_review_rounds_used("t-snap")
            .await
            .expect("initial review rounds used"),
        0
    );
    storage
        .set_thread_agent_team_review_rounds_used("t-snap", 2)
        .await
        .expect("set review rounds used");
    assert_eq!(
        storage
            .get_thread_agent_team_review_rounds_used("t-snap")
            .await
            .expect("updated review rounds used"),
        2
    );
    assert!(matches!(
        storage
            .get_thread_agent_team_review_rounds_used("missing-thread")
            .await,
        Err(CoreError::NotFound)
    ));
    assert!(matches!(
        storage
            .set_thread_agent_team_review_rounds_used("missing-thread", 1)
            .await,
        Err(CoreError::NotFound)
    ));

    let run_a = sample_run(
        "run-a",
        "t-snap",
        &workspace_id,
        AgentTeamRunStatus::Running,
        10,
    );
    let run_b = sample_run(
        "run-b",
        "t-snap",
        &workspace_id,
        AgentTeamRunStatus::Queued,
        20,
    );
    storage
        .insert_agent_team_run(&run_a)
        .await
        .expect("run-a should insert");
    storage
        .insert_agent_team_run(&run_b)
        .await
        .expect("run-b should insert");

    // Seed a turn and two approvals: one linked to run-a and one plain lead approval.
    storage
        .execute_write(
            "INSERT INTO proj_turns \
             (turn_id, thread_id, ordinal, status, provider, model, user_message_json, created_at) \
             VALUES ('turn-1', 't-snap', 1, 'waiting_approval', 'codex', 'gpt-5', \
             '{\"text\":\"check\",\"attachments\":[]}', 10)",
        )
        .await
        .expect("turn should insert");
    storage
        .execute_write(
            "INSERT INTO proj_approvals \
             (approval_id, thread_id, turn_id, agent_team_run_id, kind, status, request_json, created_at) \
             VALUES \
             ('appr-agent_team', 't-snap', 'turn-1', 'run-a', 'tool_approval', 'pending', \
              '{\"summary\":\"Run tests\"}', 100), \
             ('appr-lead', 't-snap', 'turn-1', NULL, 'tool_approval', 'pending', \
              '{\"summary\":\"Lead edit\"}', 101)",
        )
        .await
        .expect("approvals should insert");

    let appr_agent_team = storage
        .get_approval("appr-agent_team")
        .await
        .expect("get_approval should succeed")
        .expect("appr-agent_team should exist");
    assert_eq!(appr_agent_team.agent_team_run_id.as_deref(), Some("run-a"));

    let appr_lead = storage
        .get_approval("appr-lead")
        .await
        .expect("get_approval should succeed")
        .expect("appr-lead should exist");
    assert_eq!(appr_lead.agent_team_run_id, None);

    let pending = storage
        .list_pending_approvals("t-snap")
        .await
        .expect("list_pending_approvals should succeed");
    assert_eq!(pending.len(), 2);
    assert_eq!(pending[0].agent_team_run_id.as_deref(), Some("run-a"));
    assert_eq!(pending[1].agent_team_run_id, None);

    let snapshot = storage
        .read_thread_subscription_snapshot("t-snap", None, 0, 128, &[])
        .await
        .expect("snapshot with agent_team state should load");
    assert_eq!(snapshot.agent_team_policy, Some(custom_policy));
    assert_eq!(
        snapshot
            .agent_team_runs
            .iter()
            .map(|run| run.run_id.as_str())
            .collect::<Vec<_>>(),
        vec!["run-a", "run-b"]
    );
    assert_eq!(snapshot.approvals.len(), 2);
    assert_eq!(
        snapshot.approvals[0].agent_team_run_id.as_deref(),
        Some("run-a")
    );
    assert_eq!(snapshot.approvals[1].agent_team_run_id, None);
}
