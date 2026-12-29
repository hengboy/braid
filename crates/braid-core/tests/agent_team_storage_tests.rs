//! Integration tests for Agent Team v5 session SQLite migrations and storage operations.

use std::path::Path;
use std::time::Duration;

use braid_core::error::CoreError;
use braid_core::storage::{
    AgentTeamAgentProfileField, AgentTeamWorkerPatch, Storage, StorageConfig, ThreadArtifactUpsert,
};
use braid_protocol::agent_team::{
    AgentTeamAgentUpsertInput, AgentTeamIsolationMode, AgentTeamParentContextMode,
    AgentTeamPermissionPolicy, AgentTeamPlaybookRun, AgentTeamPlaybookRunStatus,
    AgentTeamPlaybookStageState, AgentTeamPlaybookStageStatus, AgentTeamPolicy,
    AgentTeamTaskPacket, AgentTeamToolExecutionSummary, AgentTeamToolFailure,
    AgentTeamTriggerSource, AgentTeamVerdict, AgentTeamVerificationResult, AgentTeamWorkerDecision,
    AgentTeamWorkerDecisionStatus, AgentTeamWorkerEvent, AgentTeamWorkerEventKind,
    AgentTeamWorkerItemKind, AgentTeamWorkerStatus, AgentTeamWorkerSummary, AgentTeamWorkerTurn,
    AgentTeamWorktreeMergeState, ThreadArtifactKind, ThreadArtifactSource,
};
use braid_protocol::domain::{
    DirectedWakeSource, MergeConflict, ThreadTeamMode, ToolCallMetadata, ToolCallProgress,
    ToolCallStatus, ToolFileChange, TurnItem, TurnItemKind, TurnStatus, TurnUsage, UserMessage,
    WorkspaceKind,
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

fn sample_worker(
    worker_id: &str,
    parent_thread_id: &str,
    workspace_id: &str,
    status: AgentTeamWorkerStatus,
    created_at: i64,
) -> AgentTeamWorkerSummary {
    AgentTeamWorkerSummary {
        worker_id: worker_id.to_owned(),
        short_id: format!("s{worker_id}"),
        parent_thread_id: parent_thread_id.to_owned(),
        parent_turn_id: Some("turn-parent-1".to_owned()),
        trigger_source: AgentTeamTriggerSource::LeadMcp,
        agent_id: Some("reviewer".to_owned()),
        title: format!("Worker {worker_id}"),
        provider: "claude".to_owned(),
        provider_session_id: Some(format!("sess-{worker_id}")),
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
            required_capabilities: None,
            verify_exit_codes: None,
            expected_verdict: Some("approved".to_owned()),
            upstream_worker_ids: vec!["upstream-1".to_owned()],
            parent_context_mode: AgentTeamParentContextMode::SummaryAndPinnedArtifacts,
            handoff_digest: Some("digest-1".to_owned()),
            artifact_refs: vec!["artifact-1".to_owned()],
            attachment_ids: vec!["attachment-1".to_owned()],
            workspace_from_worker_id: Some("upstream-1".to_owned()),
        },
        status,
        verdict: None,
        reported_verdict: None,
        result_summary: None,
        error_code: None,
        error_message: None,
        usage: None,
        total_usage: None,
        changed_files: Vec::new(),
        verification_results: Vec::new(),
        tool_execution: Default::default(),
        routing_note: None,
        review_round: 0,
        summarized_to_lead: false,
        consumed_by_wait: false,
        item_count: 0,
        turn_count: 0,
        last_sequence: 0,
        created_at,
        started_at: None,
        finished_at: None,
        parent_worker_id: None,
        depth: 0,
        auto_feedback: false,
        playbook_run_id: None,
        direction: None,
        stage_id: None,
        latest_progress: None,
        latest_progress_percent: None,
        progress_updated_at: None,
        pending_decision: None,
    }
}

fn sample_turn(
    turn_id: &str,
    worker_id: &str,
    ordinal: i64,
    created_at: i64,
    user_text: &str,
) -> AgentTeamWorkerTurn {
    AgentTeamWorkerTurn {
        turn_id: turn_id.to_owned(),
        worker_id: worker_id.to_owned(),
        ordinal,
        status: TurnStatus::Running,
        user_message: UserMessage {
            text: user_text.to_owned(),
            attachments: vec!["spec.md".to_owned()],
        },
        items: Vec::new(),
        tool_calls: Vec::new(),
        usage: None,
        assistant_message: None,
        reasoning_summary: None,
        error_code: None,
        error_message: None,
        auth_required: false,
        created_at,
        started_at: None,
        finished_at: None,
        first_token_at: None,
    }
}

