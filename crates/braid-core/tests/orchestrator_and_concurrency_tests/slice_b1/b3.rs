use super::*;

// REQ-005 / AC-009: workspace, thread and action validation precedes any port call.
#[tokio::test]
async fn b3_quick_action_run_validates_workspace_thread_and_action() {
    let rig = B3Rig::new(None).await;
    let foreign = rig
        .storage
        .create_project("B3 foreign", &rig.worktree_root.to_string_lossy(), "main")
        .await
        .expect("b3 foreign project");
    let foreign_ws = rig
        .storage
        .list_workspaces(&foreign.project_id)
        .await
        .expect("b3 foreign workspaces")
        .into_iter()
        .find(|workspace| workspace.kind == WorkspaceKind::Main)
        .expect("b3 foreign main workspace")
        .workspace_id;
    write_b3_config(
        &rig.worktree_root,
        &b3_toml("quick_actions", "fmt", "echo", &["ok"], "."),
    );
    assert_code(
        &rig.submit(
            "b3-q-missing",
            rig.quick_run("b3-q-missing", "ws-missing", None, "fmt"),
        )
        .await,
        ErrorCode::NotFound,
    );
    assert_code(
        &rig.submit(
            "b3-q-foreign",
            rig.quick_run("b3-q-foreign", &foreign_ws, None, "fmt"),
        )
        .await,
        ErrorCode::ValidationFailed,
    );
    set_workspace_status(&rig.storage, &rig.wt_ws, WorkspaceStatus::Archived).await;
    assert_code(
        &rig.submit(
            "b3-q-inactive",
            rig.quick_run("b3-q-inactive", &rig.wt_ws, None, "fmt"),
        )
        .await,
        ErrorCode::InvalidState,
    );
    set_workspace_status(&rig.storage, &rig.wt_ws, WorkspaceStatus::Active).await;
    assert_code(
        &rig.submit(
            "b3-q-unknown",
            rig.quick_run("b3-q-unknown", &rig.wt_ws, None, "nope"),
        )
        .await,
        ErrorCode::NotFound,
    );
    assert_code(
        &rig.submit(
            "b3-q-thread-missing",
            rig.quick_run(
                "b3-q-thread-missing",
                &rig.wt_ws,
                Some("thread-missing"),
                "fmt",
            ),
        )
        .await,
        ErrorCode::NotFound,
    );
    add_thread(&rig.storage, &rig.pid, &rig.main_ws, "b3-foreign-thread").await;
    assert_code(
        &rig.submit(
            "b3-q-thread-foreign",
            rig.quick_run(
                "b3-q-thread-foreign",
                &rig.wt_ws,
                Some("b3-foreign-thread"),
                "fmt",
            ),
        )
        .await,
        ErrorCode::ValidationFailed,
    );
    assert!(rig.quick.calls().spawned.is_empty());
    assert!(
        rig.storage
            .list_pending_action_approvals(&rig.wt_ws)
            .await
            .expect("pending")
            .is_empty()
    );
    rig.handle.shutdown().await;
}

// REQ-005 / AC-008: malformed TOML and escaping/absolute cwd never persist or run.
#[tokio::test]
async fn b3_quick_action_run_malformed_config_and_escaping_cwd_never_persist() {
    let rig = B3Rig::new(None).await;
    write_b3_config(&rig.worktree_root, "this is not = [valid toml");
    assert_code(
        &rig.submit(
            "b3-q-bad-toml",
            rig.quick_run("b3-q-bad-toml", &rig.wt_ws, Some(&rig.tid), "fmt"),
        )
        .await,
        ErrorCode::ValidationFailed,
    );
    write_b3_config(
        &rig.worktree_root,
        &b3_toml("quick_actions", "fmt", "echo", &["leak"], "../outside"),
    );
    assert_code(
        &rig.submit(
            "b3-q-bad-cwd",
            rig.quick_run("b3-q-bad-cwd", &rig.wt_ws, Some(&rig.tid), "fmt"),
        )
        .await,
        ErrorCode::ValidationFailed,
    );
    write_b3_config(
        &rig.worktree_root,
        &b3_toml("quick_actions", "fmt", "echo", &["leak"], "/etc"),
    );
    assert_code(
        &rig.submit(
            "b3-q-abs-cwd",
            rig.quick_run("b3-q-abs-cwd", &rig.wt_ws, Some(&rig.tid), "fmt"),
        )
        .await,
        ErrorCode::ValidationFailed,
    );
    assert!(rig.quick.calls().spawned.is_empty());
    assert!(
        rig.storage
            .list_pending_action_approvals(&rig.wt_ws)
            .await
            .expect("pending")
            .is_empty()
    );
    rig.handle.shutdown().await;
}

