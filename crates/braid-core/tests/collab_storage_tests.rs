//! Integration tests for collaborative session SQLite migrations and storage operations.

use std::path::Path;
use std::time::Duration;

use braid_core::error::CoreError;
use braid_core::storage::{CollabRoleProfileField, CollabRunPatch, Storage, StorageConfig};
use braid_protocol::collab::{
    CollabIsolationMode, CollabItemKind, CollabPermissionPolicy, CollabPolicy, CollabRoleScopeKind,
    CollabRoleUpsertInput, CollabRunStatus, CollabRunSummary, CollabTaskPacket,
    CollabTriggerSource, CollabVerdict, CollabWorktreeMergeState,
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
        .create_project("CollabDemo", root_path, "main")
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
    status: CollabRunStatus,
    created_at: i64,
) -> CollabRunSummary {
    CollabRunSummary {
        run_id: run_id.to_owned(),
        parent_thread_id: parent_thread_id.to_owned(),
        parent_turn_id: Some("turn-parent-1".to_owned()),
        trigger_source: CollabTriggerSource::LeadMcp,
        role_id: Some("reviewer".to_owned()),
        title: format!("Run {run_id}"),
        provider: "claude".to_owned(),
        provider_session_id: Some(format!("sess-{run_id}")),
        model: "claude-sonnet-4".to_owned(),
        reasoning_effort: Some("high".to_owned()),
        permission_policy: CollabPermissionPolicy::ReadOnly,
        isolation_mode: CollabIsolationMode::SharedRead,
        workspace_id: workspace_id.to_owned(),
        worktree_branch: None,
        worktree_merge_state: CollabWorktreeMergeState::None,
        merge_conflict: None,
        task_packet: CollabTaskPacket {
            goal: "Audit storage layer".to_owned(),
            read_scope: vec!["crates/braid-core/src/storage".to_owned()],
            write_scope: Vec::new(),
            anchor_refs: vec!["crates/braid-core/src/storage/collab.rs".to_owned()],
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
async fn migration_creates_collab_tables_indexes_and_columns() {
    let temp = tempfile::tempdir().expect("tempdir should exist");
    let storage = open_storage(temp.path()).await;

    let tables = storage
        .read_string_column(
            "SELECT name FROM sqlite_master WHERE type = 'table' \
             AND name IN ('collab_role_profiles', 'proj_collab_runs', 'proj_collab_items') \
             ORDER BY name",
        )
        .await
        .expect("tables query should succeed");
    assert_eq!(
        tables,
        vec![
            "collab_role_profiles".to_owned(),
            "proj_collab_items".to_owned(),
            "proj_collab_runs".to_owned(),
        ]
    );

    let indexes = storage
        .read_string_column(
            "SELECT name FROM sqlite_master WHERE type = 'index' \
             AND name IN ('idx_proj_collab_runs_parent', 'idx_proj_collab_runs_parent_run', \
             'idx_proj_collab_runs_status') \
             ORDER BY name",
        )
        .await
        .expect("indexes query should succeed");
    assert_eq!(
        indexes,
        vec![
            "idx_proj_collab_runs_parent".to_owned(),
            "idx_proj_collab_runs_parent_run".to_owned(),
            "idx_proj_collab_runs_status".to_owned(),
        ]
    );

    let run_cols = storage
        .read_string_column("SELECT name FROM pragma_table_info('proj_collab_runs')")
        .await
        .expect("proj_collab_runs columns should load");
    for column in ["parent_run_id", "depth", "auto_feedback"] {
        assert!(
            run_cols.contains(&column.to_owned()),
            "missing proj_collab_runs column {column}"
        );
    }

    let approval_cols = storage
        .read_string_column("SELECT name FROM pragma_table_info('proj_approvals')")
        .await
        .expect("proj_approvals columns should load");
    assert!(approval_cols.contains(&"collab_run_id".to_owned()));

    let thread_cols = storage
        .read_string_column("SELECT name FROM pragma_table_info('proj_threads')")
        .await
        .expect("proj_threads columns should load");
    assert!(thread_cols.contains(&"collab_policy_json".to_owned()));
}

#[tokio::test]
async fn collab_role_profiles_sparse_three_tier_crud_and_reset() {
    let temp = tempfile::tempdir().expect("tempdir should exist");
    let storage = open_storage(temp.path()).await;

    let invalid = storage
        .upsert_collab_role_profile(
            &CollabRoleUpsertInput {
                scope_kind: CollabRoleScopeKind::Project,
                scope_id: None,
                role_id: "reviewer".to_owned(),
                ..CollabRoleUpsertInput::default()
            },
            10,
        )
        .await;
    assert!(matches!(invalid, Err(CoreError::InvalidInput(_))));

    let global = storage
        .upsert_collab_role_profile(
            &CollabRoleUpsertInput {
                scope_kind: CollabRoleScopeKind::Global,
                scope_id: Some("ignored-for-global".to_owned()),
                role_id: "reviewer".to_owned(),
                display_name: Some("Global Reviewer".to_owned()),
                provider: Some("claude".to_owned()),
                model: Some("claude-sonnet-4".to_owned()),
                permission_policy: Some(CollabPermissionPolicy::ReadOnly),
                prefer_heterogeneous: Some(true),
                ..CollabRoleUpsertInput::default()
            },
            100,
        )
        .await
        .expect("global profile upsert should succeed");
    assert_eq!(global.scope_id, "");
    assert_eq!(global.provider.as_deref(), Some("claude"));
    assert_eq!(global.prefer_heterogeneous, Some(true));

    // Sparse update on the same global row preserves unspecified fields.
    let updated_global = storage
        .upsert_collab_role_profile(
            &CollabRoleUpsertInput {
                scope_kind: CollabRoleScopeKind::Global,
                scope_id: None,
                role_id: "reviewer".to_owned(),
                reasoning_effort: Some("high".to_owned()),
                ..CollabRoleUpsertInput::default()
            },
            150,
        )
        .await
        .expect("sparse update should succeed");
    assert_eq!(updated_global.provider.as_deref(), Some("claude"));
    assert_eq!(updated_global.model.as_deref(), Some("claude-sonnet-4"));
    assert_eq!(updated_global.reasoning_effort.as_deref(), Some("high"));
    assert_eq!(updated_global.updated_at, 150);

    storage
        .upsert_collab_role_profile(
            &CollabRoleUpsertInput {
                scope_kind: CollabRoleScopeKind::Project,
                scope_id: Some("proj-1".to_owned()),
                role_id: "reviewer".to_owned(),
                model: Some("gpt-5".to_owned()),
                system_prompt: Some("Project prompt".to_owned()),
                ..CollabRoleUpsertInput::default()
            },
            200,
        )
        .await
        .expect("project override should upsert");

    storage
        .upsert_collab_role_profile(
            &CollabRoleUpsertInput {
                scope_kind: CollabRoleScopeKind::Thread,
                scope_id: Some("thread-1".to_owned()),
                role_id: "reviewer".to_owned(),
                system_prompt: Some("Thread prompt".to_owned()),
                ..CollabRoleUpsertInput::default()
            },
            300,
        )
        .await
        .expect("thread override should upsert");

    let all = storage
        .list_collab_role_profiles(None, None)
        .await
        .expect("list all profiles should succeed");
    assert_eq!(all.len(), 3);

    let project_only = storage
        .list_collab_role_profiles(Some(CollabRoleScopeKind::Project), Some("proj-1"))
        .await
        .expect("list project profiles should succeed");
    assert_eq!(project_only.len(), 1);
    assert_eq!(project_only[0].model.as_deref(), Some("gpt-5"));
    assert_eq!(project_only[0].provider, None);

    // Resetting one field keeps the row when another override field remains.
    let reset_count = storage
        .reset_collab_role_field_or_row(
            CollabRoleScopeKind::Project,
            "proj-1",
            Some("reviewer"),
            Some(CollabRoleProfileField::Model),
            350,
        )
        .await
        .expect("single-field reset should succeed");
    assert_eq!(reset_count, 1);
    let after_partial_reset = storage
        .list_collab_role_profiles(Some(CollabRoleScopeKind::Project), Some("proj-1"))
        .await
        .expect("list after partial reset should succeed");
    assert_eq!(after_partial_reset.len(), 1);
    assert_eq!(after_partial_reset[0].model, None);
    assert_eq!(
        after_partial_reset[0].system_prompt.as_deref(),
        Some("Project prompt")
    );

    // Resetting the final remaining field automatically prunes the now-empty sparse row.
    let final_reset = storage
        .reset_collab_role_field_or_row(
            CollabRoleScopeKind::Project,
            "proj-1",
            Some("reviewer"),
            Some(CollabRoleProfileField::SystemPrompt),
            360,
        )
        .await
        .expect("final field reset should succeed");
    assert_eq!(final_reset, 1);
    assert!(
        storage
            .list_collab_role_profiles(Some(CollabRoleScopeKind::Project), Some("proj-1"))
            .await
            .expect("list after empty-row prune should succeed")
            .is_empty()
    );

    // Delete single row and verify idempotency.
    assert!(
        storage
            .delete_collab_role_profile(CollabRoleScopeKind::Thread, "thread-1", "reviewer")
            .await
            .expect("delete should succeed")
    );
    assert!(
        !storage
            .delete_collab_role_profile(CollabRoleScopeKind::Thread, "thread-1", "reviewer")
            .await
            .expect("second delete should return false")
    );

    // Reset entire global scope.
    let wiped = storage
        .reset_collab_role_field_or_row(CollabRoleScopeKind::Global, "", None, None, 400)
        .await
        .expect("scope reset should succeed");
    assert_eq!(wiped, 1);
    assert!(
        storage
            .list_collab_role_profiles(None, None)
            .await
            .expect("all profiles should now be empty")
            .is_empty()
    );
}

#[tokio::test]
async fn collab_runs_insert_update_status_filters_and_cascade_delete() {
    let temp = tempfile::tempdir().expect("tempdir should exist");
    let storage = open_storage(temp.path()).await;
    let (_, workspace_id) =
        seed_project_and_threads(&storage, "/tmp/braid-collab-runs", &["t-1", "t-2"]).await;

    let run_queued = sample_run("run-1", "t-1", &workspace_id, CollabRunStatus::Queued, 10);
    let run_running = sample_run("run-2", "t-1", &workspace_id, CollabRunStatus::Running, 20);
    let run_waiting = sample_run(
        "run-3",
        "t-1",
        &workspace_id,
        CollabRunStatus::WaitingApproval,
        30,
    );
    let run_done = sample_run(
        "run-4",
        "t-1",
        &workspace_id,
        CollabRunStatus::Completed,
        40,
    );
    let run_other_thread = sample_run("run-5", "t-2", &workspace_id, CollabRunStatus::Running, 50);

    for run in [
        &run_queued,
        &run_running,
        &run_waiting,
        &run_done,
        &run_other_thread,
    ] {
        storage
            .insert_collab_run(run)
            .await
            .expect("collab run insert should succeed");
    }

    let fetched = storage
        .get_collab_run("run-2")
        .await
        .expect("get_collab_run should succeed")
        .expect("run-2 should exist");
    assert_eq!(fetched, run_running);

    let all_t1 = storage
        .list_collab_runs("t-1")
        .await
        .expect("list_collab_runs should succeed");
    assert_eq!(
        all_t1
            .iter()
            .map(|run| run.run_id.as_str())
            .collect::<Vec<_>>(),
        vec!["run-1", "run-2", "run-3", "run-4"]
    );

    let active_t1 = storage
        .list_active_collab_runs("t-1")
        .await
        .expect("list_active_collab_runs should succeed");
    assert_eq!(
        active_t1
            .iter()
            .map(|run| run.run_id.as_str())
            .collect::<Vec<_>>(),
        vec!["run-2", "run-3"]
    );

    let queued_t1 = storage
        .list_queued_collab_runs("t-1")
        .await
        .expect("list_queued_collab_runs should succeed");
    assert_eq!(
        queued_t1
            .iter()
            .map(|run| run.run_id.as_str())
            .collect::<Vec<_>>(),
        vec!["run-1"]
    );

    let patched = storage
        .update_collab_run(
            "run-2",
            &CollabRunPatch {
                status: Some(CollabRunStatus::Completed),
                verdict: Some(Some(CollabVerdict::Approved)),
                result_summary: Some(Some("All checks passed".to_owned())),
                worktree_branch: Some(Some("collab/run-2".to_owned())),
                worktree_merge_state: Some(CollabWorktreeMergeState::Conflict),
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
                ..CollabRunPatch::default()
            },
        )
        .await
        .expect("update_collab_run should succeed")
        .expect("run-2 should be returned");
    assert_eq!(patched.status, CollabRunStatus::Completed);
    assert_eq!(patched.verdict, Some(CollabVerdict::Approved));
    assert_eq!(patched.result_summary.as_deref(), Some("All checks passed"));
    assert_eq!(patched.worktree_branch.as_deref(), Some("collab/run-2"));
    assert_eq!(
        patched.worktree_merge_state,
        CollabWorktreeMergeState::Conflict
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
        .update_collab_run(
            "run-2",
            &CollabRunPatch {
                merge_conflict: Some(None),
                error_code: Some(None),
                ..CollabRunPatch::default()
            },
        )
        .await
        .expect("clearing nullable fields should succeed")
        .expect("run-2 should exist");
    assert_eq!(cleared.merge_conflict, None);

    assert!(
        storage
            .update_collab_run("run-missing", &CollabRunPatch::default())
            .await
            .expect("missing run patch should not error")
            .is_none()
    );

    // Append items to runs on both threads, then delete t-1 and confirm cascade cleanup.
    storage
        .append_collab_item("run-2", CollabItemKind::AssistantText, "done", None, 100)
        .await
        .expect("item on t-1 run should append");
    storage
        .append_collab_item(
            "run-5",
            CollabItemKind::AssistantText,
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
            .list_collab_runs("t-1")
            .await
            .expect("list runs for deleted thread should succeed")
            .is_empty()
    );
    assert_eq!(
        storage
            .read_scalar_i64("SELECT COUNT(*) FROM proj_collab_items WHERE run_id = 'run-2'")
            .await
            .expect("count query should succeed"),
        0
    );
    assert!(
        storage
            .get_collab_run("run-5")
            .await
            .expect("sibling thread run should remain")
            .is_some()
    );
    assert_eq!(
        storage
            .read_scalar_i64("SELECT COUNT(*) FROM proj_collab_items WHERE run_id = 'run-5'")
            .await
            .expect("sibling thread items should remain"),
        1
    );
}

#[tokio::test]
async fn append_collab_item_increments_counters_and_paginates_has_more_boundaries() {
    let temp = tempfile::tempdir().expect("tempdir should exist");
    let storage = open_storage(temp.path()).await;
    let (_, workspace_id) =
        seed_project_and_threads(&storage, "/tmp/braid-collab-items", &["t-items"]).await;

    let run = sample_run(
        "run-page",
        "t-items",
        &workspace_id,
        CollabRunStatus::Running,
        1,
    );
    storage
        .insert_collab_run(&run)
        .await
        .expect("run insert should succeed");

    let missing = storage
        .append_collab_item("run-unknown", CollabItemKind::SystemNote, "nope", None, 1)
        .await;
    assert!(matches!(missing, Err(CoreError::NotFound)));

    for index in 1..=5_i64 {
        let item = storage
            .append_collab_item(
                "run-page",
                if index % 2 == 0 {
                    CollabItemKind::ToolCall
                } else {
                    CollabItemKind::AssistantText
                },
                &format!("entry-{index}"),
                (index % 2 == 0).then_some("read_file"),
                1_000 + index,
            )
            .await
            .expect("append_collab_item should succeed");
        assert_eq!(item.sequence, index);
    }

    let refreshed = storage
        .get_collab_run("run-page")
        .await
        .expect("get_collab_run should succeed")
        .expect("run should exist");
    assert_eq!(refreshed.item_count, 5);
    assert_eq!(refreshed.last_sequence, 5);

    let (page1, has_more_1) = storage
        .list_collab_items("run-page", 0, 2)
        .await
        .expect("page 1 should succeed");
    assert_eq!(
        page1.iter().map(|item| item.sequence).collect::<Vec<_>>(),
        vec![1, 2]
    );
    assert_eq!(page1[1].tool_name.as_deref(), Some("read_file"));
    assert!(has_more_1);

    let (page2, has_more_2) = storage
        .list_collab_items("run-page", 2, 2)
        .await
        .expect("page 2 should succeed");
    assert_eq!(
        page2.iter().map(|item| item.sequence).collect::<Vec<_>>(),
        vec![3, 4]
    );
    assert!(has_more_2);

    let (page3, has_more_3) = storage
        .list_collab_items("run-page", 4, 2)
        .await
        .expect("page 3 should succeed");
    assert_eq!(
        page3.iter().map(|item| item.sequence).collect::<Vec<_>>(),
        vec![5]
    );
    assert!(!has_more_3);

    // Exact boundary: remaining items (4, 5) equal the page limit (2) => has_more must be false.
    let (exact_page, exact_more) = storage
        .list_collab_items("run-page", 3, 2)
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
        .list_collab_items("run-page", 5, 2)
        .await
        .expect("past-end page should succeed");
    assert!(empty_page.is_empty());
    assert!(!empty_more);
}

#[tokio::test]
async fn approval_collab_run_id_and_subscription_snapshot_round_trip() {
    let temp = tempfile::tempdir().expect("tempdir should exist");
    let storage = open_storage(temp.path()).await;
    let (_, workspace_id) =
        seed_project_and_threads(&storage, "/tmp/braid-collab-snapshot", &["t-snap"]).await;

    // Default policy before explicit persistence: helper returns defaults, snapshot reports None.
    let default_policy = storage
        .get_thread_collab_policy("t-snap")
        .await
        .expect("default policy should load");
    assert_eq!(default_policy, CollabPolicy::default());

    let initial_snapshot = storage
        .read_thread_subscription_snapshot("t-snap", None, 0, 128, &[])
        .await
        .expect("initial snapshot should load");
    assert!(initial_snapshot.collab_runs.is_empty());
    assert_eq!(initial_snapshot.collab_policy, None);

    // Persist explicit policy and collab runs.
    let custom_policy = CollabPolicy {
        max_concurrency: 2,
        auto_merge_if_clean: true,
        review_rounds_used: 1,
        review_rounds_limit: 3,
        auto_feedback_to_lead: true,
    };
    storage
        .set_thread_collab_policy("t-snap", &custom_policy)
        .await
        .expect("set_thread_collab_policy should succeed");
    assert_eq!(
        storage
            .get_thread_collab_policy("t-snap")
            .await
            .expect("updated policy should load"),
        custom_policy
    );

    let run_a = sample_run(
        "run-a",
        "t-snap",
        &workspace_id,
        CollabRunStatus::Running,
        10,
    );
    let run_b = sample_run(
        "run-b",
        "t-snap",
        &workspace_id,
        CollabRunStatus::Queued,
        20,
    );
    storage
        .insert_collab_run(&run_a)
        .await
        .expect("run-a should insert");
    storage
        .insert_collab_run(&run_b)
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
             (approval_id, thread_id, turn_id, collab_run_id, kind, status, request_json, created_at) \
             VALUES \
             ('appr-collab', 't-snap', 'turn-1', 'run-a', 'tool_approval', 'pending', \
              '{\"summary\":\"Run tests\"}', 100), \
             ('appr-lead', 't-snap', 'turn-1', NULL, 'tool_approval', 'pending', \
              '{\"summary\":\"Lead edit\"}', 101)",
        )
        .await
        .expect("approvals should insert");

    let appr_collab = storage
        .get_approval("appr-collab")
        .await
        .expect("get_approval should succeed")
        .expect("appr-collab should exist");
    assert_eq!(appr_collab.collab_run_id.as_deref(), Some("run-a"));

    let appr_lead = storage
        .get_approval("appr-lead")
        .await
        .expect("get_approval should succeed")
        .expect("appr-lead should exist");
    assert_eq!(appr_lead.collab_run_id, None);

    let pending = storage
        .list_pending_approvals("t-snap")
        .await
        .expect("list_pending_approvals should succeed");
    assert_eq!(pending.len(), 2);
    assert_eq!(pending[0].collab_run_id.as_deref(), Some("run-a"));
    assert_eq!(pending[1].collab_run_id, None);

    let snapshot = storage
        .read_thread_subscription_snapshot("t-snap", None, 0, 128, &[])
        .await
        .expect("snapshot with collab state should load");
    assert_eq!(snapshot.collab_policy, Some(custom_policy));
    assert_eq!(
        snapshot
            .collab_runs
            .iter()
            .map(|run| run.run_id.as_str())
            .collect::<Vec<_>>(),
        vec!["run-a", "run-b"]
    );
    assert_eq!(snapshot.approvals.len(), 2);
    assert_eq!(
        snapshot.approvals[0].collab_run_id.as_deref(),
        Some("run-a")
    );
    assert_eq!(snapshot.approvals[1].collab_run_id, None);
}
