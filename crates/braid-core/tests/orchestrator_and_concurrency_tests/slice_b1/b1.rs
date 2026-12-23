use super::*;

// REQ-001 / AC-001: the orchestrator passes the persisted thread id to Git and stores the branch
// the Git port actually returned.
#[tokio::test]
async fn b1_worktree_thread_create_passes_thread_id_and_persists_branch() {
    let dir = tempfile::tempdir().expect("temp dir");
    let root = dir.path().join("repo-root");
    std::fs::create_dir_all(&root).expect("usable project root");
    let storage = open_storage(dir.path()).await;
    let provider = Arc::new(MockProvider::new("codex", caps(true, true, true)));
    let registry: Arc<dyn ProviderRegistry> = Arc::new(MockRegistry::new(vec![provider]));
    let ports = Arc::new(FakePorts::default());
    let handle = Runtime::spawn_with_ports(
        storage.clone(),
        registry,
        BlobStore::new(dir.path().join("blobs")),
        RuntimeConfig::default(),
        RuntimePorts {
            git: ports.clone() as Arc<dyn GitWorkspacePort>,
            watcher: ports.clone() as Arc<dyn WorkspaceWatcherPort>,
            quick_action: ports.clone() as Arc<dyn QuickActionRunnerPort>,
            ..RuntimePorts::default()
        },
    )
    .await
    .expect("runtime with injected ports");
    let pid = storage
        .create_project("Demo", root.to_str().expect("utf8 root"), "main")
        .await
        .expect("project")
        .project_id;
    let response = handle
        .submit(envelope(
            "create-worktree-thread",
            Command::ThreadCreate(ThreadCreateParams {
                project_id: pid.clone(),
                title: "Review the branch".to_owned(),
                provider: "codex".to_owned(),
                model: "model-a".to_owned(),
                reasoning_effort: None,
                permission_mode: PermissionMode::Supervised,
                interaction_mode: InteractionMode::Normal,
                workspace_mode: Some(WorkspaceMode::Worktree),
                worktree_base_branch: None,
            }),
        ))
        .await
        .expect("submit thread create");
    assert_eq!(response.status, CommandStatus::Accepted, "{response:?}");
    let tid = response.data["thread_id"]
        .as_str()
        .expect("thread id")
        .to_owned();
    let created = ports.calls().worktrees;
    assert_eq!(created.len(), 1, "exactly one worktree must be requested");
    assert_eq!(
        created[0].thread_id, tid,
        "the Git port receives the persisted thread id"
    );
    assert!(
        created[0].base_branch.is_none(),
        "no explicit base branch lets the repository default decide"
    );
    let thread = storage
        .get_thread(&tid)
        .await
        .expect("thread")
        .expect("persisted thread");
    let workspace = storage
        .get_workspace(&thread.workspace_id)
        .await
        .expect("workspace")
        .expect("persisted workspace");
    assert_eq!(
        workspace.branch_name,
        braid_core::worktree_naming::placeholder_branch_name(&tid),
        "the composed path persists exactly the branch returned by the Git port"
    );
    handle.shutdown().await;
}

// REQ-001 / AC-001: an explicit worktree base branch becomes the checkout base while the branch
// name stays derived from the title.
#[tokio::test]
async fn b1_thread_create_worktree_uses_selected_base_branch() {
    let dir = tempfile::tempdir().expect("temp dir");
    let root = dir.path().join("repo-root");
    std::fs::create_dir_all(&root).expect("usable project root");
    let storage = open_storage(dir.path()).await;
    let provider = Arc::new(MockProvider::new("codex", caps(true, true, true)));
    let registry: Arc<dyn ProviderRegistry> = Arc::new(MockRegistry::new(vec![provider]));
    let ports = Arc::new(FakePorts::default());
    let handle = Runtime::spawn_with_ports(
        storage.clone(),
        registry,
        BlobStore::new(dir.path().join("blobs")),
        RuntimeConfig::default(),
        RuntimePorts {
            git: ports.clone() as Arc<dyn GitWorkspacePort>,
            watcher: ports.clone() as Arc<dyn WorkspaceWatcherPort>,
            quick_action: ports.clone() as Arc<dyn QuickActionRunnerPort>,
            ..RuntimePorts::default()
        },
    )
    .await
    .expect("runtime with injected ports");
    let pid = storage
        .create_project("Demo", root.to_str().expect("utf8 root"), "main")
        .await
        .expect("project")
        .project_id;
    let response = handle
        .submit(envelope(
            "create-worktree-base",
            Command::ThreadCreate(ThreadCreateParams {
                project_id: pid.clone(),
                title: "Feature work".to_owned(),
                provider: "codex".to_owned(),
                model: "model-a".to_owned(),
                reasoning_effort: None,
                permission_mode: PermissionMode::Supervised,
                interaction_mode: InteractionMode::Normal,
                workspace_mode: Some(WorkspaceMode::Worktree),
                worktree_base_branch: Some("release".to_owned()),
            }),
        ))
        .await
        .expect("submit thread create");
    assert_eq!(response.status, CommandStatus::Accepted, "{response:?}");
    let created = ports.calls().worktrees;
    assert_eq!(created.len(), 1);
    assert_eq!(created[0].base_branch.as_deref(), Some("release"));
    let tid = response.data["thread_id"]
        .as_str()
        .expect("thread id")
        .to_owned();
    let thread = storage
        .get_thread(&tid)
        .await
        .expect("thread")
        .expect("persisted thread");
    let workspace = storage
        .get_workspace(&thread.workspace_id)
        .await
        .expect("workspace")
        .expect("persisted workspace");
    assert_eq!(workspace.kind, WorkspaceKind::Worktree);
    assert_eq!(workspace.base_branch.as_deref(), Some("release"));
    assert_eq!(
        workspace.branch_name,
        braid_core::worktree_naming::placeholder_branch_name(&tid)
    );
    assert_ne!(workspace.branch_name, "release");
    handle.shutdown().await;
}

// REQ-001 / AC-001: a new isolated worktree announces its workspace so clients that only track
// `workspace_updated` never miss the row; an ordinary creation has no workspace to announce.
#[tokio::test]
async fn b1_thread_create_worktree_publishes_workspace_updated() {
    let rig = PortsRig::new(caps(true, true, true), None).await;
    let mut events = rig.handle.events();
    let response = rig
        .submit(
            "create-worktree-workspace-event",
            Command::ThreadCreate(ThreadCreateParams {
                project_id: rig.pid.clone(),
                title: "Event work".to_owned(),
                provider: "codex".to_owned(),
                model: "model-a".to_owned(),
                reasoning_effort: None,
                permission_mode: PermissionMode::Supervised,
                interaction_mode: InteractionMode::Normal,
                workspace_mode: Some(WorkspaceMode::Worktree),
                worktree_base_branch: Some("release".to_owned()),
            }),
        )
        .await;
    assert_eq!(response.status, CommandStatus::Accepted, "{response:?}");
    let tid = response.data["thread_id"]
        .as_str()
        .expect("thread id")
        .to_owned();
    let thread = rig
        .storage
        .get_thread(&tid)
        .await
        .expect("thread")
        .expect("persisted thread");
    let created = rig.ports.calls().worktrees;
    assert_eq!(created.len(), 1);
    assert_eq!(created[0].workspace_id, thread.workspace_id);
    assert_eq!(created[0].base_branch.as_deref(), Some("release"));

    let envelope = recv_event(&mut events, |event| {
        matches!(
            &event.event,
            ServerEvent::WorkspaceUpdated { workspace }
                if workspace.workspace_id == thread.workspace_id
        )
    })
    .await;
    assert_eq!(envelope.stream_id, thread_stream_id(&tid));
    let ServerEvent::WorkspaceUpdated { workspace } = envelope.event else {
        unreachable!("the receiver filtered for a workspace update");
    };
    assert_eq!(workspace.workspace_id, thread.workspace_id);
    assert_eq!(workspace.project_id, rig.pid);
    assert_eq!(workspace.kind, WorkspaceKind::Worktree);
    assert_eq!(workspace.status, WorkspaceStatus::Active);
    assert_eq!(
        workspace.branch_name,
        braid_core::worktree_naming::placeholder_branch_name(&tid)
    );
    assert_ne!(workspace.branch_name, "release");
    assert_eq!(workspace.base_branch.as_deref(), Some("release"));
    assert_eq!(
        workspace.worktree_path,
        created[0]
            .repository_root
            .join("worktree")
            .to_string_lossy()
    );

    let ordinary = rig
        .submit(
            "create-main-workspace-event",
            Command::ThreadCreate(ThreadCreateParams {
                project_id: rig.pid.clone(),
                title: "Main work".to_owned(),
                provider: "codex".to_owned(),
                model: "model-a".to_owned(),
                reasoning_effort: None,
                permission_mode: PermissionMode::Supervised,
                interaction_mode: InteractionMode::Normal,
                workspace_mode: Some(WorkspaceMode::Main),
                worktree_base_branch: None,
            }),
        )
        .await;
    assert_eq!(ordinary.status, CommandStatus::Accepted, "{ordinary:?}");
    let main_tid = ordinary.data["thread_id"]
        .as_str()
        .expect("thread id")
        .to_owned();
    let main_thread = rig
        .storage
        .get_thread(&main_tid)
        .await
        .expect("thread")
        .expect("persisted thread");
    assert_eq!(
        main_thread.workspace_id, rig.main_ws,
        "an ordinary creation reuses the main workspace"
    );
    let spurious = tokio::time::timeout(Duration::from_millis(100), async {
        loop {
            match events.recv().await {
                Ok(envelope) if matches!(envelope.event, ServerEvent::WorkspaceUpdated { .. }) => {
                    break envelope;
                }
                Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {}
                Err(broadcast::error::RecvError::Closed) => {
                    panic!("event stream closed before an expected workspace update")
                }
            }
        }
    })
    .await;
    assert!(
        spurious.is_err(),
        "a creation without a new workspace must not publish one: {spurious:?}"
    );
    rig.handle.shutdown().await;
}

// REQ-001 / AC-001: an invalid worktree base branch rejects the whole command and creates no
// thread or checkout.
#[tokio::test]
async fn b1_thread_create_rejects_invalid_worktree_base_branch() {
    let dir = tempfile::tempdir().expect("temp dir");
    let root = dir.path().join("repo-root");
    std::fs::create_dir_all(&root).expect("usable project root");
    let storage = open_storage(dir.path()).await;
    let provider = Arc::new(MockProvider::new("codex", caps(true, true, true)));
    let registry: Arc<dyn ProviderRegistry> = Arc::new(MockRegistry::new(vec![provider]));
    let ports = Arc::new(FakePorts::default());
    let handle = Runtime::spawn_with_ports(
        storage.clone(),
        registry,
        BlobStore::new(dir.path().join("blobs")),
        RuntimeConfig::default(),
        RuntimePorts {
            git: ports.clone() as Arc<dyn GitWorkspacePort>,
            watcher: ports.clone() as Arc<dyn WorkspaceWatcherPort>,
            quick_action: ports.clone() as Arc<dyn QuickActionRunnerPort>,
            ..RuntimePorts::default()
        },
    )
    .await
    .expect("runtime with injected ports");
    let pid = storage
        .create_project("Demo", root.to_str().expect("utf8 root"), "main")
        .await
        .expect("project")
        .project_id;
    for (index, base) in ["-x", "a..b"].into_iter().enumerate() {
        let response = handle
            .submit(envelope(
                &format!("create-invalid-base-{index}"),
                Command::ThreadCreate(ThreadCreateParams {
                    project_id: pid.clone(),
                    title: "Feature work".to_owned(),
                    provider: "codex".to_owned(),
                    model: "model-a".to_owned(),
                    reasoning_effort: None,
                    permission_mode: PermissionMode::Supervised,
                    interaction_mode: InteractionMode::Normal,
                    workspace_mode: Some(WorkspaceMode::Worktree),
                    worktree_base_branch: Some(base.to_owned()),
                }),
            ))
            .await
            .expect("submit thread create");
        assert_code(&response, ErrorCode::ValidationFailed);
    }
    assert!(
        storage
            .list_threads(&pid)
            .await
            .expect("threads")
            .is_empty(),
        "rejected base branches must not create a thread"
    );
    assert!(
        ports.calls().worktrees.is_empty(),
        "invalid base branches must never reach the Git port"
    );
    handle.shutdown().await;
}

// REQ-001 / AC-001: a worktree base branch without a new isolated worktree is rejected instead of
// silently ignoring the selection.
#[tokio::test]
async fn b1_thread_create_rejects_worktree_base_branch_without_worktree() {
    let dir = tempfile::tempdir().expect("temp dir");
    let root = dir.path().join("repo-root");
    std::fs::create_dir_all(&root).expect("usable project root");
    let storage = open_storage(dir.path()).await;
    let provider = Arc::new(MockProvider::new("codex", caps(true, true, true)));
    let registry: Arc<dyn ProviderRegistry> = Arc::new(MockRegistry::new(vec![provider]));
    let ports = Arc::new(FakePorts::default());
    let handle = Runtime::spawn_with_ports(
        storage.clone(),
        registry,
        BlobStore::new(dir.path().join("blobs")),
        RuntimeConfig::default(),
        RuntimePorts {
            git: ports.clone() as Arc<dyn GitWorkspacePort>,
            watcher: ports.clone() as Arc<dyn WorkspaceWatcherPort>,
            quick_action: ports.clone() as Arc<dyn QuickActionRunnerPort>,
            ..RuntimePorts::default()
        },
    )
    .await
    .expect("runtime with injected ports");
    let pid = storage
        .create_project("Demo", root.to_str().expect("utf8 root"), "main")
        .await
        .expect("project")
        .project_id;
    for (index, mode) in [Some(WorkspaceMode::Main), Some(WorkspaceMode::Auto)]
        .into_iter()
        .enumerate()
    {
        let response = handle
            .submit(envelope(
                &format!("create-base-without-worktree-{index}"),
                Command::ThreadCreate(ThreadCreateParams {
                    project_id: pid.clone(),
                    title: "Feature work".to_owned(),
                    provider: "codex".to_owned(),
                    model: "model-a".to_owned(),
                    reasoning_effort: None,
                    permission_mode: PermissionMode::Supervised,
                    interaction_mode: InteractionMode::Normal,
                    workspace_mode: mode,
                    worktree_base_branch: Some("release".to_owned()),
                }),
            ))
            .await
            .expect("submit thread create");
        assert_code(&response, ErrorCode::ValidationFailed);
    }
    assert!(
        storage
            .list_threads(&pid)
            .await
            .expect("threads")
            .is_empty(),
        "fail-closed rejection must not create a thread"
    );
    assert!(
        ports.calls().worktrees.is_empty(),
        "no worktree may be requested when the mode does not isolate"
    );
    handle.shutdown().await;
}