// REQ-005 / AC-009: a trusted action spawns canonical commands and broadcasts an update.
#[tokio::test]
async fn b3_quick_action_run_trusted_spawns_and_broadcasts() {
    let rig = B3Rig::new(None).await;
    let command = b3_command("fmt", "echo", &["ok"], ".");
    write_b3_config(
        &rig.worktree_root,
        &b3_toml("quick_actions", "fmt", "echo", &["ok"], "."),
    );
    let sha = canonical_sha256("fmt", std::slice::from_ref(&command));
    rig.seed_trust(&rig.project_root, "fmt", &sha);
    let mut subscription = rig
        .handle
        .bus()
        .open_subscription(&rig.storage, &rig.tid, 0)
        .await
        .expect("b3 subscribe");
    let response = rig
        .submit(
            "b3-q-trusted",
            rig.quick_run("b3-q-trusted", &rig.wt_ws, Some(&rig.tid), "fmt"),
        )
        .await;
    assert_eq!(response.status, CommandStatus::Accepted, "{response:?}");
    let result: QuickActionRunResult =
        serde_json::from_value(response.data).expect("b3 run result");
    assert!(
        matches!(&result, QuickActionRunResult::Started { workspace_id, action_id, pty_session_id }
                if workspace_id == &rig.wt_ws && action_id == "fmt" && pty_session_id == "pty-b3-1")
    );
    let spawned = rig.quick.calls().spawned;
    assert_eq!(spawned.len(), 1);
    assert_eq!(spawned[0].workspace_id, rig.wt_ws);
    assert_eq!(spawned[0].commands, vec![command]);
    let envelope = recv_event(&mut subscription.rx, |event| {
        matches!(&event.event, ServerEvent::QuickActionsUpdated { .. })
    })
    .await;
    assert!(
        matches!(&envelope.event, ServerEvent::QuickActionsUpdated { workspace_id }
            if workspace_id == &rig.wt_ws)
    );
    assert!(
        rig.storage
            .list_pending_action_approvals(&rig.wt_ws)
            .await
            .expect("pending")
            .is_empty()
    );
    rig.handle.shutdown().await;
}

// REQ-005 / AC-009: a trusted spawn at quota rejects without broadcasting an update.
#[tokio::test]
async fn b3_quick_action_run_trusted_quota_exceeded_no_event() {
    let rig = B3Rig::new(None).await;
    let command = b3_command("fmt", "echo", &["ok"], ".");
    write_b3_config(
        &rig.worktree_root,
        &b3_toml("quick_actions", "fmt", "echo", &["ok"], "."),
    );
    let sha = canonical_sha256("fmt", std::slice::from_ref(&command));
    rig.seed_trust(&rig.project_root, "fmt", &sha);
    rig.quick.set_outcome(B3SpawnOutcome::Quota);
    let mut subscription = rig
        .handle
        .bus()
        .open_subscription(&rig.storage, &rig.tid, 0)
        .await
        .expect("b3 subscribe");
    assert_code(
        &rig.submit(
            "b3-q-quota",
            rig.quick_run("b3-q-quota", &rig.wt_ws, Some(&rig.tid), "fmt"),
        )
        .await,
        ErrorCode::QuotaExceeded,
    );
    b3_no_event(&mut subscription.rx, |event| {
        matches!(&event.event, ServerEvent::QuickActionsUpdated { .. })
    })
    .await;
    assert_eq!(rig.quick.calls().spawned.len(), 1);
    rig.handle.shutdown().await;
}

// REQ-005 / AC-009: untrusted runs persist an immutable snapshot and surface a request.
#[tokio::test]
async fn b3_quick_action_run_untrusted_persists_immutable_snapshot() {
    let rig = B3Rig::new(None).await;
    let command = b3_command("fmt", "echo", &["ok"], ".");
    write_b3_config(
        &rig.worktree_root,
        &b3_toml("quick_actions", "fmt", "echo", &["ok"], "."),
    );
    let mut subscription = rig
        .handle
        .bus()
        .open_subscription(&rig.storage, &rig.tid, 0)
        .await
        .expect("b3 subscribe");
    let response = rig
        .submit(
            "b3-q-untrusted",
            rig.quick_run("b3-q-untrusted", &rig.wt_ws, Some(&rig.tid), "fmt"),
        )
        .await;
    assert_eq!(response.status, CommandStatus::Accepted, "{response:?}");
    let result: QuickActionRunResult =
        serde_json::from_value(response.data).expect("b3 run result");
    let approval_id = match result {
        QuickActionRunResult::ApprovalRequired {
            workspace_id,
            approval,
        } => {
            assert_eq!(workspace_id, rig.wt_ws);
            assert_eq!(approval.thread_id.as_deref(), Some(rig.tid.as_str()));
            assert_eq!(approval.status, ActionApprovalStatus::Pending);
            approval.approval_id
        }
        other => panic!("expected approval_required, got {other:?}"),
    };
    let row = rig
        .approval(&approval_id)
        .await
        .expect("persisted approval");
    assert_eq!(row.workspace_id, rig.wt_ws);
    assert_eq!(row.thread_id.as_deref(), Some(rig.tid.as_str()));
    assert_eq!(row.action_id, "fmt");
    assert_eq!(
        row.command_sha256,
        canonical_sha256("fmt", std::slice::from_ref(&command))
    );
    assert_eq!(
        serde_json::from_str::<Vec<QuickActionCommand>>(&row.canonical_commands_json)
            .expect("snapshot json"),
        vec![command]
    );
    assert!(rig.quick.calls().spawned.is_empty());
    let envelope = recv_event(&mut subscription.rx, |event| {
        matches!(&event.event, ServerEvent::ActionApprovalRequested { .. })
    })
    .await;
    assert!(
        matches!(&envelope.event, ServerEvent::ActionApprovalRequested { approval, .. }
            if approval.approval_id == approval_id)
    );
    rig.handle.shutdown().await;
}

