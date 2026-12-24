use super::*;

#[tokio::test]
async fn idle_message_starts_immediately() {
    let rig = Rig::new(caps(true, true, true), None).await;
    let response = rig.send("m-1", "hello").await;
    assert_eq!(response.status, CommandStatus::Accepted);
    assert_eq!(response.data["dispatch"], "start_immediately");
    let turn_id = response.data["turn_id"]
        .as_str()
        .expect("turn id")
        .to_owned();
    assert!(rig.status(&turn_id, TurnStatus::Completed).await);
    assert_eq!(rig.provider.start_calls(), 1);
    let contexts: Vec<TurnContext> = rig.provider.contexts();
    let context = contexts.last().expect("turn context");
    assert_eq!(context.permission_mode, PermissionMode::Supervised);
    assert_eq!(context.interaction_mode, InteractionMode::Normal);
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn race_a_auto_prefers_steering_when_active() {
    let rig = Rig::new(
        caps(true, true, true),
        Some(MockTurnScript {
            gate_start: true,
            hold_until_cancel: true,
            ..Default::default()
        }),
    )
    .await;
    let first = rig.send("m-1", "first").await;
    assert!(
        rig.active(first.data["turn_id"].as_str().expect("turn id"))
            .await
    );
    let first_id = first.data["turn_id"].as_str().expect("turn id").to_owned();
    rig.provider.release_start();
    let wait_storage = rig.storage.clone();
    assert!(
        wait_until(move || {
            let storage = wait_storage.clone();
            let id = first_id.clone();
            async move { turn_status(&storage, &id).await == Some(TurnStatus::Running) }
        })
        .await
    );
    let second = rig.send("m-2", "steer me").await;
    assert_eq!(second.data["dispatch"], "steer_active");
    assert_eq!(
        rig.storage.list_turns(&rig.tid).await.expect("turns").len(),
        1
    );
    assert!(rig.steered("steer me").await);
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn race_a_explicit_queues_when_active() {
    let rig = Rig::new(caps(true, true, true), Some(gated())).await;
    let first = rig.send("m-1", "first").await;
    assert!(
        rig.active(first.data["turn_id"].as_str().expect("turn id"))
            .await
    );
    let second = rig.send_explicit("m-2", "queue me").await;
    assert_eq!(second.data["dispatch"], "queue_after_active");
    assert_eq!(
        rig.storage
            .list_queued_turns(&rig.tid)
            .await
            .expect("queued")
            .len(),
        1
    );
    assert!(rig.provider.steer_inputs().is_empty());
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn race_b_late_steer_starts_immediately() {
    let rig = Rig::new(caps(true, true, true), None).await;
    let first = rig.send("m-1", "first").await;
    assert!(
        rig.status(
            first.data["turn_id"].as_str().expect("turn id"),
            TurnStatus::Completed
        )
        .await
    );
    let late = rig.steer("m-2", "after completion").await;
    assert_eq!(late.data["dispatch"], "start_immediately");
    let new_id = late.data["turn_id"]
        .as_str()
        .expect("new turn id")
        .to_owned();
    assert!(rig.started(&new_id).await);
    assert!(
        rig.start_calls(2).await,
        "the late steer must reach the provider"
    );
    assert_eq!(rig.provider.start_calls(), 2);
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn race_c_steer_during_preparing_stages_until_ready() {
    let rig = Rig::new(
        caps(true, true, true),
        Some(MockTurnScript {
            gate_start: true,
            hold_until_cancel: true,
            ..Default::default()
        }),
    )
    .await;
    let first = rig.send("m-1", "first").await;
    let first_id = first.data["turn_id"].as_str().expect("turn id").to_owned();
    assert!(rig.status(&first_id, TurnStatus::Preparing).await);
    let staged = rig.steer("m-2", "stage this").await;
    assert_eq!(staged.data["dispatch"], "stage_for_ready");
    let turns = rig.storage.list_turns(&rig.tid).await.expect("turns");
    assert!(
        turns
            .iter()
            .any(|t| t.steer_when_ready_turn_id.as_deref() == Some(first_id.as_str()))
    );
    rig.provider.release_start();
    assert!(rig.steered("stage this").await);
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn unsupported_steer_downgrades_to_restart() {
    let rig = Rig::new(caps(false, true, true), Some(gated())).await;
    let first = rig.send("m-1", "first").await;
    assert!(
        rig.active(first.data["turn_id"].as_str().expect("turn id"))
            .await
    );
    let second = rig.steer("m-2", "restart me").await;
    assert_eq!(second.data["dispatch"], "restart_active");
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn unsupported_steer_without_restart_queues() {
    let rig = Rig::new(caps(false, false, false), Some(gated())).await;
    let first = rig.send("m-1", "first").await;
    assert!(
        rig.active(first.data["turn_id"].as_str().expect("turn id"))
            .await
    );
    let second = rig.steer("m-2", "queue instead").await;
    assert_eq!(second.data["dispatch"], "queue_after_active");
    assert_eq!(
        rig.storage
            .list_queued_turns(&rig.tid)
            .await
            .expect("queued")
            .len(),
        1
    );
    assert!(rig.provider.steer_inputs().is_empty());
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn slash_commands_and_provider_switches_force_queue() {
    let dir = tempfile::tempdir().expect("temp dir");
    let codex = Arc::new(MockProvider::new("codex", caps(true, true, true)));
    let claude = Arc::new(MockProvider::new("claude", caps(true, true, true)));
    codex.queue_turn(gated());
    let (storage, handle) = runtime(dir.path(), vec![codex.clone(), claude]).await;
    let pid = project(&storage).await;
    let tid = create_thread(
        &handle,
        "thread-create-slash",
        &pid,
        "codex",
        PermissionMode::Supervised,
        InteractionMode::Normal,
    )
    .await;
    let submit = |id: &str, text: &str, provider: Option<&str>| {
        handle.submit(envelope(
            id,
            message(
                &tid,
                text,
                DispatchMode::StartImmediately,
                DeliveryIntent::Auto,
                provider,
                None,
                None,
            ),
        ))
    };
    let first = submit("m-1", "first", None).await.expect("first submit");
    let first_id = first.data["turn_id"].as_str().expect("turn id").to_owned();
    let wait_storage = storage.clone();
    assert!(
        wait_until(move || {
            let storage = wait_storage.clone();
            let id = first_id.clone();
            async move {
                matches!(
                    turn_status(&storage, &id).await,
                    Some(TurnStatus::Preparing) | Some(TurnStatus::Running)
                )
            }
        })
        .await
    );
    let slash = submit("m-2", "/compact", None).await.expect("slash submit");
    assert_eq!(slash.data["dispatch"], "queue_after_active");
    let switched = submit("m-3", "switch provider", Some("claude"))
        .await
        .expect("switch submit");
    assert_eq!(switched.data["dispatch"], "queue_after_active");
    let queued = storage.list_queued_turns(&tid).await.expect("queued");
    let changed = queued
        .iter()
        .find(|turn| turn.user_message.text == "switch provider")
        .expect("queued switch");
    assert_eq!(changed.provider, "claude");
    handle.shutdown().await;
}

#[tokio::test]
async fn stopping_transition_policy_forces_queue() {
    let stopping = ActiveTurn {
        turn_id: "turn-active".to_owned(),
        status: TurnStatus::Running,
        provider: "codex".to_owned(),
        stopping: true,
    };
    let request = DispatchRequest {
        requested: DispatchMode::StartImmediately,
        intent: DeliveryIntent::Auto,
        provider: None,
        text: "new message".to_owned(),
    };
    assert!(matches!(
        decide(Some(&stopping), &caps(true, true, true), &request, "codex"),
        DispatchDecision::QueueAfterActive
    ));
    let normal = ActiveTurn {
        stopping: false,
        ..stopping
    };
    let slash = DispatchRequest {
        requested: DispatchMode::QueueAfterActive,
        text: "/compact".to_owned(),
        ..request
    };
    assert!(matches!(
        decide(Some(&normal), &caps(true, true, true), &slash, "codex"),
        DispatchDecision::QueueAfterActive
    ));
}

#[tokio::test]
async fn queued_turn_delete_then_completion_dequeues_in_order() {
    let rig = Rig::new(caps(true, true, true), Some(gated())).await;
    let first = rig.send("m-1", "first").await;
    assert!(
        rig.active(first.data["turn_id"].as_str().expect("turn id"))
            .await
    );
    let first_queued = rig.queue("m-2", "queued one").await;
    let cancelled_id = first_queued.data["queued_turn_id"]
        .as_str()
        .expect("id")
        .to_owned();
    let second_queued = rig.queue("m-3", "queued two").await;
    let survivor_id = second_queued.data["queued_turn_id"]
        .as_str()
        .expect("id")
        .to_owned();
    let cancelled = rig
        .submit(
            "cancel-queued",
            Command::QueuedTurnCancel {
                thread_id: rig.tid.clone(),
                turn_id: cancelled_id.clone(),
            },
        )
        .await;
    assert_eq!(cancelled.status, CommandStatus::Accepted);
    assert!(
        rig.storage
            .get_turn(&cancelled_id)
            .await
            .expect("deleted lookup")
            .is_none(),
        "deleting a queued message must remove its turn row"
    );
    assert!(
        rig.storage
            .list_turns(&rig.tid)
            .await
            .expect("turns")
            .iter()
            .all(|turn| turn.turn_id != cancelled_id),
        "the deleted queued message must leave no conversation record"
    );
    assert!(
        committed_payloads(&rig.storage, &rig.tid, "turn_updated")
            .await
            .iter()
            .all(|payload| { payload["turn"]["turn_id"].as_str() != Some(cancelled_id.as_str()) }),
        "deleting a queued message must not publish a cancelled turn"
    );
    rig.provider.release_start();
    assert!(rig.start_calls(2).await);
    let survivor = rig
        .storage
        .get_turn(&survivor_id)
        .await
        .expect("survivor lookup")
        .expect("survivor exists");
    assert!(matches!(
        survivor.status,
        TurnStatus::Preparing | TurnStatus::Running | TurnStatus::Completed
    ));
    assert_eq!(survivor.user_message.text, "queued two");
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn stop_with_hold_queue_pauses_and_resume_dequeues() {
    let rig = Rig::new(caps(true, true, true), Some(gated())).await;
    let first = rig.send("m-1", "first").await;
    let first_id = first.data["turn_id"].as_str().expect("turn id").to_owned();
    assert!(rig.active(&first_id).await);
    let queued = rig.queue("m-2", "held message").await;
    let queued_id = queued.data["queued_turn_id"]
        .as_str()
        .expect("id")
        .to_owned();
    let stop = rig
        .submit(
            "stop",
            Command::TurnCancel {
                thread_id: rig.tid.clone(),
                turn_id: first_id,
                hold_queue: true,
            },
        )
        .await;
    assert_eq!(stop.status, CommandStatus::Accepted);
    assert!(rig.queued_held().await);
    assert_eq!(
        turn_status(&rig.storage, &queued_id).await,
        Some(TurnStatus::Queued)
    );
    let resumed = rig
        .submit(
            "resume",
            Command::QueueResume {
                thread_id: rig.tid.clone(),
            },
        )
        .await;
    assert_eq!(resumed.status, CommandStatus::Accepted);
    assert!(rig.start_calls(2).await);
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn failed_turn_holds_queue() {
    let rig = Rig::new(
        caps(true, true, true),
        Some(MockTurnScript {
            gate_start: true,
            fail: Some(("provider_error".to_owned(), "boom".to_owned())),
            ..Default::default()
        }),
    )
    .await;
    let first = rig.send("m-1", "first").await;
    let first_id = first.data["turn_id"].as_str().expect("turn id").to_owned();
    assert!(rig.active(&first_id).await);
    let queued = rig.queue("m-2", "after failure").await;
    let queued_id = queued.data["queued_turn_id"]
        .as_str()
        .expect("id")
        .to_owned();
    rig.provider.release_start();
    assert!(rig.queued_held().await);
    assert_eq!(
        turn_status(&rig.storage, &first_id).await,
        Some(TurnStatus::Failed)
    );
    assert_eq!(
        turn_status(&rig.storage, &queued_id).await,
        Some(TurnStatus::Queued)
    );
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn duplicate_command_id_emits_once() {
    let rig = Rig::new(caps(true, true, true), None).await;
    let command = envelope(
        "same-command",
        Command::ThreadCreate(ThreadCreateParams {
            project_id: rig.pid.clone(),
            title: "Another Draft".to_owned(),
            provider: "codex".to_owned(),
            model: "model-a".to_owned(),
            reasoning_effort: None,
            permission_mode: PermissionMode::Supervised,
            interaction_mode: InteractionMode::Normal,
            workspace_mode: None,
            worktree_base_branch: None,
        }),
    );
    let first = rig
        .handle
        .submit(command.clone())
        .await
        .expect("first submit");
    let duplicate = rig.handle.submit(command).await.expect("duplicate submit");
    assert_eq!(first.status, CommandStatus::Accepted);
    assert_eq!(duplicate.status, CommandStatus::AlreadyAccepted);
    let tid = first.data["thread_id"]
        .as_str()
        .expect("thread id")
        .to_owned();
    assert_eq!(
        rig.storage
            .read_scalar_i64("SELECT COUNT(*) FROM proj_projects")
            .await
            .expect("project count"),
        1
    );
    assert_eq!(
        rig.storage
            .read_scalar_i64("SELECT COUNT(*) FROM proj_threads")
            .await
            .expect("thread count"),
        2
    );
    let events = rig
        .storage
        .events_after(&format!("thread:{tid}"), 0, i64::MAX)
        .await
        .expect("events");
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(e.event, ServerEvent::ThreadCreated { .. }))
            .count(),
        1
    );
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn start_turn_never_enters_outbox() {
    let rig = Rig::new(caps(true, true, true), None).await;
    let response = rig.send("m-1", "hello").await;
    let turn_id = response.data["turn_id"]
        .as_str()
        .expect("turn id")
        .to_owned();
    assert!(rig.status(&turn_id, TurnStatus::Completed).await);
    assert_eq!(
        rig.storage
            .read_scalar_i64("SELECT COUNT(*) FROM outbox_effects WHERE effect_type='start_turn'")
            .await
            .expect("outbox count"),
        0
    );
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn first_prompt_schedules_title_generation_without_becoming_title() {
    let script = MockTurnScript {
        events: vec![NormalizedAgentEvent::TextDelta {
            text: "Assistant reply for the title".to_owned(),
            segment_id: None,
        }],
        ..Default::default()
    };
    let rig = Rig::new(caps(true, true, true), Some(script)).await;
    let response = rig
        .send("m-1", "Fix the flaky checkpoint tests please")
        .await;
    let turn_id = response.data["turn_id"]
        .as_str()
        .expect("turn id")
        .to_owned();
    assert!(rig.status(&turn_id, TurnStatus::Completed).await);
    let payloads = gen_title_payloads(&rig.storage).await;
    assert_eq!(
        payloads.len(),
        1,
        "the first completed message must schedule exactly one title derivation"
    );
    assert_eq!(payloads[0]["thread_id"].as_str(), Some(rig.tid.as_str()));
    assert_eq!(
        payloads[0]["text"].as_str(),
        Some("Assistant reply for the title")
    );
    assert_eq!(
        rig.storage
            .get_thread(&rig.tid)
            .await
            .expect("thread lookup")
            .expect("thread exists")
            .title,
        "Draft",
        "the first prompt must not become the title"
    );
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn outbox_lease_renewal_and_expired_takeover() {
    let dir = tempfile::tempdir().expect("temp dir");
    let storage = open_storage(dir.path()).await;
    let worker = OutboxWorker::new(storage.clone(), Duration::from_millis(120));
    worker.register("slow", Arc::new(SleepyHandler));
    worker.register("fast", Arc::new(FastHandler));
    let effect_id = worker
        .enqueue("slow", None, json!({}), 2)
        .await
        .expect("enqueue");
    let start = now_ms();
    let running = worker.clone();
    let task = tokio::spawn(async move { running.run_once(start).await.expect("slow run") });
    tokio::time::sleep(Duration::from_millis(220)).await;
    let locked_until = storage
        .read_scalar_i64(&format!(
            "SELECT locked_until FROM outbox_effects WHERE effect_id='{effect_id}'"
        ))
        .await
        .expect("lease");
    assert!(
        locked_until > start + 200,
        "lease must be renewed during work"
    );
    assert_eq!(outbox_status(&storage, &effect_id).await, "processing");
    let other = OutboxWorker::new(storage.clone(), Duration::from_millis(120));
    assert!(
        other
            .run_once(start)
            .await
            .expect("second worker")
            .is_none()
    );
    assert_eq!(
        task.await.expect("join").as_deref(),
        Some(effect_id.as_str())
    );
    assert_eq!(outbox_status(&storage, &effect_id).await, "done");
    storage.execute_write(&format!(
        "INSERT INTO outbox_effects \
         (effect_id, effect_type, payload_json, status, locked_until, retry_count, max_retries, created_at, updated_at) \
         VALUES ('expired', 'fast', '{{}}', 'processing', {}, 0, 2, {}, {})",
        start - 1_000, start, start
    )).await.expect("insert expired lease");
    assert_eq!(
        worker.run_once(start).await.expect("takeover").as_deref(),
        Some("expired")
    );
    assert_eq!(outbox_status(&storage, "expired").await, "done");
}

#[tokio::test]
async fn outbox_dead_letters_after_retries() {
    let dir = tempfile::tempdir().expect("temp dir");
    let storage = open_storage(dir.path()).await;
    let worker = OutboxWorker::new(storage.clone(), Duration::from_millis(120));
    worker.register("flaky", Arc::new(FailingHandler));
    let effect_id = worker
        .enqueue("flaky", None, json!({}), 2)
        .await
        .expect("enqueue");
    let start = now_ms();
    for attempt in 0..3 {
        worker.run_once(start + attempt).await.expect("retry pass");
    }
    assert_eq!(outbox_status(&storage, &effect_id).await, "dead_letter");
    assert_eq!(
        storage
            .read_scalar_i64(&format!(
                "SELECT retry_count FROM outbox_effects WHERE effect_id='{effect_id}'"
            ))
            .await
            .expect("retry count"),
        3
    );
}

#[tokio::test]
async fn startup_reconciliation_interrupts_unfinished_work_and_preserves_queue() {
    let rig = Rig::new(caps(true, true, true), None).await;
    let storage = &rig.storage;
    let tid = &rig.tid;
    let now = now_ms();
    let msg = "{\"text\":\"x\",\"attachments\":[]}";
    for (turn_id, status) in [
        ("turn-preparing", "preparing"),
        ("turn-running", "running"),
        ("turn-approval", "waiting_approval"),
    ] {
        storage
            .execute_write(&format!(
                "INSERT INTO proj_turns \
             (turn_id, thread_id, ordinal, status, provider, model, user_message_json, created_at) \
             VALUES ('{turn_id}', '{tid}', 1, '{status}', 'codex', 'model-a', '{msg}', {now})"
            ))
            .await
            .expect("insert unfinished turn");
    }
    storage.execute_write(&format!(
        "INSERT INTO proj_turns \
         (turn_id, thread_id, ordinal, status, queue_position, provider, model, user_message_json, created_at) \
         VALUES ('turn-queued', '{tid}', 4, 'queued', 1, 'codex', 'model-a', '{msg}', {now})"
    )).await.expect("insert queued turn");
    storage
        .execute_write(&format!(
            "INSERT INTO proj_approvals \
         (approval_id, thread_id, turn_id, kind, status, request_json, created_at) \
         VALUES ('approval-pending', '{tid}', 'turn-approval', 'tool_approval', 'pending', \
         '{{\"tool_name\":\"Bash\",\"command\":\"ls\",\"payload\":{{}}}}', {now})"
        ))
        .await
        .expect("insert pending approval");
    let bus = EventBus::new();
    let report: ReconcileReport = ActiveRunSupervisor::reconcile_startup(storage, &bus)
        .await
        .expect("reconciliation");
    assert_eq!(report.turns_interrupted, 3);
    assert_eq!(report.approvals_cancelled, 1);
    assert_eq!(report.queued_preserved, 1);
    for turn_id in ["turn-preparing", "turn-running", "turn-approval"] {
        assert_eq!(
            turn_status(storage, turn_id).await,
            Some(TurnStatus::Interrupted)
        );
    }
    assert_eq!(
        turn_status(storage, "turn-queued").await,
        Some(TurnStatus::Queued)
    );
    let approval = storage
        .get_approval("approval-pending")
        .await
        .expect("approval lookup")
        .expect("approval exists");
    assert_eq!(approval.status, ApprovalStatus::Cancelled);
    let thread = storage
        .get_thread(tid)
        .await
        .expect("thread lookup")
        .expect("thread exists");
    assert_eq!(thread.status, ThreadStatus::Interrupted);
    assert!(thread.queue_held);
    let events = storage
        .events_after(&format!("thread:{tid}"), 0, i64::MAX)
        .await
        .expect("events");
    assert!(
        events
            .iter()
            .any(|e| matches!(e.event, ServerEvent::TurnInterrupted { .. }))
    );
    assert!(
        events
            .iter()
            .any(|e| matches!(e.event, ServerEvent::ApprovalResolved { .. }))
    );
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn modes_propagate_orthogonally() {
    let dir = tempfile::tempdir().expect("temp dir");
    let provider = Arc::new(MockProvider::new("codex", caps(true, true, true)));
    let (storage, handle) = runtime(dir.path(), vec![provider.clone()]).await;
    let pid = project(&storage).await;
    let combinations = [
        (PermissionMode::Supervised, InteractionMode::Normal),
        (PermissionMode::Supervised, InteractionMode::Plan),
        (PermissionMode::FullAccess, InteractionMode::Normal),
        (PermissionMode::FullAccess, InteractionMode::Plan),
    ];
    for (index, (permission, interaction)) in combinations.iter().enumerate() {
        let command_id = format!("thread-create-{index}");
        let tid = create_thread(
            &handle,
            &command_id,
            &pid,
            "codex",
            *permission,
            *interaction,
        )
        .await;
        let stored = storage
            .get_thread(&tid)
            .await
            .expect("thread")
            .expect("exists");
        assert_eq!(&stored.permission_mode, permission);
        assert_eq!(&stored.interaction_mode, interaction);
        handle
            .submit(envelope(
                &format!("m-{index}"),
                message(
                    &tid,
                    "go",
                    DispatchMode::StartImmediately,
                    DeliveryIntent::Auto,
                    None,
                    None,
                    None,
                ),
            ))
            .await
            .expect("submit");
        assert!(
            wait_until(|| {
                let provider = provider.clone();
                async move { provider.contexts().len() > index }
            })
            .await
        );
        let contexts: Vec<TurnContext> = provider.contexts();
        assert_eq!(&contexts[index].permission_mode, permission);
        assert_eq!(&contexts[index].interaction_mode, interaction);
    }
    handle.shutdown().await;
}

#[tokio::test]
async fn supervised_tool_request_pends_until_approval() {
    let rig = Rig::new(supervised_caps(), Some(approval_script(true))).await;
    let submitted = rig.send("m-1", "run a command").await;
    let turn_id = submitted.data["turn_id"]
        .as_str()
        .expect("turn id")
        .to_owned();
    let storage = rig.storage.clone();
    let tid = rig.tid.clone();
    assert!(
        wait_until(move || {
            let storage = storage.clone();
            let tid = tid.clone();
            async move { pending_approvals(&storage, &tid).await.len() == 1 }
        })
        .await
    );
    let approval = pending_approvals(&rig.storage, &rig.tid).await[0].clone();
    assert_eq!(
        rig.storage
            .get_thread(&rig.tid)
            .await
            .expect("thread")
            .expect("exists")
            .status,
        ThreadStatus::WaitingApproval
    );
    let responded = rig
        .submit(
            "approve",
            Command::ApprovalRespond {
                thread_id: rig.tid.clone(),
                approval_id: approval.approval_id.clone(),
                decision: decision(ApprovalOutcome::Approved),
                client_id: None,
            },
        )
        .await;
    assert_eq!(responded.data["status"], "approved");
    assert_eq!(responded.data["already_resolved"], false);
    let storage = rig.storage.clone();
    let approval_id = approval.approval_id.clone();
    assert!(
        wait_until(move || {
            let storage = storage.clone();
            let approval_id = approval_id.clone();
            async move {
                storage
                    .get_approval(&approval_id)
                    .await
                    .ok()
                    .flatten()
                    .is_some_and(|row| row.status == ApprovalStatus::Approved)
            }
        })
        .await
    );
    assert!(rig.status(&turn_id, TurnStatus::Completed).await);
    let decisions = rig.provider.approval_decisions();
    assert_eq!(decisions.len(), 1);
    assert_eq!(decisions[0].outcome, ApprovalOutcome::Approved);
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn concurrent_approval_responses_apply_once() {
    let rig = Rig::new(supervised_caps(), Some(approval_script(false))).await;
    rig.send("m-1", "run a command").await;
    let storage = rig.storage.clone();
    let tid = rig.tid.clone();
    assert!(
        wait_until(move || {
            let storage = storage.clone();
            let tid = tid.clone();
            async move { pending_approvals(&storage, &tid).await.len() == 1 }
        })
        .await
    );
    let approval_id = pending_approvals(&rig.storage, &rig.tid).await[0]
        .approval_id
        .clone();
    let (approve, deny) = tokio::join!(
        rig.submit(
            "approve-1",
            Command::ApprovalRespond {
                thread_id: rig.tid.clone(),
                approval_id: approval_id.clone(),
                decision: decision(ApprovalOutcome::Approved),
                client_id: None,
            }
        ),
        rig.submit(
            "deny-1",
            Command::ApprovalRespond {
                thread_id: rig.tid.clone(),
                approval_id: approval_id.clone(),
                decision: decision(ApprovalOutcome::Denied),
                client_id: None,
            }
        )
    );
    let statuses = [approve.status, deny.status];
    assert_eq!(
        statuses
            .iter()
            .filter(|s| **s == CommandStatus::Accepted)
            .count(),
        1
    );
    assert_eq!(
        statuses
            .iter()
            .filter(|s| **s == CommandStatus::AlreadyAccepted)
            .count(),
        1
    );
    let outcome = rig
        .storage
        .get_approval(&approval_id)
        .await
        .expect("approval")
        .expect("exists")
        .decision
        .expect("decision")
        .outcome;
    assert!(outcome == ApprovalOutcome::Approved || outcome == ApprovalOutcome::Denied);
    assert_eq!(rig.provider.approval_decisions().len(), 1);
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn auth_required_marks_thread_and_emits_event() {
    let rig = Rig::new(
        caps(true, true, true),
        Some(MockTurnScript {
            events: vec![NormalizedAgentEvent::AuthRequired {
                message: "login expired".to_owned(),
            }],
            ..Default::default()
        }),
    )
    .await;
    rig.send("m-1", "hello").await;
    let storage = rig.storage.clone();
    let tid = rig.tid.clone();
    assert!(
        wait_until(move || {
            let storage = storage.clone();
            let tid = tid.clone();
            async move {
                storage
                    .get_thread(&tid)
                    .await
                    .ok()
                    .flatten()
                    .is_some_and(|thread| thread.status == ThreadStatus::AuthRequired)
            }
        })
        .await
    );
    let events = rig
        .storage
        .events_after(&format!("thread:{}", rig.tid), 0, i64::MAX)
        .await
        .expect("events");
    assert!(
        events
            .iter()
            .any(|e| matches!(e.event, ServerEvent::AuthRequired { .. }))
    );
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn empty_prompt_is_rejected_with_validation_error() {
    let rig = Rig::new(caps(true, true, true), None).await;
    let response = rig.send("m-empty", "   ").await;
    assert_eq!(response.status, CommandStatus::Rejected);
    assert_eq!(
        response
            .error
            .expect("rejection must carry a structured error")
            .code,
        braid_protocol::error::ErrorCode::ValidationFailed
    );
    assert!(
        rig.storage
            .list_turns(&rig.tid)
            .await
            .expect("turns")
            .is_empty()
    );
    assert_eq!(rig.provider.start_calls(), 0);
    rig.handle.shutdown().await;
}

// REQ-003 / AC-005: an interaction-only override persists plan and leaves supervised intact.
#[tokio::test]
async fn plan_interaction_override_preserves_supervised_permission_and_reaches_provider() {
    let rig = Rig::new(caps(true, true, true), None).await;
    let response = rig
        .submit(
            "mode-plan-only",
            message(
                &rig.tid,
                "draft a plan",
                DispatchMode::StartImmediately,
                DeliveryIntent::Auto,
                None,
                None,
                Some(InteractionMode::Plan),
            ),
        )
        .await;
    assert_eq!(response.status, CommandStatus::Accepted);

    let stored = rig
        .storage
        .get_thread(&rig.tid)
        .await
        .expect("thread lookup")
        .expect("thread exists");
    assert_eq!(stored.permission_mode, PermissionMode::Supervised);
    assert_eq!(stored.interaction_mode, InteractionMode::Plan);

    let events = rig
        .storage
        .events_after(&format!("thread:{}", rig.tid), 0, i64::MAX)
        .await
        .expect("events");
    assert!(
        events.iter().any(|entry| matches!(
            &entry.event,
            ServerEvent::ThreadUpdated { thread }
                if thread.permission_mode == PermissionMode::Supervised
                    && thread.interaction_mode == InteractionMode::Plan
        )),
        "a thread update carrying plan and supervised must be emitted"
    );

    assert!(
        wait_until(|| {
            let provider = rig.provider.clone();
            async move { !provider.contexts().is_empty() }
        })
        .await
    );
    let contexts: Vec<TurnContext> = rig.provider.contexts();
    let context = contexts.last().expect("turn context");
    assert_eq!(context.permission_mode, PermissionMode::Supervised);
    assert_eq!(context.interaction_mode, InteractionMode::Plan);
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn cancel_releases_slot_even_when_provider_stream_stays_open() {
    let dir = tempfile::tempdir().expect("temp dir");
    let provider = Arc::new(MockProvider::new("codex", caps(true, true, true)));
    provider.queue_turn(MockTurnScript {
        hold_until_cancel: true,
        gate_cancel: true,
        ..Default::default()
    });
    let (storage, handle) = runtime(dir.path(), vec![provider.clone()]).await;
    let pid = project(&storage).await;
    let tid = create_thread(
        &handle,
        "thread-cancel-open-stream",
        &pid,
        "codex",
        PermissionMode::Supervised,
        InteractionMode::Normal,
    )
    .await;
    let first = handle
        .submit(envelope(
            "m-1",
            message(
                &tid,
                "first",
                DispatchMode::StartImmediately,
                DeliveryIntent::Auto,
                None,
                None,
                None,
            ),
        ))
        .await
        .expect("first submit");
    assert_eq!(first.status, CommandStatus::Accepted);
    let first_id = first.data["turn_id"].as_str().expect("turn id").to_owned();
    let wait_storage = storage.clone();
    let wait_first = first_id.clone();
    assert!(
        wait_until(move || {
            let storage = wait_storage.clone();
            let id = wait_first.clone();
            async move { turn_status(&storage, &id).await == Some(TurnStatus::Running) }
        })
        .await,
        "the first turn must be running before it is cancelled"
    );

    let cancel = handle
        .submit(envelope(
            "cancel-1",
            Command::TurnCancel {
                thread_id: tid.clone(),
                turn_id: first_id.clone(),
                hold_queue: false,
            },
        ))
        .await
        .expect("cancel submit");
    assert_eq!(cancel.status, CommandStatus::Accepted);
    assert!(
        wait_until(|| {
            let provider = provider.clone();
            async move { provider.cancel_calls() >= 1 }
        })
        .await,
        "the provider cancellation must be requested"
    );

    // The mock provider keeps its event stream open after cancel because its cancel gate is never
    // released; the worker must still release its slot and finish the cancellation.
    let second = handle
        .submit(envelope(
            "m-2",
            message(
                &tid,
                "second",
                DispatchMode::StartImmediately,
                DeliveryIntent::Auto,
                None,
                None,
                None,
            ),
        ))
        .await
        .expect("second submit");
    assert_eq!(second.status, CommandStatus::Accepted);
    let second_id = second.data["turn_id"]
        .as_str()
        .or_else(|| second.data["queued_turn_id"].as_str())
        .expect("second turn id")
        .to_owned();
    let wait_storage = storage.clone();
    let wait_second = second_id.clone();
    assert!(
        wait_until(move || {
            let storage = wait_storage.clone();
            let id = wait_second.clone();
            async move { turn_status(&storage, &id).await == Some(TurnStatus::Completed) }
        })
        .await,
        "the message after a cancelled turn must start without releasing the cancel gate"
    );
    assert_eq!(provider.start_calls(), 2);
    assert!(
        storage
            .list_queued_turns(&tid)
            .await
            .expect("queued")
            .is_empty()
    );
    handle.shutdown().await;
}

#[tokio::test]
async fn queued_message_dispatches_when_terminal_turn_slot_releases() {
    let dir = tempfile::tempdir().expect("temp dir");
    let provider = GatedCancelProvider::new(caps(true, true, true));
    provider.queue_turn(MockTurnScript {
        hold_until_cancel: true,
        ..Default::default()
    });
    let registry: Arc<dyn ProviderRegistry> = Arc::new(GatedCancelRegistry {
        provider: provider.clone(),
    });
    let (storage, handle) =
        runtime_with_registry(dir.path(), registry, RuntimeConfig::default()).await;
    let pid = project(&storage).await;
    let tid = create_thread(
        &handle,
        "thread-slot-release",
        &pid,
        "codex",
        PermissionMode::Supervised,
        InteractionMode::Normal,
    )
    .await;
    let first = handle
        .submit(envelope(
            "m-1",
            message(
                &tid,
                "first",
                DispatchMode::StartImmediately,
                DeliveryIntent::Auto,
                None,
                None,
                None,
            ),
        ))
        .await
        .expect("first submit");
    let first_id = first.data["turn_id"].as_str().expect("turn id").to_owned();
    let wait_storage = storage.clone();
    let wait_first = first_id.clone();
    assert!(
        wait_until(move || {
            let storage = wait_storage.clone();
            let id = wait_first.clone();
            async move { turn_status(&storage, &id).await == Some(TurnStatus::Running) }
        })
        .await,
        "the first turn must be running"
    );

    let cancel = handle
        .submit(envelope(
            "cancel-1",
            Command::TurnCancel {
                thread_id: tid.clone(),
                turn_id: first_id.clone(),
                hold_queue: false,
            },
        ))
        .await
        .expect("cancel submit");
    assert_eq!(cancel.status, CommandStatus::Accepted);
    provider.wait_cancel_entered().await;

    // The cancelled turn is terminal in SQLite while its worker still awaits adapter.cancel.
    let queued = handle
        .submit(envelope(
            "m-2",
            message(
                &tid,
                "queue during stopping",
                DispatchMode::StartImmediately,
                DeliveryIntent::Auto,
                None,
                None,
                None,
            ),
        ))
        .await
        .expect("second submit");
    assert_eq!(queued.status, CommandStatus::Accepted);
    assert_eq!(queued.data["dispatch"], "queue_after_active");
    let queued_id = queued.data["queued_turn_id"]
        .as_str()
        .expect("queued turn id")
        .to_owned();
    assert_eq!(
        turn_status(&storage, &queued_id).await,
        Some(TurnStatus::Queued)
    );
    let thread = storage
        .get_thread(&tid)
        .await
        .expect("thread lookup")
        .expect("thread exists");
    assert_eq!(thread.status, ThreadStatus::Idle);
    assert!(!thread.queue_held);
    assert_eq!(thread.queued_count, 1);

    provider.release_cancel();
    let wait_storage = storage.clone();
    let wait_queued = queued_id.clone();
    assert!(
        wait_until(move || {
            let storage = wait_storage.clone();
            let id = wait_queued.clone();
            async move { turn_status(&storage, &id).await == Some(TurnStatus::Completed) }
        })
        .await,
        "the queued turn must dispatch once the stale terminal slot is released"
    );
    assert_eq!(provider.inner().start_calls(), 2);
    assert!(
        storage
            .list_queued_turns(&tid)
            .await
            .expect("queued")
            .is_empty()
    );
    handle.shutdown().await;
}

#[tokio::test]
async fn cancel_with_staged_turn_demotes_and_starts_when_unheld() {
    let rig = Rig::new(caps(true, true, true), Some(gated())).await;
    let first = rig.send("m-1", "first").await;
    let first_id = first.data["turn_id"].as_str().expect("turn id").to_owned();
    assert!(rig.status(&first_id, TurnStatus::Preparing).await);
    let staged = rig.steer("m-2", "staged follow-up").await;
    assert_eq!(staged.data["dispatch"], "stage_for_ready");
    let staged_id = staged.data["queued_turn_id"]
        .as_str()
        .expect("staged turn id")
        .to_owned();
    // The follow-up turn must stay gated until the test releases it, so the preparing state is
    // observable rather than racing a default mock completion.
    rig.provider.queue_turn(gated());

    let cancel = rig
        .submit(
            "cancel-staged",
            Command::TurnCancel {
                thread_id: rig.tid.clone(),
                turn_id: first_id.clone(),
                hold_queue: false,
            },
        )
        .await;
    assert_eq!(cancel.status, CommandStatus::Accepted);
    assert_eq!(
        turn_status(&rig.storage, &first_id).await,
        Some(TurnStatus::Cancelled)
    );
    let staged_turn = rig
        .storage
        .get_turn(&staged_id)
        .await
        .expect("staged lookup")
        .expect("staged exists");
    assert_eq!(staged_turn.status, TurnStatus::Preparing);
    assert_eq!(staged_turn.steer_when_ready_turn_id, None);
    assert_eq!(staged_turn.queue_position, None);
    let thread = rig
        .storage
        .get_thread(&rig.tid)
        .await
        .expect("thread lookup")
        .expect("thread exists");
    assert_eq!(thread.status, ThreadStatus::Preparing);
    assert!(!thread.queue_held);
    assert_eq!(thread.queued_count, 0);
    assert!(rig.start_calls(2).await);
    rig.provider.release_start();
    assert!(rig.status(&staged_id, TurnStatus::Completed).await);
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn cancel_with_staged_turn_holds_demoted_queue() {
    let rig = Rig::new(caps(true, true, true), Some(gated())).await;
    let first = rig.send("m-1", "first").await;
    let first_id = first.data["turn_id"].as_str().expect("turn id").to_owned();
    assert!(rig.status(&first_id, TurnStatus::Preparing).await);
    let staged = rig.steer("m-2", "staged follow-up").await;
    assert_eq!(staged.data["dispatch"], "stage_for_ready");
    let staged_id = staged.data["queued_turn_id"]
        .as_str()
        .expect("staged turn id")
        .to_owned();

    let cancel = rig
        .submit(
            "cancel-staged-held",
            Command::TurnCancel {
                thread_id: rig.tid.clone(),
                turn_id: first_id.clone(),
                hold_queue: true,
            },
        )
        .await;
    assert_eq!(cancel.status, CommandStatus::Accepted);
    let staged_turn = rig
        .storage
        .get_turn(&staged_id)
        .await
        .expect("staged lookup")
        .expect("staged exists");
    assert_eq!(staged_turn.status, TurnStatus::Queued);
    assert_eq!(staged_turn.steer_when_ready_turn_id, None);
    assert_eq!(staged_turn.queue_position, Some(1));
    let thread = rig
        .storage
        .get_thread(&rig.tid)
        .await
        .expect("thread lookup")
        .expect("thread exists");
    assert_eq!(thread.status, ThreadStatus::Idle);
    assert!(thread.queue_held);
    assert_eq!(thread.queued_count, 1);
    assert_eq!(rig.provider.start_calls(), 1);
    assert!(
        committed_payloads(&rig.storage, &rig.tid, "turn_updated")
            .await
            .iter()
            .any(|payload| {
                payload["turn"]["turn_id"].as_str() == Some(staged_id.as_str())
                    && payload["turn"]["status"].as_str() == Some("queued")
                    && payload["turn"]["steer_when_ready_turn_id"].is_null()
            }),
        "the demoted staged turn must be emitted as an ordinary queued turn"
    );
    assert!(
        committed_payloads(&rig.storage, &rig.tid, "queue_changed")
            .await
            .iter()
            .any(|payload| {
                payload["queue_held"].as_bool() == Some(true)
                    && payload["queued_turn_ids"].as_array().is_some_and(|ids| {
                        ids.iter().any(|id| id.as_str() == Some(staged_id.as_str()))
                    })
            }),
        "the held queue must report the demoted turn"
    );
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn promote_start_immediately_emits_fresh_queued_count() {
    let dir = tempfile::tempdir().expect("temp dir");
    let provider = Arc::new(MockProvider::new("codex", caps(true, true, true)));
    provider.queue_turn(gated());
    let (storage, handle) = runtime(dir.path(), vec![provider.clone()]).await;
    let pid = project(&storage).await;
    let tid = create_thread(
        &handle,
        "thread-promote-start",
        &pid,
        "codex",
        PermissionMode::Supervised,
        InteractionMode::Normal,
    )
    .await;
    let now = now_ms();
    let msg = json!({"text": "queued", "attachments": []}).to_string();
    for (turn_id, position) in [("turn-queued-a", 1), ("turn-queued-b", 2)] {
        storage
            .execute_write(&format!(
                "INSERT INTO proj_turns \
                 (turn_id, thread_id, ordinal, status, queue_position, steer_when_ready_turn_id, \
                  provider, model, user_message_json, created_at) \
                 VALUES ('{turn_id}', '{tid}', {position}, 'queued', {position}, NULL, 'codex', \
                  'model-a', '{msg}', {now})"
            ))
            .await
            .expect("seed queued turn");
    }
    storage
        .execute_write(&format!(
            "UPDATE proj_threads SET queue_held = 1 WHERE thread_id = '{tid}'"
        ))
        .await
        .expect("hold queue");
    let marker = max_event_seq(&storage).await;
    let promoted = handle
        .submit(envelope(
            "promote-a",
            Command::QueuedTurnPromoteToSteer {
                thread_id: tid.clone(),
                turn_id: "turn-queued-a".to_owned(),
            },
        ))
        .await
        .expect("promote submit");
    assert_eq!(promoted.status, CommandStatus::Accepted);
    assert_eq!(promoted.data["dispatch"], "start_immediately");
    let updates = committed_thread_updates(&storage, &tid).await;
    assert!(
        updates.iter().any(|update| {
            update.seq > marker
                && update.thread.status == ThreadStatus::Preparing
                && update.thread.queued_count == 1
                && !update.thread.queue_held
        }),
        "the promote ThreadUpdated must carry the fresh remaining queued count"
    );
    assert!(rig_start_calls(&provider, 1).await);
    handle.shutdown().await;
}

async fn rig_start_calls(provider: &Arc<MockProvider>, expected: usize) -> bool {
    wait_until(|| {
        let provider = provider.clone();
        async move { provider.start_calls() >= expected }
    })
    .await
}

#[tokio::test]
async fn promote_restart_active_emits_fresh_queued_count() {
    let rig = Rig::new(caps(false, true, true), Some(gated())).await;
    let first = rig.send("m-1", "first").await;
    let first_id = first.data["turn_id"].as_str().expect("turn id").to_owned();
    assert!(rig.status(&first_id, TurnStatus::Preparing).await);
    let queued = rig.queue("m-2", "queued replacement").await;
    assert_eq!(queued.data["dispatch"], "queue_after_active");
    let queued_id = queued.data["queued_turn_id"]
        .as_str()
        .expect("queued id")
        .to_owned();
    let marker = max_event_seq(&rig.storage).await;
    let promoted = rig
        .submit(
            "promote-restart",
            Command::QueuedTurnPromoteToSteer {
                thread_id: rig.tid.clone(),
                turn_id: queued_id.clone(),
            },
        )
        .await;
    assert_eq!(promoted.status, CommandStatus::Accepted);
    assert_eq!(promoted.data["dispatch"], "restart_active");
    let updates = committed_thread_updates(&rig.storage, &rig.tid).await;
    assert!(
        updates.iter().any(|update| {
            update.seq > marker
                && update.thread.status == ThreadStatus::Preparing
                && update.thread.queued_count == 0
        }),
        "the restart promote ThreadUpdated must carry the fresh remaining queued count"
    );
    assert!(rig.start_calls(2).await);
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn agent_turn_started_emits_fresh_queued_count_after_staged_promotion_and_demotion() {
    let script = MockTurnScript {
        gate_start: true,
        hold_until_cancel: true,
        ..Default::default()
    };
    let rig = Rig::new(caps(true, true, true), Some(script)).await;
    let first = rig.send("m-1", "first").await;
    let first_id = first.data["turn_id"].as_str().expect("turn id").to_owned();
    assert!(rig.status(&first_id, TurnStatus::Preparing).await);
    let staged_one = rig.steer("m-2", "stage one").await;
    assert_eq!(staged_one.data["dispatch"], "stage_for_ready");
    let staged_two = rig.steer("m-3", "stage two").await;
    assert_eq!(staged_two.data["dispatch"], "stage_for_ready");
    let demoted_id = staged_two.data["queued_turn_id"]
        .as_str()
        .expect("staged turn id")
        .to_owned();
    let marker = max_event_seq(&rig.storage).await;
    rig.provider.release_start();
    assert!(rig.steered("stage one").await);
    let updates = committed_thread_updates(&rig.storage, &rig.tid).await;
    assert!(
        updates.iter().any(|update| {
            update.seq > marker
                && update.thread.status == ThreadStatus::Working
                && update.thread.queued_count == 1
        }),
        "the turn-started ThreadUpdated must carry the fresh queued count after staged changes"
    );
    let demoted = rig
        .storage
        .get_turn(&demoted_id)
        .await
        .expect("demoted lookup")
        .expect("demoted exists");
    assert_eq!(demoted.status, TurnStatus::Queued);
    assert_eq!(demoted.steer_when_ready_turn_id, None);
    rig.handle.shutdown().await;
}