// REQ-001 / AC-001: hidden No Project threads never isolate, so a worktree base branch there is
// rejected instead of creating a loose folder.
#[tokio::test]
async fn b1_thread_create_rejects_worktree_base_branch_in_hidden_space() {
    let dir = tempfile::tempdir().expect("temp dir");
    let storage = open_storage(dir.path()).await;
    storage
        .ensure_no_project_space()
        .await
        .expect("hidden space");
    let provider = Arc::new(MockProvider::new("codex", caps(true, true, true)));
    let registry: Arc<dyn ProviderRegistry> = Arc::new(MockRegistry::new(vec![provider]));
    let ports = Arc::new(FakePorts::default());
    let handle = Runtime::spawn_with_ports(
        storage.clone(),
        registry,
        BlobStore::new(dir.path().join("blobs")),
        RuntimeConfig::default(),
        RuntimePorts {
            git: ports.clone() as Arc<dyn GitWorkspacePort>,
            watcher: ports.clone() as Arc<dyn WorkspaceWatcherPort>,
            quick_action: ports.clone() as Arc<dyn QuickActionRunnerPort>,
            ..RuntimePorts::default()
        },
    )
    .await
    .expect("runtime with injected ports");
    let response = handle
        .submit(envelope(
            "create-base-in-hidden-space",
            Command::ThreadCreate(ThreadCreateParams {
                project_id: NO_PROJECT_ID.to_owned(),
                title: "Scratch".to_owned(),
                provider: "codex".to_owned(),
                model: "model-a".to_owned(),
                reasoning_effort: None,
                permission_mode: PermissionMode::Supervised,
                interaction_mode: InteractionMode::Normal,
                workspace_mode: Some(WorkspaceMode::Worktree),
                worktree_base_branch: Some("release".to_owned()),
            }),
        ))
        .await
        .expect("submit thread create");
    assert_code(&response, ErrorCode::ValidationFailed);
    assert!(
        storage
            .list_threads(NO_PROJECT_ID)
            .await
            .expect("hidden threads")
            .is_empty(),
        "fail-closed rejection must not create a hidden-space thread"
    );
    assert!(
        ports.calls().worktrees.is_empty(),
        "the hidden space must never request a worktree"
    );
    handle.shutdown().await;
}

// REQ-001 / AC-001: a worktree picked for an unstarted conversation binds that conversation to the
// new checkout in place, so no second empty thread is created.
#[tokio::test]
async fn b1_thread_isolate_binds_an_unstarted_thread_to_a_new_worktree() {
    let dir = tempfile::tempdir().expect("temp dir");
    let root = dir.path().join("repo-root");
    std::fs::create_dir_all(&root).expect("usable project root");
    let storage = open_storage(dir.path()).await;
    let provider = Arc::new(MockProvider::new("codex", caps(true, true, true)));
    let registry: Arc<dyn ProviderRegistry> = Arc::new(MockRegistry::new(vec![provider]));
    let ports = Arc::new(FakePorts::default());
    let handle = Runtime::spawn_with_ports(
        storage.clone(),
        registry,
        BlobStore::new(dir.path().join("blobs")),
        RuntimeConfig::default(),
        RuntimePorts {
            git: ports.clone() as Arc<dyn GitWorkspacePort>,
            watcher: ports.clone() as Arc<dyn WorkspaceWatcherPort>,
            quick_action: ports.clone() as Arc<dyn QuickActionRunnerPort>,
            ..RuntimePorts::default()
        },
    )
    .await
    .expect("runtime with injected ports");
    let pid = storage
        .create_project("Demo", root.to_str().expect("utf8 root"), "main")
        .await
        .expect("project")
        .project_id;
    let created = handle
        .submit(envelope(
            "create-main-thread",
            Command::ThreadCreate(ThreadCreateParams {
                project_id: pid.clone(),
                title: String::new(),
                provider: "codex".to_owned(),
                model: "model-a".to_owned(),
                reasoning_effort: None,
                permission_mode: PermissionMode::Supervised,
                interaction_mode: InteractionMode::Normal,
                workspace_mode: Some(WorkspaceMode::Main),
                worktree_base_branch: None,
            }),
        ))
        .await
        .expect("submit thread create");
    assert_eq!(created.status, CommandStatus::Accepted, "{created:?}");
    let tid = created.data["thread_id"]
        .as_str()
        .expect("thread id")
        .to_owned();
    let before = storage
        .get_thread(&tid)
        .await
        .expect("thread")
        .expect("persisted thread");
    assert_eq!(created.data["title"], "New Thread");

    let response = handle
        .submit(envelope(
            "isolate-thread",
            Command::ThreadIsolate {
                thread_id: tid.clone(),
            },
        ))
        .await
        .expect("submit thread isolate");
    assert_eq!(response.status, CommandStatus::Accepted, "{response:?}");
    assert_eq!(
        response.data["thread_id"].as_str(),
        Some(tid.as_str()),
        "the same conversation moves instead of a new one being created"
    );
    let requested = ports.calls().worktrees;
    assert_eq!(requested.len(), 1, "exactly one worktree must be requested");
    assert_eq!(requested[0].thread_id, tid);
    assert!(
        requested[0].base_branch.is_none(),
        "isolation lets the repository default decide"
    );
    let after = storage
        .get_thread(&tid)
        .await
        .expect("thread")
        .expect("persisted thread");
    assert_ne!(
        after.workspace_id, before.workspace_id,
        "the thread must leave its previous checkout"
    );
    let workspace = storage
        .get_workspace(&after.workspace_id)
        .await
        .expect("workspace")
        .expect("persisted workspace");
    assert_eq!(workspace.kind, WorkspaceKind::Worktree);
    assert_eq!(workspace.status, WorkspaceStatus::Active);
    assert_eq!(
        workspace.branch_name,
        braid_core::worktree_naming::placeholder_branch_name(&tid)
    );
    assert_eq!(workspace.base_branch.as_deref(), Some("main"));
    assert_eq!(
        storage.list_threads(&pid).await.expect("threads").len(),
        1,
        "the workspace switch must not add a row"
    );
    handle.shutdown().await;
}

// REQ-001 / AC-001: a started conversation keeps its checkout, because its provider session and
// checkpoints belong to the directory it ran in.
#[tokio::test]
async fn b1_thread_isolate_rejects_a_thread_that_already_has_a_turn() {
    let dir = tempfile::tempdir().expect("temp dir");
    let root = dir.path().join("repo-root");
    std::fs::create_dir_all(&root).expect("usable project root");
    let storage = open_storage(dir.path()).await;
    let provider = Arc::new(MockProvider::new("codex", caps(true, true, true)));
    let registry: Arc<dyn ProviderRegistry> = Arc::new(MockRegistry::new(vec![provider]));
    let ports = Arc::new(FakePorts::default());
    let handle = Runtime::spawn_with_ports(
        storage.clone(),
        registry,
        BlobStore::new(dir.path().join("blobs")),
        RuntimeConfig::default(),
        RuntimePorts {
            git: ports.clone() as Arc<dyn GitWorkspacePort>,
            watcher: ports.clone() as Arc<dyn WorkspaceWatcherPort>,
            quick_action: ports.clone() as Arc<dyn QuickActionRunnerPort>,
            ..RuntimePorts::default()
        },
    )
    .await
    .expect("runtime with injected ports");
    let pid = storage
        .create_project("Demo", root.to_str().expect("utf8 root"), "main")
        .await
        .expect("project")
        .project_id;
    let created = handle
        .submit(envelope(
            "create-started-thread",
            Command::ThreadCreate(ThreadCreateParams {
                project_id: pid.clone(),
                title: String::new(),
                provider: "codex".to_owned(),
                model: "model-a".to_owned(),
                reasoning_effort: None,
                permission_mode: PermissionMode::Supervised,
                interaction_mode: InteractionMode::Normal,
                workspace_mode: Some(WorkspaceMode::Main),
                worktree_base_branch: None,
            }),
        ))
        .await
        .expect("submit thread create");
    assert_eq!(created.status, CommandStatus::Accepted, "{created:?}");
    let tid = created.data["thread_id"]
        .as_str()
        .expect("thread id")
        .to_owned();
    let before = storage
        .get_thread(&tid)
        .await
        .expect("thread")
        .expect("persisted thread");
    storage
        .execute_write(&format!(
            "INSERT INTO proj_turns \
             (turn_id, thread_id, ordinal, status, provider, model, user_message_json, created_at) \
             VALUES ('turn-started', '{tid}', 1, 'completed', 'codex', 'model-a', \
              '{{\"text\":\"hello\",\"attachments\":[]}}', {})",
            now_ms()
        ))
        .await
        .expect("insert completed turn");

    let response = handle
        .submit(envelope(
            "isolate-started-thread",
            Command::ThreadIsolate {
                thread_id: tid.clone(),
            },
        ))
        .await
        .expect("submit thread isolate");
    assert_eq!(response.status, CommandStatus::Rejected, "{response:?}");
    assert_eq!(
        response.error.as_ref().expect("structured error").code,
        ErrorCode::InvalidState
    );
    assert!(
        ports.calls().worktrees.is_empty(),
        "a started conversation must not request a worktree"
    );
    let after = storage
        .get_thread(&tid)
        .await
        .expect("thread")
        .expect("persisted thread");
    assert_eq!(after.workspace_id, before.workspace_id);
    handle.shutdown().await;
}

// REQ-009 / AC-016: project_delete removes only Braid rows, emits a host-wide summary,
// closes every project thread provider session, cancels pending Quick Action approvals,
// and leaves no mutation on hidden, busy, running-pty, or unknown projects.
#[tokio::test]
async fn b1_project_delete_happy_path_emits_summary_and_cleans_project_state() {
    let rig = PortsRig::new(caps(true, true, true), None).await;
    let mut events = rig.handle.events();
    let tid2 = "thread-delete-project-second".to_owned();
    add_thread(&rig.storage, &rig.pid, &rig.wt_ws, &tid2).await;
    add_approval(&rig.storage, "approval-main", &rig.pid, &rig.main_ws).await;
    add_approval(&rig.storage, "approval-wt", &rig.pid, &rig.wt_ws).await;
    insert_turn(
        &rig.storage,
        &rig.tid,
        "turn-project-done",
        1,
        TurnStatus::Completed,
        None,
        None,
        "done",
        &[],
    )
    .await;
    insert_turn(
        &rig.storage,
        &tid2,
        "turn-project-queued",
        1,
        TurnStatus::Completed,
        Some(1),
        None,
        "queued",
        &[],
    )
    .await;
    let session_a = "session-project-a";
    let session_b = "session-project-b";
    for (tid, session) in [(&rig.tid, session_a), (&tid2, session_b)] {
        sqlx::query("UPDATE proj_threads SET provider_session_id = ? WHERE thread_id = ?")
            .bind(session)
            .bind(tid)
            .execute(rig.storage.write_pool())
            .await
            .expect("set provider session");
    }

    let response = rig
        .submit(
            "project-delete-ok",
            Command::ProjectDelete {
                project_id: rig.pid.clone(),
            },
        )
        .await;
    assert_eq!(response.status, CommandStatus::Accepted, "{response:?}");

    let deleted = recv_event(&mut events, |event| {
        matches!(
            &event.event,
            ServerEvent::ProjectDeleted { project_id } if project_id == &rig.pid
        )
    })
    .await;
    assert!(
        deleted.stream_id.starts_with("thread:"),
        "ProjectDeleted must still be broadcast on an event stream: {}",
        deleted.stream_id
    );

    let mut cancelled = Vec::new();
    for _ in 0..20 {
        if cancelled.len() == 2 {
            break;
        }
        if let Ok(Ok(event)) = tokio::time::timeout(Duration::from_millis(50), events.recv()).await
            && let ServerEvent::ActionApprovalResolved { approval, .. } = event.event
        {
            assert_eq!(
                approval.status,
                ActionApprovalStatus::Cancelled,
                "a cancelled project approval must carry Cancelled in its summary event"
            );
            cancelled.push(approval.approval_id);
        }
    }
    cancelled.sort();
    assert_eq!(
        cancelled,
        vec!["approval-main".to_owned(), "approval-wt".to_owned()],
        "every project pending Quick Action approval must be cancelled"
    );

    let closed = rig.provider.close_session_calls();
    assert!(closed.contains(&session_a.to_owned()));
    assert!(closed.contains(&session_b.to_owned()));

    assert!(
        rig.storage
            .get_project(&rig.pid)
            .await
            .expect("get project")
            .is_none(),
        "project row must be removed"
    );
    assert!(
        rig.storage
            .list_workspaces(&rig.pid)
            .await
            .expect("list workspaces")
            .is_empty(),
        "workspace rows must be removed"
    );
    for tid in [&rig.tid, &tid2] {
        assert!(
            rig.storage
                .get_thread(tid)
                .await
                .expect("get thread")
                .is_none(),
            "project thread {tid} must be removed"
        );
    }
    assert_eq!(
        rig.storage
            .read_scalar_i64(&format!(
                "SELECT COUNT(*) FROM proj_turns WHERE thread_id IN ({}, {})",
                sql_text(&rig.tid),
                sql_text(&tid2)
            ))
            .await
            .expect("turn count"),
        0,
        "project turns are removed"
    );
    assert_eq!(
        rig.storage
            .read_scalar_i64(&format!(
                "SELECT COUNT(*) FROM proj_action_approvals WHERE project_id = {}",
                sql_text(&rig.pid)
            ))
            .await
            .expect("action approval count"),
        0,
        "project Quick Action approval rows must be removed"
    );
    rig.handle.shutdown().await;
}