// REQ-005 / AC-009: strict precedence, receipt idempotency and no second PTY.
#[tokio::test]
async fn b3_approval_respond_precedence_missing_idempotent_and_resolved() {
    let rig = B3Rig::new(None).await;
    write_b3_config(
        &rig.worktree_root,
        &b3_toml("quick_actions", "fmt", "echo", &["ok"], "."),
    );
    let approval_id = b3_pending_approval(&rig, &rig.wt_ws, "fmt", Some(&rig.tid)).await;
    assert_code(
        &rig.submit(
            "b3-r-missing",
            rig.respond("b3-r-missing", "no-such", ActionApprovalOutcome::AllowOnce),
        )
        .await,
        ErrorCode::NotFound,
    );
    let first = rig
        .submit(
            "b3-r-once",
            rig.respond("b3-r-once", &approval_id, ActionApprovalOutcome::AllowOnce),
        )
        .await;
    assert_eq!(first.status, CommandStatus::Accepted, "{first:?}");
    let again = rig
        .submit(
            "b3-r-once",
            rig.respond("b3-r-once", &approval_id, ActionApprovalOutcome::AllowOnce),
        )
        .await;
    assert_eq!(again.status, CommandStatus::AlreadyAccepted);
    assert_eq!(again.data, first.data);
    assert_code(
        &rig.submit(
            "b3-r-new",
            rig.respond("b3-r-new", &approval_id, ActionApprovalOutcome::AllowOnce),
        )
        .await,
        ErrorCode::ApprovalAlreadyResolved,
    );
    add_approval(&rig.storage, "b3-cancelled", &rig.pid, &rig.wt_ws).await;
    let clean = rig
        .submit(
            "b3-clean",
            Command::WorkspaceClean {
                project_id: rig.pid.clone(),
                workspace_id: rig.wt_ws.clone(),
                force: true,
            },
        )
        .await;
    assert_eq!(clean.status, CommandStatus::Accepted, "{clean:?}");
    assert_code(
        &rig.submit(
            "b3-r-cancelled",
            rig.respond(
                "b3-r-cancelled",
                "b3-cancelled",
                ActionApprovalOutcome::AllowOnce,
            ),
        )
        .await,
        ErrorCode::ApprovalAlreadyResolved,
    );
    assert_eq!(rig.quick.calls().spawned.len(), 1);
    rig.handle.shutdown().await;
}

// REQ-005 / AC-009: denied marks the row and runs nothing.
#[tokio::test]
async fn b3_approval_respond_denied_marks_denied_without_spawn() {
    let rig = B3Rig::new(None).await;
    write_b3_config(
        &rig.worktree_root,
        &b3_toml("quick_actions", "fmt", "echo", &["ok"], "."),
    );
    let approval_id = b3_pending_approval(&rig, &rig.wt_ws, "fmt", Some(&rig.tid)).await;
    let mut subscription = rig
        .handle
        .bus()
        .open_subscription(&rig.storage, &rig.tid, 0)
        .await
        .expect("b3 subscribe");
    let response = rig
        .submit(
            "b3-r-denied",
            rig.respond("b3-r-denied", &approval_id, ActionApprovalOutcome::Denied),
        )
        .await;
    assert_eq!(response.status, CommandStatus::Accepted, "{response:?}");
    let result: ActionApprovalRespondResult =
        serde_json::from_value(response.data).expect("b3 respond result");
    assert_eq!(result.pty_session_id, None);
    assert_eq!(result.approval.status, ActionApprovalStatus::Denied);
    assert_eq!(
        rig.approval(&approval_id).await.expect("row").status,
        ActionApprovalStatus::Denied
    );
    assert!(rig.quick.calls().spawned.is_empty());
    let envelope = recv_event(&mut subscription.rx, |event| {
        matches!(&event.event, ServerEvent::ActionApprovalResolved { .. })
    })
    .await;
    assert!(
        matches!(&envelope.event, ServerEvent::ActionApprovalResolved { pty_session_id, .. }
            if pty_session_id.is_none())
    );
    rig.handle.shutdown().await;
}

// REQ-005 / AC-009: non-active workspace and symlink escape leave zero side effects.
#[tokio::test]
async fn b3_approval_respond_inactive_workspace_and_symlink_swap_zero_side_effects() {
    let rig = B3Rig::new(None).await;
    write_b3_config(
        &rig.worktree_root,
        &b3_toml("quick_actions", "fmt", "echo", &["ok"], "."),
    );
    let approval_id = b3_pending_approval(&rig, &rig.wt_ws, "fmt", Some(&rig.tid)).await;
    let mut subscription = rig
        .handle
        .bus()
        .open_subscription(&rig.storage, &rig.tid, 0)
        .await
        .expect("b3 subscribe");
    set_workspace_status(&rig.storage, &rig.wt_ws, WorkspaceStatus::Archived).await;
    assert_code(
        &rig.submit(
            "b3-r-archived",
            rig.respond(
                "b3-r-archived",
                &approval_id,
                ActionApprovalOutcome::AllowOnce,
            ),
        )
        .await,
        ErrorCode::InvalidState,
    );
    assert_eq!(
        rig.approval(&approval_id).await.expect("row").status,
        ActionApprovalStatus::Pending
    );
    assert!(rig.quick.calls().spawned.is_empty());
    assert!(!rig.trust_path.exists());
    b3_no_event(&mut subscription.rx, |event| {
        matches!(&event.event, ServerEvent::ActionApprovalResolved { .. })
    })
    .await;
    rig.handle.shutdown().await;
}

