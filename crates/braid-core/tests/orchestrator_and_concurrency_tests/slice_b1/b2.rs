use super::*;

// REQ-002 / AC-003: one deduped create_checkpoint effect per completed turn on a worktree.
#[tokio::test]
async fn b2_completed_turn_enqueues_and_runs_create_checkpoint() {
    let rig = PortsRig::new(caps(true, true, true), None).await;
    rig.ports.b2_attach(rig.storage.clone());
    let thread = "b2-cp-thread";
    add_thread(&rig.storage, &rig.pid, &rig.wt_ws, thread).await;
    let mut subscription = rig
        .handle
        .bus()
        .open_subscription(&rig.storage, thread, 0)
        .await
        .expect("subscribe checkpoint thread");
    let response = rig
        .submit(
            "b2-cp-message",
            message(
                thread,
                "capture me",
                DispatchMode::StartImmediately,
                DeliveryIntent::Auto,
                None,
                None,
                None,
            ),
        )
        .await;
    assert_eq!(response.status, CommandStatus::Accepted);
    let turn_id = response.data["turn_id"]
        .as_str()
        .expect("turn id")
        .to_owned();
    assert!(wait_status(&rig.storage, &turn_id, TurnStatus::Completed).await);

    let effects = b2_outbox_rows(&rig.storage, "create_checkpoint").await;
    assert_eq!(effects.len(), 1, "exactly one checkpoint effect per turn");
    assert_eq!(effects[0].1.as_deref(), Some(turn_id.as_str()));
    b2_drive_outbox(&rig.handle, 6).await;

    let calls = rig.ports.b2_calls().created;
    assert_eq!(calls.len(), 1, "outbox must call the Git port once");
    assert_eq!(calls[0].thread_id, thread);
    assert_eq!(calls[0].project_id, rig.pid);
    assert_eq!(calls[0].worktree_path, rig._dir.path().join("worktree"));
    let checkpoint = rig
        .storage
        .get_turn(&turn_id)
        .await
        .expect("turn")
        .expect("exists")
        .checkpoint_id
        .expect("turn checkpoint link");
    let row = rig
        .storage
        .get_checkpoint(&checkpoint)
        .await
        .expect("checkpoint")
        .expect("persisted");
    assert_eq!(row.kind, CheckpointKind::Turn);
    assert_eq!(row.thread_id, thread);
    let envelope = recv_event(&mut subscription.rx, |event| {
        matches!(&event.event, ServerEvent::CheckpointCreated { .. })
    })
    .await;
    assert!(
        matches!(&envelope.event, ServerEvent::CheckpointCreated { checkpoint }
                if checkpoint.checkpoint_id == row.checkpoint_id)
    );
    rig.handle.shutdown().await;
}

// REQ-002 / AC-004: skipped paths persist and surface as a system warning without failing a turn.
#[tokio::test]
async fn b2_checkpoint_skipped_files_persist_and_emit_warning() {
    let rig = PortsRig::new(caps(true, true, true), None).await;
    rig.ports.b2_attach(rig.storage.clone());
    rig.ports.b2_set_skipped(&["large.bin", "nested/.git"]);
    let thread = "b2-skipped-thread";
    add_thread(&rig.storage, &rig.pid, &rig.wt_ws, thread).await;
    let mut subscription = rig
        .handle
        .bus()
        .open_subscription(&rig.storage, thread, 0)
        .await
        .expect("subscribe skipped thread");
    let response = rig
        .submit(
            "b2-skipped-message",
            message(
                thread,
                "skipped files",
                DispatchMode::StartImmediately,
                DeliveryIntent::Auto,
                None,
                None,
                None,
            ),
        )
        .await;
    assert_eq!(response.status, CommandStatus::Accepted);
    let turn_id = response.data["turn_id"]
        .as_str()
        .expect("turn id")
        .to_owned();
    assert!(wait_status(&rig.storage, &turn_id, TurnStatus::Completed).await);
    b2_drive_outbox(&rig.handle, 6).await;

    let envelope = recv_event(&mut subscription.rx, |event| {
        matches!(&event.event, ServerEvent::Activity { activity }
                if activity.kind == ActivityKind::CheckpointSkippedFilesWarning)
    })
    .await;
    let ServerEvent::Activity { activity } = &envelope.event else {
        panic!("expected skipped-files activity");
    };
    for path in ["large.bin", "nested/.git"] {
        assert!(
            serde_json::to_string(&activity.payload)
                .expect("payload json")
                .contains(path),
            "warning must name {path}"
        );
    }
    let checkpoint = rig
        .storage
        .get_turn(&turn_id)
        .await
        .expect("turn")
        .expect("exists")
        .checkpoint_id
        .expect("checkpoint link");
    let row = rig
        .storage
        .get_checkpoint(&checkpoint)
        .await
        .expect("checkpoint")
        .expect("row");
    assert_eq!(
        serde_json::from_str::<Vec<String>>(&row.skipped_files_json).expect("skipped json"),
        vec!["large.bin", "nested/.git"]
    );
    rig.handle.shutdown().await;
}

