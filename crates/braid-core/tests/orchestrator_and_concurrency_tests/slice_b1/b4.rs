use super::*;
use braid_protocol::domain::WorkspaceSetupGate;

fn b4_wait_config() -> String {
    format!(
        "[worktree]\nsetup_startup = \"wait\"\n{}",
        b3_toml("setup_actions", "setup", "echo", &["setup"], ".")
    )
}

async fn b4_workspace_gate(storage: &Storage, workspace_id: &str) -> WorkspaceSetupGate {
    storage
        .get_workspace(workspace_id)
        .await
        .expect("read workspace")
        .expect("workspace exists")
        .setup_gate
}

async fn b4_turn_statuses(storage: &Storage, thread_id: &str) -> Vec<TurnStatus> {
    storage
        .list_turns(thread_id)
        .await
        .expect("list turns")
        .into_iter()
        .map(|turn| turn.status)
        .collect()
}

// A wait-configured worktree holds its first message until the running setup terminal exits.
#[tokio::test]
async fn b4_wait_setup_gate_holds_first_message_and_settles() {
    let rig = B3Rig::new(None).await;
    write_b3_config(&rig.project_root.join("worktree"), &b4_wait_config());
    let command = b3_command("setup", "echo", &["setup"], ".");
    rig.seed_trust(
        &rig.project_root,
        "setup",
        &canonical_sha256("setup", std::slice::from_ref(&command)),
    );
    rig.quick.set_running(true);

    let created = rig
        .submit(
            "b4-wait-create",
            b3_thread_create("b4-wait-create", &rig.pid, Some(WorkspaceMode::Worktree)),
        )
        .await;
    assert_eq!(created.status, CommandStatus::Accepted, "{created:?}");
    let thread_id = created.data["thread_id"]
        .as_str()
        .expect("thread id")
        .to_owned();
    let ws = b3_new_worktree_ws(&rig).await;
    assert_eq!(
        b4_workspace_gate(&rig.storage, &ws).await,
        WorkspaceSetupGate::Waiting,
        "a wait-configured running setup must hold the workspace"
    );

    let submitted = rig
        .submit(
            "b4-wait-message",
            message(
                &thread_id,
                "hello",
                DispatchMode::StartImmediately,
                DeliveryIntent::Auto,
                None,
                None,
                None,
            ),
        )
        .await;
    assert_eq!(submitted.status, CommandStatus::Accepted, "{submitted:?}");
    assert_eq!(
        submitted.data["dispatch"],
        json!("held_by_setup"),
        "the first message must queue without dispatching"
    );
    assert_eq!(
        rig.provider.start_calls(),
        0,
        "the provider must not start while setup runs"
    );
    let thread = rig
        .storage
        .get_thread(&thread_id)
        .await
        .expect("read thread")
        .expect("thread exists");
    assert!(
        thread.queue_held,
        "the queued first turn must be queue-held"
    );
    assert_eq!(
        b4_turn_statuses(&rig.storage, &thread_id).await,
        vec![TurnStatus::Queued]
    );

    rig.quick.set_running(false);
    assert!(
        wait_until(|| {
            let provider = rig.provider.clone();
            async move { provider.start_calls() >= 1 }
        })
        .await,
        "setup completion must release the queued turn"
    );
    assert_eq!(
        b4_workspace_gate(&rig.storage, &ws).await,
        WorkspaceSetupGate::None
    );
    assert!(
        !rig.storage
            .get_thread(&thread_id)
            .await
            .expect("read thread")
            .expect("thread exists")
            .queue_held,
        "the setup release must clear the queue hold"
    );
    rig.handle.shutdown().await;
}

