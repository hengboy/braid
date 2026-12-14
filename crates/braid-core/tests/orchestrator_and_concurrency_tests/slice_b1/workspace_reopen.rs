use super::*;

async fn workspace_status(storage: &Storage, workspace_id: &str) -> WorkspaceStatus {
    storage
        .get_workspace(workspace_id)
        .await
        .expect("read workspace")
        .expect("workspace exists")
        .status
}

fn reopen_command(project_id: &str, workspace_id: &str) -> Command {
    Command::WorkspaceReopen {
        project_id: project_id.to_owned(),
        workspace_id: workspace_id.to_owned(),
    }
}

// A finished worktree is not a dead end: the next send restores the recorded checkout and runs the
// turn in it without creating a second thread or workspace.
#[tokio::test]
async fn send_to_a_finished_workspace_reopens_and_dispatches() {
    let rig = PortsRig::new(caps(true, true, true), None).await;
    add_thread(&rig.storage, &rig.pid, &rig.wt_ws, "thread-wt-reopen").await;
    let mut events = rig.handle.events();

    let finished = rig.submit("finish-before-reopen", rig.finish()).await;
    assert_eq!(finished.status, CommandStatus::Accepted, "{finished:?}");
    assert_eq!(
        workspace_status(&rig.storage, &rig.wt_ws).await,
        WorkspaceStatus::Cleaned
    );

    let response = rig
        .submit(
            "send-after-reopen",
            message(
                "thread-wt-reopen",
                "continue after finish",
                DispatchMode::StartImmediately,
                DeliveryIntent::Auto,
                None,
                None,
                None,
            ),
        )
        .await;
    assert_eq!(response.status, CommandStatus::Accepted, "{response:?}");

    let calls = rig.ports.calls();
    assert_eq!(calls.reopened.len(), 1, "one reopen reaches the Git port");
    assert!(
        calls.worktrees.is_empty(),
        "an automatic reopen never creates a second workspace checkout"
    );
    assert_eq!(calls.reopened[0].workspace_id, rig.wt_ws);
    assert_eq!(calls.reopened[0].branch_name, "braid/demo-12345678");
    assert_eq!(
        response.data["dispatch"], "start_immediately",
        "the turn starts in the restored checkout"
    );
    assert!(
        calls.watched.iter().any(|(id, _)| id == &rig.wt_ws),
        "the reopened workspace is watched again"
    );
    assert_eq!(
        workspace_status(&rig.storage, &rig.wt_ws).await,
        WorkspaceStatus::Active
    );

    let activity = recv_event(&mut events, |event| {
        matches!(event.event, ServerEvent::Activity { .. })
    })
    .await;
    assert!(
        matches!(
            activity.event,
            ServerEvent::Activity { activity } if activity.summary.contains("reopened")
        ),
        "the timeline explains why the workspace became writable"
    );

    assert!(
        wait_until(|| {
            let provider = rig.provider.clone();
            async move { provider.start_calls() >= 1 }
        })
        .await,
        "the turn reaches the provider after the reopen"
    );
    rig.handle.shutdown().await;
}

// A rejected reopen is the send's error: no message, no turn and no status change survive.
#[tokio::test]
async fn a_failed_automatic_reopen_keeps_the_workspace_cleaned() {
    let rig = PortsRig::new(caps(true, true, true), None).await;
    add_thread(&rig.storage, &rig.pid, &rig.wt_ws, "thread-wt-fail").await;
    set_workspace_status(&rig.storage, &rig.wt_ws, WorkspaceStatus::Cleaned).await;
    rig.ports.set_reopen(ReopenBehavior::Conflict);

    let response = rig
        .submit(
            "send-failed-reopen",
            message(
                "thread-wt-fail",
                "continue",
                DispatchMode::StartImmediately,
                DeliveryIntent::Auto,
                None,
                None,
                None,
            ),
        )
        .await;
    assert_code(&response, ErrorCode::WorktreeConflict);
    assert_eq!(
        workspace_status(&rig.storage, &rig.wt_ws).await,
        WorkspaceStatus::Cleaned
    );
    assert!(
        rig.storage
            .list_turns("thread-wt-fail")
            .await
            .expect("list turns")
            .is_empty(),
        "a rejected reopen persists no turn"
    );
    assert_eq!(rig.ports.calls().reopened.len(), 1);
    assert_eq!(rig.provider.start_calls(), 0);
    rig.handle.shutdown().await;
}

// The explicit command shares the same path: it activates the workspace, records the branch truth
// and becomes a no-op once the checkout is already open.
#[tokio::test]
async fn explicit_reopen_reactivates_and_is_idempotent() {
    let rig = PortsRig::new(caps(true, true, true), None).await;
    add_thread(&rig.storage, &rig.pid, &rig.wt_ws, "thread-wt-explicit").await;
    set_workspace_status(&rig.storage, &rig.wt_ws, WorkspaceStatus::Cleaned).await;

    let response = rig
        .submit("reopen-explicit", reopen_command(&rig.pid, &rig.wt_ws))
        .await;
    assert_eq!(response.status, CommandStatus::Accepted, "{response:?}");
    let result: WorkspaceReopenResult =
        serde_json::from_value(response.data).expect("reopen result DTO");
    assert_eq!(result.workspace.workspace_id, rig.wt_ws);
    assert_eq!(result.workspace.status, WorkspaceStatus::Active);
    assert!(!result.branch_recreated);
    assert_eq!(rig.ports.calls().reopened.len(), 1);

    let again = rig
        .submit("reopen-again", reopen_command(&rig.pid, &rig.wt_ws))
        .await;
    assert_eq!(again.status, CommandStatus::Accepted, "{again:?}");
    assert_eq!(
        rig.ports.calls().reopened.len(),
        1,
        "an already open workspace is a no-op"
    );

    assert_code(
        &rig.submit("reopen-main", reopen_command(&rig.pid, &rig.main_ws))
            .await,
        ErrorCode::InvalidState,
    );
    assert_code(
        &rig.submit("reopen-missing", reopen_command(&rig.pid, "ws-missing"))
            .await,
        ErrorCode::NotFound,
    );
    assert_code(
        &rig.submit(
            "reopen-foreign",
            reopen_command("foreign-project", &rig.wt_ws),
        )
        .await,
        ErrorCode::ValidationFailed,
    );
    assert_eq!(
        rig.ports.calls().reopened.len(),
        1,
        "rejected requests never reach the Git port"
    );
    assert_eq!(
        workspace_status(&rig.storage, &rig.wt_ws).await,
        WorkspaceStatus::Active
    );
    rig.handle.shutdown().await;
}