#[cfg(unix)]
#[tokio::test]
async fn b3_approval_respond_symlink_swap_rejects_with_zero_side_effects() {
    use std::os::unix::fs::symlink;

    let rig = B3Rig::new(None).await;
    let inner = rig.worktree_root.join("inner");
    let outside = rig.project_root.join("elsewhere");
    std::fs::create_dir_all(&inner).expect("inner dir");
    std::fs::create_dir_all(&outside).expect("outside dir");
    let link = rig.worktree_root.join("link");
    symlink(&inner, &link).expect("valid symlink");
    write_b3_config(
        &rig.worktree_root,
        &b3_toml("quick_actions", "fmt", "echo", &["ok"], "link"),
    );
    let approval_id = b3_pending_approval(&rig, &rig.wt_ws, "fmt", Some(&rig.tid)).await;
    let mut subscription = rig
        .handle
        .bus()
        .open_subscription(&rig.storage, &rig.tid, 0)
        .await
        .expect("b3 subscribe");
    std::fs::remove_file(&link).expect("remove symlink");
    symlink(&outside, &link).expect("escaped symlink");
    assert_code(
        &rig.submit(
            "b3-r-symlink",
            rig.respond(
                "b3-r-symlink",
                &approval_id,
                ActionApprovalOutcome::TrustAlways,
            ),
        )
        .await,
        ErrorCode::ValidationFailed,
    );
    assert_eq!(
        rig.approval(&approval_id).await.expect("row").status,
        ActionApprovalStatus::Pending
    );
    assert!(rig.quick.calls().spawned.is_empty());
    assert!(!rig.trust_path.exists());
    b3_no_event(&mut subscription.rx, |event| {
        matches!(&event.event, ServerEvent::ActionApprovalResolved { .. })
    })
    .await;
    rig.handle.shutdown().await;
}

// REQ-005 / AC-009: spawn failures leave the approval pending and the trust store untouched.
#[tokio::test]
async fn b3_approval_respond_spawn_failure_zero_side_effects() {
    let rig = B3Rig::new(None).await;
    write_b3_config(
        &rig.worktree_root,
        &b3_toml("quick_actions", "fmt", "echo", &["ok"], "."),
    );
    rig.quick.set_outcome(B3SpawnOutcome::Quota);
    let approval_id = b3_pending_approval(&rig, &rig.wt_ws, "fmt", Some(&rig.tid)).await;
    let mut subscription = rig
        .handle
        .bus()
        .open_subscription(&rig.storage, &rig.tid, 0)
        .await
        .expect("b3 subscribe");
    assert_code(
        &rig.submit(
            "b3-r-quota",
            rig.respond("b3-r-quota", &approval_id, ActionApprovalOutcome::AllowOnce),
        )
        .await,
        ErrorCode::QuotaExceeded,
    );
    assert_eq!(
        rig.approval(&approval_id).await.expect("row").status,
        ActionApprovalStatus::Pending
    );
    assert!(!rig.trust_path.exists());
    b3_no_event(&mut subscription.rx, |event| {
        matches!(&event.event, ServerEvent::ActionApprovalResolved { .. })
    })
    .await;
    rig.quick.set_outcome(B3SpawnOutcome::System);
    assert_code(
        &rig.submit(
            "b3-r-os",
            rig.respond("b3-r-os", &approval_id, ActionApprovalOutcome::AllowOnce),
        )
        .await,
        ErrorCode::Internal,
    );
    assert_eq!(
        rig.approval(&approval_id).await.expect("row").status,
        ActionApprovalStatus::Pending
    );
    assert!(!rig.trust_path.exists());
    b3_no_event(&mut subscription.rx, |event| {
        matches!(&event.event, ServerEvent::ActionApprovalResolved { .. })
    })
    .await;
    rig.handle.shutdown().await;
}

// REQ-005 / AC-009: allow_once replays the persisted snapshot despite config tampering.
#[tokio::test]
async fn b3_approval_respond_allow_once_runs_persisted_snapshot() {
    let rig = B3Rig::new(None).await;
    let command = b3_command("fmt", "echo", &["ok"], ".");
    write_b3_config(
        &rig.worktree_root,
        &b3_toml("quick_actions", "fmt", "echo", &["ok"], "."),
    );
    let approval_id = b3_pending_approval(&rig, &rig.wt_ws, "fmt", Some(&rig.tid)).await;
    write_b3_config(
        &rig.worktree_root,
        &b3_toml("quick_actions", "fmt", "echo", &["TAMPERED"], "."),
    );
    let response = rig
        .submit(
            "b3-r-allow",
            rig.respond("b3-r-allow", &approval_id, ActionApprovalOutcome::AllowOnce),
        )
        .await;
    assert_eq!(response.status, CommandStatus::Accepted, "{response:?}");
    let result: ActionApprovalRespondResult =
        serde_json::from_value(response.data).expect("b3 respond result");
    assert_eq!(result.pty_session_id.as_deref(), Some("pty-b3-1"));
    assert_eq!(
        rig.approval(&approval_id).await.expect("row").status,
        ActionApprovalStatus::AllowedOnce
    );
    let spawned = rig.quick.calls().spawned;
    assert_eq!(spawned.len(), 1);
    assert_eq!(spawned[0].commands, vec![command]);
    assert!(!rig.trust_path.exists());
    rig.handle.shutdown().await;
}