// setup_startup = "immediate" keeps the existing immediate dispatch behavior.
#[tokio::test]
async fn b4_immediate_setup_does_not_hold_the_first_message() {
    let rig = B3Rig::new(None).await;
    let config = format!(
        "[worktree]\nsetup_startup = \"immediate\"\n{}",
        b3_toml("setup_actions", "setup", "echo", &["setup"], ".")
    );
    write_b3_config(&rig.project_root.join("worktree"), &config);
    let command = b3_command("setup", "echo", &["setup"], ".");
    rig.seed_trust(
        &rig.project_root,
        "setup",
        &canonical_sha256("setup", std::slice::from_ref(&command)),
    );
    rig.quick.set_running(true);

    let created = rig
        .submit(
            "b4-immediate-create",
            b3_thread_create(
                "b4-immediate-create",
                &rig.pid,
                Some(WorkspaceMode::Worktree),
            ),
        )
        .await;
    assert_eq!(created.status, CommandStatus::Accepted, "{created:?}");
    let thread_id = created.data["thread_id"]
        .as_str()
        .expect("thread id")
        .to_owned();
    let ws = b3_new_worktree_ws(&rig).await;
    assert_eq!(
        b4_workspace_gate(&rig.storage, &ws).await,
        WorkspaceSetupGate::None
    );

    let submitted = rig
        .submit(
            "b4-immediate-message",
            message(
                &thread_id,
                "hello",
                DispatchMode::StartImmediately,
                DeliveryIntent::Auto,
                None,
                None,
                None,
            ),
        )
        .await;
    assert_eq!(submitted.status, CommandStatus::Accepted, "{submitted:?}");
    assert_eq!(submitted.data["dispatch"], json!("start_immediately"));
    assert!(
        wait_until(|| {
            let provider = rig.provider.clone();
            async move { provider.start_calls() >= 1 }
        })
        .await,
        "an immediate workspace dispatches without waiting"
    );
    rig.handle.shutdown().await;
}

// A pending approval keeps the gate held until the operator skips; retry re-arms the gate.
#[tokio::test]
async fn b4_pending_approval_stays_held_and_skip_retry_are_durable() {
    let rig = B3Rig::new(None).await;
    write_b3_config(&rig.project_root.join("worktree"), &b4_wait_config());
    let created = rig
        .submit(
            "b4-pending-create",
            b3_thread_create("b4-pending-create", &rig.pid, Some(WorkspaceMode::Worktree)),
        )
        .await;
    assert_eq!(created.status, CommandStatus::Accepted, "{created:?}");
    let thread_id = created.data["thread_id"]
        .as_str()
        .expect("thread id")
        .to_owned();
    let ws = b3_new_worktree_ws(&rig).await;
    assert_eq!(
        b4_workspace_gate(&rig.storage, &ws).await,
        WorkspaceSetupGate::Waiting
    );

    let submitted = rig
        .submit(
            "b4-pending-message",
            message(
                &thread_id,
                "hello",
                DispatchMode::StartImmediately,
                DeliveryIntent::Auto,
                None,
                None,
                None,
            ),
        )
        .await;
    assert_eq!(submitted.status, CommandStatus::Accepted, "{submitted:?}");
    assert_eq!(submitted.data["dispatch"], json!("held_by_setup"));
    tokio::time::sleep(Duration::from_millis(250)).await;
    assert_eq!(
        rig.provider.start_calls(),
        0,
        "pending approval must keep the queue held"
    );

    let skipped = rig
        .submit(
            "b4-skip",
            Command::WorkspaceSetupSkip {
                project_id: rig.pid.clone(),
                workspace_id: ws.clone(),
            },
        )
        .await;
    assert_eq!(skipped.status, CommandStatus::Accepted, "{skipped:?}");
    assert_eq!(
        b4_workspace_gate(&rig.storage, &ws).await,
        WorkspaceSetupGate::Skipped
    );
    assert!(
        wait_until(|| {
            let provider = rig.provider.clone();
            async move { provider.start_calls() >= 1 }
        })
        .await,
        "skipping setup releases the queued turn"
    );

    let retried = rig
        .submit(
            "b4-retry",
            Command::WorkspaceSetupRetry {
                project_id: rig.pid.clone(),
                workspace_id: ws.clone(),
            },
        )
        .await;
    assert_eq!(retried.status, CommandStatus::Accepted, "{retried:?}");
    assert_eq!(
        b4_workspace_gate(&rig.storage, &ws).await,
        WorkspaceSetupGate::Waiting,
        "retry re-arms the gate when setup still needs approval"
    );
    rig.handle.shutdown().await;
}

async fn b4_archive_rig(config: &str, trust_archive: bool) -> B3Rig {
    let rig = B3Rig::new(None).await;
    write_b3_config(&rig.worktree_root, config);
    if trust_archive {
        let command = b3_command("archive", "echo", &["archive"], ".");
        rig.seed_trust(
            &rig.project_root,
            "archive",
            &canonical_sha256("archive", std::slice::from_ref(&command)),
        );
    }
    rig
}

fn b4_clean(rig: &B3Rig) -> Command {
    Command::WorkspaceClean {
        project_id: rig.pid.clone(),
        workspace_id: rig.wt_ws.clone(),
        force: true,
    }
}