#[tokio::test]
async fn migration_creates_agent_team_v5_tables_indexes_and_columns() {
    let temp = tempfile::tempdir().expect("tempdir should exist");
    let storage = open_storage(temp.path()).await;

    let legacy_names = storage
        .read_string_column(
            "SELECT name FROM sqlite_master WHERE type = 'table' AND name IN \
             ('agent_team_role_profiles', 'proj_agent_team_runs') ORDER BY name",
        )
        .await
        .expect("legacy table query should succeed");
    assert!(
        legacy_names.is_empty(),
        "legacy role/run tables must be renamed away: {legacy_names:?}"
    );

    let tables = storage
        .read_string_column(
            "SELECT name FROM sqlite_master WHERE type = 'table' \
             AND name IN ('agent_team_agent_profiles', 'proj_agent_team_workers', \
             'proj_agent_team_items', 'proj_agent_team_worker_turns', \
             'proj_agent_team_worker_decisions', 'proj_agent_team_worker_events', \
             'proj_agent_team_playbook_runs', 'proj_thread_artifacts') \
             ORDER BY name",
        )
        .await
        .expect("tables query should succeed");
    assert_eq!(
        tables,
        vec![
            "agent_team_agent_profiles".to_owned(),
            "proj_agent_team_items".to_owned(),
            "proj_agent_team_playbook_runs".to_owned(),
            "proj_agent_team_worker_decisions".to_owned(),
            "proj_agent_team_worker_events".to_owned(),
            "proj_agent_team_worker_turns".to_owned(),
            "proj_agent_team_workers".to_owned(),
            "proj_thread_artifacts".to_owned(),
        ]
    );

    let indexes = storage
        .read_string_column(
            "SELECT name FROM sqlite_master WHERE type = 'index' \
             AND name IN ('idx_proj_agent_team_workers_parent', \
             'idx_proj_agent_team_workers_status', \
             'idx_proj_agent_team_workers_parent_worker', \
             'idx_proj_agent_team_workers_short_id', \
             'idx_proj_agent_team_worker_turns_worker', \
             'idx_proj_agent_team_worker_decisions_worker', \
             'idx_proj_agent_team_worker_decisions_thread', \
             'idx_proj_agent_team_worker_decisions_worker_status', \
             'idx_proj_agent_team_worker_events_worker', \
             'idx_proj_agent_team_worker_events_thread', \
             'idx_proj_agent_team_playbook_runs_thread', \
             'idx_proj_thread_artifacts_thread_path') \
             ORDER BY name",
        )
        .await
        .expect("indexes query should succeed");
    for expected in [
        "idx_proj_agent_team_playbook_runs_thread",
        "idx_proj_agent_team_worker_decisions_thread",
        "idx_proj_agent_team_worker_decisions_worker",
        "idx_proj_agent_team_worker_decisions_worker_status",
        "idx_proj_agent_team_worker_events_thread",
        "idx_proj_agent_team_worker_events_worker",
        "idx_proj_agent_team_worker_turns_worker",
        "idx_proj_agent_team_workers_parent",
        "idx_proj_agent_team_workers_parent_worker",
        "idx_proj_agent_team_workers_short_id",
        "idx_proj_agent_team_workers_status",
        "idx_proj_thread_artifacts_thread_path",
    ] {
        assert!(
            indexes.iter().any(|name| name == expected),
            "missing index {expected}"
        );
    }

    let worker_cols = storage
        .read_string_column("SELECT name FROM pragma_table_info('proj_agent_team_workers')")
        .await
        .expect("proj_agent_team_workers columns should load");
    for column in [
        "worker_id",
        "short_id",
        "agent_id",
        "parent_worker_id",
        "total_usage_json",
        "routing_note",
        "verification_results_json",
        "tool_execution_json",
        "reported_verdict",
        "playbook_run_id",
        "turn_count",
        "consumed_by_wait",
        "direction",
        "worker_nonce",
        "stage_id",
        "latest_progress",
        "latest_progress_percent",
        "progress_updated_at",
    ] {
        assert!(
            worker_cols.iter().any(|name| name == column),
            "missing proj_agent_team_workers column {column}"
        );
    }
    assert!(!worker_cols.iter().any(|name| name == "run_id"));
    assert!(!worker_cols.iter().any(|name| name == "role_id"));

    let item_cols = storage
        .read_string_column("SELECT name FROM pragma_table_info('proj_agent_team_items')")
        .await
        .expect("proj_agent_team_items columns should load");
    assert!(item_cols.iter().any(|name| name == "worker_id"));
    assert!(!item_cols.iter().any(|name| name == "run_id"));

    let turn_cols = storage
        .read_string_column(
            "SELECT name FROM pragma_table_info('proj_agent_team_worker_turns') ORDER BY cid",
        )
        .await
        .expect("worker turn columns should load");
    assert_eq!(
        turn_cols,
        vec![
            "turn_id".to_owned(),
            "worker_id".to_owned(),
            "ordinal".to_owned(),
            "status".to_owned(),
            "user_message_json".to_owned(),
            "items_json".to_owned(),
            "tool_calls_json".to_owned(),
            "usage_json".to_owned(),
            "assistant_message".to_owned(),
            "reasoning_summary".to_owned(),
            "error_code".to_owned(),
            "error_message".to_owned(),
            "auth_required".to_owned(),
            "created_at".to_owned(),
            "started_at".to_owned(),
            "finished_at".to_owned(),
            "first_token_at".to_owned(),
        ]
    );

    let playbook_cols = storage
        .read_string_column(
            "SELECT name FROM pragma_table_info('proj_agent_team_playbook_runs') ORDER BY cid",
        )
        .await
        .expect("playbook run columns should load");
    assert_eq!(
        playbook_cols,
        vec![
            "playbook_run_id".to_owned(),
            "thread_id".to_owned(),
            "playbook_id".to_owned(),
            "status".to_owned(),
            "current_stage_index".to_owned(),
            "stages_json".to_owned(),
            "review_round".to_owned(),
            "review_rounds_limit".to_owned(),
            "started_at".to_owned(),
            "updated_at".to_owned(),
            "completed_at".to_owned(),
        ]
    );

    let artifact_cols = storage
        .read_string_column(
            "SELECT name FROM pragma_table_info('proj_thread_artifacts') ORDER BY cid",
        )
        .await
        .expect("thread artifact columns should load");
    assert_eq!(
        artifact_cols,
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

    let approval_cols = storage
        .read_string_column("SELECT name FROM pragma_table_info('proj_approvals')")
        .await
        .expect("proj_approvals columns should load");
    assert!(
        approval_cols
            .iter()
            .any(|name| name == "agent_team_worker_id")
    );
    assert!(approval_cols.iter().any(|name| name == "worker_turn_id"));
    assert!(!approval_cols.iter().any(|name| name == "agent_team_run_id"));

    let turn_table_cols = storage
        .read_string_column("SELECT name FROM pragma_table_info('proj_turns')")
        .await
        .expect("proj_turns columns should load");
    assert!(turn_table_cols.iter().any(|name| name == "wake_source"));

    let profile_cols = storage
        .read_string_column(
            "SELECT name FROM pragma_table_info('agent_team_agent_profiles') ORDER BY cid",
        )
        .await
        .expect("agent profile columns should load");
    assert_eq!(
        profile_cols,
        vec![
            "agent_id".to_owned(),
            "display_name".to_owned(),
            "provider".to_owned(),
            "model".to_owned(),
            "reasoning_effort".to_owned(),
            "permission_policy".to_owned(),
            "prefer_heterogeneous".to_owned(),
            "system_prompt".to_owned(),
            "updated_at".to_owned(),
            "can_delegate".to_owned(),
            "max_child_depth".to_owned(),
        ]
    );

    let policy = storage
        .get_agent_team_policy()
        .await
        .expect("default policy should load");
    assert_eq!(policy, AgentTeamPolicy::default());
    assert_eq!(policy.max_concurrency, 4);
    assert_eq!(policy.review_rounds_limit, 2);
    assert!(policy.auto_merge_if_clean);
    assert!(policy.auto_feedback_to_lead);

    let thread_cols = storage
        .read_string_column("SELECT name FROM pragma_table_info('proj_threads')")
        .await
        .expect("proj_threads columns should load");
    assert!(thread_cols.contains(&"agent_team_policy_json".to_owned()));
    assert!(thread_cols.contains(&"agent_team_review_rounds_used".to_owned()));
    assert!(thread_cols.contains(&"context_usage_json".to_owned()));
    assert!(thread_cols.contains(&"team_mode".to_owned()));

    let decision_cols = storage
        .read_string_column(
            "SELECT name FROM pragma_table_info('proj_agent_team_worker_decisions') ORDER BY cid",
        )
        .await
        .expect("decision columns should load");
    assert_eq!(
        decision_cols,
        vec![
            "decision_id".to_owned(),
            "worker_id".to_owned(),
            "parent_thread_id".to_owned(),
            "turn_ordinal".to_owned(),
            "question".to_owned(),
            "options_json".to_owned(),
            "recommended_option".to_owned(),
            "impact".to_owned(),
            "status".to_owned(),
            "answer_text".to_owned(),
            "answered_by".to_owned(),
            "created_at".to_owned(),
            "resolved_at".to_owned(),
        ]
    );

    let event_cols = storage
        .read_string_column(
            "SELECT name FROM pragma_table_info('proj_agent_team_worker_events') ORDER BY cid",
        )
        .await
        .expect("event columns should load");
    assert_eq!(
        event_cols,
        vec![
            "event_id".to_owned(),
            "worker_id".to_owned(),
            "parent_thread_id".to_owned(),
            "kind".to_owned(),
            "summary".to_owned(),
            "percent".to_owned(),
            "payload_json".to_owned(),
            "created_at".to_owned(),
        ]
    );

    let migration_applied = storage
        .read_scalar_i64("SELECT COUNT(*) FROM _sqlx_migrations WHERE version = 43")
        .await
        .expect("migration 43 record");
    assert_eq!(migration_applied, 1);
    let orchestrator_migration_applied = storage
        .read_scalar_i64("SELECT COUNT(*) FROM _sqlx_migrations WHERE version = 46")
        .await
        .expect("migration 46 record");
    assert_eq!(orchestrator_migration_applied, 1);

    let fk_violations = storage
        .read_string_column("SELECT \"table\" FROM pragma_foreign_key_check")
        .await
        .expect("foreign key check should succeed");
    assert!(
        fk_violations.is_empty(),
        "foreign keys must stay consistent"
    );
}

#[tokio::test]
async fn short_id_uses_random_suffix_for_same_prefix_uuidv7() {
    let first_uuid = "0195f8c2-1234-7000-8000-00000000a1b2";
    let second_uuid = "0195f8c2-1234-7000-8000-00000000c3d4";
    assert_eq!(
        braid_core::storage::agent_team::short_id_from_worker_id(first_uuid),
        "0000a1b2"
    );
    assert_eq!(
        braid_core::storage::agent_team::short_id_from_worker_id(second_uuid),
        "0000c3d4"
    );
    assert_eq!(
        braid_core::storage::agent_team::short_id_from_worker_id(
            "0195F8C2-1234-7000-8000-00000000ABCD"
        ),
        "0000abcd"
    );

    let temp = tempfile::tempdir().expect("tempdir should exist");
    let storage = open_storage(temp.path()).await;
    let (_, workspace_id) =
        seed_project_and_threads(&storage, "/tmp/braid-agent-team-short-id", &["t-1"]).await;
    let mut first = sample_worker(
        first_uuid,
        "t-1",
        &workspace_id,
        AgentTeamWorkerStatus::Queued,
        10,
    );
    first.short_id.clear();
    let mut second = sample_worker(
        second_uuid,
        "t-1",
        &workspace_id,
        AgentTeamWorkerStatus::Queued,
        11,
    );
    second.short_id.clear();
    storage
        .insert_agent_team_worker(&first)
        .await
        .expect("first worker insert");
    storage
        .insert_agent_team_worker(&second)
        .await
        .expect("second worker insert");

    let stored_first = storage
        .get_agent_team_worker(first_uuid)
        .await
        .expect("first worker load")
        .expect("first worker exists");
    let stored_second = storage
        .get_agent_team_worker(second_uuid)
        .await
        .expect("second worker load")
        .expect("second worker exists");
    assert_eq!(stored_first.short_id, "0000a1b2");
    assert_eq!(stored_second.short_id, "0000c3d4");
    assert_ne!(stored_first.short_id, stored_second.short_id);
    assert_eq!(stored_first.short_id.len(), 8);
    assert_eq!(stored_second.short_id.len(), 8);
}

#[tokio::test]
async fn agent_team_agent_profiles_global_sparse_crud_and_reset() {
    let temp = tempfile::tempdir().expect("tempdir should exist");
    let storage = open_storage(temp.path()).await;

    let empty = storage
        .upsert_agent_team_agent_profile(
            &AgentTeamAgentUpsertInput {
                agent_id: "  ".to_owned(),
                ..AgentTeamAgentUpsertInput::default()
            },
            10,
        )
        .await;
    assert!(matches!(empty, Err(CoreError::InvalidInput(_))));

    let reviewer = storage
        .upsert_agent_team_agent_profile(
            &AgentTeamAgentUpsertInput {
                agent_id: "reviewer".to_owned(),
                display_name: Some("Ignored Reviewer".to_owned()),
                provider: Some("claude".to_owned()),
                model: Some("claude-sonnet-4".to_owned()),
                permission_policy: Some(AgentTeamPermissionPolicy::AutoWrite),
                prefer_heterogeneous: Some(true),
                system_prompt: Some("Should never persist".to_owned()),
                ..AgentTeamAgentUpsertInput::default()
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
    assert_eq!(reviewer.can_delegate, None);
    assert_eq!(reviewer.max_child_depth, None);

    // Sparse update on the same row preserves unspecified fields.
    let updated = storage
        .upsert_agent_team_agent_profile(
            &AgentTeamAgentUpsertInput {
                agent_id: "reviewer".to_owned(),
                reasoning_effort: Some("high".to_owned()),
                ..AgentTeamAgentUpsertInput::default()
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
        .upsert_agent_team_agent_profile(
            &AgentTeamAgentUpsertInput {
                agent_id: "sec_auditor".to_owned(),
                display_name: Some("Security Auditor".to_owned()),
                model: Some("gpt-5".to_owned()),
                system_prompt: Some("Audit auth boundaries.".to_owned()),
                ..AgentTeamAgentUpsertInput::default()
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

    // Delegation override columns round-trip and decode nullable values.
    storage
        .execute_write(
            "UPDATE agent_team_agent_profiles SET can_delegate = 1, max_child_depth = 2 \
             WHERE agent_id = 'sec_auditor'",
        )
        .await
        .expect("delegation override update");
    let records = storage
        .list_agent_team_agent_profiles()
        .await
        .expect("list profiles should succeed");
    assert_eq!(
        records
            .iter()
            .map(|record| record.agent_id.as_str())
            .collect::<Vec<_>>(),
        vec!["reviewer", "sec_auditor"]
    );
    let auditor = records
        .iter()
        .find(|record| record.agent_id == "sec_auditor")
        .expect("custom agent row");
    assert_eq!(auditor.can_delegate, Some(true));
    assert_eq!(auditor.max_child_depth, Some(2));

    // Resetting one field keeps the row when another override field remains.
    let reset_count = storage
        .reset_agent_team_agent_field_or_row(
            Some("reviewer"),
            Some(AgentTeamAgentProfileField::Model),
            350,
        )
        .await
        .expect("single-field reset should succeed");
    assert_eq!(reset_count, 1);
    let after_partial_reset = storage
        .list_agent_team_agent_profiles()
        .await
        .expect("list after partial reset should succeed");
    let reviewer = after_partial_reset
        .iter()
        .find(|record| record.agent_id == "reviewer")
        .expect("reviewer remains");
    assert_eq!(reviewer.model, None);
    assert_eq!(reviewer.provider.as_deref(), Some("claude"));

    // Resetting the final remaining fields prunes the now-empty sparse row once all are cleared.
    for (field, at) in [
        (AgentTeamAgentProfileField::Provider, 360),
        (AgentTeamAgentProfileField::ReasoningEffort, 370),
        (AgentTeamAgentProfileField::PreferHeterogeneous, 380),
    ] {
        storage
            .reset_agent_team_agent_field_or_row(Some("reviewer"), Some(field), at)
            .await
            .expect("field reset should succeed");
    }
    assert!(
        storage
            .list_agent_team_agent_profiles()
            .await
            .expect("list after prune")
            .iter()
            .all(|record| record.agent_id != "reviewer")
    );

    // Resetting the delegation fields also prunes after all other overrides are gone.
    for (field, at) in [
        (AgentTeamAgentProfileField::DisplayName, 390),
        (AgentTeamAgentProfileField::Model, 391),
        (AgentTeamAgentProfileField::SystemPrompt, 392),
        (AgentTeamAgentProfileField::CanDelegate, 393),
        (AgentTeamAgentProfileField::MaxChildDepth, 394),
    ] {
        storage
            .reset_agent_team_agent_field_or_row(Some("sec_auditor"), Some(field), at)
            .await
            .expect("custom field reset should succeed");
    }
    assert!(
        storage
            .list_agent_team_agent_profiles()
            .await
            .expect("list after custom prune")
            .iter()
            .all(|record| record.agent_id != "sec_auditor")
    );

    // Delete single row and verify idempotency.
    storage
        .upsert_agent_team_agent_profile(
            &AgentTeamAgentUpsertInput {
                agent_id: "custom_bot".to_owned(),
                provider: Some("codex".to_owned()),
                ..AgentTeamAgentUpsertInput::default()
            },
            400,
        )
        .await
        .expect("custom bot upsert");
    assert!(
        storage
            .delete_agent_team_agent_profile("custom_bot")
            .await
            .expect("delete should succeed")
    );
    assert!(
        !storage
            .delete_agent_team_agent_profile("custom_bot")
            .await
            .expect("second delete should return false")
    );

    // Reset with no agent_id wipes built-in rows only, keeping custom rows.
    storage
        .upsert_agent_team_agent_profile(
            &AgentTeamAgentUpsertInput {
                agent_id: "reviewer".to_owned(),
                provider: Some("claude".to_owned()),
                ..AgentTeamAgentUpsertInput::default()
            },
            410,
        )
        .await
        .expect("reviewer upsert");
    storage
        .upsert_agent_team_agent_profile(
            &AgentTeamAgentUpsertInput {
                agent_id: "keep_me".to_owned(),
                provider: Some("codex".to_owned()),
                ..AgentTeamAgentUpsertInput::default()
            },
            411,
        )
        .await
        .expect("custom keep_me upsert");
    let wiped = storage
        .reset_agent_team_agent_field_or_row(None, None, 420)
        .await
        .expect("builtin reset should succeed");
    assert_eq!(wiped, 1);
    let remaining = storage
        .list_agent_team_agent_profiles()
        .await
        .expect("remaining profiles should load");
    assert_eq!(
        remaining
            .iter()
            .map(|record| record.agent_id.as_str())
            .collect::<Vec<_>>(),
        vec!["keep_me"]
    );
}

#[tokio::test]
async fn agent_team_workers_insert_update_status_filters_and_cascade_delete() {
    let temp = tempfile::tempdir().expect("tempdir should exist");
    let storage = open_storage(temp.path()).await;
    let (_, workspace_id) =
        seed_project_and_threads(&storage, "/tmp/braid-agent-team-workers", &["t-1", "t-2"]).await;

    let mut worker_queued = sample_worker(
        "worker-1",
        "t-1",
        &workspace_id,
        AgentTeamWorkerStatus::Queued,
        10,
    );
    worker_queued.short_id = "abc123".to_owned();
    let worker_running = sample_worker(
        "worker-2",
        "t-1",
        &workspace_id,
        AgentTeamWorkerStatus::Running,
        20,
    );
    let worker_waiting = sample_worker(
        "worker-3",
        "t-1",
        &workspace_id,
        AgentTeamWorkerStatus::WaitingApproval,
        30,
    );
    let worker_done = sample_worker(
        "worker-4",
        "t-1",
        &workspace_id,
        AgentTeamWorkerStatus::Completed,
        40,
    );
    let mut worker_child = sample_worker(
        "worker-child",
        "t-1",
        &workspace_id,
        AgentTeamWorkerStatus::Running,
        45,
    );
    worker_child.parent_worker_id = Some("worker-1".to_owned());
    worker_child.depth = 1;
    worker_child.playbook_run_id = Some("playbook-run-1".to_owned());
    let worker_other_thread = sample_worker(
        "worker-5",
        "t-2",
        &workspace_id,
        AgentTeamWorkerStatus::Running,
        50,
    );

    for worker in [
        &worker_queued,
        &worker_running,
        &worker_waiting,
        &worker_done,
        &worker_child,
        &worker_other_thread,
    ] {
        storage
            .insert_agent_team_worker(worker)
            .await
            .expect("agent_team worker insert should succeed");
    }

    let fetched = storage
        .get_agent_team_worker("worker-2")
        .await
        .expect("get_agent_team_worker should succeed")
        .expect("worker-2 should exist");
    assert_eq!(fetched, worker_running);

    let all_t1 = storage
        .list_agent_team_workers("t-1")
        .await
        .expect("list_agent_team_workers should succeed");
    assert_eq!(
        all_t1
            .iter()
            .map(|worker| worker.worker_id.as_str())
            .collect::<Vec<_>>(),
        vec![
            "worker-1",
            "worker-2",
            "worker-3",
            "worker-4",
            "worker-child"
        ]
    );

    let active_t1 = storage
        .list_active_agent_team_workers("t-1")
        .await
        .expect("list_active_agent_team_workers should succeed");
    assert_eq!(
        active_t1
            .iter()
            .map(|worker| worker.worker_id.as_str())
            .collect::<Vec<_>>(),
        vec!["worker-2", "worker-3", "worker-child"]
    );

    let queued_t1 = storage
        .list_queued_agent_team_workers("t-1")
        .await
        .expect("list_queued_agent_team_workers should succeed");
    assert_eq!(
        queued_t1
            .iter()
            .map(|worker| worker.worker_id.as_str())
            .collect::<Vec<_>>(),
        vec!["worker-1"]
    );

    let every_worker = storage
        .list_all_agent_team_workers()
        .await
        .expect("list_all_agent_team_workers should succeed");
    assert_eq!(
        every_worker
            .iter()
            .map(|worker| worker.worker_id.as_str())
            .collect::<Vec<_>>(),
        vec![
            "worker-1",
            "worker-2",
            "worker-3",
            "worker-4",
            "worker-child",
            "worker-5"
        ]
    );

    let children = storage
        .list_agent_team_child_workers("t-1", "worker-1")
        .await
        .expect("list_agent_team_child_workers should succeed");
    assert_eq!(
        children
            .iter()
            .map(|worker| worker.worker_id.as_str())
            .collect::<Vec<_>>(),
        vec!["worker-child"]
    );
    assert_eq!(children[0].depth, 1);
    assert_eq!(
        children[0].playbook_run_id.as_deref(),
        Some("playbook-run-1")
    );

    let usage = TurnUsage {
        input_tokens: 120,
        output_tokens: 45,
        total_tokens: 165,
        cost_usd: Some(0.02),
        generation_ms: Some(500),
    };
    let verification = AgentTeamVerificationResult {
        command: "cargo test -p braid-core".to_owned(),
        exit_code: Some(0),
        passed: true,
        timed_out: false,
        duration_ms: 1234,
        output_preview: "ok".to_owned(),
        log_blob_sha256: Some("abc123".to_owned()),
    };
    let verification_failed = AgentTeamVerificationResult {
        command: "cargo clippy".to_owned(),
        exit_code: Some(1),
        passed: false,
        timed_out: false,
        duration_ms: 50,
        output_preview: "warning".to_owned(),
        log_blob_sha256: None,
    };
    let patched = storage
        .update_agent_team_worker(
            "worker-2",
            &AgentTeamWorkerPatch {
                status: Some(AgentTeamWorkerStatus::Completed),
                verdict: Some(Some(AgentTeamVerdict::Approved)),
                result_summary: Some(Some("All checks passed".to_owned())),
                worktree_branch: Some(Some("agent_team/worker-2".to_owned())),
                worktree_merge_state: Some(AgentTeamWorktreeMergeState::Conflict),
                merge_conflict: Some(Some(MergeConflict {
                    target_branch: "main".to_owned(),
                    at: 999,
                })),
                usage: Some(Some(usage.clone())),
                total_usage: Some(Some(TurnUsage {
                    input_tokens: 300,
                    output_tokens: 100,
                    total_tokens: 400,
                    cost_usd: Some(0.05),
                    generation_ms: Some(900),
                })),
                changed_files: Some(vec![ToolFileChange {
                    path: "src/lib.rs".to_owned(),
                    additions: Some(10),
                    deletions: Some(2),
                    diff: Some("@@ -1,2 +1,10 @@".to_owned()),
                    is_new: Some(false),
                    edit_count: Some(1),
                }]),
                verification_results: Some(vec![verification.clone(), verification_failed]),
                tool_execution: Some(AgentTeamToolExecutionSummary {
                    failed_calls: vec![AgentTeamToolFailure {
                        tool_call_id: "call-1".to_owned(),
                        name: "mcp__braid__search".to_owned(),
                        error: "connection refused".to_owned(),
                    }],
                    evidence_count: 3,
                }),
                routing_note: Some(Some("Switched from codex to claude".to_owned())),
                review_round: Some(1),
                summarized_to_lead: Some(true),
                playbook_run_id: Some(Some("playbook-run-2".to_owned())),
                started_at: Some(Some(25)),
                finished_at: Some(Some(95)),
                ..AgentTeamWorkerPatch::default()
            },
        )
        .await
        .expect("update_agent_team_worker should succeed")
        .expect("worker-2 should be returned");
    assert_eq!(patched.status, AgentTeamWorkerStatus::Completed);
    assert_eq!(patched.verdict, Some(AgentTeamVerdict::Approved));
    assert_eq!(patched.result_summary.as_deref(), Some("All checks passed"));
    assert_eq!(
        patched.worktree_branch.as_deref(),
        Some("agent_team/worker-2")
    );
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
    assert_eq!(patched.usage, Some(usage));
    assert_eq!(
        patched.total_usage.as_ref().map(|u| u.total_tokens),
        Some(400)
    );
    assert_eq!(patched.changed_files.len(), 1);
    assert_eq!(patched.verification_results.len(), 2);
    assert_eq!(patched.verification_results[0], verification);
    assert_eq!(patched.verification_results[1].exit_code, Some(1));
    assert_eq!(patched.tool_execution.failed_calls.len(), 1);
    assert_eq!(
        patched.tool_execution.failed_calls[0].name,
        "mcp__braid__search"
    );
    assert_eq!(patched.tool_execution.evidence_count, 3);
    assert_eq!(
        patched.routing_note.as_deref(),
        Some("Switched from codex to claude")
    );
    assert_eq!(patched.review_round, 1);
    assert!(patched.summarized_to_lead);
    assert!(!patched.consumed_by_wait);
    assert_eq!(patched.playbook_run_id.as_deref(), Some("playbook-run-2"));
    assert_eq!(patched.started_at, Some(25));
    assert_eq!(patched.finished_at, Some(95));

    // Explicitly clearing nullable fields via Some(None) persists NULL.
    let cleared = storage
        .update_agent_team_worker(
            "worker-2",
            &AgentTeamWorkerPatch {
                merge_conflict: Some(None),
                error_code: Some(None),
                started_at: Some(None),
                finished_at: Some(None),
                routing_note: Some(None),
                ..AgentTeamWorkerPatch::default()
            },
        )
        .await
        .expect("clearing nullable fields should succeed")
        .expect("worker-2 should exist");
    assert_eq!(cleared.merge_conflict, None);
    assert_eq!(cleared.routing_note, None);
    assert_eq!(cleared.started_at, None);
    assert_eq!(cleared.finished_at, None);

    let consumed = storage
        .mark_agent_team_worker_consumed_by_wait("worker-2")
        .await
        .expect("mark consumed should succeed")
        .expect("worker-2 should exist");
    assert!(consumed.consumed_by_wait);

    assert!(
        storage
            .update_agent_team_worker("worker-missing", &AgentTeamWorkerPatch::default())
            .await
            .expect("missing worker patch should not error")
            .is_none()
    );

    // Append items to workers on both threads, then delete t-1 and confirm cascade cleanup.
    storage
        .append_agent_team_worker_item(
            "worker-2",
            AgentTeamWorkerItemKind::AssistantText,
            "done",
            None,
            100,
        )
        .await
        .expect("item on t-1 worker should append");
    storage
        .append_agent_team_worker_item(
            "worker-5",
            AgentTeamWorkerItemKind::AssistantText,
            "still live",
            None,
            101,
        )
        .await
        .expect("item on t-2 worker should append");

    storage
        .delete_thread("t-1")
        .await
        .expect("delete_thread should succeed");

    assert!(
        storage
            .list_agent_team_workers("t-1")
            .await
            .expect("list workers for deleted thread should succeed")
            .is_empty()
    );
    assert_eq!(
        storage
            .read_scalar_i64(
                "SELECT COUNT(*) FROM proj_agent_team_items WHERE worker_id = 'worker-2'",
            )
            .await
            .expect("count query should succeed"),
        0
    );
    assert!(
        storage
            .get_agent_team_worker("worker-5")
            .await
            .expect("sibling thread worker should remain")
            .is_some()
    );
    assert_eq!(
        storage
            .read_scalar_i64(
                "SELECT COUNT(*) FROM proj_agent_team_items WHERE worker_id = 'worker-5'",
            )
            .await
            .expect("sibling thread items should remain"),
        1
    );
}

#[tokio::test]
async fn append_agent_team_worker_item_increments_counters_and_paginates_has_more_boundaries() {
    let temp = tempfile::tempdir().expect("tempdir should exist");
    let storage = open_storage(temp.path()).await;
    let (_, workspace_id) =
        seed_project_and_threads(&storage, "/tmp/braid-agent-team-items", &["t-items"]).await;

    let worker = sample_worker(
        "worker-page",
        "t-items",
        &workspace_id,
        AgentTeamWorkerStatus::Running,
        1,
    );
    storage
        .insert_agent_team_worker(&worker)
        .await
        .expect("worker insert should succeed");

    let missing = storage
        .append_agent_team_worker_item(
            "worker-unknown",
            AgentTeamWorkerItemKind::SystemNote,
            "nope",
            None,
            1,
        )
        .await;
    assert!(matches!(missing, Err(CoreError::NotFound)));

    for index in 1..=5_i64 {
        let item = storage
            .append_agent_team_worker_item(
                "worker-page",
                if index % 2 == 0 {
                    AgentTeamWorkerItemKind::ToolCall
                } else {
                    AgentTeamWorkerItemKind::AssistantText
                },
                &format!("entry-{index}"),
                (index % 2 == 0).then_some("read_file"),
                1_000 + index,
            )
            .await
            .expect("append_agent_team_worker_item should succeed");
        assert_eq!(item.sequence, index);
        assert_eq!(item.worker_id, "worker-page");
    }

    let refreshed = storage
        .get_agent_team_worker("worker-page")
        .await
        .expect("get_agent_team_worker should succeed")
        .expect("worker should exist");
    assert_eq!(refreshed.item_count, 5);
    assert_eq!(refreshed.last_sequence, 5);

    let (page1, has_more_1) = storage
        .list_agent_team_worker_items("worker-page", 0, 2)
        .await
        .expect("page 1 should succeed");
    assert_eq!(
        page1.iter().map(|item| item.sequence).collect::<Vec<_>>(),
        vec![1, 2]
    );
    assert_eq!(page1[1].tool_name.as_deref(), Some("read_file"));
    assert!(has_more_1);

    let (page2, has_more_2) = storage
        .list_agent_team_worker_items("worker-page", 2, 2)
        .await
        .expect("page 2 should succeed");
    assert_eq!(
        page2.iter().map(|item| item.sequence).collect::<Vec<_>>(),
        vec![3, 4]
    );
    assert!(has_more_2);

    let (page3, has_more_3) = storage
        .list_agent_team_worker_items("worker-page", 4, 2)
        .await
        .expect("page 3 should succeed");
    assert_eq!(
        page3.iter().map(|item| item.sequence).collect::<Vec<_>>(),
        vec![5]
    );
    assert!(!has_more_3);

    // Exact boundary: remaining items (4, 5) equal the page limit (2) => has_more must be false.
    let (exact_page, exact_more) = storage
        .list_agent_team_worker_items("worker-page", 3, 2)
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
        .list_agent_team_worker_items("worker-page", 5, 2)
        .await
        .expect("past-end page should succeed");
    assert!(empty_page.is_empty());
    assert!(!empty_more);
}

#[tokio::test]
async fn worker_turns_store_followups_separately_and_cascade_on_delete() {
    let temp = tempfile::tempdir().expect("tempdir should exist");
    let storage = open_storage(temp.path()).await;
    let (_, workspace_id) =
        seed_project_and_threads(&storage, "/tmp/braid-worker-turns", &["t-turns"]).await;
    let worker = sample_worker(
        "worker-turns",
        "t-turns",
        &workspace_id,
        AgentTeamWorkerStatus::Running,
        10,
    );
    storage
        .insert_agent_team_worker(&worker)
        .await
        .expect("worker insert");

    let missing_worker_turn = sample_turn("turn-missing", "worker-missing", 1, 1, "ghost");
    assert!(matches!(
        storage
            .insert_agent_team_worker_turn(&missing_worker_turn)
            .await,
        Err(CoreError::NotFound)
    ));

    let mut first = sample_turn("turn-1", "worker-turns", 1, 100, "implement export");
    first.status = TurnStatus::Running;
    first.started_at = Some(110);
    first.first_token_at = Some(115);
    first.items = vec![
        TurnItem {
            item_id: "item-1".to_owned(),
            ordinal: 1,
            kind: TurnItemKind::Reasoning,
            segment_id: Some("seg-1".to_owned()),
            text: Some("thinking".to_owned()),
            tool_call_id: None,
            approval_id: None,
            subagent_id: None,
            payload: None,
            created_at: 111,
            finished_at: None,
        },
        TurnItem {
            item_id: "item-2".to_owned(),
            ordinal: 2,
            kind: TurnItemKind::ToolCall,
            segment_id: Some("seg-1".to_owned()),
            text: None,
            tool_call_id: Some("call-1".to_owned()),
            approval_id: None,
            subagent_id: None,
            payload: None,
            created_at: 112,
            finished_at: Some(120),
        },
    ];
    first.tool_calls = vec![ToolCallProgress {
        tool_call_id: "call-1".to_owned(),
        name: "edit".to_owned(),
        status: ToolCallStatus::Completed,
        output_preview: Some("ok".to_owned()),
        blob_sha256: None,
        category: None,
        title: Some("Edit file".to_owned()),
        input: Some("{\"path\":\"src/a.rs\"}".to_owned()),
        input_truncated: Some(false),
        started_at: Some(112),
        finished_at: Some(120),
        exit_code: Some(0),
        metadata: Some(ToolCallMetadata {
            files: vec![ToolFileChange {
                path: "src/a.rs".to_owned(),
                additions: Some(3),
                deletions: Some(1),
                diff: Some("+3 -1".to_owned()),
                is_new: Some(false),
                edit_count: Some(1),
            }],
            ..ToolCallMetadata::default()
        }),
    }];

    let inserted = storage
        .insert_agent_team_worker_turn(&first)
        .await
        .expect("insert worker turn");
    assert_eq!(inserted, first);
    let worker_after_first = storage
        .get_agent_team_worker("worker-turns")
        .await
        .expect("get worker")
        .expect("worker exists");
    assert_eq!(worker_after_first.turn_count, 1);

    // Plain insert refuses to overwrite an existing turn.
    assert!(matches!(
        storage.insert_agent_team_worker_turn(&first).await,
        Err(CoreError::InvalidState(_))
    ));

    // Streaming updates persist through the same turn row without bumping turn_count.
    let mut completed = first.clone();
    completed.status = TurnStatus::Completed;
    completed.assistant_message = Some("Implemented export".to_owned());
    completed.reasoning_summary = Some("Reviewed storage".to_owned());
    completed.usage = Some(TurnUsage {
        input_tokens: 50,
        output_tokens: 20,
        total_tokens: 70,
        cost_usd: Some(0.01),
        generation_ms: Some(200),
    });
    completed.finished_at = Some(200);
    let updated = storage
        .update_agent_team_worker_turn(&completed)
        .await
        .expect("update worker turn")
        .expect("turn exists");
    assert_eq!(updated, completed);
    let worker_after_update = storage
        .get_agent_team_worker("worker-turns")
        .await
        .expect("get worker")
        .expect("worker exists");
    assert_eq!(worker_after_update.turn_count, 1);

    // A follow-up creates a separate turn row and never overwrites the earlier turn.
    let mut followup = sample_turn("turn-2", "worker-turns", 2, 300, "please add tests");
    followup.status = TurnStatus::Completed;
    followup.assistant_message = Some("Added tests".to_owned());
    followup.usage = Some(TurnUsage {
        input_tokens: 20,
        output_tokens: 10,
        total_tokens: 30,
        cost_usd: Some(0.005),
        generation_ms: Some(100),
    });
    followup.started_at = Some(310);
    followup.finished_at = Some(400);
    let upserted = storage
        .upsert_agent_team_worker_turn(&followup)
        .await
        .expect("upsert followup turn");
    assert_eq!(upserted, followup);

    let turns = storage
        .list_agent_team_worker_turns("worker-turns")
        .await
        .expect("list worker turns");
    assert_eq!(
        turns
            .iter()
            .map(|turn| turn.turn_id.as_str())
            .collect::<Vec<_>>(),
        vec!["turn-1", "turn-2"]
    );
    assert_eq!(turns[0], completed, "first turn must stay intact");
    assert_eq!(turns[0].user_message.text, "implement export");
    assert_eq!(turns[1], followup);
    assert_eq!(turns[1].user_message.text, "please add tests");
    let worker_after_followup = storage
        .get_agent_team_worker("worker-turns")
        .await
        .expect("get worker")
        .expect("worker exists");
    assert_eq!(worker_after_followup.turn_count, 2);

    let fetched = storage
        .get_agent_team_worker_turn("worker-turns", "turn-1")
        .await
        .expect("get worker turn")
        .expect("turn-1 exists");
    assert_eq!(fetched, completed);
    assert!(
        storage
            .get_agent_team_worker_turn("worker-other", "turn-1")
            .await
            .expect("get wrong worker turn")
            .is_none()
    );
    assert!(
        storage
            .update_agent_team_worker_turn(&sample_turn("turn-missing", "worker-turns", 9, 1, "x"))
            .await
            .expect("update missing turn should succeed")
            .is_none()
    );

    // A turn id owned by another worker cannot be reused.
    let hijack = sample_turn("turn-1", "worker-other", 1, 1, "hijack");
    let other_worker = sample_worker(
        "worker-other",
        "t-turns",
        &workspace_id,
        AgentTeamWorkerStatus::Running,
        20,
    );
    storage
        .insert_agent_team_worker(&other_worker)
        .await
        .expect("other worker insert");
    assert!(matches!(
        storage.upsert_agent_team_worker_turn(&hijack).await,
        Err(CoreError::InvalidInput(_))
    ));

    storage
        .delete_thread("t-turns")
        .await
        .expect("delete thread cascades workers and turns");
    assert_eq!(
        storage
            .read_scalar_i64("SELECT COUNT(*) FROM proj_agent_team_worker_turns")
            .await
            .expect("turn count"),
        0
    );
    assert_eq!(
        storage
            .read_scalar_i64("SELECT COUNT(*) FROM proj_agent_team_workers")
            .await
            .expect("worker count"),
        0
    );
}

#[tokio::test]
async fn playbook_runs_persist_state_and_cascade_with_thread_delete() {
    let temp = tempfile::tempdir().expect("tempdir should exist");
    let storage = open_storage(temp.path()).await;
    let (_, _) = seed_project_and_threads(
        &storage,
        "/tmp/braid-playbook-runs",
        &["t-play-1", "t-play-2"],
    )
    .await;

    let run_a = AgentTeamPlaybookRun {
        playbook_run_id: "prun-a".to_owned(),
        thread_id: "t-play-1".to_owned(),
        playbook_id: "feature-flow".to_owned(),
        status: AgentTeamPlaybookRunStatus::Running,
        current_stage_index: 0,
        stages: vec![
            AgentTeamPlaybookStageState {
                stage_id: "scout".to_owned(),
                status: AgentTeamPlaybookStageStatus::Active,
                worker_id: Some("worker-scout".to_owned()),
                worker_ids: vec!["worker-scout".to_owned()],
                plan_artifact_id: None,
                plan_directions: Vec::new(),
                plan_scope_conflicts: Vec::new(),
                rework_count: 0,
                started_at: Some(10),
                completed_at: None,
            },
            AgentTeamPlaybookStageState {
                stage_id: "plan".to_owned(),
                status: AgentTeamPlaybookStageStatus::Pending,
                worker_id: None,
                worker_ids: Vec::new(),
                plan_artifact_id: None,
                plan_directions: Vec::new(),
                plan_scope_conflicts: Vec::new(),
                rework_count: 0,
                started_at: None,
                completed_at: None,
            },
        ],
        review_round: 0,
        review_rounds_limit: 2,
        started_at: 10,
        updated_at: 10,
        completed_at: None,
    };
    let run_b = AgentTeamPlaybookRun {
        playbook_run_id: "prun-b".to_owned(),
        thread_id: "t-play-2".to_owned(),
        playbook_id: "review-gate".to_owned(),
        status: AgentTeamPlaybookRunStatus::Running,
        current_stage_index: 0,
        stages: Vec::new(),
        review_round: 0,
        review_rounds_limit: 1,
        started_at: 20,
        updated_at: 20,
        completed_at: None,
    };
    storage
        .insert_agent_team_playbook_run(&run_a)
        .await
        .expect("insert run a");
    storage
        .insert_agent_team_playbook_run(&run_b)
        .await
        .expect("insert run b");

    assert_eq!(
        storage
            .get_agent_team_playbook_run("prun-a")
            .await
            .expect("get run a")
            .expect("run a exists"),
        run_a
    );
    let listed = storage
        .list_agent_team_playbook_runs("t-play-1")
        .await
        .expect("list runs");
    assert_eq!(listed, vec![run_a.clone()]);

    let mut advanced = run_a.clone();
    advanced.status = AgentTeamPlaybookRunStatus::WaitingGate;
    advanced.current_stage_index = 1;
    advanced.stages[0].status = AgentTeamPlaybookStageStatus::Completed;
    advanced.stages[0].completed_at = Some(50);
    advanced.stages[1].status = AgentTeamPlaybookStageStatus::WaitingGate;
    advanced.stages[1].started_at = Some(51);
    advanced.updated_at = 60;
    let updated = storage
        .update_agent_team_playbook_run(&advanced)
        .await
        .expect("update run")
        .expect("run updated");
    assert_eq!(updated, advanced);
    assert_eq!(
        storage
            .get_agent_team_playbook_run("prun-a")
            .await
            .expect("get updated run")
            .expect("run exists"),
        advanced
    );

    let mut missing = advanced.clone();
    missing.playbook_run_id = "prun-missing".to_owned();
    assert!(
        storage
            .update_agent_team_playbook_run(&missing)
            .await
            .expect("update missing run")
            .is_none()
    );
    // A run cannot be updated under the wrong thread.
    let mut wrong_thread = advanced.clone();
    wrong_thread.thread_id = "t-play-2".to_owned();
    assert!(
        storage
            .update_agent_team_playbook_run(&wrong_thread)
            .await
            .expect("wrong thread update")
            .is_none()
    );

    storage
        .delete_thread("t-play-1")
        .await
        .expect("delete thread");
    assert!(
        storage
            .get_agent_team_playbook_run("prun-a")
            .await
            .expect("get deleted run")
            .is_none()
    );
    assert!(
        storage
            .get_agent_team_playbook_run("prun-b")
            .await
            .expect("sibling run remains")
            .is_some()
    );
}

#[tokio::test]
async fn approval_worker_link_wake_source_and_subscription_snapshot_round_trip() {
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
    assert!(initial_snapshot.agent_team_workers.is_empty());
    assert!(initial_snapshot.agent_team_playbook_runs.is_empty());
    assert!(initial_snapshot.thread_artifacts.is_empty());
    assert_eq!(
        initial_snapshot.agent_team_policy,
        Some(default_policy.clone())
    );

    // Persist explicit global policy and Agent Team worker state.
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

    let worker_a = sample_worker(
        "worker-a",
        "t-snap",
        &workspace_id,
        AgentTeamWorkerStatus::Running,
        10,
    );
    let worker_b = sample_worker(
        "worker-b",
        "t-snap",
        &workspace_id,
        AgentTeamWorkerStatus::Queued,
        20,
    );
    storage
        .insert_agent_team_worker(&worker_a)
        .await
        .expect("worker-a should insert");
    storage
        .insert_agent_team_worker(&worker_b)
        .await
        .expect("worker-b should insert");

    let playbook_run = AgentTeamPlaybookRun {
        playbook_run_id: "prun-snap".to_owned(),
        thread_id: "t-snap".to_owned(),
        playbook_id: "parallel-implement".to_owned(),
        status: AgentTeamPlaybookRunStatus::Running,
        current_stage_index: 0,
        stages: vec![AgentTeamPlaybookStageState {
            stage_id: "implement".to_owned(),
            status: AgentTeamPlaybookStageStatus::Active,
            worker_id: Some("worker-a".to_owned()),
            worker_ids: vec!["worker-a".to_owned()],
            plan_artifact_id: None,
            plan_directions: Vec::new(),
            plan_scope_conflicts: Vec::new(),
            rework_count: 0,
            started_at: Some(10),
            completed_at: None,
        }],
        review_round: 0,
        review_rounds_limit: 2,
        started_at: 10,
        updated_at: 10,
        completed_at: None,
    };
    storage
        .insert_agent_team_playbook_run(&playbook_run)
        .await
        .expect("playbook run should insert");

    let artifact = storage
        .upsert_thread_artifact(
            "t-snap",
            &ThreadArtifactUpsert {
                artifact_id: None,
                path: "docs/report.md",
                title: "Report",
                kind: ThreadArtifactKind::Report,
                source: ThreadArtifactSource::AgentWorker,
                source_worker_id: Some("worker-a"),
                pinned: true,
            },
            30,
        )
        .await
        .expect("artifact should insert");

    // Seed a directed wake turn carrying the Agent Team feedback wake source and two approvals:
    // one linked to worker-a/turn-a and one plain lead approval.
    storage
        .execute_write(
            "INSERT INTO proj_turns \
             (turn_id, thread_id, ordinal, status, provider, model, user_message_json, origin, \
              wake_of_turn_id, wake_source, created_at) \
             VALUES ('turn-1', 't-snap', 1, 'waiting_approval', 'codex', 'gpt-5', \
             '{\"text\":\"check\",\"attachments\":[]}', 'directed_wake', 'turn-0', \
             'agent_team_feedback', 10)",
        )
        .await
        .expect("turn should insert");
    let turn = storage
        .get_turn("turn-1")
        .await
        .expect("get turn")
        .expect("turn exists");
    assert_eq!(
        turn.wake_source,
        Some(DirectedWakeSource::AgentTeamFeedback)
    );
    assert_eq!(
        turn.origin,
        Some(braid_protocol::domain::TurnOrigin::DirectedWake)
    );

    storage
        .execute_write(
            "INSERT INTO proj_approvals \
             (approval_id, thread_id, turn_id, agent_team_worker_id, worker_turn_id, kind, status, \
              request_json, created_at) \
             VALUES \
             ('appr-worker', 't-snap', 'turn-1', 'worker-a', 'wt-1', 'tool_approval', 'pending', \
              '{\"summary\":\"Run tests\"}', 100), \
             ('appr-lead', 't-snap', 'turn-1', NULL, NULL, 'tool_approval', 'pending', \
              '{\"summary\":\"Lead edit\"}', 101)",
        )
        .await
        .expect("approvals should insert");

    let appr_worker = storage
        .get_approval("appr-worker")
        .await
        .expect("get_approval should succeed")
        .expect("appr-worker should exist");
    assert_eq!(
        appr_worker.agent_team_worker_id.as_deref(),
        Some("worker-a")
    );

    let appr_lead = storage
        .get_approval("appr-lead")
        .await
        .expect("get_approval should succeed")
        .expect("appr-lead should exist");
    assert_eq!(appr_lead.agent_team_worker_id, None);

    let pending = storage
        .list_pending_approvals("t-snap")
        .await
        .expect("list_pending_approvals should succeed");
    assert_eq!(pending.len(), 2);
    assert_eq!(pending[0].agent_team_worker_id.as_deref(), Some("worker-a"));
    assert_eq!(pending[1].agent_team_worker_id, None);

    let snapshot = storage
        .read_thread_subscription_snapshot("t-snap", None, 0, 128, &[])
        .await
        .expect("snapshot with agent_team state should load");
    assert_eq!(snapshot.agent_team_policy, Some(custom_policy));
    assert_eq!(
        snapshot
            .agent_team_workers
            .iter()
            .map(|worker| worker.worker_id.as_str())
            .collect::<Vec<_>>(),
        vec!["worker-a", "worker-b"]
    );
    assert_eq!(snapshot.agent_team_playbook_runs, vec![playbook_run]);
    assert_eq!(snapshot.thread_artifacts, vec![artifact]);
    assert_eq!(snapshot.approvals.len(), 2);
    assert_eq!(
        snapshot.approvals[0].agent_team_worker_id.as_deref(),
        Some("worker-a")
    );
    assert_eq!(snapshot.approvals[1].agent_team_worker_id, None);
}

#[tokio::test]
async fn thread_team_mode_defaults_to_standard_and_round_trips_orchestrator() {
    let temp = tempfile::tempdir().expect("tempdir should exist");
    let storage = open_storage(temp.path()).await;
    let (_, _) =
        seed_project_and_threads(&storage, "/tmp/braid-thread-team-mode", &["t-mode"]).await;

    let thread = storage
        .get_thread("t-mode")
        .await
        .expect("get_thread should succeed")
        .expect("thread should exist");
    assert_eq!(thread.team_mode, ThreadTeamMode::Standard);

    storage
        .execute_write(
            "UPDATE proj_threads SET team_mode = 'orchestrator' WHERE thread_id = 't-mode'",
        )
        .await
        .expect("team_mode update should succeed");
    let thread = storage
        .get_thread("t-mode")
        .await
        .expect("get_thread after update should succeed")
        .expect("thread should still exist");
    assert_eq!(thread.team_mode, ThreadTeamMode::Orchestrator);
}

#[tokio::test]
async fn worker_direction_stage_progress_round_trip_via_insert_and_patch() {
    let temp = tempfile::tempdir().expect("tempdir should exist");
    let storage = open_storage(temp.path()).await;
    let (_, workspace_id) =
        seed_project_and_threads(&storage, "/tmp/braid-worker-orchestration", &["t-orch"]).await;

    let mut worker = sample_worker(
        "worker-orch",
        "t-orch",
        &workspace_id,
        AgentTeamWorkerStatus::Running,
        10,
    );
    worker.direction = Some("Audit the storage layer".to_owned());
    worker.stage_id = Some("scout".to_owned());
    worker.latest_progress = Some("reading storage.rs".to_owned());
    worker.progress_updated_at = Some(150);
    storage
        .insert_agent_team_worker(&worker)
        .await
        .expect("worker insert should succeed");

    let fetched = storage
        .get_agent_team_worker("worker-orch")
        .await
        .expect("get worker should succeed")
        .expect("worker should exist");
    assert_eq!(fetched, worker);
    assert_eq!(
        fetched.direction.as_deref(),
        Some("Audit the storage layer")
    );
    assert_eq!(fetched.stage_id.as_deref(), Some("scout"));
    assert_eq!(
        fetched.latest_progress.as_deref(),
        Some("reading storage.rs")
    );
    assert_eq!(fetched.progress_updated_at, Some(150));

    let patched = storage
        .update_agent_team_worker(
            "worker-orch",
            &AgentTeamWorkerPatch {
                direction: Some(Some("Implement migration".to_owned())),
                stage_id: Some(Some("implement".to_owned())),
                latest_progress: Some(Some("wrote 0046 migration".to_owned())),
                progress_updated_at: Some(Some(250)),
                ..AgentTeamWorkerPatch::default()
            },
        )
        .await
        .expect("worker patch should succeed")
        .expect("worker should exist");
    assert_eq!(patched.direction.as_deref(), Some("Implement migration"));
    assert_eq!(patched.stage_id.as_deref(), Some("implement"));
    assert_eq!(
        patched.latest_progress.as_deref(),
        Some("wrote 0046 migration")
    );
    assert_eq!(patched.progress_updated_at, Some(250));
    let listed = storage
        .list_agent_team_workers("t-orch")
        .await
        .expect("list workers should succeed");
    assert_eq!(listed, vec![patched.clone()]);

    let cleared = storage
        .update_agent_team_worker(
            "worker-orch",
            &AgentTeamWorkerPatch {
                direction: Some(None),
                stage_id: Some(None),
                latest_progress: Some(None),
                progress_updated_at: Some(None),
                ..AgentTeamWorkerPatch::default()
            },
        )
        .await
        .expect("worker clear patch should succeed")
        .expect("worker should exist");
    assert_eq!(cleared.direction, None);
    assert_eq!(cleared.stage_id, None);
    assert_eq!(cleared.latest_progress, None);
    assert_eq!(cleared.progress_updated_at, None);
}

#[tokio::test]
async fn worker_latest_progress_percent_persists_round_trip_and_patch() {
    let temp = tempfile::tempdir().expect("tempdir should exist");
    let storage = open_storage(temp.path()).await;
    let (_, workspace_id) =
        seed_project_and_threads(&storage, "/tmp/braid-worker-progress-percent", &["t-pct"]).await;

    let mut worker = sample_worker(
        "worker-pct",
        "t-pct",
        &workspace_id,
        AgentTeamWorkerStatus::Running,
        10,
    );
    worker.latest_progress = Some("halfway".to_owned());
    worker.latest_progress_percent = Some(42);
    worker.progress_updated_at = Some(150);
    storage
        .insert_agent_team_worker(&worker)
        .await
        .expect("worker insert should succeed");

    let fetched = storage
        .get_agent_team_worker("worker-pct")
        .await
        .expect("get worker should succeed")
        .expect("worker should exist");
    assert_eq!(fetched, worker);
    assert_eq!(fetched.latest_progress_percent, Some(42));

    let listed = storage
        .list_agent_team_workers("t-pct")
        .await
        .expect("list workers should succeed");
    assert_eq!(listed, vec![worker.clone()]);

    let patched = storage
        .update_agent_team_worker(
            "worker-pct",
            &AgentTeamWorkerPatch {
                latest_progress: Some(Some("almost done".to_owned())),
                latest_progress_percent: Some(Some(75)),
                progress_updated_at: Some(Some(250)),
                ..AgentTeamWorkerPatch::default()
            },
        )
        .await
        .expect("worker patch should succeed")
        .expect("worker should exist");
    assert_eq!(patched.latest_progress.as_deref(), Some("almost done"));
    assert_eq!(patched.latest_progress_percent, Some(75));
    assert_eq!(patched.progress_updated_at, Some(250));

    // A patch that omits latest_progress_percent preserves the stored percent.
    let preserved = storage
        .update_agent_team_worker(
            "worker-pct",
            &AgentTeamWorkerPatch {
                latest_progress: Some(Some("still working".to_owned())),
                ..AgentTeamWorkerPatch::default()
            },
        )
        .await
        .expect("worker patch should succeed")
        .expect("worker should exist");
    assert_eq!(preserved.latest_progress_percent, Some(75));

    let cleared = storage
        .update_agent_team_worker(
            "worker-pct",
            &AgentTeamWorkerPatch {
                latest_progress: Some(None),
                latest_progress_percent: Some(None),
                progress_updated_at: Some(None),
                ..AgentTeamWorkerPatch::default()
            },
        )
        .await
        .expect("worker clear patch should succeed")
        .expect("worker should exist");
    assert_eq!(cleared.latest_progress, None);
    assert_eq!(cleared.latest_progress_percent, None);
    assert_eq!(cleared.progress_updated_at, None);

    // Out-of-range stored values are rejected on decode instead of silently truncating.
    storage
        .execute_write(
            "UPDATE proj_agent_team_workers SET latest_progress_percent = 150 \
             WHERE worker_id = 'worker-pct'",
        )
        .await
        .expect("raw percent write should succeed");
    let error = storage
        .get_agent_team_worker("worker-pct")
        .await
        .expect_err("out-of-range percent must fail decode");
    assert!(
        error.to_string().contains("latest_progress_percent"),
        "unexpected decode error: {error}"
    );
}

#[tokio::test]
async fn pending_decision_tracks_newest_pending_and_clears_on_resolve() {
    let temp = tempfile::tempdir().expect("tempdir should exist");
    let storage = open_storage(temp.path()).await;
    let (_, workspace_id) =
        seed_project_and_threads(&storage, "/tmp/braid-pending-decision", &["t-pend"]).await;
    let worker = sample_worker(
        "worker-pend",
        "t-pend",
        &workspace_id,
        AgentTeamWorkerStatus::WaitingDecision,
        10,
    );
    storage
        .insert_agent_team_worker(&worker)
        .await
        .expect("worker insert should succeed");

    let fetched = storage
        .get_agent_team_worker("worker-pend")
        .await
        .expect("get worker should succeed")
        .expect("worker should exist");
    assert_eq!(fetched.pending_decision, None);

    let first = AgentTeamWorkerDecision {
        decision_id: "dec-1".to_owned(),
        worker_id: "worker-pend".to_owned(),
        parent_thread_id: "t-pend".to_owned(),
        turn_ordinal: 1,
        question: "Use SQLite or JSON storage?".to_owned(),
        options: vec!["sqlite".to_owned(), "json".to_owned()],
        recommended_option: Some("sqlite".to_owned()),
        impact: Some("Affects persistence".to_owned()),
        status: AgentTeamWorkerDecisionStatus::Pending,
        answer_text: None,
        answered_by: None,
        created_at: 100,
        resolved_at: None,
    };
    storage
        .insert_agent_team_worker_decision(&first)
        .await
        .expect("first decision insert should succeed");
    let fetched = storage
        .get_agent_team_worker("worker-pend")
        .await
        .expect("get worker should succeed")
        .expect("worker should exist");
    assert_eq!(fetched.pending_decision, Some(first.clone()));

    let second = AgentTeamWorkerDecision {
        decision_id: "dec-2".to_owned(),
        worker_id: "worker-pend".to_owned(),
        parent_thread_id: "t-pend".to_owned(),
        turn_ordinal: 2,
        question: "Keep migration additive?".to_owned(),
        options: Vec::new(),
        recommended_option: None,
        impact: None,
        status: AgentTeamWorkerDecisionStatus::Pending,
        answer_text: None,
        answered_by: None,
        created_at: 200,
        resolved_at: None,
    };
    storage
        .insert_agent_team_worker_decision(&second)
        .await
        .expect("second decision insert should succeed");
    let fetched = storage
        .get_agent_team_worker("worker-pend")
        .await
        .expect("get worker should succeed")
        .expect("worker should exist");
    assert_eq!(
        fetched
            .pending_decision
            .as_ref()
            .map(|decision| decision.decision_id.as_str()),
        Some("dec-2")
    );

    // A non-pending decision never becomes the pending decision.
    let answered = AgentTeamWorkerDecision {
        decision_id: "dec-3".to_owned(),
        worker_id: "worker-pend".to_owned(),
        parent_thread_id: "t-pend".to_owned(),
        turn_ordinal: 3,
        question: "Already answered?".to_owned(),
        options: Vec::new(),
        recommended_option: None,
        impact: None,
        status: AgentTeamWorkerDecisionStatus::Cancelled,
        answer_text: Some("cancelled".to_owned()),
        answered_by: Some("leader".to_owned()),
        created_at: 300,
        resolved_at: Some(301),
    };
    storage
        .insert_agent_team_worker_decision(&answered)
        .await
        .expect("cancelled decision insert should succeed");
    let fetched = storage
        .get_agent_team_worker("worker-pend")
        .await
        .expect("get worker should succeed")
        .expect("worker should exist");
    assert_eq!(
        fetched
            .pending_decision
            .as_ref()
            .map(|decision| decision.decision_id.as_str()),
        Some("dec-2")
    );

    let resolved_second = storage
        .resolve_agent_team_worker_decision(
            "dec-2",
            AgentTeamWorkerDecisionStatus::AnsweredByLeader,
            Some("Yes, fully additive"),
            Some("orchestrator"),
            400,
        )
        .await
        .expect("resolve second decision should succeed")
        .expect("second decision should exist");
    assert_eq!(
        resolved_second.status,
        AgentTeamWorkerDecisionStatus::AnsweredByLeader
    );
    assert_eq!(
        resolved_second.answer_text.as_deref(),
        Some("Yes, fully additive")
    );
    assert_eq!(resolved_second.answered_by.as_deref(), Some("orchestrator"));
    assert_eq!(resolved_second.resolved_at, Some(400));

    let fetched = storage
        .get_agent_team_worker("worker-pend")
        .await
        .expect("get worker should succeed")
        .expect("worker should exist");
    assert_eq!(fetched.pending_decision, Some(first.clone()));

    storage
        .resolve_agent_team_worker_decision(
            "dec-1",
            AgentTeamWorkerDecisionStatus::AnsweredByUser,
            Some("sqlite"),
            Some("user"),
            500,
        )
        .await
        .expect("resolve first decision should succeed")
        .expect("first decision should exist");
    let fetched = storage
        .get_agent_team_worker("worker-pend")
        .await
        .expect("get worker should succeed")
        .expect("worker should exist");
    assert_eq!(fetched.pending_decision, None);
}

#[tokio::test]
async fn worker_decisions_crud_resolve_and_lists_per_worker_and_thread() {
    let temp = tempfile::tempdir().expect("tempdir should exist");
    let storage = open_storage(temp.path()).await;
    let (_, workspace_id) = seed_project_and_threads(
        &storage,
        "/tmp/braid-worker-decisions",
        &["t-dec", "t-dec-2"],
    )
    .await;
    let worker_a = sample_worker(
        "worker-dec-a",
        "t-dec",
        &workspace_id,
        AgentTeamWorkerStatus::WaitingDecision,
        10,
    );
    let worker_b = sample_worker(
        "worker-dec-b",
        "t-dec",
        &workspace_id,
        AgentTeamWorkerStatus::WaitingDecision,
        20,
    );
    let worker_out = sample_worker(
        "worker-dec-out",
        "t-dec-2",
        &workspace_id,
        AgentTeamWorkerStatus::Running,
        30,
    );
    for worker in [&worker_a, &worker_b, &worker_out] {
        storage
            .insert_agent_team_worker(worker)
            .await
            .expect("worker insert should succeed");
    }

    let decision = |decision_id: &str, worker_id: &str, thread_id: &str, created_at: i64| {
        AgentTeamWorkerDecision {
            decision_id: decision_id.to_owned(),
            worker_id: worker_id.to_owned(),
            parent_thread_id: thread_id.to_owned(),
            turn_ordinal: 1,
            question: format!("Question {decision_id}"),
            options: vec!["yes".to_owned(), "no".to_owned()],
            recommended_option: Some("yes".to_owned()),
            impact: Some("medium".to_owned()),
            status: AgentTeamWorkerDecisionStatus::Pending,
            answer_text: None,
            answered_by: None,
            created_at,
            resolved_at: None,
        }
    };
    let dec_1 = decision("dec-1", "worker-dec-a", "t-dec", 10);
    let dec_2 = decision("dec-2", "worker-dec-a", "t-dec", 20);
    let dec_3 = decision("dec-3", "worker-dec-b", "t-dec", 15);
    let dec_out = decision("dec-out", "worker-dec-out", "t-dec-2", 12);

    let missing_worker = AgentTeamWorkerDecision {
        decision_id: "dec-ghost".to_owned(),
        worker_id: "worker-ghost".to_owned(),
        parent_thread_id: "t-dec".to_owned(),
        ..dec_1.clone()
    };
    assert!(matches!(
        storage
            .insert_agent_team_worker_decision(&missing_worker)
            .await,
        Err(CoreError::NotFound)
    ));

    let inserted = storage
        .insert_agent_team_worker_decision(&dec_1)
        .await
        .expect("dec-1 insert should succeed");
    assert_eq!(inserted, dec_1);
    assert!(matches!(
        storage.insert_agent_team_worker_decision(&dec_1).await,
        Err(CoreError::InvalidState(_))
    ));
    storage
        .insert_agent_team_worker_decision(&dec_2)
        .await
        .expect("dec-2 insert should succeed");
    storage
        .insert_agent_team_worker_decision(&dec_3)
        .await
        .expect("dec-3 insert should succeed");
    storage
        .insert_agent_team_worker_decision(&dec_out)
        .await
        .expect("dec-out insert should succeed");

    assert_eq!(
        storage
            .get_agent_team_worker_decision("dec-1")
            .await
            .expect("get decision should succeed"),
        Some(dec_1.clone())
    );
    assert_eq!(
        storage
            .get_agent_team_worker_decision("dec-missing")
            .await
            .expect("get missing decision should succeed"),
        None
    );

    let for_worker_a = storage
        .list_agent_team_worker_decisions("worker-dec-a")
        .await
        .expect("list worker decisions should succeed");
    assert_eq!(
        for_worker_a
            .iter()
            .map(|decision| decision.decision_id.as_str())
            .collect::<Vec<_>>(),
        vec!["dec-1", "dec-2"]
    );
    assert_eq!(for_worker_a, vec![dec_1.clone(), dec_2.clone()]);

    let for_thread = storage
        .list_agent_team_thread_worker_decisions("t-dec")
        .await
        .expect("list thread decisions should succeed");
    assert_eq!(
        for_thread
            .iter()
            .map(|decision| decision.decision_id.as_str())
            .collect::<Vec<_>>(),
        vec!["dec-1", "dec-3", "dec-2"]
    );
    let for_other_thread = storage
        .list_agent_team_thread_worker_decisions("t-dec-2")
        .await
        .expect("list other thread decisions should succeed");
    assert_eq!(for_other_thread, vec![dec_out.clone()]);

    let pending_a = storage
        .list_agent_team_pending_worker_decisions("worker-dec-a")
        .await
        .expect("pending decisions should load");
    assert_eq!(
        pending_a
            .iter()
            .map(|decision| decision.decision_id.as_str())
            .collect::<Vec<_>>(),
        vec!["dec-1", "dec-2"]
    );

    let resolved = storage
        .resolve_agent_team_worker_decision(
            "dec-2",
            AgentTeamWorkerDecisionStatus::AnsweredByLeader,
            Some("yes"),
            Some("leader-1"),
            900,
        )
        .await
        .expect("resolve decision should succeed")
        .expect("dec-2 should exist");
    assert_eq!(resolved.decision_id, "dec-2");
    assert_eq!(
        resolved.status,
        AgentTeamWorkerDecisionStatus::AnsweredByLeader
    );
    assert_eq!(resolved.answer_text.as_deref(), Some("yes"));
    assert_eq!(resolved.answered_by.as_deref(), Some("leader-1"));
    assert_eq!(resolved.resolved_at, Some(900));
    assert_eq!(
        storage
            .get_agent_team_worker_decision("dec-2")
            .await
            .expect("get resolved decision should succeed"),
        Some(resolved.clone())
    );
    let pending_a = storage
        .list_agent_team_pending_worker_decisions("worker-dec-a")
        .await
        .expect("pending decisions after resolve should load");
    assert_eq!(
        pending_a
            .iter()
            .map(|decision| decision.decision_id.as_str())
            .collect::<Vec<_>>(),
        vec!["dec-1"]
    );
    let all_for_worker_a = storage
        .list_agent_team_worker_decisions("worker-dec-a")
        .await
        .expect("all worker decisions after resolve should load");
    assert_eq!(
        all_for_worker_a
            .iter()
            .map(|decision| decision.decision_id.as_str())
            .collect::<Vec<_>>(),
        vec!["dec-1", "dec-2"]
    );
    assert_eq!(all_for_worker_a[1], resolved);

    assert_eq!(
        storage
            .resolve_agent_team_worker_decision(
                "dec-missing",
                AgentTeamWorkerDecisionStatus::AnsweredByLeader,
                Some("n/a"),
                Some("leader-1"),
                901,
            )
            .await
            .expect("resolve missing decision should succeed"),
        None
    );
}

#[tokio::test]
async fn worker_events_crud_and_lists_per_worker_and_thread() {
    let temp = tempfile::tempdir().expect("tempdir should exist");
    let storage = open_storage(temp.path()).await;
    let (_, workspace_id) =
        seed_project_and_threads(&storage, "/tmp/braid-worker-events", &["t-ev", "t-ev-2"]).await;
    let worker_a = sample_worker(
        "worker-ev-a",
        "t-ev",
        &workspace_id,
        AgentTeamWorkerStatus::Running,
        10,
    );
    let worker_b = sample_worker(
        "worker-ev-b",
        "t-ev",
        &workspace_id,
        AgentTeamWorkerStatus::Running,
        20,
    );
    let worker_out = sample_worker(
        "worker-ev-out",
        "t-ev-2",
        &workspace_id,
        AgentTeamWorkerStatus::Running,
        30,
    );
    for worker in [&worker_a, &worker_b, &worker_out] {
        storage
            .insert_agent_team_worker(worker)
            .await
            .expect("worker insert should succeed");
    }

    let ev_1 = AgentTeamWorkerEvent {
        event_id: "ev-1".to_owned(),
        worker_id: "worker-ev-a".to_owned(),
        parent_thread_id: "t-ev".to_owned(),
        kind: AgentTeamWorkerEventKind::Progress,
        summary: "Scanned 12 files".to_owned(),
        percent: Some(25),
        payload: Some(serde_json::json!({"step": "scan"})),
        created_at: 10,
    };
    let ev_2 = AgentTeamWorkerEvent {
        event_id: "ev-2".to_owned(),
        worker_id: "worker-ev-a".to_owned(),
        parent_thread_id: "t-ev".to_owned(),
        kind: AgentTeamWorkerEventKind::DecisionRequested,
        summary: "Need a decision".to_owned(),
        percent: None,
        payload: None,
        created_at: 20,
    };
    let ev_3 = AgentTeamWorkerEvent {
        event_id: "ev-3".to_owned(),
        worker_id: "worker-ev-b".to_owned(),
        parent_thread_id: "t-ev".to_owned(),
        kind: AgentTeamWorkerEventKind::LeaderReply,
        summary: "Proceed with plan".to_owned(),
        percent: Some(100),
        payload: Some(serde_json::json!({"answer": "yes"})),
        created_at: 15,
    };
    let ev_out = AgentTeamWorkerEvent {
        event_id: "ev-out".to_owned(),
        worker_id: "worker-ev-out".to_owned(),
        parent_thread_id: "t-ev-2".to_owned(),
        kind: AgentTeamWorkerEventKind::DecisionAnswered,
        summary: "Answered".to_owned(),
        percent: None,
        payload: None,
        created_at: 12,
    };

    let missing_worker = AgentTeamWorkerEvent {
        event_id: "ev-ghost".to_owned(),
        worker_id: "worker-ghost".to_owned(),
        parent_thread_id: "t-ev".to_owned(),
        ..ev_1.clone()
    };
    assert!(matches!(
        storage
            .insert_agent_team_worker_event(&missing_worker)
            .await,
        Err(CoreError::NotFound)
    ));

    let inserted_1 = storage
        .insert_agent_team_worker_event(&ev_1)
        .await
        .expect("ev-1 insert should succeed");
    assert_eq!(inserted_1, ev_1);
    assert!(matches!(
        storage.insert_agent_team_worker_event(&ev_1).await,
        Err(CoreError::InvalidState(_))
    ));
    let inserted_2 = storage
        .insert_agent_team_worker_event(&ev_2)
        .await
        .expect("ev-2 insert should succeed");
    assert_eq!(inserted_2.event_id, "ev-2");
    assert_eq!(inserted_2.kind, AgentTeamWorkerEventKind::DecisionRequested);
    assert_eq!(inserted_2.percent, None);
    assert_eq!(inserted_2.payload, Some(serde_json::json!({})));
    storage
        .insert_agent_team_worker_event(&ev_3)
        .await
        .expect("ev-3 insert should succeed");
    storage
        .insert_agent_team_worker_event(&ev_out)
        .await
        .expect("ev-out insert should succeed");

    let worker_events = storage
        .list_agent_team_worker_events("worker-ev-a")
        .await
        .expect("list worker events should succeed");
    assert_eq!(
        worker_events
            .iter()
            .map(|event| event.event_id.as_str())
            .collect::<Vec<_>>(),
        vec!["ev-1", "ev-2"]
    );
    assert_eq!(worker_events[0], ev_1);
    assert_eq!(worker_events[1], inserted_2);

    let thread_events = storage
        .list_agent_team_thread_worker_events("t-ev")
        .await
        .expect("list thread events should succeed");
    assert_eq!(
        thread_events
            .iter()
            .map(|event| event.event_id.as_str())
            .collect::<Vec<_>>(),
        vec!["ev-1", "ev-3", "ev-2"]
    );
    assert_eq!(thread_events[1], ev_3);
    assert_eq!(
        storage
            .list_agent_team_thread_worker_events("t-ev-2")
            .await
            .expect("list other thread events should succeed")
            .len(),
        1
    );
}

#[tokio::test]
async fn worker_decisions_and_events_cascade_with_thread_delete() {
    let temp = tempfile::tempdir().expect("tempdir should exist");
    let storage = open_storage(temp.path()).await;
    let (_, workspace_id) = seed_project_and_threads(
        &storage,
        "/tmp/braid-worker-cascade",
        &["t-cas-1", "t-cas-2"],
    )
    .await;
    let worker_1 = sample_worker(
        "worker-cas-1",
        "t-cas-1",
        &workspace_id,
        AgentTeamWorkerStatus::WaitingDecision,
        10,
    );
    let worker_2 = sample_worker(
        "worker-cas-2",
        "t-cas-2",
        &workspace_id,
        AgentTeamWorkerStatus::WaitingDecision,
        20,
    );
    for worker in [&worker_1, &worker_2] {
        storage
            .insert_agent_team_worker(worker)
            .await
            .expect("worker insert should succeed");
    }
    for (index, worker) in [&worker_1, &worker_2].iter().enumerate() {
        let created_at = 100 + index as i64;
        storage
            .insert_agent_team_worker_decision(&AgentTeamWorkerDecision {
                decision_id: format!("dec-cas-{index}"),
                worker_id: worker.worker_id.clone(),
                parent_thread_id: worker.parent_thread_id.clone(),
                turn_ordinal: 1,
                question: "Continue?".to_owned(),
                options: vec!["yes".to_owned()],
                recommended_option: None,
                impact: None,
                status: AgentTeamWorkerDecisionStatus::Pending,
                answer_text: None,
                answered_by: None,
                created_at,
                resolved_at: None,
            })
            .await
            .expect("decision insert should succeed");
        storage
            .insert_agent_team_worker_event(&AgentTeamWorkerEvent {
                event_id: format!("ev-cas-{index}"),
                worker_id: worker.worker_id.clone(),
                parent_thread_id: worker.parent_thread_id.clone(),
                kind: AgentTeamWorkerEventKind::Progress,
                summary: "progress".to_owned(),
                percent: None,
                payload: None,
                created_at,
            })
            .await
            .expect("event insert should succeed");
    }

    storage
        .delete_thread("t-cas-1")
        .await
        .expect("delete_thread should succeed");

    assert!(
        storage
            .list_agent_team_worker_decisions("worker-cas-1")
            .await
            .expect("list deleted worker decisions should succeed")
            .is_empty()
    );
    assert!(
        storage
            .list_agent_team_thread_worker_decisions("t-cas-1")
            .await
            .expect("list deleted thread decisions should succeed")
            .is_empty()
    );
    assert!(
        storage
            .list_agent_team_worker_events("worker-cas-1")
            .await
            .expect("list deleted worker events should succeed")
            .is_empty()
    );
    assert!(
        storage
            .list_agent_team_thread_worker_events("t-cas-1")
            .await
            .expect("list deleted thread events should succeed")
            .is_empty()
    );
    assert_eq!(
        storage
            .list_agent_team_worker_decisions("worker-cas-2")
            .await
            .expect("sibling worker decisions should remain")
            .len(),
        1
    );
    assert_eq!(
        storage
            .list_agent_team_worker_events("worker-cas-2")
            .await
            .expect("sibling worker events should remain")
            .len(),
        1
    );
    assert_eq!(
        storage
            .list_agent_team_thread_worker_decisions("t-cas-2")
            .await
            .expect("sibling thread decisions should remain")
            .len(),
        1
    );
    assert_eq!(
        storage
            .list_agent_team_thread_worker_events("t-cas-2")
            .await
            .expect("sibling thread events should remain")
            .len(),
        1
    );
}

#[tokio::test]
async fn worker_nonce_round_trip_is_preserved_by_patch_and_missing_worker_is_not_found() {
    let temp = tempfile::tempdir().expect("tempdir should exist");
    let storage = open_storage(temp.path()).await;
    let (_, workspace_id) =
        seed_project_and_threads(&storage, "/tmp/braid-worker-nonce", &["t-nonce"]).await;

    assert!(matches!(
        storage.get_agent_team_worker_nonce("worker-missing").await,
        Err(CoreError::NotFound)
    ));
    assert!(matches!(
        storage
            .set_agent_team_worker_nonce("worker-missing", Some("nonce-0"))
            .await,
        Err(CoreError::NotFound)
    ));

    let worker = sample_worker(
        "worker-nonce",
        "t-nonce",
        &workspace_id,
        AgentTeamWorkerStatus::Running,
        10,
    );
    storage
        .insert_agent_team_worker(&worker)
        .await
        .expect("worker insert should succeed");
    assert_eq!(
        storage
            .get_agent_team_worker_nonce("worker-nonce")
            .await
            .expect("initial nonce read should succeed"),
        None
    );

    storage
        .set_agent_team_worker_nonce("worker-nonce", Some("nonce-1"))
        .await
        .expect("set nonce should succeed");
    assert_eq!(
        storage
            .get_agent_team_worker_nonce("worker-nonce")
            .await
            .expect("nonce read should succeed"),
        Some("nonce-1".to_owned())
    );

    storage
        .update_agent_team_worker(
            "worker-nonce",
            &AgentTeamWorkerPatch {
                latest_progress: Some(Some("working".to_owned())),
                ..AgentTeamWorkerPatch::default()
            },
        )
        .await
        .expect("worker patch should succeed")
        .expect("worker should exist");
    assert_eq!(
        storage
            .get_agent_team_worker_nonce("worker-nonce")
            .await
            .expect("nonce after patch should load"),
        Some("nonce-1".to_owned())
    );

    storage
        .set_agent_team_worker_nonce("worker-nonce", None)
        .await
        .expect("clear nonce should succeed");
    assert_eq!(
        storage
            .get_agent_team_worker_nonce("worker-nonce")
            .await
            .expect("cleared nonce read should succeed"),
        None
    );

    let generated_first = braid_core::storage::agent_team::generate_agent_team_worker_nonce();
    let generated_second = braid_core::storage::agent_team::generate_agent_team_worker_nonce();
    assert_eq!(generated_first.len(), 32);
    assert_ne!(generated_first, generated_second);

    let ensured = storage
        .ensure_agent_team_worker_nonce("worker-nonce")
        .await
        .expect("ensure nonce should generate one");
    assert_eq!(ensured.len(), 32);
    assert_eq!(
        storage
            .get_agent_team_worker_nonce("worker-nonce")
            .await
            .expect("ensured nonce read should succeed"),
        Some(ensured.clone())
    );
    assert_eq!(
        storage
            .ensure_agent_team_worker_nonce("worker-nonce")
            .await
            .expect("second ensure should reuse the stored nonce"),
        ensured
    );
}