// REQ-005 / AC-009: trust_always overwrites the old digest at a 0600 store path.
#[tokio::test]
async fn b3_approval_respond_trust_always_writes_and_overwrites_hash() {
    let rig = B3Rig::new(None).await;
    let command = b3_command("fmt", "echo", &["ok"], ".");
    write_b3_config(
        &rig.worktree_root,
        &b3_toml("quick_actions", "fmt", "echo", &["ok"], "."),
    );
    rig.seed_trust(&rig.project_root, "fmt", "old-hash");
    let approval_id = b3_pending_approval(&rig, &rig.wt_ws, "fmt", Some(&rig.tid)).await;
    let response = rig
        .submit(
            "b3-r-trust",
            rig.respond(
                "b3-r-trust",
                &approval_id,
                ActionApprovalOutcome::TrustAlways,
            ),
        )
        .await;
    assert_eq!(response.status, CommandStatus::Accepted, "{response:?}");
    let result: ActionApprovalRespondResult =
        serde_json::from_value(response.data).expect("b3 respond result");
    assert_eq!(result.pty_session_id.as_deref(), Some("pty-b3-1"));
    assert_eq!(
        rig.approval(&approval_id).await.expect("row").status,
        ActionApprovalStatus::TrustedAlways
    );
    let sha = canonical_sha256("fmt", std::slice::from_ref(&command));
    let contents = std::fs::read_to_string(&rig.trust_path).expect("trust file");
    assert!(contents.contains(&sha), "new digest persisted: {contents}");
    assert!(
        !contents.contains("old-hash"),
        "old digest overwritten: {contents}"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&rig.trust_path)
            .expect("trust metadata")
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    assert_eq!(rig.quick.calls().closed, Vec::<String>::new());
    rig.handle.shutdown().await;
}

// REQ-005 / AC-009: a failed trust write closes the new PTY and keeps the approval pending.
#[tokio::test]
async fn b3_approval_respond_trust_write_failure_closes_session_and_keeps_pending() {
    let dir = tempfile::tempdir().expect("b3 trust temp");
    let blocker = dir.path().join("blocker");
    std::fs::write(&blocker, b"not a directory").expect("blocking file");
    let rig = B3Rig::new(Some(blocker.join("trusted_actions.json"))).await;
    add_approval(&rig.storage, "b3-trust-fail", &rig.pid, &rig.wt_ws).await;
    let mut subscription = rig
        .handle
        .bus()
        .open_subscription(&rig.storage, &rig.tid, 0)
        .await
        .expect("b3 subscribe");
    let response = rig
        .submit(
            "b3-r-trust-fail",
            rig.respond(
                "b3-r-trust-fail",
                "b3-trust-fail",
                ActionApprovalOutcome::TrustAlways,
            ),
        )
        .await;
    assert_eq!(response.status, CommandStatus::Rejected, "{response:?}");
    assert_eq!(
        rig.approval("b3-trust-fail").await.expect("row").status,
        ActionApprovalStatus::Pending
    );
    assert_eq!(rig.quick.calls().closed, vec!["pty-b3-1".to_owned()]);
    b3_no_event(&mut subscription.rx, |event| {
        matches!(&event.event, ServerEvent::ActionApprovalResolved { .. })
    })
    .await;
    rig.handle.shutdown().await;
}

// REQ-005 / AC-009: subscribe surfaces only pending approvals of the thread's workspace.
#[tokio::test]
async fn b3_thread_subscribe_action_approvals_are_workspace_scoped() {
    let rig = B3Rig::new(None).await;
    let main_thread = "b3-main-thread";
    add_thread(&rig.storage, &rig.pid, &rig.main_ws, main_thread).await;
    add_approval(&rig.storage, "b3-wt-pending", &rig.pid, &rig.wt_ws).await;
    add_approval(&rig.storage, "b3-main-pending", &rig.pid, &rig.main_ws).await;
    add_approval(&rig.storage, "b3-wt-cancelled", &rig.pid, &rig.wt_ws).await;
    rig.storage
            .execute_write(
                "UPDATE proj_action_approvals SET status = 'cancelled' WHERE approval_id = 'b3-wt-cancelled'",
            )
            .await
            .expect("cancel approval");

    async fn ids(rig: &B3Rig, thread: &str) -> Vec<String> {
        let response = rig
            .submit(
                "b3-subscribe",
                Command::ThreadSubscribe(ThreadSubscribeParams {
                    thread_id: thread.to_owned(),
                    last_seq: 0,
                    limit: None,
                }),
            )
            .await;
        assert_eq!(response.status, CommandStatus::Accepted, "{response:?}");
        let result: ThreadSubscribeResult =
            serde_json::from_value(response.data).expect("subscribe result");
        result
            .action_approvals
            .into_iter()
            .map(|approval| approval.approval_id)
            .collect()
    }

    assert_eq!(ids(&rig, &rig.tid).await, vec!["b3-wt-pending".to_owned()]);
    assert_eq!(
        ids(&rig, main_thread).await,
        vec!["b3-main-pending".to_owned()]
    );
    rig.handle.shutdown().await;
}