// Trusted archive actions run before the checkout is removed.
#[tokio::test]
async fn b4_clean_runs_trusted_archive_action_before_removal() {
    let rig = b4_archive_rig(
        &b3_toml("archive_actions", "archive", "echo", &["archive"], "."),
        true,
    )
    .await;
    let response = rig.submit("b4-clean-trusted", b4_clean(&rig)).await;
    assert_eq!(response.status, CommandStatus::Accepted, "{response:?}");
    let spawned = rig.quick.calls().spawned;
    assert_eq!(spawned.len(), 1, "archive action must spawn once");
    assert_eq!(spawned[0].action_id, "archive");
    assert_eq!(spawned[0].workspace_id, rig.wt_ws);
    assert_eq!(
        rig.ports.calls().removed.len(),
        1,
        "the worktree is removed after the archive action"
    );
    assert_eq!(
        rig.storage
            .get_workspace(&rig.wt_ws)
            .await
            .expect("read workspace")
            .expect("workspace exists")
            .status,
        WorkspaceStatus::Cleaned
    );
    rig.handle.shutdown().await;
}

// An untrusted or failed archive action blocks removal and preserves the active checkout.
#[tokio::test]
async fn b4_untrusted_or_failed_archive_action_blocks_clean() {
    let rig = b4_archive_rig(
        &b3_toml("archive_actions", "archive", "echo", &["archive"], "."),
        false,
    )
    .await;
    let rejected = rig.submit("b4-clean-untrusted", b4_clean(&rig)).await;
    assert_eq!(rejected.status, CommandStatus::Rejected, "{rejected:?}");
    assert_eq!(
        rejected.error.as_ref().expect("error").code,
        ErrorCode::ValidationFailed
    );
    assert!(rig.quick.calls().spawned.is_empty());
    assert!(rig.ports.calls().removed.is_empty());
    assert_eq!(
        rig.storage
            .get_workspace(&rig.wt_ws)
            .await
            .expect("read workspace")
            .expect("workspace exists")
            .status,
        WorkspaceStatus::Active
    );
    rig.handle.shutdown().await;

    let rig = b4_archive_rig(
        &b3_toml("archive_actions", "archive", "echo", &["archive"], "."),
        true,
    )
    .await;
    rig.quick.set_outcome(B3SpawnOutcome::System);
    let failed = rig.submit("b4-clean-failed", b4_clean(&rig)).await;
    assert_eq!(failed.status, CommandStatus::Rejected, "{failed:?}");
    assert_eq!(
        failed.error.as_ref().expect("error").code,
        ErrorCode::Internal
    );
    assert!(rig.ports.calls().removed.is_empty());
    assert_eq!(
        rig.storage
            .get_workspace(&rig.wt_ws)
            .await
            .expect("read workspace")
            .expect("workspace exists")
            .status,
        WorkspaceStatus::Active
    );
    rig.handle.shutdown().await;
}

// Startup reconciliation releases a waiting setup gate left by a previous host process so the
// persisted queued first turn is never deadlocked.
#[tokio::test]
async fn b4_startup_recovery_releases_waiting_setup_gate() {
    let rig = B3Rig::new(None).await;
    sqlx::query("UPDATE proj_workspaces SET setup_gate = 'waiting' WHERE workspace_id = ?")
        .bind(&rig.wt_ws)
        .execute(rig.storage.write_pool())
        .await
        .expect("seed waiting gate");
    sqlx::query("UPDATE proj_threads SET queue_held = 1 WHERE thread_id = ?")
        .bind(&rig.tid)
        .execute(rig.storage.write_pool())
        .await
        .expect("seed queue hold");
    insert_turn(
        &rig.storage,
        &rig.tid,
        "b4-recover-turn",
        1,
        TurnStatus::Queued,
        Some(1),
        None,
        "recover me",
        &[],
    )
    .await;

    rig.handle
        .reconcile_and_resume()
        .await
        .expect("startup reconciliation");
    assert_eq!(
        b4_workspace_gate(&rig.storage, &rig.wt_ws).await,
        WorkspaceSetupGate::None,
        "a waiting gate must not survive startup"
    );
    assert!(
        wait_until(|| {
            let provider = rig.provider.clone();
            async move { provider.start_calls() >= 1 }
        })
        .await,
        "the queued turn must dispatch after startup recovery"
    );
    rig.handle.shutdown().await;
}