// REQ-009 / AC-016: queued work is not deletable project state; a project whose thread owns a
// queued turn must reject project_delete with invalid_state and keep its project and thread.
#[tokio::test]
async fn b1_project_delete_rejects_queued_work_without_mutation() {
    let rig = PortsRig::new(caps(true, true, true), None).await;
    insert_turn(
        &rig.storage,
        &rig.tid,
        "turn-project-queued-only",
        1,
        TurnStatus::Queued,
        Some(1),
        None,
        "queued work",
        &[],
    )
    .await;

    let response = rig
        .submit(
            "project-delete-queued",
            Command::ProjectDelete {
                project_id: rig.pid.clone(),
            },
        )
        .await;
    assert_code(&response, ErrorCode::InvalidState);
    assert!(
        rig.storage
            .get_project(&rig.pid)
            .await
            .expect("get project")
            .is_some(),
        "queued-work rejection must keep the project row"
    );
    assert!(
        rig.storage
            .get_thread(&rig.tid)
            .await
            .expect("get thread")
            .is_some(),
        "queued-work rejection must keep the thread row"
    );
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn b1_project_delete_rejects_hidden_active_running_pty_and_unknown_without_mutation() {
    let rig = PortsRig::new(caps(true, true, true), Some(gated_hold())).await;
    let hidden_pid = NO_PROJECT_ID.to_owned();
    rig.storage
        .execute_write(
            "INSERT OR IGNORE INTO proj_projects \
                 (project_id, name, root_path, default_branch, created_at, updated_at, hidden) \
                 VALUES ('no-project', 'No Project', '/tmp/no-project', 'main', 0, 0, 1)",
        )
        .await
        .expect("insert hidden project");

    let hidden_resp = rig
        .submit(
            "project-delete-hidden",
            Command::ProjectDelete {
                project_id: hidden_pid.clone(),
            },
        )
        .await;
    assert_code(&hidden_resp, ErrorCode::InvalidState);
    assert!(
        rig.storage
            .get_project(&hidden_pid)
            .await
            .expect("hidden project")
            .is_some(),
        "hidden no-project must remain"
    );

    let active = rig
        .submit(
            "project-delete-active-msg",
            Command::MessageSubmit(MessageSubmitParams {
                thread_id: rig.tid.clone(),
                message: UserMessage {
                    text: "hold".to_owned(),
                    attachments: vec![],
                },
                dispatch_mode: DispatchMode::StartImmediately,
                delivery_intent: DeliveryIntent::Explicit,
                provider: None,
                model: None,
                reasoning_effort: None,
                permission_mode: None,
                interaction_mode: None,
            }),
        )
        .await;
    let turn_id = active.data["turn_id"].as_str().expect("turn id").to_owned();
    rig.provider.release_start();
    assert!(wait_status(&rig.storage, &turn_id, TurnStatus::Running).await);

    rig.ports.set_running(&rig.wt_ws);
    let running_resp = rig
        .submit(
            "project-delete-running",
            Command::ProjectDelete {
                project_id: rig.pid.clone(),
            },
        )
        .await;
    assert_code(&running_resp, ErrorCode::InvalidState);
    assert!(
        rig.storage
            .get_project(&rig.pid)
            .await
            .expect("project exists")
            .is_some(),
        "running-pty rejection must not mutate project"
    );
    rig.ports.calls.lock().unwrap().running.remove(&rig.wt_ws);

    let active_resp = rig
        .submit(
            "project-delete-busy",
            Command::ProjectDelete {
                project_id: rig.pid.clone(),
            },
        )
        .await;
    assert_code(&active_resp, ErrorCode::InvalidState);
    assert!(
        rig.storage
            .get_thread(&rig.tid)
            .await
            .expect("thread exists")
            .is_some(),
        "active-turn rejection must not mutate project threads"
    );

    let unknown = rig
        .submit(
            "project-delete-missing",
            Command::ProjectDelete {
                project_id: "missing-project".to_owned(),
            },
        )
        .await;
    assert_code(&unknown, ErrorCode::NotFound);
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn b1_provider_receives_resolved_attachments_on_start_and_promoted_steer() {
    let rig = PortsRig::new(caps(true, true, true), Some(gated_hold())).await;
    add_attachment(&rig, &rig.tid, "start-att").await;
    let first = rig
        .submit(
            "att-start",
            Command::MessageSubmit(MessageSubmitParams {
                thread_id: rig.tid.clone(),
                message: UserMessage {
                    text: "start".to_owned(),
                    attachments: vec!["start-att".to_owned()],
                },
                dispatch_mode: DispatchMode::StartImmediately,
                delivery_intent: DeliveryIntent::Auto,
                provider: None,
                model: None,
                reasoning_effort: None,
                permission_mode: None,
                interaction_mode: None,
            }),
        )
        .await;
    let first_id = first.data["turn_id"].as_str().expect("turn id").to_owned();
    rig.provider.release_start();
    assert!(wait_status(&rig.storage, &first_id, TurnStatus::Running).await);
    assert!(
        wait_until(|| {
            let provider = rig.provider.clone();
            async move { !provider.contexts().is_empty() }
        })
        .await,
        "the provider must be started"
    );
    let context = rig
        .provider
        .contexts()
        .into_iter()
        .find(|context| context.turn_id == first_id)
        .expect("start context");
    assert_eq!(
        context.resolved_attachments.len(),
        1,
        "start forwards the attachment"
    );
    let started = &context.resolved_attachments[0];
    assert_eq!(started.filename, "note.txt");
    assert_eq!(started.mime_type, "text/plain");
    assert!(started.path.exists(), "the resolved blob is readable");

    insert_turn(
        &rig.storage,
        &rig.tid,
        "att-queued",
        2,
        TurnStatus::Queued,
        Some(1),
        None,
        "queued",
        &[],
    )
    .await;
    add_attachment(&rig, &rig.tid, "steer-att").await;
    sqlx::query("UPDATE proj_turns SET user_message_json = ? WHERE turn_id = 'att-queued'")
        .bind(
            serde_json::to_string(&UserMessage {
                text: "queued".to_owned(),
                attachments: vec!["steer-att".to_owned()],
            })
            .expect("json"),
        )
        .execute(rig.storage.write_pool())
        .await
        .expect("attach to queued turn");
    set_queue_held(&rig.storage, &rig.tid, true).await;
    let promoted = rig
        .submit(
            "att-promote",
            Command::QueuedTurnPromoteToSteer {
                thread_id: rig.tid.clone(),
                turn_id: "att-queued".to_owned(),
            },
        )
        .await;
    assert_eq!(promoted.status, CommandStatus::Accepted, "{promoted:?}");
    let steer = rig
        .provider
        .steer_inputs()
        .into_iter()
        .find(|input| input.text == "queued")
        .expect("steer input");
    assert_eq!(
        steer.resolved_attachments.len(),
        1,
        "steer forwards the attachment"
    );
    assert_eq!(steer.resolved_attachments[0].filename, "note.txt");
    assert_eq!(steer.resolved_attachments[0].mime_type, "text/plain");
    assert!(
        steer.resolved_attachments[0].path.exists(),
        "the steered blob is readable"
    );
    rig.handle.shutdown().await;
}

// REQ-001 / AC-002: merge rejects missing, foreign and non-active/non-worktree workspaces.
#[tokio::test]
async fn b1_merge_rejects_missing_foreign_and_inactive_workspaces() {
    let rig = PortsRig::new(caps(true, true, true), None).await;
    assert_code(
        &rig.submit(
            "merge-missing",
            Command::WorkspaceMerge {
                project_id: rig.pid.clone(),
                workspace_id: "ws-missing".to_owned(),
                merge_target_branch: None,
            },
        )
        .await,
        ErrorCode::NotFound,
    );
    assert_code(
        &rig.submit(
            "merge-foreign",
            Command::WorkspaceMerge {
                project_id: "foreign-project".to_owned(),
                workspace_id: rig.wt_ws.clone(),
                merge_target_branch: None,
            },
        )
        .await,
        ErrorCode::ValidationFailed,
    );
    assert_code(
        &rig.submit(
            "merge-main",
            Command::WorkspaceMerge {
                project_id: rig.pid.clone(),
                workspace_id: rig.main_ws.clone(),
                merge_target_branch: None,
            },
        )
        .await,
        ErrorCode::InvalidState,
    );
    set_workspace_status(&rig.storage, &rig.wt_ws, WorkspaceStatus::Cleaned).await;
    assert_code(
        &rig.submit("merge-cleaned", rig.merge(None)).await,
        ErrorCode::InvalidState,
    );
    assert!(
        rig.ports.calls().merged.is_empty(),
        "no Git merge may run for rejected requests"
    );
    rig.handle.shutdown().await;
}

// REQ-001 / AC-002: active or queued turns on either source worktree or main block a merge.
#[tokio::test]
async fn b1_merge_rejects_active_and_queued_turns_on_source_and_main() {
    let rig = PortsRig::new(caps(true, true, true), None).await;
    let wt_tid = "thread-worktree";
    add_thread(&rig.storage, &rig.pid, &rig.wt_ws, wt_tid).await;
    insert_turn(
        &rig.storage,
        wt_tid,
        "turn-source-active",
        1,
        TurnStatus::Preparing,
        None,
        None,
        "source",
        &[],
    )
    .await;
    assert_code(
        &rig.submit("m-source-active", rig.merge(None)).await,
        ErrorCode::InvalidState,
    );

    set_turn_status(&rig.storage, "turn-source-active", TurnStatus::Completed).await;
    insert_turn(
        &rig.storage,
        &rig.tid,
        "turn-main-active",
        1,
        TurnStatus::Running,
        None,
        None,
        "main",
        &[],
    )
    .await;
    assert_code(
        &rig.submit("m-main-active", rig.merge(None)).await,
        ErrorCode::InvalidState,
    );

    set_turn_status(&rig.storage, "turn-main-active", TurnStatus::Completed).await;
    insert_turn(
        &rig.storage,
        &rig.tid,
        "turn-main-queued",
        2,
        TurnStatus::Queued,
        Some(1),
        None,
        "main queued",
        &[],
    )
    .await;
    assert_code(
        &rig.submit("m-main-queued", rig.merge(None)).await,
        ErrorCode::InvalidState,
    );

    set_turn_status(&rig.storage, "turn-main-queued", TurnStatus::Completed).await;
    insert_turn(
        &rig.storage,
        wt_tid,
        "turn-source-queued",
        2,
        TurnStatus::Queued,
        Some(1),
        None,
        "source queued",
        &[],
    )
    .await;
    assert_code(
        &rig.submit("m-source-queued", rig.merge(None)).await,
        ErrorCode::InvalidState,
    );
    assert!(rig.ports.calls().merged.is_empty());
    rig.handle.shutdown().await;
}

// REQ-001 / AC-002: a dirty source and anti-injection target branch names are rejected.
#[tokio::test]
async fn b1_merge_rejects_dirty_source_and_invalid_target_branch_names() {
    let rig = PortsRig::new(caps(true, true, true), None).await;
    rig.ports.set_merge(MergeBehavior::Dirty);
    assert_code(
        &rig.submit("m-dirty", rig.merge(Some("main"))).await,
        ErrorCode::DirtyWorktree,
    );
    let merge_calls_after_dirty = rig.ports.calls().merged.len();
    assert_eq!(
        merge_calls_after_dirty, 1,
        "dirty source must reach the Git merge port"
    );
    rig.ports.set_merge(MergeBehavior::Success);

    for (index, branch) in ["", "-bad", "bad\nname", "a..b", "a\0b"]
        .into_iter()
        .enumerate()
    {
        let response = rig
            .submit(&format!("m-bad-{index}"), rig.merge(Some(branch)))
            .await;
        assert_code(&response, ErrorCode::ValidationFailed);
    }
    assert_eq!(
        rig.ports.calls().merged.len(),
        merge_calls_after_dirty,
        "invalid branch names must never reach the Git merge port",
    );
    rig.handle.shutdown().await;
}

// REQ-001 / AC-002: Git-side target failures keep their wire error classification.
#[tokio::test]
async fn b1_merge_propagates_target_branch_and_conflict_failures() {
    let rig = PortsRig::new(caps(true, true, true), None).await;
    for (behavior, code) in [
        (MergeBehavior::NotFound, ErrorCode::NotFound),
        (MergeBehavior::InvalidState, ErrorCode::InvalidState),
        (MergeBehavior::Dirty, ErrorCode::DirtyWorktree),
        (MergeBehavior::Conflict, ErrorCode::WorktreeConflict),
    ] {
        rig.ports.set_merge(behavior);
        let response = rig
            .submit(&format!("m-{behavior:?}"), rig.merge(Some("release")))
            .await;
        assert_code(&response, code);
    }
    rig.handle.shutdown().await;
}

// REQ-001 / AC-002: a successful merge returns the DTO, broadcasts and keeps the source active.
#[tokio::test]
async fn b1_merge_success_returns_result_broadcasts_and_keeps_source_active() {
    let rig = PortsRig::new(caps(true, true, true), None).await;
    let mut events = rig.handle.events();
    let response = rig.submit("m-ok", rig.merge(Some("release"))).await;
    assert_eq!(response.status, CommandStatus::Accepted);
    let result: WorkspaceMergeResult =
        serde_json::from_value(response.data).expect("merge result DTO");
    assert_eq!(result.workspace.workspace_id, rig.wt_ws);
    assert_eq!(result.target_branch, "release");
    assert_eq!(result.merged_commit_sha, "merge-sha");
    assert_eq!(result.workspace.status, WorkspaceStatus::Active);
    assert!(
        rig.ports
            .calls()
            .merged
            .iter()
            .any(|request| request.merge_target_branch == "release")
    );
    let stored = rig
        .storage
        .list_workspaces(&rig.pid)
        .await
        .expect("workspaces");
    assert_eq!(
        stored
            .iter()
            .find(|ws| ws.workspace_id == rig.wt_ws)
            .expect("source")
            .status,
        WorkspaceStatus::Active
    );
    let envelope = recv_event(&mut events, |event| {
        matches!(event.event, ServerEvent::WorkspaceUpdated { .. })
    })
    .await;
    assert!(
        matches!(envelope.event, ServerEvent::WorkspaceUpdated { workspace } if workspace.workspace_id == rig.wt_ws)
    );
    rig.handle.shutdown().await;
}

// REQ-001 / AC-003: a rejected merge records the conflict mark, broadcasts it, and dismissal
// clears both the row and the published workspace.
#[tokio::test]
async fn b1_merge_conflict_persists_mark_and_dismiss_clears_it() {
    let rig = PortsRig::new(caps(true, true, true), None).await;
    let mut events = rig.handle.events();
    rig.ports.set_merge(MergeBehavior::Conflict);
    assert_code(
        &rig.submit("m-conflict", rig.merge(Some("release"))).await,
        ErrorCode::WorktreeConflict,
    );
    let mark: MergeConflict = rig
        .storage
        .list_workspaces(&rig.pid)
        .await
        .expect("workspaces")
        .into_iter()
        .find(|workspace| workspace.workspace_id == rig.wt_ws)
        .expect("source workspace")
        .merge_conflict
        .expect("conflict mark");
    assert_eq!(mark.target_branch, "release");
    assert!(mark.at > 0, "the conflict mark keeps the time it failed");

    let conflict_event = recv_event(&mut events, |event| {
        matches!(
            &event.event,
            ServerEvent::WorkspaceUpdated { workspace }
                if workspace.workspace_id == rig.wt_ws && workspace.merge_conflict.is_some()
        )
    })
    .await;
    let ServerEvent::WorkspaceUpdated { workspace } = conflict_event.event else {
        unreachable!("the receiver filtered for a workspace update");
    };
    assert_eq!(workspace.merge_conflict, Some(mark));

    let response = rig
        .submit(
            "dismiss-conflict",
            Command::WorkspaceDismissMergeConflict {
                project_id: rig.pid.clone(),
                workspace_id: rig.wt_ws.clone(),
            },
        )
        .await;
    assert_eq!(response.status, CommandStatus::Accepted);
    let dismissed: Workspace = serde_json::from_value(response.data).expect("workspace DTO");
    assert_eq!(dismissed.workspace_id, rig.wt_ws);
    assert_eq!(dismissed.merge_conflict, None);
    let stored = rig
        .storage
        .list_workspaces(&rig.pid)
        .await
        .expect("workspaces")
        .into_iter()
        .find(|workspace| workspace.workspace_id == rig.wt_ws)
        .expect("source workspace");
    assert_eq!(stored.merge_conflict, None);

    let cleared_event = recv_event(&mut events, |event| {
        matches!(
            &event.event,
            ServerEvent::WorkspaceUpdated { workspace }
                if workspace.workspace_id == rig.wt_ws && workspace.merge_conflict.is_none()
        )
    })
    .await;
    let ServerEvent::WorkspaceUpdated { workspace } = cleared_event.event else {
        unreachable!("the receiver filtered for a workspace update");
    };
    assert_eq!(workspace.merge_conflict, None);
    rig.handle.shutdown().await;
}

// REQ-001 / AC-003: a merge that succeeds after a rejected attempt clears its conflict mark.
#[tokio::test]
async fn b1_merge_success_clears_a_prior_conflict_mark() {
    let rig = PortsRig::new(caps(true, true, true), None).await;
    rig.ports.set_merge(MergeBehavior::Conflict);
    assert_code(
        &rig.submit("m-first-conflict", rig.merge(Some("release")))
            .await,
        ErrorCode::WorktreeConflict,
    );
    let marked = rig
        .storage
        .list_workspaces(&rig.pid)
        .await
        .expect("workspaces")
        .into_iter()
        .find(|workspace| workspace.workspace_id == rig.wt_ws)
        .expect("source workspace");
    assert!(
        marked.merge_conflict.is_some(),
        "the rejected merge records a conflict mark"
    );

    rig.ports.set_merge(MergeBehavior::Success);
    let response = rig.submit("m-retry", rig.merge(Some("release"))).await;
    assert_eq!(response.status, CommandStatus::Accepted);
    let result: WorkspaceMergeResult =
        serde_json::from_value(response.data).expect("merge result DTO");
    assert_eq!(result.workspace.merge_conflict, None);
    let stored = rig
        .storage
        .list_workspaces(&rig.pid)
        .await
        .expect("workspaces")
        .into_iter()
        .find(|workspace| workspace.workspace_id == rig.wt_ws)
        .expect("source workspace");
    assert_eq!(stored.merge_conflict, None);
    rig.handle.shutdown().await;
}

// REQ-001 / AC-002: clean rejects missing, foreign, main, inactive and busy workspaces.
#[tokio::test]
async fn b1_clean_rejects_missing_foreign_main_inactive_and_busy_workspaces() {
    let rig = PortsRig::new(caps(true, true, true), None).await;
    assert_code(
        &rig.submit(
            "c-missing",
            Command::WorkspaceClean {
                project_id: rig.pid.clone(),
                workspace_id: "ws-missing".to_owned(),
                force: false,
            },
        )
        .await,
        ErrorCode::NotFound,
    );
    assert_code(
        &rig.submit(
            "c-foreign",
            Command::WorkspaceClean {
                project_id: "foreign-project".to_owned(),
                workspace_id: rig.wt_ws.clone(),
                force: false,
            },
        )
        .await,
        ErrorCode::ValidationFailed,
    );
    assert_code(
        &rig.submit(
            "c-main",
            Command::WorkspaceClean {
                project_id: rig.pid.clone(),
                workspace_id: rig.main_ws.clone(),
                force: false,
            },
        )
        .await,
        ErrorCode::InvalidState,
    );
    set_workspace_status(&rig.storage, &rig.wt_ws, WorkspaceStatus::Cleaned).await;
    assert_code(
        &rig.submit("c-cleaned", rig.clean(false)).await,
        ErrorCode::InvalidState,
    );
    set_workspace_status(&rig.storage, &rig.wt_ws, WorkspaceStatus::Active).await;

    let wt_tid = "thread-worktree";
    add_thread(&rig.storage, &rig.pid, &rig.wt_ws, wt_tid).await;
    insert_turn(
        &rig.storage,
        wt_tid,
        "c-active",
        1,
        TurnStatus::WaitingApproval,
        None,
        None,
        "active",
        &[],
    )
    .await;
    assert_code(
        &rig.submit("c-active-turn", rig.clean(false)).await,
        ErrorCode::InvalidState,
    );
    set_turn_status(&rig.storage, "c-active", TurnStatus::Completed).await;
    insert_turn(
        &rig.storage,
        wt_tid,
        "c-queued",
        2,
        TurnStatus::Queued,
        Some(1),
        None,
        "queued",
        &[],
    )
    .await;
    assert_code(
        &rig.submit("c-queued-turn", rig.clean(false)).await,
        ErrorCode::InvalidState,
    );
    set_turn_status(&rig.storage, "c-queued", TurnStatus::Completed).await;

    rig.ports.set_running(&rig.wt_ws);
    assert_code(
        &rig.submit("c-running-pty", rig.clean(false)).await,
        ErrorCode::InvalidState,
    );
    assert!(rig.ports.calls().removed.is_empty());
    rig.handle.shutdown().await;
}

// REQ-001 / AC-002: dirty trees need force, while an exited replay buffer never blocks clean.
#[tokio::test]
async fn b1_clean_requires_force_and_exited_pty_does_not_block() {
    let rig = PortsRig::new(caps(true, true, true), None).await;
    rig.ports.set_remove(RemoveBehavior::Dirty);
    assert_code(
        &rig.submit("c-dirty", rig.clean(false)).await,
        ErrorCode::DirtyWorktree,
    );
    let stored = rig
        .storage
        .list_workspaces(&rig.pid)
        .await
        .expect("workspaces");
    assert_eq!(
        stored
            .iter()
            .find(|ws| ws.workspace_id == rig.wt_ws)
            .expect("worktree")
            .status,
        WorkspaceStatus::Active,
        "rejected dirty clean must leave the workspace active"
    );

    rig.ports.set_remove(RemoveBehavior::Success);
    rig.ports.set_exited(&rig.wt_ws);
    let response = rig.submit("c-force", rig.clean(true)).await;
    assert_eq!(response.status, CommandStatus::Accepted);
    let result: WorkspaceCleanResult =
        serde_json::from_value(response.data).expect("clean result DTO");
    assert_eq!(result.workspace.status, WorkspaceStatus::Cleaned);
    assert!(rig.ports.calls().removed.iter().any(|(_, _, force)| *force));
    rig.handle.shutdown().await;
}

// REQ-001 / AC-002: clean unwatches, purges, removes, cancels approvals and preserves history.
#[tokio::test]
async fn b1_clean_unwatches_purges_removes_cancels_and_preserves_threads() {
    let rig = PortsRig::new(caps(true, true, true), None).await;
    let mut events = rig.handle.events();
    let wt_tid = "thread-worktree";
    add_thread(&rig.storage, &rig.pid, &rig.wt_ws, wt_tid).await;
    insert_turn(
        &rig.storage,
        wt_tid,
        "c-history",
        1,
        TurnStatus::Completed,
        None,
        None,
        "history",
        &[],
    )
    .await;
    add_approval(&rig.storage, "approval-a", &rig.pid, &rig.wt_ws).await;
    add_approval(&rig.storage, "approval-b", &rig.pid, &rig.wt_ws).await;
    add_approval(&rig.storage, "approval-other", &rig.pid, &rig.main_ws).await;
    rig.ports.set_exited(&rig.wt_ws);

    let response = rig.submit("c-success", rig.clean(false)).await;
    assert_eq!(response.status, CommandStatus::Accepted);
    let result: WorkspaceCleanResult =
        serde_json::from_value(response.data).expect("clean result DTO");
    assert_eq!(result.workspace.workspace_id, rig.wt_ws);
    assert_eq!(result.workspace.status, WorkspaceStatus::Cleaned);
    assert_eq!(result.cancelled_approval_ids.len(), 2);
    assert!(
        result
            .cancelled_approval_ids
            .contains(&"approval-a".to_owned())
    );
    assert!(
        result
            .cancelled_approval_ids
            .contains(&"approval-b".to_owned())
    );

    let calls = rig.ports.calls();
    assert!(calls.unwatched.contains(&rig.wt_ws));
    assert!(calls.purged.contains(&rig.wt_ws));
    assert!(
        calls
            .removed
            .iter()
            .any(|(project, _, force)| project == &rig.pid && !force)
    );
    assert!(calls.spawned.is_empty() && calls.closed.is_empty());
    assert!(
        rig.storage
            .get_action_approval("approval-a")
            .await
            .expect("approval")
            .expect("exists")
            .status
            == ActionApprovalStatus::Cancelled
    );
    assert!(
        rig.storage
            .get_action_approval("approval-other")
            .await
            .expect("approval")
            .expect("exists")
            .status
            == ActionApprovalStatus::Pending
    );
    assert!(
        rig.storage
            .get_thread(wt_tid)
            .await
            .expect("thread")
            .is_some()
    );
    assert!(
        rig.storage
            .get_turn("c-history")
            .await
            .expect("turn")
            .is_some()
    );

    let updated = recv_event(&mut events, |event| {
        matches!(event.event, ServerEvent::WorkspaceUpdated { .. })
    })
    .await;
    assert!(
        matches!(updated.event, ServerEvent::WorkspaceUpdated { workspace } if workspace.status == WorkspaceStatus::Cleaned)
    );
    let mut cancelled = 0;
    while cancelled < 2 {
        let event = recv_event(&mut events, |event| {
            matches!(event.event, ServerEvent::ActionApprovalResolved { .. })
        })
        .await;
        let value = serde_json::to_value(&event.event).expect("event json");
        assert_eq!(value["approval"]["status"], "cancelled");
        assert_eq!(value["workspace_id"], rig.wt_ws);
        cancelled += 1;
    }
    rig.handle.shutdown().await;
}

// REQ-001 / AC-003: cleaning a workspace also drops its recorded conflict mark.
#[tokio::test]
async fn b1_clean_clears_merge_conflict_mark() {
    let rig = PortsRig::new(caps(true, true, true), None).await;
    rig.ports.set_merge(MergeBehavior::Conflict);
    assert_code(
        &rig.submit("m-conflict-before-clean", rig.merge(Some("release")))
            .await,
        ErrorCode::WorktreeConflict,
    );
    let marked = rig
        .storage
        .list_workspaces(&rig.pid)
        .await
        .expect("workspaces")
        .into_iter()
        .find(|workspace| workspace.workspace_id == rig.wt_ws)
        .expect("source workspace");
    assert!(
        marked.merge_conflict.is_some(),
        "the rejected merge records a conflict mark"
    );

    let response = rig.submit("c-after-conflict", rig.clean(false)).await;
    assert_eq!(response.status, CommandStatus::Accepted);
    let result: WorkspaceCleanResult =
        serde_json::from_value(response.data).expect("clean result DTO");
    assert_eq!(result.workspace.status, WorkspaceStatus::Cleaned);
    assert_eq!(result.workspace.merge_conflict, None);
    let stored = rig
        .storage
        .list_workspaces(&rig.pid)
        .await
        .expect("workspaces")
        .into_iter()
        .find(|workspace| workspace.workspace_id == rig.wt_ws)
        .expect("source workspace");
    assert_eq!(stored.merge_conflict, None);
    rig.handle.shutdown().await;
}

// REQ-001 / AC-002: non-active workspaces reject mutations but keep reads and conversation-only restore.
#[tokio::test]
async fn b1_non_active_workspace_guardrails_keep_read_and_conversation_paths() {
    let rig = PortsRig::new(caps(true, true, true), None).await;
    let wt_tid = "thread-worktree";
    add_thread(&rig.storage, &rig.pid, &rig.wt_ws, wt_tid).await;
    insert_turn(
        &rig.storage,
        wt_tid,
        "g-queued",
        1,
        TurnStatus::Queued,
        Some(1),
        None,
        "queued",
        &[],
    )
    .await;
    insert_turn(
        &rig.storage,
        wt_tid,
        "g-done",
        2,
        TurnStatus::Completed,
        None,
        None,
        "done",
        &[],
    )
    .await;
    set_workspace_status(&rig.storage, &rig.wt_ws, WorkspaceStatus::Archived).await;

    let submit = |id: &'static str, command: Command| rig.submit(id, command);
    assert_code(
        &submit(
            "g-message",
            Command::MessageSubmit(MessageSubmitParams {
                thread_id: wt_tid.to_owned(),
                message: UserMessage {
                    text: "blocked".to_owned(),
                    attachments: vec![],
                },
                dispatch_mode: DispatchMode::StartImmediately,
                delivery_intent: DeliveryIntent::Explicit,
                provider: None,
                model: None,
                reasoning_effort: None,
                permission_mode: None,
                interaction_mode: None,
            }),
        )
        .await,
        ErrorCode::InvalidState,
    );
    assert_code(
        &submit(
            "g-resume",
            Command::QueueResume {
                thread_id: wt_tid.to_owned(),
            },
        )
        .await,
        ErrorCode::InvalidState,
    );
    assert_code(
        &submit(
            "g-edit",
            Command::QueuedTurnEdit {
                thread_id: wt_tid.to_owned(),
                turn_id: "g-queued".to_owned(),
                message: UserMessage {
                    text: "blocked".to_owned(),
                    attachments: vec![],
                },
            },
        )
        .await,
        ErrorCode::InvalidState,
    );
    assert_code(
        &submit(
            "g-reorder",
            Command::QueuedTurnReorder {
                thread_id: wt_tid.to_owned(),
                ordered_turn_ids: vec!["g-queued".to_owned()],
            },
        )
        .await,
        ErrorCode::InvalidState,
    );
    assert_code(
        &submit(
            "g-promote",
            Command::QueuedTurnPromoteToSteer {
                thread_id: wt_tid.to_owned(),
                turn_id: "g-queued".to_owned(),
            },
        )
        .await,
        ErrorCode::InvalidState,
    );
    assert_code(
        &submit(
            "g-quick",
            Command::QuickActionRun {
                project_id: rig.pid.clone(),
                workspace_id: rig.wt_ws.clone(),
                thread_id: Some(wt_tid.to_owned()),
                action_id: "fmt".to_owned(),
            },
        )
        .await,
        ErrorCode::InvalidState,
    );
    assert!(
        rig.ports.calls().spawned.is_empty(),
        "guardrail must run before any PTY spawn"
    );
    assert_code(
        &submit(
            "g-files",
            Command::CheckpointRestore {
                thread_id: wt_tid.to_owned(),
                target_turn_id: "g-done".to_owned(),
                restore_mode: RestoreMode::FilesAndConversation,
                checkpoint_id: None,
                confirm_skipped_files: false,
            },
        )
        .await,
        ErrorCode::RestoreBlocked,
    );

    assert!(
        rig.handle.subscribe_thread(wt_tid, 0).await.is_ok(),
        "history subscription must stay available"
    );
    let conversation = submit(
        "g-conversation",
        Command::CheckpointRestore {
            thread_id: wt_tid.to_owned(),
            target_turn_id: "g-done".to_owned(),
            restore_mode: RestoreMode::ConversationOnly,
            checkpoint_id: None,
            confirm_skipped_files: false,
        },
    )
    .await;
    assert_eq!(conversation.status, CommandStatus::Accepted);
    rig.handle.shutdown().await;
}

// REQ-004 / AC-007: a workspace file change is transient, seq 0 and thread-scoped.
#[tokio::test]
async fn b1_workspace_files_changed_is_transient_and_thread_scoped() {
    let rig = PortsRig::new(caps(true, true, true), None).await;
    let thread_a = "thread-ws-a";
    let thread_b = "thread-ws-b";
    add_thread(&rig.storage, &rig.pid, &rig.wt_ws, thread_a).await;
    add_thread(&rig.storage, &rig.pid, &rig.main_ws, thread_b).await;
    let mut subscription_a = rig
        .handle
        .bus()
        .open_subscription(&rig.storage, thread_a, 0)
        .await
        .expect("subscribe a");
    let mut subscription_b = rig
        .handle
        .bus()
        .open_subscription(&rig.storage, thread_b, 0)
        .await
        .expect("subscribe b");
    let before = rig
        .storage
        .read_scalar_i64("SELECT COUNT(*) FROM events")
        .await
        .expect("count");

    rig.handle
        .bus()
        .publish_workspace_files_changed(&rig.wt_ws, &[thread_a.to_owned()]);

    let envelope = recv_event(&mut subscription_a.rx, |event| {
        matches!(event.event, ServerEvent::WorkspaceFilesChanged { .. })
    })
    .await;
    assert_eq!(envelope.seq, 0);
    assert_eq!(envelope.stream_id, thread_stream_id(thread_a));
    assert!(
        matches!(&envelope.event, ServerEvent::WorkspaceFilesChanged { workspace_id } if workspace_id == &rig.wt_ws)
    );
    assert!(subscription_a.should_deliver(&envelope));
    if let Ok(frame) = subscription_b.rx.try_recv() {
        assert!(
            !subscription_b.should_deliver(&frame),
            "unrelated thread must reject the shared frame"
        );
        if matches!(&frame.event, ServerEvent::WorkspaceFilesChanged { .. }) {
            assert_eq!(
                frame.stream_id,
                thread_stream_id(thread_a),
                "shared frame belongs to A"
            );
        }
    }
    let after = rig
        .storage
        .read_scalar_i64("SELECT COUNT(*) FROM events")
        .await
        .expect("count");
    assert_eq!(after, before, "transient event must not be persisted");
    rig.handle.shutdown().await;
}

// REQ-009 / AC-015: queued edits update text and validated attachments with strict guards.
#[tokio::test]
async fn b1_queued_turn_edit_updates_text_and_attachments_and_rejects_invalid() {
    let rig = PortsRig::new(caps(true, true, true), None).await;
    let other_tid = "thread-other";
    add_thread(&rig.storage, &rig.pid, &rig.main_ws, other_tid).await;
    insert_turn(
        &rig.storage,
        &rig.tid,
        "e-queued",
        1,
        TurnStatus::Queued,
        Some(1),
        None,
        "old",
        &[],
    )
    .await;
    insert_turn(
        &rig.storage,
        &rig.tid,
        "e-staged",
        2,
        TurnStatus::Queued,
        Some(2),
        Some("e-queued"),
        "staged",
        &[],
    )
    .await;
    insert_turn(
        &rig.storage,
        &rig.tid,
        "e-done",
        3,
        TurnStatus::Completed,
        None,
        None,
        "done",
        &[],
    )
    .await;
    add_attachment(&rig, &rig.tid, "att-own").await;
    add_attachment(&rig, other_tid, "att-foreign").await;

    let response = rig
        .edit("e-ok", "e-queued", "new text", vec!["att-own".to_owned()])
        .await;
    assert_eq!(response.status, CommandStatus::Accepted);
    let turn: Turn = serde_json::from_value(response.data).expect("turn DTO");
    assert_eq!(turn.user_message.text, "new text");
    assert_eq!(turn.user_message.attachments, vec!["att-own".to_owned()]);
    assert_eq!(turn.status, TurnStatus::Queued);
    assert_code(
        &rig.edit("e-empty", "e-queued", "   ", vec![]).await,
        ErrorCode::ValidationFailed,
    );
    assert_eq!(
        rig.edit("e-non-queued", "e-done", "text", vec![])
            .await
            .status,
        CommandStatus::Rejected
    );
    assert_code(
        &rig.edit("e-staged", "e-staged", "text", vec![]).await,
        ErrorCode::InvalidState,
    );
    assert_code(
        &rig.edit(
            "e-foreign",
            "e-queued",
            "text",
            vec!["att-foreign".to_owned()],
        )
        .await,
        ErrorCode::ValidationFailed,
    );
    rig.handle.shutdown().await;
}

// REQ-009 / AC-015: reorder accepts exact permutations, rewrites dense positions, rejects bad sets.
#[tokio::test]
async fn b1_queued_turn_reorder_permutes_and_rejects_bad_sets() {
    let rig = PortsRig::new(caps(true, true, true), None).await;
    for (index, name) in ["r-1", "r-2", "r-3"].iter().enumerate() {
        insert_turn(
            &rig.storage,
            &rig.tid,
            name,
            index as i64 + 1,
            TurnStatus::Queued,
            Some(index as u32 + 1),
            None,
            name,
            &[],
        )
        .await;
    }
    insert_turn(
        &rig.storage,
        &rig.tid,
        "r-staged",
        4,
        TurnStatus::Queued,
        Some(4),
        Some("r-1"),
        "staged",
        &[],
    )
    .await;
    insert_turn(
        &rig.storage,
        &rig.tid,
        "r-done",
        5,
        TurnStatus::Completed,
        None,
        None,
        "done",
        &[],
    )
    .await;
    let response = rig
        .reorder(
            "r-ok",
            vec!["r-3".to_owned(), "r-1".to_owned(), "r-2".to_owned()],
        )
        .await;
    assert_eq!(response.status, CommandStatus::Accepted);
    let result: QueueReorderResult =
        serde_json::from_value(response.data).expect("reorder result DTO");
    assert_eq!(result.thread_id, rig.tid);
    assert_eq!(
        result
            .queued_turns
            .iter()
            .map(|turn| turn.turn_id.as_str())
            .collect::<Vec<_>>(),
        vec!["r-3", "r-1", "r-2"]
    );
    assert_eq!(
        result
            .queued_turns
            .iter()
            .map(|turn| turn.queue_position)
            .collect::<Vec<_>>(),
        vec![Some(1), Some(2), Some(3)]
    );
    for (index, ids) in [
        vec!["r-1", "r-1", "r-2"],
        vec!["r-1", "r-2"],
        vec!["r-1", "r-2", "missing"],
        vec!["r-1", "r-2", "r-staged"],
        vec!["r-1", "r-2", "r-done"],
    ]
    .into_iter()
    .enumerate()
    {
        let response = rig
            .reorder(
                &format!("r-bad-{index}"),
                ids.into_iter().map(str::to_owned).collect(),
            )
            .await;
        assert_eq!(
            response.status,
            CommandStatus::Rejected,
            "bad set: {response:?}"
        );
    }
    rig.handle.shutdown().await;
}

// REQ-009 / AC-016: promotion rejects non-queued and staged turns before dispatch.
#[tokio::test]
async fn b1_promote_rejects_non_queued_and_staged_turns() {
    let rig = PortsRig::new(caps(true, true, true), None).await;
    insert_turn(
        &rig.storage,
        &rig.tid,
        "p-staged",
        1,
        TurnStatus::Queued,
        Some(1),
        Some("anchor"),
        "staged",
        &[],
    )
    .await;
    insert_turn(
        &rig.storage,
        &rig.tid,
        "p-done",
        2,
        TurnStatus::Completed,
        None,
        None,
        "done",
        &[],
    )
    .await;
    for (id, turn_id) in [("p-staged-id", "p-staged"), ("p-done-id", "p-done")] {
        let response = rig
            .submit(
                id,
                Command::QueuedTurnPromoteToSteer {
                    thread_id: rig.tid.clone(),
                    turn_id: turn_id.to_owned(),
                },
            )
            .await;
        assert_code(&response, ErrorCode::InvalidState);
    }
    assert_eq!(rig.provider.start_calls(), 0);
    rig.handle.shutdown().await;
}

// REQ-009 / AC-016: steering a running turn forwards attachments, leaves the queue and compacts.
#[tokio::test]
async fn b1_promote_steer_active_forwards_attachments_and_compacts_queue() {
    let rig = PortsRig::new(caps(true, true, true), Some(gated_hold())).await;
    let first = rig
        .submit(
            "p-first",
            message(
                &rig.tid,
                "first",
                DispatchMode::StartImmediately,
                DeliveryIntent::Auto,
                None,
                None,
                None,
            ),
        )
        .await;
    let first_id = first.data["turn_id"].as_str().expect("turn id").to_owned();
    rig.provider.release_start();
    assert!(wait_status(&rig.storage, &first_id, TurnStatus::Running).await);
    for (index, name) in ["p-q1", "p-q2", "p-q3"].iter().enumerate() {
        insert_turn(
            &rig.storage,
            &rig.tid,
            name,
            index as i64 + 2,
            TurnStatus::Queued,
            Some(index as u32 + 1),
            None,
            name,
            &[],
        )
        .await;
    }
    add_attachment(&rig, &rig.tid, "p-att").await;
    sqlx::query("UPDATE proj_turns SET user_message_json = ? WHERE turn_id = 'p-q2'")
        .bind(
            serde_json::to_string(&UserMessage {
                text: "p-q2".to_owned(),
                attachments: vec!["p-att".to_owned()],
            })
            .expect("json"),
        )
        .execute(rig.storage.write_pool())
        .await
        .expect("attach to queued turn");
    set_queue_held(&rig.storage, &rig.tid, true).await;

    let response = rig
        .submit(
            "p-steer",
            Command::QueuedTurnPromoteToSteer {
                thread_id: rig.tid.clone(),
                turn_id: "p-q2".to_owned(),
            },
        )
        .await;
    assert_eq!(response.status, CommandStatus::Accepted);
    let result: PromoteToSteerResult =
        serde_json::from_value(response.data).expect("promote result DTO");
    assert_eq!(result.dispatch, PromoteDispatchOutcome::SteerActive);
    assert!(result.queue_held);
    assert_eq!(result.turn.status, TurnStatus::Completed);
    assert_eq!(result.turn.queue_position, None);
    let steer = rig
        .provider
        .steer_inputs()
        .into_iter()
        .find(|input| input.text == "p-q2")
        .expect("steered text");
    assert!(steer.attachments.contains(&"p-att".to_owned()));
    assert_eq!(
        rig.storage
            .get_turn("p-q1")
            .await
            .expect("turn")
            .expect("exists")
            .queue_position,
        Some(1)
    );
    assert_eq!(
        rig.storage
            .get_turn("p-q3")
            .await
            .expect("turn")
            .expect("exists")
            .queue_position,
        Some(2)
    );
    rig.handle.shutdown().await;
}

// REQ-009 / AC-016: preparing active turns stage the promoted turn until the turn is ready.
#[tokio::test]
async fn b1_promote_stage_for_ready_leaves_queue_and_compacts() {
    let rig = PortsRig::new(caps(true, true, true), Some(gated())).await;
    let first = rig
        .submit(
            "p-preparing",
            message(
                &rig.tid,
                "first",
                DispatchMode::StartImmediately,
                DeliveryIntent::Auto,
                None,
                None,
                None,
            ),
        )
        .await;
    let first_id = first.data["turn_id"].as_str().expect("turn id").to_owned();
    assert!(wait_status(&rig.storage, &first_id, TurnStatus::Preparing).await);
    insert_turn(
        &rig.storage,
        &rig.tid,
        "s-q1",
        2,
        TurnStatus::Queued,
        Some(1),
        None,
        "s-q1",
        &[],
    )
    .await;
    insert_turn(
        &rig.storage,
        &rig.tid,
        "s-q2",
        3,
        TurnStatus::Queued,
        Some(2),
        None,
        "s-q2",
        &[],
    )
    .await;
    set_queue_held(&rig.storage, &rig.tid, true).await;

    let response = rig
        .submit(
            "p-stage",
            Command::QueuedTurnPromoteToSteer {
                thread_id: rig.tid.clone(),
                turn_id: "s-q1".to_owned(),
            },
        )
        .await;
    assert_eq!(response.status, CommandStatus::Accepted);
    let result: PromoteToSteerResult =
        serde_json::from_value(response.data).expect("promote result DTO");
    assert_eq!(result.dispatch, PromoteDispatchOutcome::StageForReady);
    assert!(result.queue_held);
    let staged = rig
        .storage
        .get_turn("s-q1")
        .await
        .expect("turn")
        .expect("exists");
    assert_eq!(staged.queue_position, None);
    assert_eq!(
        staged.steer_when_ready_turn_id.as_deref(),
        Some(first_id.as_str())
    );
    assert_eq!(
        rig.storage
            .get_turn("s-q2")
            .await
            .expect("turn")
            .expect("exists")
            .queue_position,
        Some(1)
    );
    rig.handle.shutdown().await;
}

// REQ-009 / AC-016: restartable providers cancel the active turn and start the promoted one.
#[tokio::test]
async fn b1_promote_restart_active_preserves_queue_held() {
    let rig = PortsRig::new(caps(false, true, true), Some(gated_hold())).await;
    let first = rig
        .submit(
            "p-restart-first",
            message(
                &rig.tid,
                "first",
                DispatchMode::StartImmediately,
                DeliveryIntent::Auto,
                None,
                None,
                None,
            ),
        )
        .await;
    let first_id = first.data["turn_id"].as_str().expect("turn id").to_owned();
    rig.provider.release_start();
    assert!(wait_status(&rig.storage, &first_id, TurnStatus::Running).await);
    insert_turn(
        &rig.storage,
        &rig.tid,
        "r-q1",
        2,
        TurnStatus::Queued,
        Some(1),
        None,
        "r-q1",
        &[],
    )
    .await;
    insert_turn(
        &rig.storage,
        &rig.tid,
        "r-q2",
        3,
        TurnStatus::Queued,
        Some(2),
        None,
        "r-q2",
        &[],
    )
    .await;
    set_queue_held(&rig.storage, &rig.tid, true).await;

    let response = rig
        .submit(
            "p-restart",
            Command::QueuedTurnPromoteToSteer {
                thread_id: rig.tid.clone(),
                turn_id: "r-q1".to_owned(),
            },
        )
        .await;
    assert_eq!(response.status, CommandStatus::Accepted);
    let result: PromoteToSteerResult =
        serde_json::from_value(response.data).expect("promote result DTO");
    assert_eq!(result.dispatch, PromoteDispatchOutcome::RestartActive);
    assert!(result.queue_held);
    assert!(rig.provider.cancel_calls() >= 1);
    let promoted: Turn = rig
        .storage
        .get_turn("r-q1")
        .await
        .expect("turn")
        .expect("exists");
    assert_ne!(
        promoted.status,
        TurnStatus::Queued,
        "the promoted turn must leave the queued state after restart dispatch"
    );
    assert_eq!(
        promoted.queue_position, None,
        "the promoted turn must have no queue position after restart dispatch"
    );
    assert_eq!(
        rig.storage
            .get_turn("r-q2")
            .await
            .expect("turn")
            .expect("exists")
            .queue_position,
        Some(1)
    );
    rig.handle.shutdown().await;
}

// RestartActive must preserve the superseded turn's in-flight output snapshot and cancel its
// pending approvals before starting the promoted turn.
#[tokio::test]
async fn b1_promote_restart_active_snapshots_outputs_and_cancels_approvals() {
    let script = MockTurnScript {
        events: vec![
            NormalizedAgentEvent::TextDelta {
                text: "partial work before steer".to_owned(),
                segment_id: None,
            },
            NormalizedAgentEvent::SubagentStarted {
                subagent_id: "child-restart".to_owned(),
                parent_tool_call_id: Some("call-restart".to_owned()),
                title: "Pending child".to_owned(),
                prompt: "inspect".to_owned(),
                capabilities: SubagentCapabilities {
                    native_child_events: true,
                    steer: false,
                    cancel: false,
                    child_approval: false,
                    session_fork: false,
                },
            },
            NormalizedAgentEvent::ApprovalRequested {
                request_id: "req-restart-approval".to_owned(),
                kind: ApprovalKind::ToolApproval,
                request: ApprovalRequest {
                    tool_name: Some("shell".to_owned()),
                    command: Some("ls".to_owned()),
                    payload: json!({}),
                },
            },
        ],
        await_approval: true,
        hold_until_cancel: true,
        ..Default::default()
    };
    let rig = PortsRig::new(caps(false, true, true), Some(script)).await;
    let first = rig
        .submit(
            "p-restart-snap-first",
            message(
                &rig.tid,
                "first",
                DispatchMode::StartImmediately,
                DeliveryIntent::Auto,
                None,
                None,
                None,
            ),
        )
        .await;
    let first_id = first.data["turn_id"].as_str().expect("turn id").to_owned();
    assert!(wait_status(&rig.storage, &first_id, TurnStatus::WaitingApproval).await);
    assert_eq!(pending_approvals(&rig.storage, &rig.tid).await.len(), 1);
    let wait_storage = rig.storage.clone();
    assert!(
        wait_until(move || {
            let storage = wait_storage.clone();
            async move {
                storage
                    .get_subagent("child-restart")
                    .await
                    .ok()
                    .flatten()
                    .is_some_and(|run| run.status == SubagentStatus::Running)
            }
        })
        .await,
        "the superseded turn must own a live child run before restart"
    );

    insert_turn(
        &rig.storage,
        &rig.tid,
        "r-snap-q1",
        2,
        TurnStatus::Queued,
        Some(1),
        None,
        "steer queued",
        &[],
    )
    .await;

    let response = rig
        .submit(
            "p-restart-snap-promote",
            Command::QueuedTurnPromoteToSteer {
                thread_id: rig.tid.clone(),
                turn_id: "r-snap-q1".to_owned(),
            },
        )
        .await;
    assert_eq!(response.status, CommandStatus::Accepted);
    let result: PromoteToSteerResult =
        serde_json::from_value(response.data).expect("promote result DTO");
    assert_eq!(result.dispatch, PromoteDispatchOutcome::RestartActive);

    let cancelled = rig
        .storage
        .get_turn(&first_id)
        .await
        .expect("cancelled turn")
        .expect("exists");
    assert_eq!(cancelled.status, TurnStatus::Cancelled);
    assert_eq!(
        cancelled.assistant_message.as_deref(),
        Some("partial work before steer"),
        "RestartActive must snapshot the superseded turn's streamed output"
    );
    assert!(
        pending_approvals(&rig.storage, &rig.tid).await.is_empty(),
        "RestartActive must cancel the superseded turn's pending approvals"
    );
    let child = rig
        .storage
        .get_subagent("child-restart")
        .await
        .expect("child lookup")
        .expect("the superseded turn kept its child run");
    assert_eq!(
        child.status,
        SubagentStatus::Cancelled,
        "RestartActive closes each nonterminal child run"
    );
    assert!(
        child.finished_at.is_some(),
        "a closed child run records its finish time: {child:?}"
    );
    assert_eq!(child.progress, None);
    let completed = committed_payloads(&rig.storage, &rig.tid, "subagent_completed").await;
    assert_eq!(
        completed.len(),
        1,
        "RestartActive commits exactly one subagent_completed event for the closed child"
    );
    assert_eq!(completed[0]["run"]["subagent_id"], json!("child-restart"));
    assert_eq!(completed[0]["run"]["status"], json!("cancelled"));
    let activities = committed_payloads(&rig.storage, &rig.tid, "activity").await;
    let restart_activities: Vec<&Value> = activities
        .iter()
        .filter(|event| event["activity"]["payload"]["reason"] == json!("restart_active"))
        .collect();
    assert_eq!(
        restart_activities.len(),
        1,
        "RestartActive commits one system activity for the interrupted turn: {activities:?}"
    );
    let activity = &restart_activities[0]["activity"];
    assert_eq!(activity["kind"], json!("system"));
    assert_eq!(activity["turn_id"], json!(first_id));
    assert_eq!(
        activity["summary"],
        json!("Turn interrupted to run the next message; stopped 1 running subagent.")
    );
    assert_eq!(
        activity["payload"],
        json!({
            "reason": "restart_active",
            "stopped_subagents": 1,
            "stopped_subagent_ids": ["child-restart"],
        })
    );
    assert!(wait_status(&rig.storage, "r-snap-q1", TurnStatus::Completed).await);
    rig.handle.shutdown().await;
}

// REQ-009 / AC-016: idle promotion starts immediately and clears a held queue.
#[tokio::test]
async fn b1_promote_start_immediately_clears_queue_held() {
    let rig = PortsRig::new(caps(true, true, true), None).await;
    insert_turn(
        &rig.storage,
        &rig.tid,
        "i-q1",
        1,
        TurnStatus::Queued,
        Some(1),
        None,
        "i-q1",
        &[],
    )
    .await;
    insert_turn(
        &rig.storage,
        &rig.tid,
        "i-q2",
        2,
        TurnStatus::Queued,
        Some(2),
        None,
        "i-q2",
        &[],
    )
    .await;
    set_queue_held(&rig.storage, &rig.tid, true).await;

    let response = rig
        .submit(
            "p-idle",
            Command::QueuedTurnPromoteToSteer {
                thread_id: rig.tid.clone(),
                turn_id: "i-q1".to_owned(),
            },
        )
        .await;
    assert_eq!(response.status, CommandStatus::Accepted);
    let result: PromoteToSteerResult =
        serde_json::from_value(response.data).expect("promote result DTO");
    assert_eq!(result.dispatch, PromoteDispatchOutcome::StartImmediately);
    assert!(!result.queue_held);
    assert_eq!(result.turn.status, TurnStatus::Preparing);
    assert_eq!(result.turn.queue_position, None);
    assert!(
        !rig.storage
            .get_thread(&rig.tid)
            .await
            .expect("thread")
            .expect("exists")
            .queue_held
    );
    assert_eq!(
        rig.storage
            .get_turn("i-q2")
            .await
            .expect("turn")
            .expect("exists")
            .queue_position,
        Some(1)
    );
    rig.handle.shutdown().await;
}

// REQ-009 / AC-016: an unsupported steer keeps the promoted turn queued at a dense position.
#[tokio::test]
async fn b1_promote_queue_after_active_stays_queued() {
    let rig = PortsRig::new(caps(false, false, false), Some(gated_hold())).await;
    let first = rig
        .submit(
            "p-queue-first",
            message(
                &rig.tid,
                "first",
                DispatchMode::StartImmediately,
                DeliveryIntent::Auto,
                None,
                None,
                None,
            ),
        )
        .await;
    let first_id = first.data["turn_id"].as_str().expect("turn id").to_owned();
    rig.provider.release_start();
    assert!(wait_status(&rig.storage, &first_id, TurnStatus::Running).await);
    insert_turn(
        &rig.storage,
        &rig.tid,
        "q-q1",
        2,
        TurnStatus::Queued,
        Some(1),
        None,
        "q-q1",
        &[],
    )
    .await;
    insert_turn(
        &rig.storage,
        &rig.tid,
        "q-q2",
        3,
        TurnStatus::Queued,
        Some(2),
        None,
        "q-q2",
        &[],
    )
    .await;
    set_queue_held(&rig.storage, &rig.tid, true).await;

    let response = rig
        .submit(
            "p-queue-after",
            Command::QueuedTurnPromoteToSteer {
                thread_id: rig.tid.clone(),
                turn_id: "q-q1".to_owned(),
            },
        )
        .await;
    assert_eq!(response.status, CommandStatus::Accepted);
    let result: PromoteToSteerResult =
        serde_json::from_value(response.data).expect("promote result DTO");
    assert_eq!(result.dispatch, PromoteDispatchOutcome::QueueAfterActive);
    assert!(result.queue_held);
    assert_eq!(result.turn.status, TurnStatus::Queued);
    assert_eq!(result.turn.queue_position, Some(1));
    assert_eq!(
        rig.storage
            .get_turn("q-q2")
            .await
            .expect("turn")
            .expect("exists")
            .queue_position,
        Some(2)
    );
    rig.handle.shutdown().await;
}

// REQ-002 / AC-003: finish rejects missing, foreign, main, cleaned, busy and terminal-held
// workspaces before the Git port commits or merges anything.
#[tokio::test]
async fn b1_finish_rejects_missing_foreign_main_inactive_and_busy_workspaces() {
    let rig = PortsRig::new(caps(true, true, true), None).await;
    assert_code(
        &rig.submit(
            "f-missing",
            Command::WorkspaceFinish {
                project_id: rig.pid.clone(),
                workspace_id: "ws-missing".to_owned(),
            },
        )
        .await,
        ErrorCode::NotFound,
    );
    assert_code(
        &rig.submit(
            "f-foreign",
            Command::WorkspaceFinish {
                project_id: "foreign-project".to_owned(),
                workspace_id: rig.wt_ws.clone(),
            },
        )
        .await,
        ErrorCode::ValidationFailed,
    );
    assert_code(
        &rig.submit(
            "f-main",
            Command::WorkspaceFinish {
                project_id: rig.pid.clone(),
                workspace_id: rig.main_ws.clone(),
            },
        )
        .await,
        ErrorCode::InvalidState,
    );
    set_workspace_status(&rig.storage, &rig.wt_ws, WorkspaceStatus::Cleaned).await;
    assert_code(
        &rig.submit("f-cleaned", rig.finish()).await,
        ErrorCode::InvalidState,
    );
    set_workspace_status(&rig.storage, &rig.wt_ws, WorkspaceStatus::Active).await;

    let wt_tid = "thread-worktree";
    add_thread(&rig.storage, &rig.pid, &rig.wt_ws, wt_tid).await;
    insert_turn(
        &rig.storage,
        wt_tid,
        "turn-source-active-finish",
        1,
        TurnStatus::Running,
        None,
        None,
        "source",
        &[],
    )
    .await;
    assert_code(
        &rig.submit("f-source-active", rig.finish()).await,
        ErrorCode::InvalidState,
    );

    set_turn_status(
        &rig.storage,
        "turn-source-active-finish",
        TurnStatus::Completed,
    )
    .await;
    insert_turn(
        &rig.storage,
        &rig.tid,
        "turn-main-queued-finish",
        1,
        TurnStatus::Queued,
        Some(1),
        None,
        "main queued",
        &[],
    )
    .await;
    assert_code(
        &rig.submit("f-main-queued", rig.finish()).await,
        ErrorCode::InvalidState,
    );

    set_turn_status(
        &rig.storage,
        "turn-main-queued-finish",
        TurnStatus::Completed,
    )
    .await;
    rig.ports.set_running(&rig.wt_ws);
    assert_code(
        &rig.submit("f-terminal", rig.finish()).await,
        ErrorCode::InvalidState,
    );

    assert!(
        rig.ports.calls().finished.is_empty(),
        "rejected finishes must never reach the Git port"
    );
    assert!(rig.ports.calls().removed.is_empty());
    rig.handle.shutdown().await;
}

// REQ-002 / AC-003: finish commits the whole tree under the thread title, merges into the recorded
// base branch and removes the checkout in one command.
#[tokio::test]
async fn b1_finish_commits_merges_and_cleans_in_one_command() {
    let rig = PortsRig::new(caps(true, true, true), None).await;
    add_thread(&rig.storage, &rig.pid, &rig.wt_ws, "thread-worktree").await;
    let mut events = rig.handle.events();

    let response = rig.submit("f-ok", rig.finish()).await;
    assert_eq!(response.status, CommandStatus::Accepted, "{response:?}");
    let result: WorkspaceFinishResult =
        serde_json::from_value(response.data).expect("finish result DTO");
    assert_eq!(result.workspace.workspace_id, rig.wt_ws);
    assert_eq!(result.workspace.status, WorkspaceStatus::Cleaned);
    assert_eq!(result.target_branch, "main");
    assert!(result.committed);
    assert_eq!(result.commit_sha.as_deref(), Some("commit-sha"));
    assert_eq!(result.merged_commit_sha, "merge-sha");
    assert!(result.cancelled_approval_ids.is_empty());

    let calls = rig.ports.calls();
    assert_eq!(calls.finished.len(), 1, "one finish reaches the Git port");
    assert_eq!(calls.finished[0].merge_target_branch, "main");
    assert_eq!(calls.finished[0].message, "braid: Thread");
    assert_eq!(calls.removed.len(), 1, "finish removes the checkout");
    assert!(
        !calls.removed[0].2,
        "finish never force-removes a clean tree"
    );
    assert_eq!(calls.purged, vec![rig.wt_ws.clone()]);

    let stored = rig
        .storage
        .list_workspaces(&rig.pid)
        .await
        .expect("workspaces");
    assert_eq!(
        stored
            .iter()
            .find(|ws| ws.workspace_id == rig.wt_ws)
            .expect("source")
            .status,
        WorkspaceStatus::Cleaned
    );

    let envelope = recv_event(&mut events, |event| {
        matches!(event.event, ServerEvent::WorkspaceUpdated { .. })
    })
    .await;
    assert!(matches!(
        envelope.event,
        ServerEvent::WorkspaceUpdated { workspace }
            if workspace.workspace_id == rig.wt_ws
                && workspace.status == WorkspaceStatus::Cleaned
    ));
    rig.handle.shutdown().await;
}

// REQ-002 / AC-003: a conflict keeps both sides intact: the commit survives, the merged checkout
// stays on main, the worktree remains active and the rejected finish is recorded as a mark.
#[tokio::test]
async fn b1_finish_conflict_keeps_commit_and_active_worktree() {
    let rig = PortsRig::new(caps(true, true, true), None).await;
    let mut events = rig.handle.events();
    rig.ports.set_merge(MergeBehavior::Conflict);
    assert_code(
        &rig.submit("f-conflict", rig.finish()).await,
        ErrorCode::WorktreeConflict,
    );
    let calls = rig.ports.calls();
    assert_eq!(calls.finished.len(), 1);
    assert!(
        calls.removed.is_empty(),
        "a conflicted finish must keep the worktree"
    );
    let stored = rig
        .storage
        .list_workspaces(&rig.pid)
        .await
        .expect("workspaces");
    let source = stored
        .iter()
        .find(|ws| ws.workspace_id == rig.wt_ws)
        .expect("source");
    assert_eq!(source.status, WorkspaceStatus::Active);
    let mark = source
        .merge_conflict
        .clone()
        .expect("a conflicted finish records a mark");
    assert_eq!(mark.target_branch, "main");
    assert!(mark.at > 0, "the conflict mark keeps the time it failed");

    let envelope = recv_event(&mut events, |event| {
        matches!(
            &event.event,
            ServerEvent::WorkspaceUpdated { workspace }
                if workspace.workspace_id == rig.wt_ws && workspace.merge_conflict.is_some()
        )
    })
    .await;
    let ServerEvent::WorkspaceUpdated { workspace } = envelope.event else {
        unreachable!("the receiver filtered for a workspace update");
    };
    assert_eq!(workspace.merge_conflict, Some(mark));
    rig.handle.shutdown().await;
}

// REQ-002 / AC-003: dismissing clears the mark a conflicted finish left behind.
#[tokio::test]
async fn b1_finish_conflict_mark_is_dismissable() {
    let rig = PortsRig::new(caps(true, true, true), None).await;
    rig.ports.set_merge(MergeBehavior::Conflict);
    assert_code(
        &rig.submit("f-conflict", rig.finish()).await,
        ErrorCode::WorktreeConflict,
    );

    let response = rig
        .submit(
            "dismiss-finish-conflict",
            Command::WorkspaceDismissMergeConflict {
                project_id: rig.pid.clone(),
                workspace_id: rig.wt_ws.clone(),
            },
        )
        .await;
    assert_eq!(response.status, CommandStatus::Accepted, "{response:?}");
    let dismissed: Workspace = serde_json::from_value(response.data).expect("workspace DTO");
    assert_eq!(dismissed.workspace_id, rig.wt_ws);
    assert_eq!(dismissed.merge_conflict, None);
    let stored = rig
        .storage
        .list_workspaces(&rig.pid)
        .await
        .expect("workspaces")
        .into_iter()
        .find(|workspace| workspace.workspace_id == rig.wt_ws)
        .expect("source workspace");
    assert_eq!(stored.merge_conflict, None);
    assert_eq!(
        stored.status,
        WorkspaceStatus::Active,
        "dismissing the mark leaves the surviving checkout active"
    );
    rig.handle.shutdown().await;
}

// REQ-002 / AC-003: an already-clean checkout merges without inventing an empty commit.
#[tokio::test]
async fn b1_finish_skips_the_commit_when_the_tree_is_clean() {
    let rig = PortsRig::new(caps(true, true, true), None).await;
    rig.ports.set_finish_clean(true);
    let response = rig.submit("f-clean-tree", rig.finish()).await;
    assert_eq!(response.status, CommandStatus::Accepted, "{response:?}");
    let result: WorkspaceFinishResult =
        serde_json::from_value(response.data).expect("finish result DTO");
    assert!(!result.committed);
    assert_eq!(result.commit_sha, None);
    assert_eq!(result.merged_commit_sha, "merge-sha");
    assert_eq!(result.workspace.status, WorkspaceStatus::Cleaned);
    rig.handle.shutdown().await;
}

// WP-3: a shared main workspace keeps its watcher while another unarchived thread still needs it,
// and unarchiving restores the watch after the last thread released it.
#[tokio::test]
async fn b1_shared_main_workspace_archive_keeps_watcher_for_other_thread() {
    let rig = PortsRig::new(caps(true, true, true), None).await;
    let thread_b = "thread-main-b";
    add_thread(&rig.storage, &rig.pid, &rig.main_ws, thread_b).await;

    let archived_a = rig
        .submit(
            "shared-archive-a",
            Command::ThreadArchive {
                thread_id: rig.tid.clone(),
            },
        )
        .await;
    assert_eq!(archived_a.status, CommandStatus::Accepted, "{archived_a:?}");
    assert!(
        !rig.ports.calls().unwatched.contains(&rig.main_ws),
        "archiving A must not unwatch the shared main workspace B still uses"
    );

    let mut subscription_b = rig
        .handle
        .bus()
        .open_subscription(&rig.storage, thread_b, 0)
        .await
        .expect("subscribe B");
    rig.handle
        .bus()
        .publish_workspace_files_changed(&rig.main_ws, &[thread_b.to_owned()]);
    let envelope = recv_event(&mut subscription_b.rx, |event| {
        matches!(event.event, ServerEvent::WorkspaceFilesChanged { .. })
    })
    .await;
    assert!(
        matches!(&envelope.event, ServerEvent::WorkspaceFilesChanged { workspace_id }
            if workspace_id == &rig.main_ws),
        "B must keep receiving workspace changes after A was archived"
    );

    let archived_b = rig
        .submit(
            "shared-archive-b",
            Command::ThreadArchive {
                thread_id: thread_b.to_owned(),
            },
        )
        .await;
    assert_eq!(archived_b.status, CommandStatus::Accepted, "{archived_b:?}");
    assert!(
        rig.ports.calls().unwatched.contains(&rig.main_ws),
        "the last archived thread releases the shared workspace watcher"
    );

    let watched_before = rig
        .ports
        .calls()
        .watched
        .iter()
        .filter(|(workspace_id, _)| workspace_id == &rig.main_ws)
        .count();
    let unarchived_a = rig
        .submit(
            "shared-unarchive-a",
            Command::ThreadUnarchive {
                thread_id: rig.tid.clone(),
            },
        )
        .await;
    assert_eq!(
        unarchived_a.status,
        CommandStatus::Accepted,
        "{unarchived_a:?}"
    );
    assert!(
        rig.ports
            .calls()
            .watched
            .iter()
            .filter(|(workspace_id, _)| workspace_id == &rig.main_ws)
            .count()
            > watched_before,
        "unarchiving A restores the shared workspace watcher"
    );
    rig.handle.shutdown().await;
}

// WP-1b: slow fake Git worktree/merge work must not hold the actor, writer or query path.
#[tokio::test]
async fn b1_slow_git_worktree_and_merge_leave_control_and_queries_responsive() {
    let rig = PortsRig::new(caps(true, true, true), None).await;
    rig.ports.set_git_delay_ms(600);
    let other_tid = "thread-slow-other";
    add_thread(&rig.storage, &rig.pid, &rig.main_ws, other_tid).await;
    add_approval(&rig.storage, "slow-action-approval", &rig.pid, &rig.main_ws).await;

    let slow_create = {
        let handle = rig.handle.clone();
        let project_id = rig.pid.clone();
        tokio::spawn(async move {
            handle
                .submit(envelope(
                    "slow-worktree-create",
                    Command::ThreadCreate(ThreadCreateParams {
                        project_id,
                        title: "slow checkout".to_owned(),
                        provider: "codex".to_owned(),
                        model: "model-a".to_owned(),
                        reasoning_effort: None,
                        permission_mode: PermissionMode::Supervised,
                        interaction_mode: InteractionMode::Normal,
                        workspace_mode: Some(WorkspaceMode::Worktree),
                        worktree_base_branch: None,
                    }),
                ))
                .await
        })
    };
    tokio::time::sleep(Duration::from_millis(40)).await;

    let started = std::time::Instant::now();
    let (renamed, approved, subscribed, messaged) =
        tokio::time::timeout(Duration::from_millis(100), async {
            tokio::join!(
                rig.handle.submit(envelope(
                    "slow-worktree-rename",
                    Command::ThreadRename {
                        thread_id: rig.tid.clone(),
                        title: "Renamed during checkout".to_owned(),
                    },
                )),
                rig.handle.submit(envelope(
                    "slow-worktree-approval",
                    Command::ActionApprovalRespond {
                        approval_id: "slow-action-approval".to_owned(),
                        outcome: braid_protocol::domain::ActionApprovalOutcome::AllowOnce,
                    },
                )),
                rig.handle.subscribe_thread(&rig.tid, 0),
                rig.handle.submit(envelope(
                    "slow-worktree-message",
                    message(
                        other_tid,
                        "stream during checkout",
                        DispatchMode::StartImmediately,
                        DeliveryIntent::Auto,
                        None,
                        None,
                        None,
                    ),
                )),
            )
        })
        .await
        .expect("control, streaming start and query must not wait for the worktree call");
    assert!(
        started.elapsed() < Duration::from_millis(100),
        "slow worktree I/O held the actor: {:?}",
        started.elapsed()
    );
    assert_eq!(renamed.expect("rename").status, CommandStatus::Accepted);
    assert_eq!(approved.expect("approval").status, CommandStatus::Accepted);
    assert!(subscribed.is_ok(), "query path must stay available");
    assert_eq!(messaged.expect("message").status, CommandStatus::Accepted);
    assert!(
        wait_until({
            let provider = rig.provider.clone();
            move || {
                let provider = provider.clone();
                async move { provider.start_calls() >= 1 }
            }
        })
        .await,
        "a provider turn must start streaming while the slow worktree call is still running"
    );
    let created = slow_create
        .await
        .expect("slow create task")
        .expect("slow create response");
    assert_eq!(created.status, CommandStatus::Accepted, "{created:?}");

    let slow_merge = {
        let handle = rig.handle.clone();
        let project_id = rig.pid.clone();
        let workspace_id = rig.wt_ws.clone();
        tokio::spawn(async move {
            handle
                .submit(envelope(
                    "slow-workspace-merge",
                    Command::WorkspaceMerge {
                        project_id,
                        workspace_id,
                        merge_target_branch: Some("release".to_owned()),
                    },
                ))
                .await
        })
    };
    tokio::time::sleep(Duration::from_millis(40)).await;

    let merge_started = std::time::Instant::now();
    let (renamed_again, subscribed_again) =
        tokio::time::timeout(Duration::from_millis(100), async {
            tokio::join!(
                rig.handle.submit(envelope(
                    "slow-merge-rename",
                    Command::ThreadRename {
                        thread_id: rig.tid.clone(),
                        title: "Renamed during merge".to_owned(),
                    },
                )),
                rig.handle.subscribe_thread(&rig.tid, 0),
            )
        })
        .await
        .expect("control and query must not wait for the merge call");
    assert!(
        merge_started.elapsed() < Duration::from_millis(100),
        "slow merge I/O held the actor: {:?}",
        merge_started.elapsed()
    );
    assert_eq!(
        renamed_again.expect("rename").status,
        CommandStatus::Accepted
    );
    assert!(subscribed_again.is_ok());
    let merged = slow_merge
        .await
        .expect("slow merge task")
        .expect("slow merge response");
    assert_eq!(merged.status, CommandStatus::Accepted, "{merged:?}");
    rig.handle.shutdown().await;
}

// Worktree naming: the first message of an idle placeholder worktree applies one readable branch
// name from the thread title before the turn runs, and later turns do not rename it again.
#[tokio::test]
async fn b1_first_message_renames_placeholder_worktree_before_turn_completion() {
    let dir = tempfile::tempdir().expect("temp dir");
    let root = dir.path().join("repo-root");
    std::fs::create_dir_all(root.join("worktree")).expect("usable worktree root");
    let storage = open_storage(dir.path()).await;
    let provider = Arc::new(MockProvider::new("codex", caps(true, true, true)));
    provider.set_lightweight_delay(Duration::from_millis(400));
    provider.queue_lightweight(Ok("fix/login bug\n".to_owned()));
    let registry: Arc<dyn ProviderRegistry> = Arc::new(MockRegistry::new(vec![provider.clone()]));
    let ports = Arc::new(FakePorts::default());
    let handle = Runtime::spawn_with_ports(
        storage.clone(),
        registry,
        BlobStore::new(dir.path().join("blobs")),
        RuntimeConfig {
            outbox_poll_interval: Duration::from_millis(5),
            ..RuntimeConfig::default()
        },
        RuntimePorts {
            git: ports.clone() as Arc<dyn GitWorkspacePort>,
            watcher: ports.clone() as Arc<dyn WorkspaceWatcherPort>,
            quick_action: ports.clone() as Arc<dyn QuickActionRunnerPort>,
            ..RuntimePorts::default()
        },
    )
    .await
    .expect("runtime with injected ports");
    let pid = storage
        .create_project("Demo", root.to_str().expect("utf8 root"), "main")
        .await
        .expect("project")
        .project_id;
    let response = handle
        .submit(envelope(
            "create-rename-thread",
            Command::ThreadCreate(ThreadCreateParams {
                project_id: pid.clone(),
                title: "New Thread".to_owned(),
                provider: "codex".to_owned(),
                model: "model-a".to_owned(),
                reasoning_effort: None,
                permission_mode: PermissionMode::Supervised,
                interaction_mode: InteractionMode::Normal,
                workspace_mode: Some(WorkspaceMode::Worktree),
                worktree_base_branch: None,
            }),
        ))
        .await
        .expect("submit thread create");
    assert_eq!(response.status, CommandStatus::Accepted, "{response:?}");
    let tid = response.data["thread_id"]
        .as_str()
        .expect("thread id")
        .to_owned();
    let thread = storage
        .get_thread(&tid)
        .await
        .expect("thread")
        .expect("persisted thread");
    let placeholder = storage
        .get_workspace(&thread.workspace_id)
        .await
        .expect("workspace")
        .expect("persisted workspace")
        .branch_name;
    assert!(placeholder.starts_with("other/"));

    provider.queue_turn(MockTurnScript {
        gate_start: true,
        ..Default::default()
    });
    let submit_started = std::time::Instant::now();
    let submitted = handle
        .submit(envelope(
            "send-first-message",
            Command::MessageSubmit(MessageSubmitParams {
                thread_id: tid.clone(),
                message: UserMessage {
                    text: "修复登录页面的 401 报错".to_owned(),
                    attachments: vec![],
                },
                dispatch_mode: DispatchMode::StartImmediately,
                delivery_intent: DeliveryIntent::Auto,
                provider: None,
                model: None,
                reasoning_effort: None,
                permission_mode: None,
                interaction_mode: None,
            }),
        ))
        .await
        .expect("submit message");
    assert_eq!(submitted.status, CommandStatus::Accepted, "{submitted:?}");
    assert!(
        submit_started.elapsed() < Duration::from_millis(250),
        "the accepted submit must not wait for the branch name: {:?}",
        submit_started.elapsed()
    );
    assert!(
        ports.calls().renamed.is_empty(),
        "the message commits before the lightweight branch rename finishes"
    );

    let storage_wait = storage.clone();
    let thread_wait = thread.workspace_id.clone();
    assert!(
        wait_until(move || {
            let storage = storage_wait.clone();
            let workspace_id = thread_wait.clone();
            async move {
                storage
                    .get_workspace(&workspace_id)
                    .await
                    .ok()
                    .flatten()
                    .is_some_and(|workspace| workspace.branch_name == "fix/login-bug")
            }
        })
        .await,
        "the first message must rename the placeholder worktree before the turn completes"
    );
    let workspace = storage
        .get_workspace(&thread.workspace_id)
        .await
        .expect("workspace")
        .expect("persisted workspace");
    assert_eq!(workspace.branch_name, "fix/login-bug");
    assert!(
        workspace.worktree_path.ends_with("fix-login-bug"),
        "directory follows the branch: {}",
        workspace.worktree_path
    );
    let running = storage
        .get_thread(&tid)
        .await
        .expect("thread")
        .expect("persisted thread");
    assert_ne!(
        running.status,
        ThreadStatus::Idle,
        "the rename must land before the held turn completes"
    );
    let renamed = ports.calls().renamed;
    assert_eq!(renamed.len(), 1);
    assert_eq!(renamed[0].branch_name, placeholder);
    assert_eq!(renamed[0].proposed_branch, "fix/login-bug");
    let requests = provider.lightweight_requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(
        requests[0].kind,
        braid_core::ports::LightweightKind::BranchName
    );
    assert!(requests[0].prompt.contains("修复登录页面的 401 报错"));
    provider.release_start();
    let storage_wait = storage.clone();
    let thread_wait = tid.clone();
    assert!(
        wait_until(move || {
            let storage = storage_wait.clone();
            let thread_id = thread_wait.clone();
            async move {
                storage
                    .get_thread(&thread_id)
                    .await
                    .ok()
                    .flatten()
                    .is_some_and(|thread| thread.status == ThreadStatus::Idle)
            }
        })
        .await,
        "the released first turn must finish"
    );
    assert_eq!(
        ports.calls().renamed.len(),
        1,
        "the completed turn must not rename an already named worktree again"
    );
    handle.shutdown().await;
}

// A cancel that arrives while the first-message branch name is still being generated invalidates
// the held dispatch, so the renamed checkout stays idle instead of starting the cancelled turn.
#[tokio::test]
async fn b1_cancelled_first_message_skips_held_dispatch_after_branch_rename() {
    let dir = tempfile::tempdir().expect("temp dir");
    let root = dir.path().join("repo-root");
    std::fs::create_dir_all(root.join("worktree")).expect("usable worktree root");
    let storage = open_storage(dir.path()).await;
    let provider = Arc::new(MockProvider::new("codex", caps(true, true, true)));
    provider.set_lightweight_delay(Duration::from_millis(250));
    provider.queue_lightweight(Ok("fix/login bug\n".to_owned()));
    let registry: Arc<dyn ProviderRegistry> = Arc::new(MockRegistry::new(vec![provider.clone()]));
    let ports = Arc::new(FakePorts::default());
    let handle = Runtime::spawn_with_ports(
        storage.clone(),
        registry,
        BlobStore::new(dir.path().join("blobs")),
        RuntimeConfig {
            outbox_poll_interval: Duration::from_millis(5),
            ..RuntimeConfig::default()
        },
        RuntimePorts {
            git: ports.clone() as Arc<dyn GitWorkspacePort>,
            watcher: ports.clone() as Arc<dyn WorkspaceWatcherPort>,
            quick_action: ports.clone() as Arc<dyn QuickActionRunnerPort>,
            ..RuntimePorts::default()
        },
    )
    .await
    .expect("runtime with injected ports");
    let pid = storage
        .create_project("Demo", root.to_str().expect("utf8 root"), "main")
        .await
        .expect("project")
        .project_id;
    let response = handle
        .submit(envelope(
            "create-cancel-rename-thread",
            Command::ThreadCreate(ThreadCreateParams {
                project_id: pid,
                title: "New Thread".to_owned(),
                provider: "codex".to_owned(),
                model: "model-a".to_owned(),
                reasoning_effort: None,
                permission_mode: PermissionMode::Supervised,
                interaction_mode: InteractionMode::Normal,
                workspace_mode: Some(WorkspaceMode::Worktree),
                worktree_base_branch: None,
            }),
        ))
        .await
        .expect("submit thread create");
    assert_eq!(response.status, CommandStatus::Accepted, "{response:?}");
    let tid = response.data["thread_id"]
        .as_str()
        .expect("thread id")
        .to_owned();
    let thread = storage
        .get_thread(&tid)
        .await
        .expect("thread")
        .expect("persisted thread");
    let submitted = handle
        .submit(envelope(
            "send-cancelled-first-message",
            Command::MessageSubmit(MessageSubmitParams {
                thread_id: tid.clone(),
                message: UserMessage {
                    text: "修复登录页面的 401 报错".to_owned(),
                    attachments: vec![],
                },
                dispatch_mode: DispatchMode::StartImmediately,
                delivery_intent: DeliveryIntent::Auto,
                provider: None,
                model: None,
                reasoning_effort: None,
                permission_mode: None,
                interaction_mode: None,
            }),
        ))
        .await
        .expect("submit message");
    assert_eq!(submitted.status, CommandStatus::Accepted, "{submitted:?}");
    let turn_id = submitted.data["turn_id"]
        .as_str()
        .expect("turn id")
        .to_owned();
    let cancelled = handle
        .submit(envelope(
            "cancel-first-message",
            Command::TurnCancel {
                thread_id: tid.clone(),
                turn_id: turn_id.clone(),
                hold_queue: false,
            },
        ))
        .await
        .expect("cancel message");
    assert_eq!(cancelled.status, CommandStatus::Accepted, "{cancelled:?}");

    let storage_wait = storage.clone();
    let workspace_id = thread.workspace_id.clone();
    assert!(
        wait_until(move || {
            let storage = storage_wait.clone();
            let workspace_id = workspace_id.clone();
            async move {
                storage
                    .get_workspace(&workspace_id)
                    .await
                    .ok()
                    .flatten()
                    .is_some_and(|workspace| workspace.branch_name == "fix/login-bug")
            }
        })
        .await,
        "the cancelled first message still applies the generated branch name"
    );
    let turn = storage
        .get_turn(&turn_id)
        .await
        .expect("turn")
        .expect("persisted turn");
    assert_eq!(turn.status, TurnStatus::Cancelled);
    let thread = storage
        .get_thread(&tid)
        .await
        .expect("thread")
        .expect("persisted thread");
    assert_eq!(thread.status, ThreadStatus::Idle);
    assert_eq!(
        provider.start_calls(),
        0,
        "a cancelled held turn must not dispatch after the rename settles"
    );
    assert_eq!(ports.calls().renamed.len(), 1);
    handle.shutdown().await;
}