// REQ-002 / AC-004: GC prunes only old high-rank turns and the earlier pre_rollback row.
#[tokio::test]
async fn b2_gc_prunes_exact_predicate_and_skips_active_thread() {
    let rig = PortsRig::new(caps(true, true, true), None).await;
    rig.ports.b2_attach(rig.storage.clone());
    let thread = "b2-gc-thread";
    let busy_thread = "b2-gc-busy";
    add_thread(&rig.storage, &rig.pid, &rig.wt_ws, thread).await;
    add_thread(&rig.storage, &rig.pid, &rig.wt_ws, busy_thread).await;
    let day = 24 * 60 * 60 * 1_000;
    let now = now_ms();
    for index in 0..55 {
        let turn_id = format!("b2-gc-turn-{index}");
        let created = if index >= 52 {
            // Ranks 53..=55 are 8/9/10 days old, past the seven-day window; ranks 51..=52 stay fresh.
            now - (8 + (index - 52) as i64) * day
        } else if index == 50 {
            now - 2 * day
        } else if index == 51 {
            now - 3 * day
        } else {
            now - index as i64 * 1_000
        };
        insert_turn(
            &rig.storage,
            thread,
            &turn_id,
            index as i64 + 1,
            TurnStatus::Completed,
            None,
            None,
            "gc",
            &[],
        )
        .await;
        let checkpoint = format!("b2-gc-cp-{index}");
        b2_seed_checkpoint(
            &rig.storage,
            &checkpoint,
            thread,
            &turn_id,
            "turn",
            created,
            &[],
            None,
        )
        .await;
        b2_link_turn_checkpoint(&rig.storage, &turn_id, &checkpoint).await;
    }
    b2_seed_checkpoint(
        &rig.storage,
        "b2-gc-pr-old",
        thread,
        "b2-gc-turn-0",
        "pre_rollback",
        now - 2 * day,
        &[],
        Some(55),
    )
    .await;
    b2_seed_checkpoint(
        &rig.storage,
        "b2-gc-pr-new",
        thread,
        "b2-gc-turn-0",
        "pre_rollback",
        now - 2 * day,
        &[],
        Some(55),
    )
    .await;
    insert_turn(
        &rig.storage,
        busy_thread,
        "b2-gc-active",
        1,
        TurnStatus::Running,
        None,
        None,
        "busy",
        &[],
    )
    .await;
    b2_seed_checkpoint(
        &rig.storage,
        "b2-gc-busy-1",
        busy_thread,
        "b2-gc-active",
        "pre_rollback",
        now - 3 * day,
        &[],
        Some(1),
    )
    .await;
    b2_seed_checkpoint(
        &rig.storage,
        "b2-gc-busy-2",
        busy_thread,
        "b2-gc-active",
        "pre_rollback",
        now - 3 * day,
        &[],
        Some(1),
    )
    .await;
    b2_seed_gc_effect(&rig.storage, "b2-gc-effect", thread).await;

    for _ in 0..20 {
        rig.handle.run_outbox_once().await.expect("gc effect");
        if rig.ports.b2_calls().deleted.len() >= 4 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let deleted = rig.ports.b2_calls().deleted;
    let mut pruned: Vec<String> = deleted
        .iter()
        .map(|(request, present)| {
            assert!(*present, "ref deletion must precede row deletion");
            request.git_ref.rsplit('/').next().expect("id").to_owned()
        })
        .collect();
    pruned.sort();
    assert_eq!(
        pruned,
        vec![
            "b2-gc-cp-52".to_owned(),
            "b2-gc-cp-53".to_owned(),
            "b2-gc-cp-54".to_owned(),
            "b2-gc-pr-old".to_owned()
        ]
    );
    for id in ["b2-gc-cp-52", "b2-gc-cp-53", "b2-gc-cp-54", "b2-gc-pr-old"] {
        assert!(
            rig.storage
                .get_checkpoint(id)
                .await
                .expect("lookup")
                .is_none()
        );
    }
    assert!(
        rig.storage
            .get_checkpoint("b2-gc-pr-new")
            .await
            .expect("lookup")
            .is_some()
    );
    assert!(
        rig.storage
            .get_checkpoint("b2-gc-busy-1")
            .await
            .expect("lookup")
            .is_some()
    );
    assert!(
        rig.storage
            .get_checkpoint("b2-gc-busy-2")
            .await
            .expect("lookup")
            .is_some()
    );
    for index in 52..55 {
        let turn_id = format!("b2-gc-turn-{index}");
        assert_eq!(
            rig.storage
                .get_turn(&turn_id)
                .await
                .expect("turn")
                .expect("exists")
                .checkpoint_id,
            None
        );
    }
    rig.handle.shutdown().await;
}

// REQ-003 / AC-005, AC-006: thread and target pre-flight guards precede any mutation.
#[tokio::test]
async fn b2_restore_preflight_rejects_missing_busy_and_bad_targets() {
    let rig = PortsRig::new(caps(true, true, true), None).await;
    let thread = "b2-guard-thread";
    let other = "b2-guard-other";
    add_thread(&rig.storage, &rig.pid, &rig.main_ws, thread).await;
    add_thread(&rig.storage, &rig.pid, &rig.main_ws, other).await;
    insert_turn(
        &rig.storage,
        thread,
        "b2-guard-target",
        1,
        TurnStatus::Completed,
        None,
        None,
        "target",
        &[],
    )
    .await;
    insert_turn(
        &rig.storage,
        thread,
        "b2-guard-running",
        2,
        TurnStatus::Running,
        None,
        None,
        "running",
        &[],
    )
    .await;
    insert_turn(
        &rig.storage,
        other,
        "b2-guard-foreign",
        1,
        TurnStatus::Completed,
        None,
        None,
        "foreign",
        &[],
    )
    .await;
    let mode = RestoreMode::ConversationOnly;
    assert_code(
        &rig.submit(
            "b2-guard-missing-thread",
            b2_restore_command("no-thread", "b2-guard-target", mode, None, false),
        )
        .await,
        ErrorCode::NotFound,
    );
    assert_code(
        &rig.submit(
            "b2-guard-busy",
            b2_restore_command(thread, "b2-guard-target", mode, None, false),
        )
        .await,
        ErrorCode::InvalidState,
    );
    set_turn_status(&rig.storage, "b2-guard-running", TurnStatus::Queued).await;
    assert_code(
        &rig.submit(
            "b2-guard-queued",
            b2_restore_command(thread, "b2-guard-target", mode, None, false),
        )
        .await,
        ErrorCode::InvalidState,
    );
    set_turn_status(&rig.storage, "b2-guard-running", TurnStatus::Completed).await;
    assert_code(
        &rig.submit(
            "b2-guard-missing-turn",
            b2_restore_command(thread, "no-turn", mode, None, false),
        )
        .await,
        ErrorCode::NotFound,
    );
    assert_code(
        &rig.submit(
            "b2-guard-foreign-turn",
            b2_restore_command(thread, "b2-guard-foreign", mode, None, false),
        )
        .await,
        ErrorCode::NotFound,
    );
    insert_turn(
        &rig.storage,
        thread,
        "b2-guard-nonterminal",
        3,
        TurnStatus::Preparing,
        None,
        None,
        "preparing",
        &[],
    )
    .await;
    assert_code(
        &rig.submit(
            "b2-guard-nonterminal-target",
            b2_restore_command(thread, "b2-guard-nonterminal", mode, None, false),
        )
        .await,
        ErrorCode::InvalidState,
    );
    set_turn_status(&rig.storage, "b2-guard-nonterminal", TurnStatus::Completed).await;
    sqlx::query("UPDATE proj_turns SET rolled_back_at = ? WHERE turn_id = ?")
        .bind(now_ms())
        .bind("b2-guard-nonterminal")
        .execute(rig.storage.write_pool())
        .await
        .expect("mark rolled back");
    assert_code(
        &rig.submit(
            "b2-guard-rolled-back-target",
            b2_restore_command(thread, "b2-guard-nonterminal", mode, None, false),
        )
        .await,
        ErrorCode::InvalidState,
    );
    assert!(rig.ports.b2_calls().restored.is_empty());
    rig.handle.shutdown().await;
}

// REQ-003 / AC-005, AC-006: file restore is exclusive, conversation-only works elsewhere.
#[tokio::test]
async fn b2_file_restore_blocked_workspaces_keep_conversation_only() {
    let rig = PortsRig::new(caps(true, true, true), None).await;
    rig.ports.b2_attach(rig.storage.clone());
    let main_thread = "b2-ws-main";
    let shared = "b2-ws-shared";
    let cleaned = "b2-ws-cleaned";
    let non_git = "b2-ws-non-git";
    add_thread(&rig.storage, &rig.pid, &rig.main_ws, main_thread).await;
    add_thread(&rig.storage, &rig.pid, &rig.wt_ws, shared).await;
    insert_turn(
        &rig.storage,
        shared,
        "b2-ws-shared-2",
        2,
        TurnStatus::Completed,
        None,
        None,
        "second thread",
        &[],
    )
    .await;
    add_thread(&rig.storage, &rig.pid, &rig.wt_ws, cleaned).await;
    set_workspace_status(&rig.storage, &rig.wt_ws, WorkspaceStatus::Cleaned).await;
    sqlx::query(
            "INSERT INTO proj_workspaces \
             (workspace_id, project_id, kind, status, branch_name, worktree_path, created_at, updated_at) \
             VALUES (?, ?, 'directory', 'active', 'main', ?, ?, ?)",
        )
        .bind(non_git)
        .bind(&rig.pid)
        .bind(rig._dir.path().join("plain").to_string_lossy().as_ref())
        .bind(now_ms())
        .bind(now_ms())
        .execute(rig.storage.write_pool())
        .await
        .expect("insert non-git workspace");
    add_thread(&rig.storage, &rig.pid, non_git, "b2-ws-non-git-thread").await;

    for (thread, target) in [
        (main_thread, "b2-ws-main-target"),
        (shared, "b2-ws-shared-target"),
        (cleaned, "b2-ws-cleaned-target"),
        ("b2-ws-non-git-thread", "b2-ws-non-git-target"),
    ] {
        insert_turn(
            &rig.storage,
            thread,
            target,
            1,
            TurnStatus::Completed,
            None,
            None,
            "target",
            &[],
        )
        .await;
        insert_turn(
            &rig.storage,
            thread,
            &format!("{target}-later"),
            2,
            TurnStatus::Completed,
            None,
            None,
            "later",
            &[],
        )
        .await;
        assert_code(
            &rig.submit(
                &format!("b2-ws-files-{thread}"),
                b2_restore_command(
                    thread,
                    target,
                    RestoreMode::FilesAndConversation,
                    None,
                    true,
                ),
            )
            .await,
            ErrorCode::RestoreBlocked,
        );
    }
    assert!(rig.ports.b2_calls().restored.is_empty());

    for (thread, target) in [
        (main_thread, "b2-ws-main-target"),
        ("b2-ws-non-git-thread", "b2-ws-non-git-target"),
    ] {
        let response = rig
            .submit(
                &format!("b2-ws-conversation-{thread}"),
                b2_restore_command(thread, target, RestoreMode::ConversationOnly, None, false),
            )
            .await;
        assert_eq!(response.status, CommandStatus::Accepted, "{thread}");
        let result: CheckpointRestoreResult =
            serde_json::from_value(response.data).expect("restore result");
        assert_eq!(result.rolled_back_turn_ids, vec![format!("{target}-later")]);
    }
    assert!(
        rig.ports.b2_calls().restored.is_empty(),
        "conversation-only never touches disk"
    );
    rig.handle.shutdown().await;
}

// REQ-003 / AC-005: explicit checkpoint ids must resolve to the target turn's own turn baseline.
#[tokio::test]
async fn b2_restore_explicit_checkpoint_must_match_turn_and_kind() {
    let rig = PortsRig::new(caps(true, true, true), None).await;
    let thread = "b2-cp-guard-thread";
    let other = "b2-cp-guard-other";
    add_thread(&rig.storage, &rig.pid, &rig.wt_ws, thread).await;
    add_thread(&rig.storage, &rig.pid, &rig.wt_ws, other).await;
    insert_turn(
        &rig.storage,
        thread,
        "b2-cp-guard-target",
        1,
        TurnStatus::Completed,
        None,
        None,
        "target",
        &[],
    )
    .await;
    insert_turn(
        &rig.storage,
        other,
        "b2-cp-guard-foreign-turn",
        1,
        TurnStatus::Completed,
        None,
        None,
        "foreign",
        &[],
    )
    .await;
    b2_seed_checkpoint(
        &rig.storage,
        "b2-cp-guard-target-cp",
        thread,
        "b2-cp-guard-target",
        "turn",
        now_ms(),
        &[],
        None,
    )
    .await;
    b2_link_turn_checkpoint(&rig.storage, "b2-cp-guard-target", "b2-cp-guard-target-cp").await;
    b2_seed_checkpoint(
        &rig.storage,
        "b2-cp-guard-foreign",
        other,
        "b2-cp-guard-foreign-turn",
        "turn",
        now_ms(),
        &[],
        None,
    )
    .await;
    b2_seed_checkpoint(
        &rig.storage,
        "b2-cp-guard-hidden",
        thread,
        "b2-cp-guard-target",
        "pre_rollback",
        now_ms(),
        &[],
        Some(1),
    )
    .await;
    b2_seed_checkpoint(
        &rig.storage,
        "b2-cp-guard-other-turn",
        thread,
        "b2-cp-guard-target",
        "turn",
        now_ms(),
        &[],
        None,
    )
    .await;
    assert_code(
        &rig.submit(
            "b2-cp-guard-conversation-id",
            b2_restore_command(
                thread,
                "b2-cp-guard-target",
                RestoreMode::ConversationOnly,
                Some("b2-cp-guard-target-cp"),
                false,
            ),
        )
        .await,
        ErrorCode::ValidationFailed,
    );
    assert_code(
        &rig.submit(
            "b2-cp-guard-missing-id",
            b2_restore_command(
                thread,
                "b2-cp-guard-target",
                RestoreMode::FilesAndConversation,
                Some("b2-cp-guard-absent"),
                true,
            ),
        )
        .await,
        ErrorCode::NotFound,
    );
    for (id, label) in [
        ("b2-cp-guard-foreign", "foreign"),
        ("b2-cp-guard-hidden", "hidden pre_rollback"),
        ("b2-cp-guard-other-turn", "other turn checkpoint"),
    ] {
        assert_code(
            &rig.submit(
                &format!("b2-cp-guard-{label}"),
                b2_restore_command(
                    thread,
                    "b2-cp-guard-target",
                    RestoreMode::FilesAndConversation,
                    Some(id),
                    true,
                ),
            )
            .await,
            ErrorCode::ValidationFailed,
        );
    }
    rig.handle.shutdown().await;
}

// REQ-003 / AC-005: unconfirmed skipped paths leave no side effect at all.
#[tokio::test]
async fn b2_unconfirmed_skipped_files_require_confirmation_without_side_effects() {
    let rig = PortsRig::new(caps(true, true, true), None).await;
    rig.ports.b2_attach(rig.storage.clone());
    let thread = "b2-confirm-thread";
    add_thread(&rig.storage, &rig.pid, &rig.wt_ws, thread).await;
    insert_turn(
        &rig.storage,
        thread,
        "b2-confirm-1",
        1,
        TurnStatus::Completed,
        None,
        None,
        "target",
        &[],
    )
    .await;
    insert_turn(
        &rig.storage,
        thread,
        "b2-confirm-2",
        2,
        TurnStatus::Completed,
        None,
        None,
        "later",
        &[],
    )
    .await;
    b2_seed_checkpoint(
        &rig.storage,
        "b2-confirm-cp",
        thread,
        "b2-confirm-1",
        "turn",
        now_ms(),
        &["huge.bin"],
        None,
    )
    .await;
    b2_link_turn_checkpoint(&rig.storage, "b2-confirm-1", "b2-confirm-cp").await;
    rig.ports.b2_set_restore_outcome(CheckpointRestoreOutcome {
        affected_skipped_files: vec!["huge.bin".to_owned()],
        requires_confirmation: true,
    });
    let mut subscription = rig
        .handle
        .bus()
        .open_subscription(&rig.storage, thread, 0)
        .await
        .expect("subscribe confirm thread");
    let response = rig
        .submit(
            "b2-confirm-unconfirmed",
            b2_restore_command(
                thread,
                "b2-confirm-1",
                RestoreMode::FilesAndConversation,
                Some("b2-confirm-cp"),
                false,
            ),
        )
        .await;
    assert_eq!(response.status, CommandStatus::Accepted);
    let result: CheckpointRestoreResult =
        serde_json::from_value(response.data).expect("restore result");
    assert!(result.confirmation_required);
    assert_eq!(result.affected_skipped_files, vec!["huge.bin"]);
    assert!(result.pre_rollback_checkpoint_id.is_none());
    assert!(result.rolled_back_turn_ids.is_empty());
    assert_eq!(
            rig.storage.read_scalar_i64("SELECT COUNT(*) FROM checkpoints WHERE kind = 'pre_rollback' AND thread_id = 'b2-confirm-thread'").await.expect("count"),
            0
        );
    assert_eq!(
        rig.storage
            .get_turn("b2-confirm-2")
            .await
            .expect("turn")
            .expect("exists")
            .rolled_back_at,
        None
    );
    assert!(rig.ports.b2_calls().restored.is_empty());
    assert!(rig.provider.rewind_calls().is_empty());
    while let Ok(envelope) = subscription.rx.try_recv() {
        assert!(
            !matches!(&envelope.event, ServerEvent::CheckpointRestored { .. }),
            "no restore may be broadcast"
        );
    }

    let response = rig
        .submit(
            "b2-confirm-accepted",
            b2_restore_command(
                thread,
                "b2-confirm-1",
                RestoreMode::FilesAndConversation,
                Some("b2-confirm-cp"),
                true,
            ),
        )
        .await;
    assert_eq!(response.status, CommandStatus::Accepted);
    assert_eq!(rig.ports.b2_calls().restored.len(), 1);
    assert!(rig.ports.b2_calls().restored[0].confirm_skipped_files);
    rig.handle.shutdown().await;
}

// REQ-003 / AC-005, AC-006: confirmed restore captures pre_rollback and rewinds only the
// terminal turns that belong to the thread's current provider.
#[tokio::test]
async fn b2_confirmed_restore_captures_pre_rollback_and_rewinds_current_provider() {
    let rig = PortsRig::new(caps(true, true, true), None).await;
    rig.ports.b2_attach(rig.storage.clone());
    let thread = "b2-restore-thread";
    add_thread(&rig.storage, &rig.pid, &rig.wt_ws, thread).await;
    b2_set_thread_session(&rig.storage, thread, Some("b2-session")).await;
    for (id, ordinal, provider) in [
        ("b2-restore-1", 1, "codex"),
        ("b2-restore-2", 2, "codex"),
        ("b2-restore-3", 3, "claude"),
    ] {
        insert_turn(
            &rig.storage,
            thread,
            id,
            ordinal,
            TurnStatus::Completed,
            None,
            None,
            "turn",
            &[],
        )
        .await;
        sqlx::query("UPDATE proj_turns SET provider = ? WHERE turn_id = ?")
            .bind(provider)
            .bind(id)
            .execute(rig.storage.write_pool())
            .await
            .expect("set turn provider");
    }
    b2_seed_checkpoint(
        &rig.storage,
        "b2-restore-cp",
        thread,
        "b2-restore-1",
        "turn",
        now_ms(),
        &[],
        None,
    )
    .await;
    b2_link_turn_checkpoint(&rig.storage, "b2-restore-1", "b2-restore-cp").await;
    let mut subscription = rig
        .handle
        .bus()
        .open_subscription(&rig.storage, thread, 0)
        .await
        .expect("subscribe restore thread");
    let response = rig
        .submit(
            "b2-restore-confirm",
            b2_restore_command(
                thread,
                "b2-restore-1",
                RestoreMode::FilesAndConversation,
                Some("b2-restore-cp"),
                true,
            ),
        )
        .await;
    assert_eq!(response.status, CommandStatus::Accepted);
    let result: CheckpointRestoreResult =
        serde_json::from_value(response.data).expect("restore result");
    assert_eq!(
        result.rolled_back_turn_ids,
        vec!["b2-restore-2".to_owned(), "b2-restore-3".to_owned()]
    );
    let pre_id = result.pre_rollback_checkpoint_id.expect("pre_rollback id");
    let pre = rig
        .storage
        .get_checkpoint(&pre_id)
        .await
        .expect("lookup")
        .expect("pre_rollback row");
    assert_eq!(pre.kind, CheckpointKind::PreRollback);
    assert_eq!(pre.turn_id, "b2-restore-1");
    assert_eq!(pre.captured_max_turn_ordinal, Some(3));
    assert_eq!(rig.ports.b2_calls().restored.len(), 1);
    assert_eq!(
        rig.provider.rewind_calls(),
        vec![("b2-session".to_owned(), 1)]
    );
    let envelope = recv_event(&mut subscription.rx, |event| {
        matches!(&event.event, ServerEvent::CheckpointRestored { .. })
    })
    .await;
    assert!(
        matches!(&envelope.event, ServerEvent::CheckpointRestored { rolled_back_turn_ids, .. }
                if rolled_back_turn_ids == &result.rolled_back_turn_ids)
    );
    rig.handle.shutdown().await;
}

// REQ-003 / AC-006: failed rewinds clear the session, warning only on a runtime error.
#[tokio::test]
async fn b2_rewind_failure_clears_provider_session() {
    for (failure, want_warning) in [
        (RewindFailure::Unsupported, false),
        (RewindFailure::RuntimeError, true),
    ] {
        let rig = b2_rig_with_rewind_failure(failure).await;
        let thread = &rig.tid;
        b2_set_thread_session(&rig.storage, thread, Some("b2-claude-session")).await;
        insert_turn(
            &rig.storage,
            thread,
            "b2-claude-1",
            1,
            TurnStatus::Completed,
            None,
            None,
            "target",
            &[],
        )
        .await;
        insert_turn(
            &rig.storage,
            thread,
            "b2-claude-2",
            2,
            TurnStatus::Completed,
            None,
            None,
            "later",
            &[],
        )
        .await;
        b2_set_turn_provider(&rig.storage, "b2-claude-1", "claude").await;
        b2_set_turn_provider(&rig.storage, "b2-claude-2", "claude").await;
        let mut subscription = rig
            .handle
            .bus()
            .open_subscription(&rig.storage, thread, 0)
            .await
            .expect("subscribe claude thread");
        let response = rig
            .submit(
                "b2-claude-restore",
                b2_restore_command(
                    thread,
                    "b2-claude-1",
                    RestoreMode::ConversationOnly,
                    None,
                    true,
                ),
            )
            .await;
        assert_eq!(response.status, CommandStatus::Accepted);
        assert_eq!(
            rig.storage
                .get_thread(thread)
                .await
                .expect("thread")
                .expect("exists")
                .provider_session_id,
            None
        );
        let saw_warning = {
            let mut seen = false;
            while let Ok(envelope) = subscription.rx.try_recv() {
                if matches!(&envelope.event, ServerEvent::Activity { activity }
                        if activity.kind == ActivityKind::System)
                {
                    seen = true;
                }
            }
            seen
        };
        assert_eq!(saw_warning, want_warning, "runtime errors must warn");
        rig.handle.shutdown().await;
    }
}

// REQ-003 / AC-005: undo rejects every state that would make snapshot replay ambiguous.
#[tokio::test]
async fn b2_undo_restore_rejects_invalid_states_and_blocked_workspace() {
    let rig = PortsRig::new(caps(true, true, true), None).await;
    let thread = "b2-undo-guard";
    let busy = "b2-undo-busy";
    add_thread(&rig.storage, &rig.pid, &rig.wt_ws, thread).await;
    add_thread(&rig.storage, &rig.pid, &rig.wt_ws, busy).await;
    insert_turn(
        &rig.storage,
        busy,
        "b2-undo-busy-turn",
        1,
        TurnStatus::Running,
        None,
        None,
        "busy",
        &[],
    )
    .await;

    assert_code(
        &rig.submit(
            "b2-undo-no-pre",
            Command::CheckpointUndoRestore {
                thread_id: thread.to_owned(),
            },
        )
        .await,
        ErrorCode::InvalidState,
    );
    insert_turn(
        &rig.storage,
        thread,
        "b2-undo-1",
        1,
        TurnStatus::Completed,
        None,
        None,
        "target",
        &[],
    )
    .await;
    b2_seed_checkpoint(
        &rig.storage,
        "b2-undo-pr",
        thread,
        "b2-undo-1",
        "pre_rollback",
        now_ms(),
        &[],
        Some(3),
    )
    .await;
    insert_turn(
        &rig.storage,
        thread,
        "b2-undo-2",
        2,
        TurnStatus::Completed,
        None,
        None,
        "later",
        &[],
    )
    .await;
    assert_code(
        &rig.submit(
            "b2-undo-later-unrolled",
            Command::CheckpointUndoRestore {
                thread_id: thread.to_owned(),
            },
        )
        .await,
        ErrorCode::InvalidState,
    );
    sqlx::query("UPDATE proj_turns SET rolled_back_at = ? WHERE turn_id = ?")
        .bind(now_ms())
        .bind("b2-undo-2")
        .execute(rig.storage.write_pool())
        .await
        .expect("mark rolled back");
    insert_turn(
        &rig.storage,
        thread,
        "b2-undo-4",
        4,
        TurnStatus::Completed,
        None,
        None,
        "beyond max",
        &[],
    )
    .await;
    sqlx::query("UPDATE proj_turns SET rolled_back_at = ? WHERE turn_id = ?")
        .bind(now_ms())
        .bind("b2-undo-4")
        .execute(rig.storage.write_pool())
        .await
        .expect("mark beyond max rolled back");
    assert_code(
        &rig.submit(
            "b2-undo-beyond-max",
            Command::CheckpointUndoRestore {
                thread_id: thread.to_owned(),
            },
        )
        .await,
        ErrorCode::InvalidState,
    );
    sqlx::query("DELETE FROM proj_turns WHERE turn_id = 'b2-undo-4'")
        .execute(rig.storage.write_pool())
        .await
        .expect("remove beyond max");
    assert_code(
        &rig.submit(
            "b2-undo-busy-thread",
            Command::CheckpointUndoRestore {
                thread_id: busy.to_owned(),
            },
        )
        .await,
        ErrorCode::InvalidState,
    );
    assert_code(
        &rig.submit(
            "b2-undo-missing-thread",
            Command::CheckpointUndoRestore {
                thread_id: "b2-undo-absent".to_owned(),
            },
        )
        .await,
        ErrorCode::NotFound,
    );
    set_workspace_status(&rig.storage, &rig.wt_ws, WorkspaceStatus::Cleaned).await;
    assert_code(
        &rig.submit(
            "b2-undo-blocked",
            Command::CheckpointUndoRestore {
                thread_id: thread.to_owned(),
            },
        )
        .await,
        ErrorCode::RestoreBlocked,
    );
    set_workspace_status(&rig.storage, &rig.wt_ws, WorkspaceStatus::Active).await;
    add_thread(&rig.storage, &rig.pid, &rig.wt_ws, "b2-undo-shared").await;
    assert_code(
        &rig.submit(
            "b2-undo-shared-workspace",
            Command::CheckpointUndoRestore {
                thread_id: thread.to_owned(),
            },
        )
        .await,
        ErrorCode::RestoreBlocked,
    );
    assert!(rig.ports.b2_calls().restored.is_empty());
    rig.handle.shutdown().await;
}

// REQ-003 / AC-005: undo consumes the latest pre_rollback and clears only its markers.
#[tokio::test]
async fn b2_undo_restore_consumes_latest_pre_rollback_and_clears_only_its_markers() {
    let rig = PortsRig::new(caps(true, true, true), None).await;
    rig.ports.b2_attach(rig.storage.clone());
    let thread = "b2-undo-ok";
    add_thread(&rig.storage, &rig.pid, &rig.wt_ws, thread).await;
    b2_set_thread_session(&rig.storage, thread, Some("b2-undo-session")).await;
    for id in ["b2-undo-ok-1", "b2-undo-ok-2", "b2-undo-ok-3"] {
        insert_turn(
            &rig.storage,
            thread,
            id,
            match id {
                "b2-undo-ok-1" => 1,
                "b2-undo-ok-2" => 2,
                _ => 3,
            },
            TurnStatus::Completed,
            None,
            None,
            "turn",
            &[],
        )
        .await;
    }
    b2_seed_checkpoint(
        &rig.storage,
        "b2-undo-ok-pr",
        thread,
        "b2-undo-ok-1",
        "pre_rollback",
        now_ms(),
        &[],
        Some(3),
    )
    .await;
    b2_seed_checkpoint(
        &rig.storage,
        "b2-undo-ok-pr-older",
        thread,
        "b2-undo-ok-1",
        "pre_rollback",
        now_ms(),
        &[],
        Some(3),
    )
    .await;
    for (turn_id, marker) in [
        ("b2-undo-ok-2", "b2-undo-ok-pr"),
        ("b2-undo-ok-3", "b2-undo-ok-pr-older"),
    ] {
        sqlx::query(
            "UPDATE proj_turns SET rolled_back_at = ?, rolled_back_by_checkpoint_id = ? \
                 WHERE turn_id = ?",
        )
        .bind(now_ms())
        .bind(marker)
        .bind(turn_id)
        .execute(rig.storage.write_pool())
        .await
        .expect("mark rolled back");
    }
    let mut subscription = rig
        .handle
        .bus()
        .open_subscription(&rig.storage, thread, 0)
        .await
        .expect("subscribe undo thread");
    let response = rig
        .submit(
            "b2-undo-ok-command",
            Command::CheckpointUndoRestore {
                thread_id: thread.to_owned(),
            },
        )
        .await;
    assert_eq!(response.status, CommandStatus::Accepted);
    let result: CheckpointUndoResult = serde_json::from_value(response.data).expect("undo result");
    assert_eq!(result.thread_id, thread);
    assert_eq!(
        result.restored_pre_rollback_checkpoint_id,
        "b2-undo-ok-pr-older"
    );
    assert_eq!(result.restored_turn_ids, vec!["b2-undo-ok-3".to_owned()]);
    assert!(
        rig.storage
            .get_checkpoint("b2-undo-ok-pr-older")
            .await
            .expect("lookup")
            .is_none()
    );
    assert_eq!(rig.ports.b2_calls().restored.len(), 1);
    assert_eq!(rig.ports.b2_calls().deleted.len(), 1);
    let second = rig
        .storage
        .get_turn("b2-undo-ok-2")
        .await
        .expect("turn")
        .expect("exists");
    assert!(second.rolled_back_at.is_some());
    assert_eq!(
        second.rolled_back_by_checkpoint_id.as_deref(),
        Some("b2-undo-ok-pr")
    );
    let third = rig
        .storage
        .get_turn("b2-undo-ok-3")
        .await
        .expect("turn")
        .expect("exists");
    assert_eq!(third.rolled_back_at, None);
    assert_eq!(third.rolled_back_by_checkpoint_id, None);
    assert_eq!(
        rig.storage
            .get_thread(thread)
            .await
            .expect("thread")
            .expect("exists")
            .provider_session_id,
        None
    );
    let envelope = recv_event(&mut subscription.rx, |event| {
        matches!(&event.event, ServerEvent::CheckpointRestored { .. })
    })
    .await;
    assert!(
        matches!(&envelope.event, ServerEvent::CheckpointRestored { restored_turn_ids, .. }
                if restored_turn_ids == &result.restored_turn_ids)
    );
    rig.handle.shutdown().await;
}

// REQ-003 / AC-005: a failed ref deletion must not reject an otherwise committed undo or
// leave the conversation half rolled back.
#[tokio::test]
async fn b2_undo_restore_survives_checkpoint_ref_deletion_failure() {
    let rig = PortsRig::new(caps(true, true, true), None).await;
    rig.ports.b2_attach(rig.storage.clone());
    let thread = "b2-undo-delete-failure";
    add_thread(&rig.storage, &rig.pid, &rig.wt_ws, thread).await;
    b2_set_thread_session(&rig.storage, thread, Some("stale-session")).await;
    for (id, ordinal) in [("b2-del-1", 1), ("b2-del-2", 2)] {
        insert_turn(
            &rig.storage,
            thread,
            id,
            ordinal,
            TurnStatus::Completed,
            None,
            None,
            "turn",
            &[],
        )
        .await;
    }
    b2_seed_checkpoint(
        &rig.storage,
        "b2-del-pr",
        thread,
        "b2-del-1",
        "pre_rollback",
        now_ms(),
        &[],
        Some(2),
    )
    .await;
    sqlx::query(
        "UPDATE proj_turns SET rolled_back_at = ?, rolled_back_by_checkpoint_id = ? \
             WHERE turn_id = 'b2-del-2'",
    )
    .bind(now_ms())
    .bind("b2-del-pr")
    .execute(rig.storage.write_pool())
    .await
    .expect("mark rolled back");
    let mut subscription = rig
        .handle
        .bus()
        .open_subscription(&rig.storage, thread, 0)
        .await
        .expect("subscribe undo thread");

    rig.ports.b2_set_delete_failure(true);
    let response = rig
        .submit(
            "undo-delete-failure",
            Command::CheckpointUndoRestore {
                thread_id: thread.to_owned(),
            },
        )
        .await;
    rig.ports.b2_set_delete_failure(false);
    assert_eq!(
        response.status,
        CommandStatus::Accepted,
        "a ref deletion failure must not reject a committed undo: {response:?}"
    );
    let result: CheckpointUndoResult = serde_json::from_value(response.data).expect("undo result");
    assert_eq!(result.restored_turn_ids, vec!["b2-del-2".to_owned()]);
    let restored = rig
        .storage
        .get_turn("b2-del-2")
        .await
        .expect("turn")
        .expect("exists");
    assert_eq!(restored.rolled_back_at, None, "the marker is cleared");
    assert_eq!(restored.rolled_back_by_checkpoint_id, None);
    assert_eq!(
        rig.storage
            .get_thread(thread)
            .await
            .expect("thread")
            .expect("exists")
            .provider_session_id,
        None,
        "the stale provider session is cleared"
    );
    recv_event(&mut subscription.rx, |event| {
        matches!(&event.event, ServerEvent::Activity { activity }
                if activity.kind == ActivityKind::System)
    })
    .await;
    assert_eq!(rig.ports.b2_calls().restored.len(), 1);
    rig.handle.shutdown().await;
}

// Rollback clearing the provider session also clears the reported main-context occupancy.
#[tokio::test]
async fn b2_conversation_rollback_clears_context_usage() {
    let rig = b2_rig_with_rewind_failure(RewindFailure::Unsupported).await;
    let thread = &rig.tid;
    sqlx::query(
        "UPDATE proj_threads SET provider_session_id = ?, context_usage_json = ? \
         WHERE thread_id = ?",
    )
    .bind("b2-context-session")
    .bind(json!({ "used_tokens": 9000, "window_tokens": 200000 }).to_string())
    .bind(thread)
    .execute(rig.storage.write_pool())
    .await
    .expect("seed session and context usage");
    insert_turn(
        &rig.storage,
        thread,
        "b2-context-1",
        1,
        TurnStatus::Completed,
        None,
        None,
        "target",
        &[],
    )
    .await;
    insert_turn(
        &rig.storage,
        thread,
        "b2-context-2",
        2,
        TurnStatus::Completed,
        None,
        None,
        "later",
        &[],
    )
    .await;
    b2_set_turn_provider(&rig.storage, "b2-context-1", "claude").await;
    b2_set_turn_provider(&rig.storage, "b2-context-2", "claude").await;
    let mut subscription = rig
        .handle
        .bus()
        .open_subscription(&rig.storage, thread, 0)
        .await
        .expect("subscribe rollback thread");
    let response = rig
        .submit(
            "b2-context-restore",
            b2_restore_command(
                thread,
                "b2-context-1",
                RestoreMode::ConversationOnly,
                None,
                true,
            ),
        )
        .await;
    assert_eq!(response.status, CommandStatus::Accepted, "{response:?}");
    let after = rig
        .storage
        .get_thread(thread)
        .await
        .expect("thread lookup")
        .expect("thread exists");
    assert_eq!(after.provider_session_id, None);
    assert_eq!(
        after.context_usage, None,
        "clearing the rollback session must also clear context usage"
    );
    let expected_thread_id = thread.clone();
    let envelope = recv_event(&mut subscription.rx, |event| {
        matches!(&event.event, ServerEvent::ThreadUpdated { thread }
            if thread.thread_id == expected_thread_id)
    })
    .await;
    let ServerEvent::ThreadUpdated { thread: updated } = &envelope.event else {
        panic!("expected thread_updated");
    };
    assert_eq!(updated.context_usage, None);
    rig.handle.shutdown().await;
}

// REQ-003 / AC-006: a conversation-only rollback rewinds only the newly rolled-back terminal
// turns belonging to the thread's current provider after a provider switch.
#[tokio::test]
async fn b2_conversation_rollback_rewinds_only_current_provider_turns() {
    let rig = b2_rig_with_rewind_failure(RewindFailure::Unsupported).await;
    let thread = &rig.tid;
    b2_set_thread_session(&rig.storage, thread, Some("b2-mixed-session")).await;
    for (id, ordinal, provider) in [
        ("b2-mixed-1", 1, "codex"),
        ("b2-mixed-2", 2, "codex"),
        ("b2-mixed-3", 3, "claude"),
    ] {
        insert_turn(
            &rig.storage,
            thread,
            id,
            ordinal,
            TurnStatus::Completed,
            None,
            None,
            "turn",
            &[],
        )
        .await;
        b2_set_turn_provider(&rig.storage, id, provider).await;
    }
    let response = rig
        .submit(
            "b2-mixed-restore",
            b2_restore_command(
                thread,
                "b2-mixed-1",
                RestoreMode::ConversationOnly,
                None,
                true,
            ),
        )
        .await;
    assert_eq!(response.status, CommandStatus::Accepted);
    let result: CheckpointRestoreResult =
        serde_json::from_value(response.data).expect("restore result");
    assert_eq!(
        result.rolled_back_turn_ids,
        vec!["b2-mixed-2".to_owned(), "b2-mixed-3".to_owned()]
    );
    assert_eq!(
        rig.provider.rewind_calls(),
        vec![("b2-mixed-session".to_owned(), 1)],
        "only the rolled-back claude turn belongs to the current provider"
    );
    rig.handle.shutdown().await;
}