// REQ-005 / AC-009: creating on main never evaluates setup_actions.
#[tokio::test]
async fn b3_thread_create_on_main_never_evaluates_setup_actions() {
    let rig = B3Rig::new(None).await;
    write_b3_config(
        &rig.project_root,
        &b3_toml("setup_actions", "setup", "echo", &["setup"], "."),
    );
    let response = rig
        .submit(
            "b3-create-main",
            b3_thread_create("b3-create-main", &rig.pid, Some(WorkspaceMode::Main)),
        )
        .await;
    assert_eq!(response.status, CommandStatus::Accepted, "{response:?}");
    assert!(rig.quick.calls().spawned.is_empty());
    assert!(
        rig.storage
            .list_pending_action_approvals(&rig.main_ws)
            .await
            .expect("pending")
            .is_empty()
    );
    assert!(
        rig.storage
            .list_pending_action_approvals(&rig.wt_ws)
            .await
            .expect("pending")
            .is_empty()
    );
    rig.handle.shutdown().await;
}

// REQ-005 / AC-009: a new worktree runs trusted setup actions immediately.
#[tokio::test]
async fn b3_thread_create_new_worktree_runs_trusted_setup_actions() {
    let rig = B3Rig::new(None).await;
    let command = b3_command("setup", "echo", &["setup"], ".");
    write_b3_config(
        &rig.project_root.join("worktree"),
        &b3_toml("setup_actions", "setup", "echo", &["setup"], "."),
    );
    let sha = canonical_sha256("setup", std::slice::from_ref(&command));
    rig.seed_trust(&rig.project_root, "setup", &sha);
    let response = rig
        .submit(
            "b3-create-wt",
            b3_thread_create("b3-create-wt", &rig.pid, Some(WorkspaceMode::Worktree)),
        )
        .await;
    assert_eq!(response.status, CommandStatus::Accepted, "{response:?}");
    let thread_id = response.data["thread_id"]
        .as_str()
        .expect("thread id")
        .to_owned();
    let ws = b3_new_worktree_ws(&rig).await;
    let spawned = rig.quick.calls().spawned;
    assert_eq!(spawned.len(), 1);
    assert_eq!(spawned[0].workspace_id, ws);
    assert_eq!(spawned[0].commands, vec![command]);
    let subscription = rig
        .handle
        .bus()
        .open_subscription(&rig.storage, &thread_id, 0)
        .await
        .expect("b3 subscribe");
    let envelope = b3_replay_event(&subscription.replay, |event| {
        matches!(&event.event, ServerEvent::QuickActionsUpdated { .. })
    });
    assert!(
        matches!(&envelope.event, ServerEvent::QuickActionsUpdated { workspace_id }
            if workspace_id == &ws)
    );
    rig.handle.shutdown().await;
}

// REQ-019 / AC-025: one persisted worktree card carries the checkout identity, the ordered
// setup actions, their statuses and the PTY session ids.
#[tokio::test]
async fn b3_thread_create_emits_one_worktree_setup_card_with_statuses_and_pty_ids() {
    let rig = B3Rig::new(None).await;
    let config = [
        b3_toml("setup_actions", "run", "echo", &["run"], "."),
        b3_toml("setup_actions", "review", "echo", &["review"], "."),
        b3_toml("setup_actions", "fail", "echo", &["fail"], "."),
    ]
    .concat();
    write_b3_config(&rig.project_root.join("worktree"), &config);
    for action in ["run", "fail"] {
        let command = b3_command(action, "echo", &[action], ".");
        rig.seed_trust(
            &rig.project_root,
            action,
            &canonical_sha256(action, std::slice::from_ref(&command)),
        );
    }
    rig.quick.set_running(true);
    rig.quick.set_action_outcome("fail", B3SpawnOutcome::Quota);

    let response = rig
        .submit(
            "b3-card",
            b3_thread_create("b3-card", &rig.pid, Some(WorkspaceMode::Worktree)),
        )
        .await;
    assert_eq!(response.status, CommandStatus::Accepted, "{response:?}");
    let thread_id = response.data["thread_id"]
        .as_str()
        .expect("thread id")
        .to_owned();

    let cards = setup_card_activities(&rig.storage, &thread_id).await;
    assert_eq!(
        cards.len(),
        1,
        "a new worktree must emit exactly one persisted setup card: {cards:?}"
    );
    let payload = &cards[0]["activity"]["payload"];
    assert_eq!(
        payload["branch"],
        json!(braid_core::worktree_naming::placeholder_branch_name(
            &thread_id
        ))
    );
    assert_eq!(payload["base_branch"], json!("main"));
    assert_eq!(
        payload["path"],
        json!(rig.project_root.join("worktree").to_string_lossy())
    );

    let actions = payload["setup_actions"]
        .as_array()
        .expect("setup actions array");
    assert_eq!(actions.len(), 3);
    let ids: Vec<&str> = actions
        .iter()
        .map(|action| action["action_id"].as_str().expect("action id"))
        .collect();
    assert_eq!(ids, vec!["run", "review", "fail"]);
    assert_eq!(actions[0]["status"], json!("running"));
    assert_eq!(actions[0]["pty_session_id"], json!("pty-b3-1"));
    assert_eq!(actions[0]["output_available"], json!(true));
    assert_eq!(actions[0]["commands"][0]["command"], json!("echo"));
    assert_eq!(actions[0]["commands"][0]["args"], json!(["run"]));
    assert_eq!(actions[1]["status"], json!("pending_approval"));
    assert_eq!(actions[1]["pty_session_id"], Value::Null);
    assert_eq!(actions[2]["status"], json!("failed"));
    assert_eq!(actions[2]["pty_session_id"], Value::Null);
    assert_eq!(actions[2]["output_available"], json!(false));
    assert!(
        actions[2]["reason"]
            .as_str()
            .is_some_and(|reason| reason.contains("quota")),
        "the failed action must carry its reason: {:?}",
        actions[2]["reason"]
    );
    rig.handle.shutdown().await;
}

// REQ-019 / AC-025: a retained terminal that is gone reports unavailable output instead of a
// permanently running setup action.
#[tokio::test]
async fn b3_setup_card_reports_unavailable_output_when_pty_was_purged() {
    let rig = B3Rig::new(None).await;
    let config = b3_toml("setup_actions", "build", "echo", &["build"], ".");
    write_b3_config(&rig.project_root.join("worktree"), &config);
    let command = b3_command("build", "echo", &["build"], ".");
    rig.seed_trust(
        &rig.project_root,
        "build",
        &canonical_sha256("build", std::slice::from_ref(&command)),
    );
    rig.quick.set_running(false);

    let response = rig
        .submit(
            "b3-purged",
            b3_thread_create("b3-purged", &rig.pid, Some(WorkspaceMode::Worktree)),
        )
        .await;
    assert_eq!(response.status, CommandStatus::Accepted, "{response:?}");
    let thread_id = response.data["thread_id"]
        .as_str()
        .expect("thread id")
        .to_owned();
    let cards = setup_card_activities(&rig.storage, &thread_id).await;
    assert_eq!(cards.len(), 1, "{cards:?}");
    let action = &cards[0]["activity"]["payload"]["setup_actions"][0];
    assert_eq!(
        action["status"],
        json!("succeeded"),
        "a purged terminal must not stay running: {action}"
    );
    assert_eq!(
        action["output_available"],
        json!(false),
        "a purged terminal reports that the setup tail is unavailable: {action}"
    );
    rig.handle.shutdown().await;
}

// REQ-005 / AC-009: a setup spawn failure still creates the thread with a System warning.
#[tokio::test]
async fn b3_thread_create_setup_action_spawn_failure_still_succeeds() {
    let rig = B3Rig::new(None).await;
    let command = b3_command("setup", "echo", &["setup"], ".");
    write_b3_config(
        &rig.project_root.join("worktree"),
        &b3_toml("setup_actions", "setup", "echo", &["setup"], "."),
    );
    rig.seed_trust(
        &rig.project_root,
        "setup",
        &canonical_sha256("setup", std::slice::from_ref(&command)),
    );
    rig.quick.set_outcome(B3SpawnOutcome::Quota);
    let response = rig
        .submit(
            "b3-create-fail",
            b3_thread_create("b3-create-fail", &rig.pid, Some(WorkspaceMode::Worktree)),
        )
        .await;
    assert_eq!(response.status, CommandStatus::Accepted, "{response:?}");
    let thread_id = response.data["thread_id"]
        .as_str()
        .expect("thread id")
        .to_owned();
    let subscription = rig
        .handle
        .bus()
        .open_subscription(&rig.storage, &thread_id, 0)
        .await
        .expect("b3 subscribe");
    let envelope = b3_replay_event(&subscription.replay, |event| {
        matches!(&event.event, ServerEvent::Activity { activity }
                if activity.kind == ActivityKind::System)
    });
    assert!(matches!(&envelope.event, ServerEvent::Activity { .. }));
    assert!(!subscription.replay.iter().any(|event| {
        matches!(&event.event, ServerEvent::QuickActionsUpdated { .. })
            || matches!(&event.event, ServerEvent::ActionApprovalRequested { .. })
    }));
    rig.handle.shutdown().await;
}

// REQ-005 / AC-009: untrusted setup actions persist a pending row and broadcast a request.
#[tokio::test]
async fn b3_thread_create_untrusted_setup_action_creates_pending() {
    let rig = B3Rig::new(None).await;
    write_b3_config(
        &rig.project_root.join("worktree"),
        &b3_toml("setup_actions", "setup", "echo", &["setup"], "."),
    );
    let response = rig
        .submit(
            "b3-create-untrusted",
            b3_thread_create(
                "b3-create-untrusted",
                &rig.pid,
                Some(WorkspaceMode::Worktree),
            ),
        )
        .await;
    assert_eq!(response.status, CommandStatus::Accepted, "{response:?}");
    let thread_id = response.data["thread_id"]
        .as_str()
        .expect("thread id")
        .to_owned();
    let ws = b3_new_worktree_ws(&rig).await;
    let pending = rig
        .storage
        .list_pending_action_approvals(&ws)
        .await
        .expect("pending");
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].action_id, "setup");
    assert!(rig.quick.calls().spawned.is_empty());
    let subscription = rig
        .handle
        .bus()
        .open_subscription(&rig.storage, &thread_id, 0)
        .await
        .expect("b3 subscribe");
    let envelope = b3_replay_event(&subscription.replay, |event| {
        matches!(&event.event, ServerEvent::ActionApprovalRequested { .. })
    });
    assert!(
        matches!(&envelope.event, ServerEvent::ActionApprovalRequested { approval, .. }
            if approval.approval_id == pending[0].approval_id)
    );
    rig.handle.shutdown().await;
}

// REQ-005 / AC-008: malformed or escaping setup actions are skipped with a warning.
#[tokio::test]
async fn b3_thread_create_malformed_or_bad_cwd_setup_actions_skipped() {
    let rig = B3Rig::new(None).await;
    write_b3_config(&rig.project_root.join("worktree"), "not = [valid toml");
    let first = rig
        .submit(
            "b3-create-bad-toml",
            b3_thread_create(
                "b3-create-bad-toml",
                &rig.pid,
                Some(WorkspaceMode::Worktree),
            ),
        )
        .await;
    assert_eq!(first.status, CommandStatus::Accepted, "{first:?}");
    let thread_id = first.data["thread_id"]
        .as_str()
        .expect("thread id")
        .to_owned();
    let ws = b3_new_worktree_ws(&rig).await;
    let subscription = rig
        .handle
        .bus()
        .open_subscription(&rig.storage, &thread_id, 0)
        .await
        .expect("b3 subscribe");
    let envelope = b3_replay_event(&subscription.replay, |event| {
        matches!(&event.event, ServerEvent::Activity { activity }
                if activity.kind == ActivityKind::System || activity.kind == ActivityKind::Error)
    });
    assert!(matches!(&envelope.event, ServerEvent::Activity { .. }));
    assert!(
        rig.storage
            .list_pending_action_approvals(&ws)
            .await
            .expect("pending")
            .is_empty()
    );
    assert!(rig.quick.calls().spawned.is_empty());

    let rig2 = B3Rig::new(None).await;
    write_b3_config(
        &rig2.project_root.join("worktree"),
        &b3_toml("setup_actions", "setup", "echo", &["bad"], "../outside"),
    );
    let second = rig2
        .submit(
            "b3-create-bad-cwd",
            b3_thread_create(
                "b3-create-bad-cwd",
                &rig2.pid,
                Some(WorkspaceMode::Worktree),
            ),
        )
        .await;
    assert_eq!(second.status, CommandStatus::Accepted, "{second:?}");
    let ws2 = b3_new_worktree_ws(&rig2).await;
    assert!(
        rig2.storage
            .list_pending_action_approvals(&ws2)
            .await
            .expect("pending")
            .is_empty()
    );
    assert!(rig2.quick.calls().spawned.is_empty());
    rig.handle.shutdown().await;
    rig2.handle.shutdown().await;
}

// REQ-005 / AC-009: startup reconciliation cancels approvals left pending by a prior run.
#[tokio::test]
async fn b3_startup_reconciliation_cancels_pending_approvals() {
    let dir = tempfile::tempdir().expect("b3 startup temp");
    let storage = open_storage(dir.path()).await;
    let root = dir.path().join("project");
    std::fs::create_dir_all(&root).expect("project root");
    let pid = storage
        .create_project("B3 startup", &root.to_string_lossy(), "main")
        .await
        .expect("project")
        .project_id;
    let ws = storage
        .list_workspaces(&pid)
        .await
        .expect("workspaces")
        .into_iter()
        .find(|workspace| workspace.kind == WorkspaceKind::Main)
        .expect("main workspace")
        .workspace_id;
    add_approval(&storage, "b3-startup-pending", &pid, &ws).await;
    assert_eq!(
        storage
            .get_action_approval("b3-startup-pending")
            .await
            .expect("row")
            .expect("exists")
            .status,
        ActionApprovalStatus::Pending
    );
    let blobs = BlobStore::new(dir.path().join("blobs"));
    let registry: Arc<dyn ProviderRegistry> = Arc::new(MockRegistry::new(Vec::new()));
    let ports = Arc::new(FakePorts::default());
    let runtime_config = RuntimeConfig {
        trust_store_path: dir.path().join("trusted_actions.json"),
        ..Default::default()
    };
    let handle = Runtime::spawn_with_ports(
        storage.clone(),
        registry,
        blobs,
        runtime_config,
        RuntimePorts {
            git: ports.clone() as Arc<dyn GitWorkspacePort>,
            watcher: ports.clone() as Arc<dyn WorkspaceWatcherPort>,
            quick_action: Arc::new(B3QuickPorts::default()) as Arc<dyn QuickActionRunnerPort>,
            ..RuntimePorts::default()
        },
    )
    .await
    .expect("b3 runtime");
    assert_eq!(
        storage
            .get_action_approval("b3-startup-pending")
            .await
            .expect("row")
            .expect("exists")
            .status,
        ActionApprovalStatus::Cancelled
    );
    handle.shutdown().await;
}
