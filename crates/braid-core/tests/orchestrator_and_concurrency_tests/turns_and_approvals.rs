use super::*;

use braid_core::ports::{GitWorkspacePort, QuickActionRunnerPort, WorkspaceWatcherPort};

use braid_protocol::domain::{WorkspaceFinishResult, WorkspaceKind, WorkspaceStatus};

use slice_b1::FakePorts;

// REQ-003 / AC-005: a permission-only override persists full access and leaves normal intact.
#[tokio::test]
async fn full_access_override_preserves_normal_interaction_and_reaches_provider() {
    let rig = Rig::new(caps(true, true, true), None).await;
    let response = rig
        .submit(
            "mode-permission-only",
            message(
                &rig.tid,
                "run it directly",
                DispatchMode::StartImmediately,
                DeliveryIntent::Auto,
                None,
                Some(PermissionMode::FullAccess),
                None,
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
    assert_eq!(stored.permission_mode, PermissionMode::FullAccess);
    assert_eq!(stored.interaction_mode, InteractionMode::Normal);

    let events = rig
        .storage
        .events_after(&format!("thread:{}", rig.tid), 0, i64::MAX)
        .await
        .expect("events");
    assert!(
        events.iter().any(|entry| matches!(
            &entry.event,
            ServerEvent::ThreadUpdated { thread }
                if thread.permission_mode == PermissionMode::FullAccess
                    && thread.interaction_mode == InteractionMode::Normal
        )),
        "a thread update carrying full access and normal must be emitted"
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
    assert_eq!(context.permission_mode, PermissionMode::FullAccess);
    assert_eq!(context.interaction_mode, InteractionMode::Normal);
    rig.handle.shutdown().await;
}

// REQ-003 / AC-005: switching provider drops the stale session and closes it on the old adapter.
#[tokio::test]
async fn provider_switch_clears_stale_session_id_and_closes_prior_session() {
    let dir = tempfile::tempdir().expect("temp dir");
    let alpha = Arc::new(MockProvider::new("alpha", caps(true, true, true)));
    let beta = Arc::new(MockProvider::new("beta", caps(true, true, true)));
    alpha.queue_turn(MockTurnScript {
        gate_start: true,
        hold_until_cancel: true,
        ..Default::default()
    });
    beta.queue_turn(gated());
    let (storage, handle) = runtime(dir.path(), vec![alpha.clone(), beta.clone()]).await;
    let pid = project(&storage).await;
    let tid = create_thread(
        &handle,
        "switch-thread-create",
        &pid,
        "alpha",
        PermissionMode::Supervised,
        InteractionMode::Normal,
    )
    .await;

    let first = handle
        .submit(envelope(
            "switch-first",
            message(
                &tid,
                "first turn",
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
    alpha.release_start();
    let storage_for_session = storage.clone();
    let tid_for_session = tid.clone();
    assert!(
        wait_until(move || {
            let storage = storage_for_session.clone();
            let tid = tid_for_session.clone();
            async move {
                storage
                    .get_thread(&tid)
                    .await
                    .ok()
                    .flatten()
                    .and_then(|thread| thread.provider_session_id)
                    .is_some()
            }
        })
        .await
    );
    let prior_session = storage
        .get_thread(&tid)
        .await
        .expect("thread lookup")
        .expect("thread exists")
        .provider_session_id
        .expect("first turn established a provider session");

    let switched = handle
        .submit(envelope(
            "switch-second",
            message(
                &tid,
                "resume on beta",
                DispatchMode::StartImmediately,
                DeliveryIntent::Auto,
                Some("beta"),
                None,
                None,
            ),
        ))
        .await
        .expect("switch submit");
    assert_eq!(switched.data["dispatch"], "queue_after_active");
    let cancelled = handle
        .submit(envelope(
            "switch-release",
            Command::TurnCancel {
                thread_id: tid.clone(),
                turn_id: first_id,
                hold_queue: false,
            },
        ))
        .await
        .expect("cancel first turn");
    assert_eq!(cancelled.status, CommandStatus::Accepted);

    assert!(
        wait_until(|| {
            let beta = beta.clone();
            async move { beta.start_calls() >= 1 }
        })
        .await
    );
    let after_switch = storage
        .get_thread(&tid)
        .await
        .expect("thread lookup")
        .expect("thread exists");
    assert_eq!(
        after_switch.provider_session_id, None,
        "a switched thread must not carry the replaced provider's session"
    );
    assert_eq!(
        alpha.close_session_calls(),
        vec![prior_session],
        "the replaced provider must close exactly its prior session"
    );
    handle.shutdown().await;
}

// REQ-003 / AC-005: shutdown closes an active session and closes nothing when idle.
#[tokio::test]
async fn shutdown_closes_active_session_and_idle_shutdown_closes_nothing() {
    let active = Rig::new(caps(true, true, true), Some(gated())).await;
    let submitted = active.send("shutdown-first", "hold this turn").await;
    let turn_id = submitted.data["turn_id"]
        .as_str()
        .expect("turn id")
        .to_owned();
    assert!(active.active(&turn_id).await);
    let session_id = format!("mock-session-{turn_id}");
    active.handle.shutdown().await;
    assert_eq!(active.provider.close_session_calls(), vec![session_id]);

    let idle = Rig::new(caps(true, true, true), None).await;
    idle.handle.shutdown().await;
    assert!(idle.provider.close_session_calls().is_empty());
}

// A fresh turn exposes per-session environment through the provider context.
#[tokio::test]
async fn fresh_turn_context_has_empty_session_environment() {
    let rig = Rig::new(caps(true, true, true), None).await;
    let submitted = rig.send("env-fresh", "hello").await;
    let turn_id = submitted.data["turn_id"]
        .as_str()
        .expect("turn id")
        .to_owned();
    assert!(rig.status(&turn_id, TurnStatus::Completed).await);
    let contexts: Vec<TurnContext> = rig.provider.contexts();
    let context = contexts.last().expect("turn context");
    assert_eq!(
        context.env.len(),
        2,
        "a fresh turn exposes only its session-private environment"
    );
    let tmpdir = context
        .env
        .iter()
        .find(|(name, _)| name == "TMPDIR")
        .expect("the session environment injects the private TMPDIR");
    assert!(
        tmpdir.1.contains("session-runtime") && tmpdir.1.ends_with("/tmp"),
        "the session environment injects the private TMPDIR"
    );
    let process_tag = context
        .env
        .iter()
        .find(|(name, _)| name == braid_core::runtime::SESSION_PROCESS_TAG_ENV)
        .expect("the session environment tags provider children for cleanup");
    assert_eq!(
        process_tag.1, context.thread_id,
        "the process tag identifies the owning thread"
    );
    assert!(
        context.isolation.is_some(),
        "a fresh turn carries its compiled isolation policy"
    );
    rig.handle.shutdown().await;
}

// AC-005(c): a submission made while a real cancellation is in flight must be forced into the
// queue, not steered into or started alongside the stopping turn.
#[tokio::test]
async fn stopping_teardown_forces_queued_submission_end_to_end() {
    let dir = tempfile::tempdir().expect("temp dir");
    let provider = GatedCancelProvider::new(caps(true, true, true));
    provider.queue_turn(MockTurnScript {
        gate_start: true,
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
        "thread-create",
        &pid,
        "codex",
        PermissionMode::Supervised,
        InteractionMode::Normal,
    )
    .await;
    let first = handle
        .submit(envelope(
            "stop-first",
            message(
                &tid,
                "hold this turn",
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
    provider.inner().release_start();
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

    let cancel_handle = handle.clone();
    let cancel_thread = tid.clone();
    let cancel_turn = first_id.clone();
    let cancel_task = tokio::spawn(async move {
        cancel_handle
            .submit(envelope(
                "stop-cancel",
                Command::TurnCancel {
                    thread_id: cancel_thread,
                    turn_id: cancel_turn,
                    hold_queue: false,
                },
            ))
            .await
            .expect("cancel submit")
    });
    provider.wait_cancel_entered().await;
    assert!(
        provider.inner().cancel_calls() == 0,
        "the provider cancel must still be in flight"
    );

    let cancel_response = cancel_task.await.expect("cancel task join");
    assert_eq!(cancel_response.status, CommandStatus::Accepted);

    let submit_handle = handle.clone();
    let submit_thread = tid.clone();
    let submit_task = tokio::spawn(async move {
        submit_handle
            .submit(envelope(
                "stop-during-teardown",
                message(
                    &submit_thread,
                    "during teardown",
                    DispatchMode::StartImmediately,
                    DeliveryIntent::Auto,
                    None,
                    None,
                    None,
                ),
            ))
            .await
            .expect("message submit")
    });
    let response = submit_task.await.expect("submit task join");
    assert_eq!(
        response.data["dispatch"], "queue_after_active",
        "a submission during stopping teardown must be forced into the queue"
    );
    let queued_id = response.data["queued_turn_id"]
        .as_str()
        .expect("queued turn id")
        .to_owned();
    let queued = storage
        .get_turn(&queued_id)
        .await
        .expect("queued lookup")
        .expect("queued turn exists");
    assert_eq!(queued.status, TurnStatus::Queued);
    assert_eq!(queued.user_message.text, "during teardown");
    assert!(queued.steer_when_ready_turn_id.is_none());
    assert_eq!(
        provider.inner().start_calls(),
        1,
        "no turn may start during teardown"
    );

    provider.release_cancel();
    assert_eq!(
        turn_status(&storage, &first_id).await,
        Some(TurnStatus::Cancelled)
    );
    handle.shutdown().await;
}

// AC-005(d): auto delivery against a preparing, steering-capable turn stages until ready.
#[tokio::test]
async fn auto_delivery_against_preparing_turn_stages_in_policy() {
    let preparing = ActiveTurn {
        turn_id: "turn-preparing".to_owned(),
        status: TurnStatus::Preparing,
        provider: "codex".to_owned(),
        stopping: false,
    };
    let request = DispatchRequest {
        requested: DispatchMode::StartImmediately,
        intent: DeliveryIntent::Auto,
        provider: None,
        text: "auto message".to_owned(),
    };
    assert_eq!(
        decide(Some(&preparing), &caps(true, true, true), &request, "codex"),
        DispatchDecision::StageForReady {
            target_turn_id: "turn-preparing".to_owned(),
        },
        "start_immediately + auto against a preparing turn must stage, not steer early"
    );
}

#[tokio::test]
async fn auto_delivery_against_preparing_turn_stages_and_steers_when_ready() {
    let rig = Rig::new(
        caps(true, true, true),
        Some(MockTurnScript {
            gate_start: true,
            hold_until_cancel: true,
            ..Default::default()
        }),
    )
    .await;
    let first = rig.send("auto-first", "target turn").await;
    let target_id = first.data["turn_id"].as_str().expect("turn id").to_owned();
    assert!(rig.status(&target_id, TurnStatus::Preparing).await);

    let staged = rig.send("auto-staged", "stage auto").await;
    assert_eq!(
        staged.data["dispatch"], "stage_for_ready",
        "auto delivery against a preparing turn must stage rather than steer early"
    );
    let staged_id = staged.data["queued_turn_id"]
        .as_str()
        .expect("staged turn id")
        .to_owned();
    let staged_row = rig
        .storage
        .get_turn(&staged_id)
        .await
        .expect("staged lookup")
        .expect("staged turn exists");
    assert_eq!(staged_row.status, TurnStatus::Queued);
    assert_eq!(
        staged_row.steer_when_ready_turn_id.as_deref(),
        Some(target_id.as_str())
    );

    rig.provider.release_start();
    assert!(rig.status(&target_id, TurnStatus::Running).await);
    assert!(rig.steered("stage auto").await);
    let after = rig
        .storage
        .get_turn(&staged_id)
        .await
        .expect("staged lookup after ready")
        .expect("staged turn exists");
    assert!(after.steer_when_ready_turn_id.is_none());
    assert_ne!(after.status, TurnStatus::Queued);
    rig.handle.shutdown().await;
}

// AC-005(e): only the first of several staged messages joins the ready turn; the rest become
// ordinary ordered queued turns with no dangling stage marker.
#[tokio::test]
async fn multiple_staged_steers_converge_to_one_steer_and_one_ordered_queued_turn() {
    let rig = Rig::new(
        caps(true, true, true),
        Some(MockTurnScript {
            gate_start: true,
            hold_until_cancel: true,
            ..Default::default()
        }),
    )
    .await;
    let first = rig.send("multi-first", "target turn").await;
    let target_id = first.data["turn_id"].as_str().expect("turn id").to_owned();
    assert!(rig.status(&target_id, TurnStatus::Preparing).await);

    let a = rig.steer("multi-stage-a", "first staged").await;
    let b = rig.steer("multi-stage-b", "second staged").await;
    assert_eq!(a.data["dispatch"], "stage_for_ready");
    assert_eq!(b.data["dispatch"], "stage_for_ready");
    let a_id = a.data["queued_turn_id"].as_str().expect("id").to_owned();
    let b_id = b.data["queued_turn_id"].as_str().expect("id").to_owned();

    rig.provider.release_start();
    assert!(rig.status(&target_id, TurnStatus::Running).await);
    tokio::time::sleep(Duration::from_millis(50)).await;

    let inputs = rig.provider.steer_inputs();
    assert_eq!(
        inputs.len(),
        1,
        "exactly one staged message may be steered into the ready turn"
    );
    assert_eq!(inputs[0].text, "first staged");

    let turns = rig
        .storage
        .list_turns(&rig.tid)
        .await
        .expect("turns after ready");
    let a_after = turns
        .iter()
        .find(|turn| turn.turn_id == a_id)
        .expect("first staged after");
    let b_after = turns
        .iter()
        .find(|turn| turn.turn_id == b_id)
        .expect("second staged after");
    assert!(a_after.steer_when_ready_turn_id.is_none());
    assert_ne!(a_after.status, TurnStatus::Queued);
    assert_eq!(
        b_after.status,
        TurnStatus::Queued,
        "the second staged message must become an ordinary queued turn"
    );
    assert!(b_after.steer_when_ready_turn_id.is_none());
    let position = b_after.queue_position.expect("monotonic queue position");
    let max_other = turns
        .iter()
        .filter(|turn| turn.turn_id != b_id && turn.status == TurnStatus::Queued)
        .filter_map(|turn| turn.queue_position)
        .max()
        .unwrap_or(0);
    assert!(
        position > max_other,
        "the demoted turn must sort after existing queued turns"
    );
    let orphaned = turns
        .iter()
        .filter(|turn| turn.steer_when_ready_turn_id.as_deref() == Some(target_id.as_str()))
        .count();
    assert_eq!(orphaned, 0, "no staged row may be left orphaned");
    rig.handle.shutdown().await;
}

// AC-005(e): when the staged target completes, the demoted second message must dequeue on its own
// instead of remaining queued forever with a dangling stage marker. The mock always reports
// TurnStarted before TurnCompleted, so the drivable ending is ready-then-complete.
#[tokio::test]
async fn demoted_second_staged_message_starts_after_target_completes() {
    let rig = Rig::new(
        caps(true, true, true),
        Some(MockTurnScript {
            gate_start: true,
            ..Default::default()
        }),
    )
    .await;
    let first = rig.send("complete-first", "target turn").await;
    let target_id = first.data["turn_id"].as_str().expect("turn id").to_owned();
    assert!(rig.status(&target_id, TurnStatus::Preparing).await);

    let a = rig.steer("complete-stage-a", "first staged").await;
    let b = rig.steer("complete-stage-b", "second staged").await;
    assert_eq!(a.data["dispatch"], "stage_for_ready");
    assert_eq!(b.data["dispatch"], "stage_for_ready");
    let b_id = b.data["queued_turn_id"].as_str().expect("id").to_owned();

    rig.provider.release_start();
    assert!(rig.status(&target_id, TurnStatus::Completed).await);
    assert!(
        rig.start_calls(2).await,
        "the demoted second staged message must start as its own turn"
    );
    let second = rig
        .storage
        .get_turn(&b_id)
        .await
        .expect("second lookup")
        .expect("second turn exists");
    assert!(matches!(
        second.status,
        TurnStatus::Preparing | TurnStatus::Running | TurnStatus::Completed
    ));
    assert!(second.steer_when_ready_turn_id.is_none());
    assert_eq!(second.user_message.text, "second staged");
    let orphaned = rig
        .storage
        .list_turns(&rig.tid)
        .await
        .expect("turns")
        .iter()
        .any(|turn| turn.steer_when_ready_turn_id.as_deref() == Some(target_id.as_str()));
    assert!(!orphaned, "no staged row may retain a dangling marker");
    rig.handle.shutdown().await;
}

// AC-006: an answered question is stored as answered, attributed to the client, and delivered to
// the provider as a structured answer rather than a tool-approval decision.
#[tokio::test]
async fn answered_question_persists_answer_and_calls_respond_user_input() {
    let rig = QuestionRig::new(question_script()).await;
    let submitted = rig.send("question-submit").await;
    let turn_id = submitted.data["turn_id"]
        .as_str()
        .expect("turn id")
        .to_owned();
    let approval = rig.wait_for_pending().await;
    assert_eq!(approval.kind, ApprovalKind::UserInputQuestion);
    let request_id = request_part(&approval.approval_id);

    let response = rig
        .submit(
            "question-answer",
            Command::ApprovalRespond {
                thread_id: rig.tid.clone(),
                approval_id: approval.approval_id.clone(),
                decision: ApprovalDecision {
                    outcome: ApprovalOutcome::Answered,
                    modified_input: None,
                    answer: Some("option-b".to_owned()),
                    answers: None,
                    answers_grouped: None,
                    path_grant_decision: None,
                },
                client_id: Some("web-ui".to_owned()),
            },
        )
        .await;
    assert_eq!(response.status, CommandStatus::Accepted);

    let provider = rig.provider.clone();
    assert!(
        wait_until(move || {
            let provider = provider.clone();
            async move { provider.user_input_answers().len() == 1 }
        })
        .await,
        "provider should receive exactly one respond_user_input call"
    );

    let stored = rig
        .storage
        .get_approval(&approval.approval_id)
        .await
        .expect("approval lookup")
        .expect("approval exists");
    assert_eq!(stored.status, ApprovalStatus::Answered);
    assert_ne!(stored.status, ApprovalStatus::Approved);
    assert_eq!(stored.resolved_by_client.as_deref(), Some("web-ui"));
    assert_eq!(
        stored.decision.as_ref().and_then(|d| d.answer.as_deref()),
        Some("option-b")
    );

    let answers = rig.provider.user_input_answers();
    assert_eq!(answers.len(), 1);
    assert_eq!(answers[0].0, request_id);
    assert_eq!(
        answers[0].1.answers.first().map(|answer| answer.as_str()),
        Some("option-b")
    );
    assert!(
        rig.provider
            .tool_decisions()
            .iter()
            .all(|(id, _)| id != &request_id),
        "no tool-approval decision may be sent for the answered question"
    );

    rig.wait_for_completion(&turn_id).await;
    assert!(pending_approvals(&rig.storage, &rig.tid).await.is_empty());
    let snapshot = rig
        .handle
        .subscribe_thread(&rig.tid, 0)
        .await
        .expect("subscribe");
    let history = snapshot
        .approvals
        .iter()
        .find(|entry| entry.approval_id == approval.approval_id)
        .expect("the answered approval must remain in the subscription history");
    assert_eq!(history.status, ApprovalStatus::Answered);
    assert_eq!(
        snapshot.approvals.len(),
        1,
        "the resolved approval must appear once in a fresh subscription"
    );
    rig.handle.shutdown().await;
}

// AC-006 regression guard: the existing tool-approval path still persists Approved and still
// reaches the provider through respond_approval.
#[tokio::test]
async fn approved_tool_approval_still_calls_respond_approval() {
    let rig = QuestionRig::new(approval_script(false)).await;
    let submitted = rig.send("tool-submit").await;
    let turn_id = submitted.data["turn_id"]
        .as_str()
        .expect("turn id")
        .to_owned();
    let approval = rig.wait_for_pending().await;
    assert_eq!(approval.kind, ApprovalKind::ToolApproval);
    let request_id = request_part(&approval.approval_id);
    let pending_snapshot = rig
        .handle
        .subscribe_thread(&rig.tid, 0)
        .await
        .expect("pending subscribe");
    assert_eq!(
        pending_snapshot
            .approvals
            .iter()
            .filter(|entry| entry.approval_id == approval.approval_id)
            .count(),
        1,
        "a pending approval mirrored live must not be duplicated in the snapshot"
    );
    assert_eq!(
        pending_snapshot.approvals[0].status,
        ApprovalStatus::Pending
    );

    let response = rig
        .submit(
            "tool-approve",
            Command::ApprovalRespond {
                thread_id: rig.tid.clone(),
                approval_id: approval.approval_id.clone(),
                decision: decision(ApprovalOutcome::Approved),
                client_id: Some("cli-1".to_owned()),
            },
        )
        .await;
    assert_eq!(response.status, CommandStatus::Accepted);

    let provider = rig.provider.clone();
    assert!(
        wait_until(move || {
            let provider = provider.clone();
            async move { provider.tool_decisions().len() == 1 }
        })
        .await,
        "provider should receive exactly one respond_approval call"
    );

    let stored = rig
        .storage
        .get_approval(&approval.approval_id)
        .await
        .expect("approval lookup")
        .expect("approval exists");
    assert_eq!(stored.status, ApprovalStatus::Approved);
    assert_eq!(stored.resolved_by_client.as_deref(), Some("cli-1"));
    let decisions = rig.provider.tool_decisions();
    assert_eq!(decisions[0].0, request_id);
    assert_eq!(decisions[0].1.outcome, ApprovalOutcome::Approved);
    assert!(rig.provider.user_input_answers().is_empty());

    rig.wait_for_completion(&turn_id).await;
    assert!(pending_approvals(&rig.storage, &rig.tid).await.is_empty());
    let snapshot = rig
        .handle
        .subscribe_thread(&rig.tid, 0)
        .await
        .expect("subscribe after completion");
    assert_eq!(
        snapshot.approvals.len(),
        1,
        "the approved tool approval must appear once in a fresh subscription"
    );
    assert_eq!(snapshot.approvals[0].approval_id, approval.approval_id);
    assert_eq!(snapshot.approvals[0].status, ApprovalStatus::Approved);
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn subscription_snapshot_returns_full_approval_history_chronologically() {
    let rig = Rig::new(caps(true, true, true), None).await;
    let thread_id = rig.tid.replace('\'', "''");
    rig.storage
        .execute_write(&format!(
            "INSERT INTO proj_turns \
             (turn_id, thread_id, ordinal, status, provider, model, reasoning_effort, \
              user_message_json, created_at, started_at, finished_at, assistant_message, \
              tool_calls_json, items_json) \
             VALUES ('turn-1', '{thread_id}', 0, 'completed', 'codex', 'model-a', NULL, \
              '{{\"text\":\"seed\",\"attachments\":[]}}', 500, 500, 600, 'reply', '[]', '[]'); \
             INSERT INTO proj_approvals \
             (approval_id, thread_id, turn_id, kind, status, request_json, created_at) VALUES \
             ('ap-late-b', '{thread_id}', 'turn-1', 'tool_approval', 'pending', '{{}}', 2000), \
             ('ap-early', '{thread_id}', 'turn-1', 'tool_approval', 'approved', '{{}}', 1000), \
             ('ap-late-a', '{thread_id}', 'turn-1', 'user_input_question', 'answered', '{{}}', 2000)"
        ))
        .await
        .expect("seed approval history");
    let snapshot = rig
        .handle
        .subscribe_thread(&rig.tid, 0)
        .await
        .expect("subscribe");
    let ids: Vec<&str> = snapshot
        .approvals
        .iter()
        .map(|approval| approval.approval_id.as_str())
        .collect();
    assert_eq!(ids, vec!["ap-early", "ap-late-a", "ap-late-b"]);
    assert_eq!(snapshot.approvals[0].status, ApprovalStatus::Approved);
    assert_eq!(snapshot.approvals[1].status, ApprovalStatus::Answered);
    assert_eq!(snapshot.approvals[2].status, ApprovalStatus::Pending);
    rig.handle.shutdown().await;
}

// AC-006: a second response for the same approval id is already accepted and sends no extra
// provider response on either the question or the tool-approval path.
#[tokio::test]
async fn duplicate_resolution_sends_no_second_provider_response() {
    let question = QuestionRig::new(question_script()).await;
    question.send("dup-question-submit").await;
    let question_approval = question.wait_for_pending().await;
    let first = question
        .submit(
            "dup-question-first",
            Command::ApprovalRespond {
                thread_id: question.tid.clone(),
                approval_id: question_approval.approval_id.clone(),
                decision: ApprovalDecision {
                    outcome: ApprovalOutcome::Answered,
                    modified_input: None,
                    answer: Some("option-b".to_owned()),
                    answers: None,
                    answers_grouped: None,
                    path_grant_decision: None,
                },
                client_id: Some("web-ui".to_owned()),
            },
        )
        .await;
    assert_eq!(first.status, CommandStatus::Accepted);
    let provider = question.provider.clone();
    assert!(
        wait_until(move || {
            let provider = provider.clone();
            async move { provider.user_input_answers().len() == 1 }
        })
        .await
    );
    let second = question
        .submit(
            "dup-question-second",
            Command::ApprovalRespond {
                thread_id: question.tid.clone(),
                approval_id: question_approval.approval_id.clone(),
                decision: ApprovalDecision {
                    outcome: ApprovalOutcome::Answered,
                    modified_input: None,
                    answer: Some("option-b".to_owned()),
                    answers: None,
                    answers_grouped: None,
                    path_grant_decision: None,
                },
                client_id: Some("other-ui".to_owned()),
            },
        )
        .await;
    assert_eq!(second.status, CommandStatus::AlreadyAccepted);
    assert_eq!(second.data["already_resolved"], true);
    assert_eq!(question.provider.user_input_answers().len(), 1);
    assert!(question.provider.tool_decisions().is_empty());
    question.handle.shutdown().await;

    let tool = QuestionRig::new(approval_script(false)).await;
    tool.send("dup-tool-submit").await;
    let tool_approval = tool.wait_for_pending().await;
    let first = tool
        .submit(
            "dup-tool-first",
            Command::ApprovalRespond {
                thread_id: tool.tid.clone(),
                approval_id: tool_approval.approval_id.clone(),
                decision: decision(ApprovalOutcome::Approved),
                client_id: None,
            },
        )
        .await;
    assert_eq!(first.status, CommandStatus::Accepted);
    let provider = tool.provider.clone();
    assert!(
        wait_until(move || {
            let provider = provider.clone();
            async move { provider.tool_decisions().len() == 1 }
        })
        .await
    );
    let second = tool
        .submit(
            "dup-tool-second",
            Command::ApprovalRespond {
                thread_id: tool.tid.clone(),
                approval_id: tool_approval.approval_id.clone(),
                decision: decision(ApprovalOutcome::Approved),
                client_id: Some("other-ui".to_owned()),
            },
        )
        .await;
    assert_eq!(second.status, CommandStatus::AlreadyAccepted);
    assert_eq!(second.data["already_resolved"], true);
    assert_eq!(tool.provider.tool_decisions().len(), 1);
    assert!(tool.provider.user_input_answers().is_empty());
    tool.handle.shutdown().await;
}

// REQ-014 / AC-019: a two-field question resolves only when one non-blank answer per required
// field arrives, and the provider receives both answers in field order.
#[tokio::test]
async fn two_field_question_resolves_with_ordered_answers() {
    let rig = QuestionRig::new(two_field_question_script()).await;
    let submitted = rig.send("two-field-submit").await;
    let turn_id = submitted.data["turn_id"]
        .as_str()
        .expect("turn id")
        .to_owned();
    let approval = rig.wait_for_pending().await;
    assert_eq!(approval.kind, ApprovalKind::UserInputQuestion);
    assert_eq!(
        approval.request.payload["questions"]
            .as_array()
            .expect("question list")
            .len(),
        2,
        "the pending payload must carry both required fields: {:?}",
        approval.request.payload
    );
    let request_id = request_part(&approval.approval_id);

    let response = rig
        .submit(
            "two-field-answer",
            Command::ApprovalRespond {
                thread_id: rig.tid.clone(),
                approval_id: approval.approval_id.clone(),
                decision: answered_with_answers(&["option-b", "option-d"]),
                client_id: Some("web-ui".to_owned()),
            },
        )
        .await;
    assert_eq!(
        response.status,
        CommandStatus::Accepted,
        "{:?}",
        response.data
    );

    let provider = rig.provider.clone();
    assert!(
        wait_until(move || {
            let provider = provider.clone();
            async move { provider.user_input_answers().len() == 1 }
        })
        .await,
        "provider should receive exactly one structured answer"
    );
    let answers = rig.provider.user_input_answers();
    assert_eq!(answers[0].0, request_id);
    assert_eq!(
        answers[0].1.answers,
        vec!["option-b".to_owned(), "option-d".to_owned()],
        "both answers must reach the provider in field order"
    );
    assert!(
        rig.provider.tool_decisions().is_empty(),
        "an answered question must not be sent as a tool-approval decision"
    );

    let stored = rig
        .storage
        .get_approval(&approval.approval_id)
        .await
        .expect("approval lookup")
        .expect("approval exists");
    assert_eq!(stored.status, ApprovalStatus::Answered);
    assert_eq!(
        decision_answers(stored.decision.as_ref().expect("decision")),
        json!(["option-b", "option-d"]),
        "the persisted decision must keep the ordered answers"
    );

    rig.wait_for_completion(&turn_id).await;
    rig.handle.shutdown().await;
}

// REQ-014 / AC-019: a multi-select question submits every selected value per field while the
// ordered single-value projection and the history row stay aligned with the asked questions.
#[tokio::test]
async fn grouped_answers_reach_the_provider_and_the_history_row() {
    let rig = QuestionRig::new(two_field_question_script()).await;
    let submitted = rig.send("grouped-submit").await;
    let turn_id = submitted.data["turn_id"]
        .as_str()
        .expect("turn id")
        .to_owned();
    let approval = rig.wait_for_pending().await;
    let request_id = request_part(&approval.approval_id);

    let response = rig
        .submit(
            "grouped-answer",
            Command::ApprovalRespond {
                thread_id: rig.tid.clone(),
                approval_id: approval.approval_id.clone(),
                decision: answered_with_groups(&[&["option-a", "option-b"], &["option-d"]]),
                client_id: Some("web-ui".to_owned()),
            },
        )
        .await;
    assert_eq!(
        response.status,
        CommandStatus::Accepted,
        "{:?}",
        response.data
    );

    let provider = rig.provider.clone();
    assert!(
        wait_until(move || {
            let provider = provider.clone();
            async move { provider.user_input_answers().len() == 1 }
        })
        .await,
        "provider should receive exactly one structured answer"
    );
    let answers = rig.provider.user_input_answers();
    assert_eq!(answers[0].0, request_id);
    assert_eq!(
        answers[0].1.groups,
        vec![
            vec!["option-a".to_owned(), "option-b".to_owned()],
            vec!["option-d".to_owned()],
        ],
        "every selected value must reach the provider per field"
    );
    assert_eq!(
        answers[0].1.answers,
        vec!["option-a".to_owned(), "option-d".to_owned()],
        "the single-value projection keeps one answer per field"
    );

    let activities = user_question_activities(&rig.storage, &rig.tid).await;
    let questions = activities[0]["payload"]["questions"]
        .as_array()
        .expect("question history");
    assert_eq!(
        questions[0]["answer"],
        json!("option-a, option-b"),
        "the history row joins a multi-select answer for display"
    );

    rig.wait_for_completion(&turn_id).await;
    rig.handle.shutdown().await;
}

// A provider that rejects a resolved answer must fail the turn at once: the approval is already
// reported as delivered, so without this the turn would only end when the silence watchdog fired.
#[tokio::test]
async fn refused_question_delivery_fails_the_turn_immediately() {
    let rig = QuestionRig::new(two_field_question_script()).await;
    rig.provider.fail_user_input.store(true, Ordering::SeqCst);
    let submitted = rig.send("delivery-fail-submit").await;
    let turn_id = submitted.data["turn_id"]
        .as_str()
        .expect("turn id")
        .to_owned();
    let approval = rig.wait_for_pending().await;
    let response = rig
        .submit(
            "delivery-fail-answer",
            Command::ApprovalRespond {
                thread_id: rig.tid.clone(),
                approval_id: approval.approval_id.clone(),
                decision: answered_with_answers(&["option-b", "option-d"]),
                client_id: Some("web-ui".to_owned()),
            },
        )
        .await;
    assert_eq!(
        response.status,
        CommandStatus::Accepted,
        "{:?}",
        response.data
    );

    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let turn = rig
            .storage
            .get_turn(&turn_id)
            .await
            .expect("turn lookup")
            .expect("turn exists");
        if turn.status == TurnStatus::Failed {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "a refused answer must fail the turn instead of leaving it running: {turn:?}"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }

    rig.handle.shutdown().await;
}

// REQ-014 / AC-019 counterexample: an empty selection group for a required field never resolves
// the question, even though the other field is answered.
#[tokio::test]
async fn empty_group_for_a_required_field_leaves_the_question_pending() {
    let rig = QuestionRig::new(two_field_question_script()).await;
    rig.send("empty-group-submit").await;
    let approval = rig.wait_for_pending().await;

    let response = rig
        .submit(
            "empty-group-answer",
            Command::ApprovalRespond {
                thread_id: rig.tid.clone(),
                approval_id: approval.approval_id.clone(),
                decision: answered_with_groups(&[&[], &["option-d"]]),
                client_id: Some("web-ui".to_owned()),
            },
        )
        .await;
    assert_ne!(
        response.data["status"],
        json!("answered"),
        "an empty required group must not report the question answered: {:?}",
        response.data
    );
    let stored = rig
        .storage
        .get_approval(&approval.approval_id)
        .await
        .expect("approval lookup")
        .expect("approval exists");
    assert_eq!(stored.status, ApprovalStatus::Pending);

    tokio::time::sleep(Duration::from_millis(150)).await;
    assert!(rig.provider.user_input_answers().is_empty());
    rig.handle.shutdown().await;
}

// REQ-014 / AC-019 counterexample: fewer answers than required fields, or a whitespace-only
// answer, never resolves the question and never reaches the provider.
#[tokio::test]
async fn partial_or_blank_answers_leave_the_question_pending() {
    for case in [vec!["option-b"], vec!["option-b", "   "]] {
        let rig = QuestionRig::new(two_field_question_script()).await;
        rig.send("partial-submit").await;
        let approval = rig.wait_for_pending().await;

        let response = rig
            .submit(
                "partial-answer",
                Command::ApprovalRespond {
                    thread_id: rig.tid.clone(),
                    approval_id: approval.approval_id.clone(),
                    decision: answered_with_answers(&case),
                    client_id: Some("web-ui".to_owned()),
                },
            )
            .await;
        assert_ne!(
            response.data["status"],
            json!("answered"),
            "a partial answer must not report the question answered: {:?} for {case:?}",
            response.data
        );

        let stored = rig
            .storage
            .get_approval(&approval.approval_id)
            .await
            .expect("approval lookup")
            .expect("approval exists");
        assert_eq!(
            stored.status,
            ApprovalStatus::Pending,
            "a partial answer must leave the approval pending: {case:?}"
        );

        // Give any stray provider delivery a chance to arrive before asserting that none did.
        tokio::time::sleep(Duration::from_millis(150)).await;
        assert!(
            rig.provider.user_input_answers().is_empty(),
            "no partial answer may reach the provider: {case:?}"
        );
        assert!(
            user_question_activities(&rig.storage, &rig.tid)
                .await
                .is_empty(),
            "an unresolved question must not commit a history activity: {case:?}"
        );
        rig.handle.shutdown().await;
    }
}

// REQ-014 / AC-019 legacy path: a one-field question still resolves from the single `answer`
// field, and the submitted answer is recorded as a one-element ordered answer list.
#[tokio::test]
async fn legacy_single_answer_resolves_and_is_recorded() {
    let rig = QuestionRig::new(question_script()).await;
    let submitted = rig.send("legacy-answer-submit").await;
    let turn_id = submitted.data["turn_id"]
        .as_str()
        .expect("turn id")
        .to_owned();
    let approval = rig.wait_for_pending().await;

    let response = rig
        .submit(
            "legacy-answer",
            Command::ApprovalRespond {
                thread_id: rig.tid.clone(),
                approval_id: approval.approval_id.clone(),
                decision: ApprovalDecision {
                    outcome: ApprovalOutcome::Answered,
                    modified_input: None,
                    answer: Some("option-b".to_owned()),
                    answers: None,
                    answers_grouped: None,
                    path_grant_decision: None,
                },
                client_id: Some("web-ui".to_owned()),
            },
        )
        .await;
    assert_eq!(
        response.status,
        CommandStatus::Accepted,
        "{:?}",
        response.data
    );

    let provider = rig.provider.clone();
    assert!(
        wait_until(move || {
            let provider = provider.clone();
            async move { provider.user_input_answers().len() == 1 }
        })
        .await,
        "provider should receive the single legacy answer"
    );
    assert_eq!(
        rig.provider.user_input_answers()[0].1.answers,
        vec!["option-b".to_owned()],
        "the legacy single answer must arrive as a one-element ordered list"
    );

    let activities = user_question_activities(&rig.storage, &rig.tid).await;
    assert_eq!(activities.len(), 1, "{activities:?}");
    assert_eq!(activities[0]["payload"]["answers"], json!(["option-b"]));

    rig.wait_for_completion(&turn_id).await;
    rig.handle.shutdown().await;
}

// REQ-014 / AC-020: resolving an answered question commits exactly one resolved `user_question`
// history activity in the same transaction as the approval resolution, and a replayed decision
// never duplicates it.
#[tokio::test]
async fn answered_question_commits_one_history_activity_and_replays_do_not_duplicate_it() {
    let rig = QuestionRig::new(two_field_question_script()).await;
    let submitted = rig.send("history-submit").await;
    let turn_id = submitted.data["turn_id"]
        .as_str()
        .expect("turn id")
        .to_owned();
    let approval = rig.wait_for_pending().await;

    let response = rig
        .submit(
            "history-answer",
            Command::ApprovalRespond {
                thread_id: rig.tid.clone(),
                approval_id: approval.approval_id.clone(),
                decision: answered_with_answers(&["option-b", "option-d"]),
                client_id: Some("web-ui".to_owned()),
            },
        )
        .await;
    assert_eq!(
        response.status,
        CommandStatus::Accepted,
        "{:?}",
        response.data
    );

    // The command returns only after its transaction commits, so an immediate read shows the
    // approval resolution and the history activity landing together.
    let stored = rig
        .storage
        .get_approval(&approval.approval_id)
        .await
        .expect("approval lookup")
        .expect("approval exists");
    assert_eq!(stored.status, ApprovalStatus::Answered);

    let activities = user_question_activities(&rig.storage, &rig.tid).await;
    assert_eq!(
        activities.len(),
        1,
        "one resolved question must commit exactly one history activity: {activities:?}"
    );
    let activity = &activities[0];
    assert_eq!(activity["thread_id"], json!(rig.tid.clone()));
    assert_eq!(activity["turn_id"], json!(turn_id.clone()));
    let activity_id = activity["activity_id"]
        .as_str()
        .expect("a committed history activity carries an id");
    assert!(!activity_id.is_empty());
    assert_ne!(activity_id, approval.approval_id);
    assert_eq!(
        activity["payload"]["answers"],
        json!(["option-b", "option-d"]),
        "the history activity must carry the submitted answers in order"
    );
    let payload = activity["payload"].to_string();
    assert!(
        payload.contains("zeta") && payload.contains("alpha"),
        "the history activity must carry both questions: {payload}"
    );
    assert!(
        payload.contains("Which branch?") && payload.contains("Which reviewer?"),
        "the history activity must carry the question text: {payload}"
    );
    assert!(
        !payload.contains("draft"),
        "the history activity must not carry unresolved draft text: {payload}"
    );

    // A replay from another connected client is already accepted and writes nothing.
    let replay = rig
        .submit(
            "history-answer-replay",
            Command::ApprovalRespond {
                thread_id: rig.tid.clone(),
                approval_id: approval.approval_id.clone(),
                decision: answered_with_answers(&["option-b", "option-d"]),
                client_id: Some("other-ui".to_owned()),
            },
        )
        .await;
    assert_eq!(
        replay.status,
        CommandStatus::AlreadyAccepted,
        "{:?}",
        replay.data
    );
    assert_eq!(
        user_question_activities(&rig.storage, &rig.tid).await.len(),
        1,
        "a replayed decision must not duplicate the history activity"
    );

    let provider = rig.provider.clone();
    assert!(
        wait_until(move || {
            let provider = provider.clone();
            async move { provider.user_input_answers().len() == 1 }
        })
        .await,
        "a replay must not send a second provider answer"
    );
    assert_eq!(rig.provider.user_input_answers().len(), 1);
    rig.wait_for_completion(&turn_id).await;
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn cancel_of_waiting_approval_turn_persists_output_and_releases_waiters() {
    let rig = CleanupRig::new(buffered_cleanup_script()).await;
    let turn_id = rig.send("cleanup-cancel-submit").await;
    let approval = rig.approval().await;
    assert_eq!(
        turn_status(&rig.storage, &turn_id).await,
        Some(TurnStatus::WaitingApproval),
        "the turn must be awaiting the approval before cancellation"
    );

    let cancelled = rig
        .submit(
            "cleanup-cancel",
            Command::TurnCancel {
                thread_id: rig.tid.clone(),
                turn_id: turn_id.clone(),
                hold_queue: true,
            },
        )
        .await;
    assert_eq!(cancelled.status, CommandStatus::Accepted);

    assert_terminal_cleanup(
        &rig.storage,
        &rig.handle,
        &rig.tid,
        &turn_id,
        &approval.approval_id,
        TurnStatus::Cancelled,
    )
    .await;

    let late = rig
        .submit(
            "cleanup-cancel-late-respond",
            Command::ApprovalRespond {
                thread_id: rig.tid.clone(),
                approval_id: approval.approval_id.clone(),
                decision: decision(ApprovalOutcome::Approved),
                client_id: None,
            },
        )
        .await;
    assert_eq!(late.status, CommandStatus::AlreadyAccepted);
    assert!(
        rig.provider.approval_decisions().is_empty(),
        "a late response must not reach the provider"
    );
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn failed_waiting_approval_turn_persists_output_and_releases_waiters() {
    let rig = CleanupRig::new(buffered_cleanup_script()).await;
    let turn_id = rig.send("cleanup-fail-submit").await;
    let approval = rig.approval().await;

    rig.provider
        .emit(NormalizedAgentEvent::TurnFailed {
            error_code: "provider_error".to_owned(),
            message: "boom".to_owned(),
        })
        .await;
    rig.wait_turn(&turn_id, TurnStatus::Failed).await;

    assert_terminal_cleanup(
        &rig.storage,
        &rig.handle,
        &rig.tid,
        &turn_id,
        &approval.approval_id,
        TurnStatus::Failed,
    )
    .await;
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn auth_aborted_waiting_approval_turn_persists_output_and_releases_waiters() {
    let rig = CleanupRig::new(buffered_cleanup_script()).await;
    let turn_id = rig.send("cleanup-auth-submit").await;
    let approval = rig.approval().await;

    rig.provider
        .emit(NormalizedAgentEvent::AuthRequired {
            message: "login expired".to_owned(),
        })
        .await;
    rig.wait_turn(&turn_id, TurnStatus::Failed).await;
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
        .await,
        "auth abort must move the thread to auth_required"
    );

    assert_terminal_cleanup(
        &rig.storage,
        &rig.handle,
        &rig.tid,
        &turn_id,
        &approval.approval_id,
        TurnStatus::Failed,
    )
    .await;
    assert_eq!(
        rig.storage
            .get_turn(&turn_id)
            .await
            .expect("turn lookup")
            .expect("turn exists")
            .error_code
            .as_deref(),
        Some("auth_required")
    );
    let types = committed_event_types(&rig.storage, &rig.tid).await;
    assert!(types.iter().any(|event_type| event_type == "auth_required"));
    assert!(types.iter().any(|event_type| event_type == "activity"));
    assert!(
        committed_payloads(&rig.storage, &rig.tid, "activity")
            .await
            .iter()
            .any(|payload| payload["activity"]["kind"].as_str() == Some("auth_required"))
    );
    rig.handle.shutdown().await;
}

// The first completed message commits exactly one title derivation; a rejected message and later
// messages on the same thread add nothing. The effect is scheduled by the completed turn, not by
// its start, so nothing exists before the turn finishes.
#[tokio::test]
async fn first_completed_message_commits_exactly_one_gen_title_effect() {
    let script = MockTurnScript {
        gate_start: true,
        events: vec![NormalizedAgentEvent::TextDelta {
            text: "Derived assistant reply for the title".to_owned(),
            segment_id: None,
        }],
        ..Default::default()
    };
    let rig = Rig::new_background(caps(true, true, true), Some(script)).await;
    let rejected = rig.send("outbox-empty", "   ").await;
    assert_eq!(rejected.status, CommandStatus::Rejected);
    assert!(gen_title_payloads(&rig.storage).await.is_empty());

    let accepted = rig
        .send(
            "outbox-first",
            "Derive this title\nsecond line is not part of it",
        )
        .await;
    assert_eq!(accepted.status, CommandStatus::Accepted);
    assert!(
        gen_title_payloads(&rig.storage).await.is_empty(),
        "title derivation waits for the first turn to complete"
    );

    let second = rig.queue("outbox-second", "a later message").await;
    assert_eq!(second.status, CommandStatus::Accepted);
    let first_turn = accepted.data["turn_id"]
        .as_str()
        .expect("turn id")
        .to_owned();
    rig.provider.release_start();
    assert!(rig.status(&first_turn, TurnStatus::Completed).await);

    let payloads = gen_title_payloads(&rig.storage).await;
    assert_eq!(
        payloads.len(),
        1,
        "the first completed message must leave exactly one gen_title effect"
    );
    assert_eq!(payloads[0]["thread_id"].as_str(), Some(rig.tid.as_str()));
    assert_eq!(
        payloads[0]["text"].as_str(),
        Some("Derived assistant reply for the title")
    );
    let thread = rig
        .storage
        .get_thread(&rig.tid)
        .await
        .expect("thread lookup")
        .expect("thread exists");
    assert_eq!(
        thread.title, "Draft",
        "the first prompt must not become the title"
    );
    rig.handle.shutdown().await;
}

// A provider-suggested title reaches the thread stream through the runtime's own background
// path: no test code calls run_outbox_once and no model generates the title.
#[tokio::test]
async fn provider_title_is_broadcast_on_the_thread_stream() {
    let script = MockTurnScript {
        events: vec![NormalizedAgentEvent::TitleSuggested {
            title: "Provider session title".to_owned(),
        }],
        ..Default::default()
    };
    let rig = Rig::new_background(caps(true, true, true), Some(script)).await;
    let accepted = rig
        .send("bg-title-first", "Fix the flaky checkpoint tests please")
        .await;
    assert_eq!(accepted.status, CommandStatus::Accepted);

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
                    .is_some_and(|thread| thread.title == "Provider session title")
            }
        })
        .await,
        "the background runtime must persist the provider title without a manual outbox pass"
    );
    let events = rig
        .storage
        .events_after(&format!("thread:{}", rig.tid), 0, i64::MAX)
        .await
        .expect("events");
    // A title-setting update names the provider title, and the later idle/turn updates carry the
    // same persisted title; count only the transition into the provider title so the assertion
    // does not depend on whether the turn has already completed when the stream is read.
    let mut previous_title: Option<&str> = None;
    let mut provider_title_transitions = 0;
    for entry in &events {
        if let ServerEvent::ThreadUpdated { thread } = &entry.event {
            if thread.title == "Provider session title"
                && previous_title != Some("Provider session title")
            {
                provider_title_transitions += 1;
            }
            previous_title = Some(thread.title.as_str());
        }
    }
    assert_eq!(
        provider_title_transitions, 1,
        "the committed thread stream must carry one thread_updated with the provider title"
    );
    rig.handle.shutdown().await;
}

/// Point the thread's workspace at a directory that does not exist.
async fn detach_workspace_path(rig: &CleanupRig, name: &str) -> std::path::PathBuf {
    let thread = rig
        .storage
        .get_thread(&rig.tid)
        .await
        .expect("thread lookup")
        .expect("thread exists");
    let gone = rig._dir.path().join(name);
    assert!(!gone.is_dir(), "the workspace directory must be absent");
    rig.storage
        .execute_write(&format!(
            "UPDATE proj_workspaces SET worktree_path = '{}' WHERE workspace_id = '{}'",
            gone.to_string_lossy(),
            thread.workspace_id
        ))
        .await
        .expect("point the workspace at a missing directory");
    gone
}

// A turn is dispatched into its workspace, so a checkout that is already gone fails on that state
// instead of asking a provider to explain a directory it cannot enter.
#[tokio::test]
async fn dispatch_fails_a_turn_whose_workspace_is_gone() {
    let rig = CleanupRig::new(buffered_cleanup_script()).await;
    let gone = detach_workspace_path(&rig, "gone-at-dispatch").await;

    let turn_id = rig.send("missing-workspace-submit").await;
    rig.wait_turn(&turn_id, TurnStatus::Failed).await;

    let failed = rig
        .storage
        .get_turn(&turn_id)
        .await
        .expect("turn lookup")
        .expect("turn exists");
    assert_eq!(failed.error_code.as_deref(), Some("workspace_missing"));
    let expected = format!("workspace directory does not exist: {}", gone.display());
    assert_eq!(failed.error_message.as_deref(), Some(expected.as_str()));
    rig.handle.shutdown().await;
}

// A directory removed mid-turn arrives as the provider's own opaque code; the persisted failure
// names the missing workspace instead, which is the cause an operator can act on.
#[tokio::test]
async fn a_missing_workspace_renames_a_mid_turn_provider_failure() {
    let rig = CleanupRig::new(buffered_cleanup_script()).await;
    let turn_id = rig.send("missing-mid-turn-submit").await;
    let provider = rig.provider.clone();
    assert!(
        wait_until(move || {
            let provider = provider.clone();
            async move { provider.sender.lock().expect("sender lock").is_some() }
        })
        .await,
        "the provider must start the turn before the test injects a failure"
    );
    detach_workspace_path(&rig, "gone-mid-turn").await;

    rig.provider
        .emit(NormalizedAgentEvent::TurnFailed {
            error_code: "unknown".to_owned(),
            message: "ENOENT: workspace directory is gone".to_owned(),
        })
        .await;
    rig.wait_turn(&turn_id, TurnStatus::Failed).await;

    let failed = rig
        .storage
        .get_turn(&turn_id)
        .await
        .expect("turn lookup")
        .expect("turn exists");
    assert_eq!(failed.error_code.as_deref(), Some("workspace_missing"));
    assert_eq!(
        failed.error_message.as_deref(),
        Some("ENOENT: workspace directory is gone")
    );
    rig.handle.shutdown().await;
}

// U1: a checkout removed outside Braid is terminal for its workspace. The failed turn keeps the
// dedicated code, the workspace becomes cleaned, the queued turn is cancelled and the thread is
// left idle with an unheld queue instead of the ordinary held `error` transition.
struct RemovedCheckoutRig {
    _dir: tempfile::TempDir,
    storage: Storage,
    handle: RuntimeHandle,
    provider: Arc<DrivingProvider>,
    ports: Arc<FakePorts>,
    pid: String,
    tid: String,
    workspace_id: String,
    worktree_path: std::path::PathBuf,
}

impl RemovedCheckoutRig {
    async fn new(script: Option<MockTurnScript>) -> Self {
        let dir = tempfile::tempdir().expect("temp dir");
        let root = dir.path().join("repo-root");
        std::fs::create_dir_all(&root).expect("usable project root");
        let storage = open_storage(dir.path()).await;
        let provider = DrivingProvider::new(caps(true, true, true));
        if let Some(script) = script {
            provider.queue_turn(script);
        }
        let registry: Arc<dyn ProviderRegistry> = Arc::new(DrivingRegistry {
            provider: provider.clone(),
        });
        let ports = Arc::new(FakePorts::default());
        let handle = Runtime::spawn_with_ports(
            storage.clone(),
            registry,
            BlobStore::new(dir.path().join("blobs")),
            fast_runtime_config(),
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
                "removed-checkout-thread-create",
                Command::ThreadCreate(ThreadCreateParams {
                    project_id: pid.clone(),
                    title: "Removed checkout".to_owned(),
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
            .expect("create worktree thread");
        assert_eq!(response.status, CommandStatus::Accepted, "{response:?}");
        let tid = response.data["thread_id"]
            .as_str()
            .expect("thread id")
            .to_owned();
        let thread = storage
            .get_thread(&tid)
            .await
            .expect("thread lookup")
            .expect("thread row");
        let workspace = storage
            .get_workspace(&thread.workspace_id)
            .await
            .expect("workspace lookup")
            .expect("workspace row");
        assert_eq!(workspace.kind, WorkspaceKind::Worktree);
        // The fake Git port returns `repository_root/worktree`, so the fixture creates exactly the
        // checkout the persisted workspace points at.
        let worktree_path = std::path::PathBuf::from(&workspace.worktree_path);
        std::fs::create_dir_all(&worktree_path).expect("worktree directory");
        Self {
            _dir: dir,
            storage,
            handle,
            provider,
            ports,
            pid,
            tid,
            workspace_id: workspace.workspace_id,
            worktree_path,
        }
    }

    async fn submit(&self, id: &str, command: Command) -> CommandResponse {
        self.handle
            .submit(envelope(id, command))
            .await
            .expect("submit")
    }

    async fn send(&self, id: &str, text: &str) -> String {
        let response = self
            .submit(
                id,
                message(
                    &self.tid,
                    text,
                    DispatchMode::StartImmediately,
                    DeliveryIntent::Auto,
                    None,
                    None,
                    None,
                ),
            )
            .await;
        assert_eq!(response.status, CommandStatus::Accepted, "{response:?}");
        response.data["turn_id"]
            .as_str()
            .expect("turn id")
            .to_owned()
    }

    async fn queue(&self, id: &str, text: &str) -> String {
        let response = self
            .submit(
                id,
                message(
                    &self.tid,
                    text,
                    DispatchMode::QueueAfterActive,
                    DeliveryIntent::Explicit,
                    None,
                    None,
                    None,
                ),
            )
            .await;
        assert_eq!(response.status, CommandStatus::Accepted, "{response:?}");
        response.data["queued_turn_id"]
            .as_str()
            .expect("queued turn id")
            .to_owned()
    }

    fn remove_checkout(&self) {
        std::fs::remove_dir_all(&self.worktree_path).expect("remove the checkout");
        assert!(!self.worktree_path.is_dir());
    }

    fn remove_checkout_parent(&self) {
        let parent = self
            .worktree_path
            .parent()
            .expect("checkout has a parent directory");
        std::fs::remove_dir_all(parent).expect("remove the checkout parent");
        assert!(!parent.is_dir());
        assert!(!self.worktree_path.is_dir());
    }

    /// Create a second worktree thread in its own project whose checkout stays on disk.
    async fn add_worktree_thread(&self, command_id: &str, root_dir: &str) -> (String, String) {
        let root = self._dir.path().join(root_dir);
        std::fs::create_dir_all(&root).expect("usable project root");
        let pid = self
            .storage
            .create_project("Kept", root.to_str().expect("utf8 root"), "main")
            .await
            .expect("second project")
            .project_id;
        let response = self
            .submit(
                command_id,
                Command::ThreadCreate(ThreadCreateParams {
                    project_id: pid,
                    title: "Kept checkout".to_owned(),
                    provider: "codex".to_owned(),
                    model: "model-a".to_owned(),
                    reasoning_effort: None,
                    permission_mode: PermissionMode::Supervised,
                    interaction_mode: InteractionMode::Normal,
                    workspace_mode: Some(WorkspaceMode::Worktree),
                    worktree_base_branch: None,
                }),
            )
            .await;
        assert_eq!(response.status, CommandStatus::Accepted, "{response:?}");
        let tid = response.data["thread_id"]
            .as_str()
            .expect("thread id")
            .to_owned();
        let thread = self
            .storage
            .get_thread(&tid)
            .await
            .expect("thread lookup")
            .expect("thread row");
        let workspace = self
            .storage
            .get_workspace(&thread.workspace_id)
            .await
            .expect("workspace lookup")
            .expect("workspace row");
        std::fs::create_dir_all(&workspace.worktree_path).expect("kept worktree directory");
        (tid, workspace.workspace_id)
    }

    async fn wait_turn(&self, turn_id: &str, expected: TurnStatus) {
        let storage = self.storage.clone();
        let turn_id = turn_id.to_owned();
        assert!(
            wait_until(move || {
                let storage = storage.clone();
                let turn_id = turn_id.clone();
                async move { turn_status(&storage, &turn_id).await == Some(expected) }
            })
            .await,
            "turn must reach {expected:?}"
        );
    }

    async fn thread(&self) -> braid_protocol::domain::Thread {
        self.storage
            .get_thread(&self.tid)
            .await
            .expect("thread lookup")
            .expect("thread row")
    }

    async fn workspace(&self) -> braid_protocol::domain::Workspace {
        self.storage
            .get_workspace(&self.workspace_id)
            .await
            .expect("workspace lookup")
            .expect("workspace row")
    }

    async fn wait_unwatch(&self) {
        let ports = self.ports.clone();
        let workspace_id = self.workspace_id.clone();
        assert!(
            wait_until(move || {
                let ports = ports.clone();
                let workspace_id = workspace_id.clone();
                async move {
                    let calls = ports.calls();
                    calls.unwatched.contains(&workspace_id) && calls.purged.contains(&workspace_id)
                }
            })
            .await,
            "the cleaned workspace must be unwatched and its terminals purged"
        );
    }
}

#[tokio::test]
async fn a_checkout_removed_mid_turn_cleans_the_workspace_and_releases_the_queue() {
    let rig = RemovedCheckoutRig::new(Some(MockTurnScript {
        hold_until_cancel: true,
        ..Default::default()
    }))
    .await;
    let turn_id = rig.send("removed-mid-turn", "do the work").await;
    rig.wait_turn(&turn_id, TurnStatus::Running).await;

    let queued_id = rig.queue("removed-mid-queue", "follow up").await;
    assert_eq!(
        turn_status(&rig.storage, &queued_id).await,
        Some(TurnStatus::Queued)
    );

    rig.remove_checkout();
    rig.provider
        .emit(NormalizedAgentEvent::TurnFailed {
            error_code: "unknown".to_owned(),
            message: "ENOENT: the workspace directory is gone".to_owned(),
        })
        .await;
    rig.wait_turn(&turn_id, TurnStatus::Failed).await;
    rig.wait_unwatch().await;

    let failed = rig
        .storage
        .get_turn(&turn_id)
        .await
        .expect("turn lookup")
        .expect("turn row");
    assert_eq!(failed.error_code.as_deref(), Some("workspace_removed"));

    let thread = rig.thread().await;
    assert_eq!(thread.status, ThreadStatus::Idle);
    assert!(!thread.queue_held);
    assert_eq!(rig.workspace().await.status, WorkspaceStatus::Cleaned);

    let queued = rig
        .storage
        .get_turn(&queued_id)
        .await
        .expect("queued lookup")
        .expect("queued row");
    assert_eq!(queued.status, TurnStatus::Cancelled);
    assert_eq!(queued.queue_position, None);
    assert_eq!(queued.steer_when_ready_turn_id, None);

    let activities = committed_payloads(&rig.storage, &rig.tid, "activity").await;
    assert!(
        activities.iter().any(|payload| {
            payload["activity"]["kind"] == json!("system")
                && payload["activity"]["summary"]
                    .as_str()
                    .is_some_and(|summary| summary.contains("Workspace removed"))
                && payload["activity"]["payload"]["workspace_id"].as_str()
                    == Some(rig.workspace_id.as_str())
                && payload["activity"]["payload"]["error_code"].as_str()
                    == Some("workspace_removed")
        }),
        "the removal must be recorded as a system activity: {activities:?}"
    );
    assert!(
        committed_payloads(&rig.storage, &rig.tid, "queue_changed")
            .await
            .iter()
            .any(|payload| payload["queue_held"].as_bool() == Some(false)),
        "the released queue must be published with queue_held false"
    );
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn a_completed_turn_returns_to_main_workspace_after_worktree_removal() {
    let rig = RemovedCheckoutRig::new(Some(MockTurnScript {
        gate_start: true,
        ..Default::default()
    }))
    .await;
    let turn_id = rig.send("removed-on-completion", "ship the change").await;
    let provider = rig.provider.clone();
    assert!(
        wait_until(move || {
            let provider = provider.clone();
            async move { provider.start_calls() >= 1 }
        })
        .await,
        "the turn must be dispatched before removing its checkout"
    );
    rig.remove_checkout();
    rig.provider.release_start();
    rig.wait_turn(&turn_id, TurnStatus::Completed).await;
    rig.wait_unwatch().await;

    let thread = rig.thread().await;
    assert_eq!(thread.status, ThreadStatus::Idle);
    assert_ne!(
        thread.workspace_id, rig.workspace_id,
        "a completed turn whose worktree was removed must return to the main workspace"
    );
    let main = rig
        .storage
        .get_workspace(&thread.workspace_id)
        .await
        .expect("main workspace lookup")
        .expect("main workspace row");
    assert_eq!(main.kind, WorkspaceKind::Main);
    assert_eq!(main.status, WorkspaceStatus::Active);
    assert!(std::path::Path::new(&main.worktree_path).is_dir());
    assert_eq!(rig.workspace().await.status, WorkspaceStatus::Cleaned);

    let updated = committed_payloads(&rig.storage, &rig.tid, "workspace_updated").await;
    assert!(
        updated.iter().any(|payload| {
            payload["workspace"]["workspace_id"].as_str() == Some(rig.workspace_id.as_str())
                && payload["workspace"]["status"] == json!("cleaned")
        }),
        "the removed worktree must be published as cleaned: {updated:?}"
    );
    let activities = committed_payloads(&rig.storage, &rig.tid, "activity").await;
    assert!(
        activities.iter().any(|payload| {
            payload["activity"]["kind"] == json!("system")
                && payload["activity"]["summary"]
                    .as_str()
                    .is_some_and(|summary| summary.contains("returned to main workspace"))
        }),
        "the return to the main workspace must be recorded as an activity: {activities:?}"
    );
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn a_checkout_removed_shutdown_interruption_completes_and_returns_to_main() {
    let rig = RemovedCheckoutRig::new(Some(MockTurnScript {
        hold_until_cancel: true,
        ..Default::default()
    }))
    .await;
    let turn_id = rig.send("removed-shutdown", "ship the change").await;
    rig.wait_turn(&turn_id, TurnStatus::Running).await;
    rig.remove_checkout();
    rig.provider
        .emit(NormalizedAgentEvent::TurnFailed {
            error_code: "execution_shutdown".to_owned(),
            message: "opencode execution interrupted: shutdown".to_owned(),
        })
        .await;
    rig.wait_turn(&turn_id, TurnStatus::Completed).await;
    rig.wait_unwatch().await;

    let thread = rig.thread().await;
    assert_eq!(thread.status, ThreadStatus::Idle);
    assert_ne!(
        thread.workspace_id, rig.workspace_id,
        "the completed turn must return to the main workspace"
    );
    let main = rig
        .storage
        .get_workspace(&thread.workspace_id)
        .await
        .expect("main workspace lookup")
        .expect("main workspace row");
    assert_eq!(main.kind, WorkspaceKind::Main);
    assert_eq!(rig.workspace().await.status, WorkspaceStatus::Cleaned);
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn a_checkout_removed_before_dispatch_cleans_the_workspace_and_releases_the_queue() {
    let rig = RemovedCheckoutRig::new(None).await;
    rig.remove_checkout();

    let turn_id = rig.send("removed-before-dispatch", "run it").await;
    rig.wait_turn(&turn_id, TurnStatus::Failed).await;
    rig.wait_unwatch().await;

    let failed = rig
        .storage
        .get_turn(&turn_id)
        .await
        .expect("turn lookup")
        .expect("turn row");
    assert_eq!(failed.error_code.as_deref(), Some("workspace_missing"));

    let thread = rig.thread().await;
    assert_eq!(thread.status, ThreadStatus::Idle);
    assert!(!thread.queue_held);
    assert_eq!(rig.workspace().await.status, WorkspaceStatus::Cleaned);

    let activities = committed_payloads(&rig.storage, &rig.tid, "activity").await;
    assert!(
        activities.iter().any(|payload| {
            payload["activity"]["kind"] == json!("system")
                && payload["activity"]["payload"]["error_code"].as_str()
                    == Some("workspace_missing")
        }),
        "a failure before dispatch must still record the removal: {activities:?}"
    );
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn finishing_a_removed_checkout_cleans_the_record_without_git() {
    let rig = RemovedCheckoutRig::new(None).await;
    rig.remove_checkout();

    let response = rig
        .submit(
            "removed-finish",
            Command::WorkspaceFinish {
                project_id: rig.pid.clone(),
                workspace_id: rig.workspace_id.clone(),
            },
        )
        .await;
    assert_eq!(response.status, CommandStatus::Accepted, "{response:?}");
    let result: WorkspaceFinishResult =
        serde_json::from_value(response.data).expect("finish result");
    assert!(!result.committed);
    assert!(result.commit_sha.is_none());
    assert_eq!(result.merged_commit_sha, "");
    assert_eq!(result.workspace.status, WorkspaceStatus::Cleaned);

    let thread = rig.thread().await;
    assert_eq!(thread.status, ThreadStatus::Idle);
    assert!(!thread.queue_held);
    rig.wait_unwatch().await;

    let calls = rig.ports.calls();
    assert!(
        calls.finished.is_empty(),
        "Git must not commit a checkout that is already gone"
    );
    assert!(
        calls.removed.is_empty(),
        "Git must not remove a checkout that is already gone"
    );
    rig.handle.shutdown().await;
}

// U2: the host reconciles a checkout that was removed while no process was running. The startup
// pass runs after interruption reconciliation and before interrupted turns resume, so it leaves the
// workspace cleaned, the thread idle with an unheld queue, the queued turn cancelled and the legacy
// `workspace_missing` failure renamed to the removal's own code, while a checkout that still exists
// is untouched.
#[tokio::test]
async fn startup_reconciliation_cleans_a_removed_workspace_before_resume() {
    let rig = RemovedCheckoutRig::new(Some(MockTurnScript {
        hold_until_cancel: true,
        ..Default::default()
    }))
    .await;
    let (kept_tid, kept_workspace_id) = rig
        .add_worktree_thread("reconcile-kept-create", "repo-kept")
        .await;

    let turn_id = rig.send("reconcile-startup-turn", "do the work").await;
    rig.wait_turn(&turn_id, TurnStatus::Running).await;
    let queued_id = rig.queue("reconcile-startup-queue", "follow up").await;
    assert_eq!(
        turn_status(&rig.storage, &queued_id).await,
        Some(TurnStatus::Queued)
    );

    // The previous process failed the turn while the checkout still existed; the directory is
    // removed afterwards, so the persisted row keeps the pre-dispatch code it recorded back then.
    rig.provider
        .emit(NormalizedAgentEvent::TurnFailed {
            error_code: "unknown".to_owned(),
            message: "the provider stopped with the checkout still present".to_owned(),
        })
        .await;
    rig.wait_turn(&turn_id, TurnStatus::Failed).await;
    rig.storage
        .execute_write(&format!(
            "UPDATE proj_turns SET error_code = 'workspace_missing' WHERE turn_id = '{turn_id}'"
        ))
        .await
        .expect("rewrite the legacy failure code");
    rig.remove_checkout();

    rig.handle
        .reconcile_and_resume()
        .await
        .expect("startup reconciliation");

    let failed = rig
        .storage
        .get_turn(&turn_id)
        .await
        .expect("turn lookup")
        .expect("turn row");
    assert!(failed.started_at.is_some());
    assert_eq!(failed.error_code.as_deref(), Some("workspace_removed"));

    let thread = rig.thread().await;
    assert_eq!(thread.status, ThreadStatus::Idle);
    assert!(!thread.queue_held);
    assert_eq!(rig.workspace().await.status, WorkspaceStatus::Cleaned);

    let queued = rig
        .storage
        .get_turn(&queued_id)
        .await
        .expect("queued lookup")
        .expect("queued row");
    assert_eq!(queued.status, TurnStatus::Cancelled);
    assert_eq!(queued.queue_position, None);

    assert!(
        committed_payloads(&rig.storage, &rig.tid, "turn_updated")
            .await
            .iter()
            .any(|payload| {
                payload["turn"]["turn_id"].as_str() == Some(turn_id.as_str())
                    && payload["turn"]["error_code"].as_str() == Some("workspace_removed")
            }),
        "the repaired failure must be published on the thread stream"
    );
    assert!(
        committed_payloads(&rig.storage, &rig.tid, "queue_changed")
            .await
            .iter()
            .any(|payload| payload["queue_held"].as_bool() == Some(false)),
        "the released queue must be published with queue_held false"
    );
    rig.wait_unwatch().await;

    // The second worktree still has its checkout, so neither its workspace nor its thread moves.
    let kept = rig
        .storage
        .get_workspace(&kept_workspace_id)
        .await
        .expect("kept workspace lookup")
        .expect("kept workspace row");
    assert_eq!(kept.status, WorkspaceStatus::Active);
    let kept_thread = rig
        .storage
        .get_thread(&kept_tid)
        .await
        .expect("kept thread lookup")
        .expect("kept thread row");
    assert_eq!(kept_thread.status, ThreadStatus::Idle);
    assert!(!kept_thread.queue_held);
    let calls = rig.ports.calls();
    assert!(!calls.unwatched.contains(&kept_workspace_id));

    // A second pass sees no active workspace with a missing checkout and publishes nothing new.
    let removed_updates = || {
        let storage = rig.storage.clone();
        let tid = rig.tid.clone();
        async move {
            committed_payloads(&storage, &tid, "turn_updated")
                .await
                .iter()
                .filter(|payload| {
                    payload["turn"]["error_code"].as_str() == Some("workspace_removed")
                })
                .count()
        }
    };
    assert_eq!(removed_updates().await, 1);
    rig.handle
        .reconcile_and_resume()
        .await
        .expect("a second startup reconciliation");
    assert_eq!(removed_updates().await, 1);
    rig.handle.shutdown().await;
}

// Startup must not destroy persisted work when the checkout parent directory is unavailable (for
// example an unmounted external worktree root): the workspace stays active, the thread and queued
// turn stay untouched, the interrupted turn stays interrupted instead of resuming, and no cleanup
// events or actions are published.
#[tokio::test]
async fn startup_reconciliation_skips_a_worktree_whose_parent_directory_is_missing() {
    let rig = RemovedCheckoutRig::new(None).await;
    let now = now_ms();
    let interrupted_id = "parent-missing-interrupted";
    let queued_id = "parent-missing-queued";
    let user_message = json!({ "text": "seeded turn", "attachments": [] }).to_string();
    rig.storage
        .execute_write(&format!(
            "INSERT INTO proj_turns (turn_id, thread_id, ordinal, status, queue_position, \
             steer_when_ready_turn_id, provider, model, reasoning_effort, user_message_json, \
             created_at) VALUES \
             ('{interrupted_id}', '{tid}', 1, 'interrupted', NULL, NULL, 'codex', 'model-a', \
              NULL, '{user_message}', {now}), \
             ('{queued_id}', '{tid}', 2, 'queued', 1, NULL, 'codex', 'model-a', NULL, \
              '{user_message}', {now})",
            tid = rig.tid
        ))
        .await
        .expect("seed interrupted and queued turns");
    rig.storage
        .execute_write(&format!(
            "UPDATE proj_threads SET status = 'interrupted', queue_held = 1 \
             WHERE thread_id = '{}'",
            rig.tid
        ))
        .await
        .expect("mark thread interrupted");
    let thread_before = rig.thread().await;

    rig.remove_checkout_parent();
    let stream_id = format!("thread:{}", rig.tid);
    let baseline_seq = rig
        .storage
        .events_after(&stream_id, 0, i64::MAX)
        .await
        .expect("events")
        .last()
        .map(|entry| entry.seq)
        .unwrap_or(0);

    let report = rig
        .handle
        .reconcile_and_resume()
        .await
        .expect("startup reconciliation");
    assert_eq!(report.turns_interrupted, 0);

    assert_eq!(rig.workspace().await.status, WorkspaceStatus::Active);
    let thread_after = rig.thread().await;
    // The thread-creation outbox may finish its background PR sync later and touch only the
    // event watermark/timestamp, so the persisted run and queue state is the invariant here.
    assert_eq!(thread_after.status, thread_before.status);
    assert_eq!(thread_after.queue_held, thread_before.queue_held);
    assert_eq!(thread_after.queued_count, thread_before.queued_count);
    assert_eq!(thread_after.workspace_id, thread_before.workspace_id);
    assert_eq!(
        thread_after.archived_at, thread_before.archived_at,
        "an unavailable checkout parent must leave the thread state unchanged"
    );
    let interrupted = rig
        .storage
        .get_turn(interrupted_id)
        .await
        .expect("interrupted lookup")
        .expect("interrupted row");
    assert_eq!(interrupted.status, TurnStatus::Interrupted);
    assert_eq!(interrupted.queue_position, None);
    let queued = rig
        .storage
        .get_turn(queued_id)
        .await
        .expect("queued lookup")
        .expect("queued row");
    assert_eq!(queued.status, TurnStatus::Queued);
    assert_eq!(queued.queue_position, Some(1));
    assert_eq!(
        rig.provider.inner.start_calls(),
        0,
        "an interrupted turn must not resume into an unavailable checkout parent"
    );

    let new_events = rig
        .storage
        .events_after(&stream_id, baseline_seq, i64::MAX)
        .await
        .expect("events");
    let cleanup_events: Vec<_> = new_events
        .into_iter()
        .filter(|entry| !matches!(entry.event, ServerEvent::PullRequestsUpdated { .. }))
        .collect();
    assert!(
        cleanup_events.is_empty(),
        "no cleanup events may be published: {cleanup_events:?}"
    );
    let calls = rig.ports.calls();
    assert!(!calls.unwatched.contains(&rig.workspace_id));
    assert!(!calls.purged.contains(&rig.workspace_id));
    rig.handle.shutdown().await;
}

// REQ-002: a fresh provider session receives the Steps instruction beside the user message, while
// the persisted user message stays exactly what the operator typed.
#[tokio::test]
async fn new_session_injects_steps_instructions_without_mutating_user_message() {
    let dir = tempfile::tempdir().expect("temp dir");
    let provider = Arc::new(MockProvider::new("codex", caps(true, true, true)));
    let (storage, handle) = runtime(dir.path(), vec![provider.clone()]).await;
    let pid = project(&storage).await;
    let tid = create_thread(
        &handle,
        "steps-thread-create",
        &pid,
        "codex",
        PermissionMode::Supervised,
        InteractionMode::Normal,
    )
    .await;

    let original = "Plan the release steps";
    let response = handle
        .submit(envelope(
            "steps-first",
            message(
                &tid,
                original,
                DispatchMode::StartImmediately,
                DeliveryIntent::Auto,
                None,
                None,
                None,
            ),
        ))
        .await
        .expect("first submit");
    let turn_id = response.data["turn_id"]
        .as_str()
        .expect("turn id")
        .to_owned();
    let storage_done = storage.clone();
    let turn_done = turn_id.clone();
    assert!(
        wait_until(move || {
            let storage = storage_done.clone();
            let turn_id = turn_done.clone();
            async move { turn_status(&storage, &turn_id).await == Some(TurnStatus::Completed) }
        })
        .await,
        "first turn should complete"
    );

    let contexts = provider.contexts();
    assert_eq!(contexts.len(), 1);
    let context = &contexts[0];
    assert_eq!(
        context.session_instructions.as_deref(),
        Some(braid_core::ports::TURN_INSTRUCTIONS),
        "a new provider session must receive the turn instruction"
    );
    assert_eq!(
        context.user_message.text, original,
        "the provider user message stays the operator text"
    );
    let persisted = storage
        .get_turn(&turn_id)
        .await
        .expect("turn lookup")
        .expect("turn exists");
    assert_eq!(persisted.user_message.text, original);
    let raw = storage
        .read_string_column(&format!(
            "SELECT user_message_json FROM proj_turns WHERE turn_id = '{turn_id}'"
        ))
        .await
        .expect("raw user message json");
    let raw_message: Value = serde_json::from_str(&raw[0]).expect("user message json");
    assert_eq!(raw_message["text"], json!(original));
    assert!(
        !raw[0].contains(braid_core::ports::TURN_INSTRUCTIONS),
        "the injected instruction must never persist in proj_turns.user_message_json: {raw:?}"
    );
    handle.shutdown().await;
}

// REQ-002: a resumed provider session still receives the instruction; adapters that persist it in
// conversation history gate delivery themselves so it is not repeated there.
#[tokio::test]
async fn resumed_provider_session_also_receives_turn_instructions() {
    let dir = tempfile::tempdir().expect("temp dir");
    let provider = Arc::new(MockProvider::new("codex", caps(true, true, true)));
    let (storage, handle) = runtime(dir.path(), vec![provider.clone()]).await;
    let pid = project(&storage).await;
    let tid = create_thread(
        &handle,
        "steps-resume-create",
        &pid,
        "codex",
        PermissionMode::Supervised,
        InteractionMode::Normal,
    )
    .await;

    let first = handle
        .submit(envelope(
            "steps-resume-first",
            message(
                &tid,
                "first turn",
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
    let storage_done = storage.clone();
    let first_done = first_id.clone();
    assert!(
        wait_until(move || {
            let storage = storage_done.clone();
            let turn_id = first_done.clone();
            async move { turn_status(&storage, &turn_id).await == Some(TurnStatus::Completed) }
        })
        .await
    );

    let second = handle
        .submit(envelope(
            "steps-resume-second",
            message(
                &tid,
                "follow up",
                DispatchMode::StartImmediately,
                DeliveryIntent::Auto,
                None,
                None,
                None,
            ),
        ))
        .await
        .expect("second submit");
    let second_id = second.data["turn_id"].as_str().expect("turn id").to_owned();
    let storage_done = storage.clone();
    let second_done = second_id.clone();
    assert!(
        wait_until(move || {
            let storage = storage_done.clone();
            let turn_id = second_done.clone();
            async move { turn_status(&storage, &turn_id).await == Some(TurnStatus::Completed) }
        })
        .await
    );

    let contexts = provider.contexts();
    assert_eq!(contexts.len(), 2);
    assert_eq!(
        contexts[1].provider_session_id.as_deref(),
        Some(format!("mock-session-{first_id}").as_str())
    );
    assert_eq!(
        contexts[1].session_instructions.as_deref(),
        Some(braid_core::ports::TURN_INSTRUCTIONS),
        "a resumed turn must still carry the instruction for per-process system prompts"
    );
    assert_eq!(contexts[1].user_message.text, "follow up");
    handle.shutdown().await;
}

// REQ-002: switching provider clears the session, so the new provider's first turn receives it.
#[tokio::test]
async fn provider_switch_injects_steps_instructions_for_the_new_session() {
    let dir = tempfile::tempdir().expect("temp dir");
    let alpha = Arc::new(MockProvider::new("alpha", caps(true, true, true)));
    let beta = Arc::new(MockProvider::new("beta", caps(true, true, true)));
    alpha.queue_lightweight(Ok("Portable handoff: prior work".to_owned()));
    beta.queue_lightweight(Ok("Portable handoff: prior work".to_owned()));
    let (storage, handle) = runtime(dir.path(), vec![alpha.clone(), beta.clone()]).await;
    let pid = project(&storage).await;
    let tid = create_thread(
        &handle,
        "steps-switch-create",
        &pid,
        "alpha",
        PermissionMode::Supervised,
        InteractionMode::Normal,
    )
    .await;

    let first = handle
        .submit(envelope(
            "steps-switch-first",
            message(
                &tid,
                "first turn",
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
    let storage_done = storage.clone();
    let first_done = first_id.clone();
    assert!(
        wait_until(move || {
            let storage = storage_done.clone();
            let turn_id = first_done.clone();
            async move { turn_status(&storage, &turn_id).await == Some(TurnStatus::Completed) }
        })
        .await
    );
    assert_eq!(
        alpha.contexts()[0].session_instructions.as_deref(),
        Some(braid_core::ports::TURN_INSTRUCTIONS)
    );

    let switched = handle
        .submit(envelope(
            "steps-switch-second",
            message(
                &tid,
                "continue on beta",
                DispatchMode::StartImmediately,
                DeliveryIntent::Auto,
                Some("beta"),
                None,
                None,
            ),
        ))
        .await
        .expect("switch submit");
    let second_id = switched.data["turn_id"]
        .as_str()
        .expect("turn id")
        .to_owned();
    let storage_done = storage.clone();
    let second_done = second_id.clone();
    assert!(
        wait_until(move || {
            let storage = storage_done.clone();
            let turn_id = second_done.clone();
            async move { turn_status(&storage, &turn_id).await == Some(TurnStatus::Completed) }
        })
        .await
    );

    let beta_contexts = beta.contexts();
    assert_eq!(beta_contexts.len(), 1);
    assert_eq!(
        beta_contexts[0].provider_session_id, None,
        "a switched provider starts from a fresh provider session"
    );
    assert_eq!(
        beta_contexts[0].session_instructions.as_deref(),
        Some(braid_core::ports::TURN_INSTRUCTIONS),
        "the new provider session receives the turn instruction"
    );
    assert!(
        beta_contexts[0]
            .user_message
            .text
            .ends_with("continue on beta"),
        "the provider context keeps the operator's message beside the handoff: {}",
        beta_contexts[0].user_message.text
    );
    handle.shutdown().await;
}

// AC-4: a provider-reported failure persists its message on the failed turn and emits it.
#[tokio::test]
async fn provider_failure_persists_and_emits_error_message() {
    let rig = Rig::new(
        caps(true, true, true),
        Some(MockTurnScript {
            fail: Some((
                "provider_error".to_owned(),
                "child process exited unexpectedly".to_owned(),
            )),
            ..Default::default()
        }),
    )
    .await;
    let response = rig.send("error-message-scripted", "fail this turn").await;
    let turn_id = response.data["turn_id"]
        .as_str()
        .expect("turn id")
        .to_owned();
    assert!(rig.status(&turn_id, TurnStatus::Failed).await);

    let turn = rig
        .storage
        .get_turn(&turn_id)
        .await
        .expect("turn lookup")
        .expect("turn exists");
    assert_eq!(turn.status, TurnStatus::Failed);
    assert_eq!(turn.error_code.as_deref(), Some("provider_error"));
    assert_eq!(
        turn.error_message.as_deref(),
        Some("child process exited unexpectedly")
    );
    assert!(
        committed_payloads(&rig.storage, &rig.tid, "turn_updated")
            .await
            .iter()
            .any(|payload| {
                payload["turn"]["turn_id"].as_str() == Some(turn_id.as_str())
                    && payload["turn"]["error_code"].as_str() == Some("provider_error")
                    && payload["turn"]["error_message"].as_str()
                        == Some("child process exited unexpectedly")
            }),
        "the TurnUpdated event must carry the persisted failure message"
    );
    rig.handle.shutdown().await;
}

// REQ-2: an auth abort records its message on the failed turn alongside the auth_required code.
#[tokio::test]
async fn auth_required_failure_persists_and_emits_error_message() {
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
    let response = rig.send("error-message-auth", "needs credentials").await;
    let turn_id = response.data["turn_id"]
        .as_str()
        .expect("turn id")
        .to_owned();
    assert!(rig.status(&turn_id, TurnStatus::Failed).await);

    let turn = rig
        .storage
        .get_turn(&turn_id)
        .await
        .expect("turn lookup")
        .expect("turn exists");
    assert_eq!(turn.error_code.as_deref(), Some("auth_required"));
    assert_eq!(turn.error_message.as_deref(), Some("login expired"));
    assert!(
        committed_payloads(&rig.storage, &rig.tid, "turn_updated")
            .await
            .iter()
            .any(|payload| {
                payload["turn"]["turn_id"].as_str() == Some(turn_id.as_str())
                    && payload["turn"]["error_code"].as_str() == Some("auth_required")
                    && payload["turn"]["error_message"].as_str() == Some("login expired")
            }),
        "the TurnUpdated event must carry the persisted auth failure message"
    );
    rig.handle.shutdown().await;
}

// AC-4: a synthesized supervisor failure persists the human message it reports.
#[tokio::test]
async fn provider_not_found_failure_persists_its_message() {
    let rig = Rig::new(caps(true, true, true), None).await;
    rig.storage
        .execute_write(&format!(
            "UPDATE proj_threads SET provider = 'ghost' WHERE thread_id = '{}'",
            rig.tid.replace('\'', "''")
        ))
        .await
        .expect("point the thread at an unregistered provider");
    let response = rig
        .send("error-message-provider-not-found", "fail this turn")
        .await;
    let turn_id = response.data["turn_id"]
        .as_str()
        .expect("turn id")
        .to_owned();
    assert!(rig.status(&turn_id, TurnStatus::Failed).await);

    let turn = rig
        .storage
        .get_turn(&turn_id)
        .await
        .expect("turn lookup")
        .expect("turn exists");
    assert_eq!(turn.error_code.as_deref(), Some("provider_not_found"));
    assert_eq!(
        turn.error_message.as_deref(),
        Some("no adapter registered for provider `ghost`")
    );
    rig.handle.shutdown().await;
}

// AC-5: an oversized multibyte message is truncated to the largest UTF-8 boundary under 8192 bytes.
#[tokio::test]
async fn oversized_multibyte_error_message_truncates_on_a_char_boundary() {
    let message = "失".repeat(2731);
    assert_eq!(
        message.len(),
        8193,
        "the fixture must cross the 8192-byte cut"
    );
    let rig = Rig::new(
        caps(true, true, true),
        Some(MockTurnScript {
            fail: Some(("provider_error".to_owned(), message)),
            ..Default::default()
        }),
    )
    .await;
    let response = rig.send("error-message-multibyte", "fail this turn").await;
    let turn_id = response.data["turn_id"]
        .as_str()
        .expect("turn id")
        .to_owned();
    assert!(rig.status(&turn_id, TurnStatus::Failed).await);

    let turn = rig
        .storage
        .get_turn(&turn_id)
        .await
        .expect("turn lookup")
        .expect("turn exists");
    let persisted = turn
        .error_message
        .expect("the truncated failure message must be persisted");
    assert!(persisted.len() <= 8192);
    assert_eq!(persisted.len(), 8190);
    assert_eq!(persisted, "失".repeat(2730));
    assert!(std::str::from_utf8(persisted.as_bytes()).is_ok());
    assert!(
        committed_payloads(&rig.storage, &rig.tid, "turn_updated")
            .await
            .iter()
            .any(|payload| {
                payload["turn"]["turn_id"].as_str() == Some(turn_id.as_str())
                    && payload["turn"]["error_message"].as_str() == Some(persisted.as_str())
            }),
        "the TurnUpdated event must carry the truncated message"
    );
    rig.handle.shutdown().await;
}

/// WP-1a: a slow provider handshake must not freeze the serial actor, and a persisted cancel must
/// preempt the in-flight start so no late `TurnStarted` resurrects the cancelled turn.
#[tokio::test]
async fn slow_start_is_preempted_and_control_commands_stay_responsive() {
    let rig = Rig::new(
        supervised_caps(),
        Some(MockTurnScript {
            start_delay: Some(Duration::from_millis(2_000)),
            ..Default::default()
        }),
    )
    .await;
    rig.provider.queue_turn(approval_script(true));

    let slow = rig.send("slow-start-first", "start slowly").await;
    assert_eq!(slow.status, CommandStatus::Accepted);
    let slow_id = slow.data["turn_id"].as_str().expect("turn id").to_owned();
    assert!(
        rig.start_calls(1).await,
        "the slow provider start must be in flight"
    );

    let other_tid = create_thread(
        &rig.handle,
        "slow-start-approval-thread",
        &rig.pid,
        "codex",
        PermissionMode::Supervised,
        InteractionMode::Normal,
    )
    .await;
    let other = rig
        .handle
        .submit(envelope(
            "slow-start-approval-message",
            message(
                &other_tid,
                "ask for approval",
                DispatchMode::StartImmediately,
                DeliveryIntent::Auto,
                None,
                None,
                None,
            ),
        ))
        .await
        .expect("approval message submit");
    assert_eq!(other.status, CommandStatus::Accepted);
    let storage = rig.storage.clone();
    let other_tid_probe = other_tid.clone();
    assert!(
        wait_until(move || {
            let storage = storage.clone();
            let tid = other_tid_probe.clone();
            async move { !pending_approvals(&storage, &tid).await.is_empty() }
        })
        .await,
        "the second thread must reach a pending approval"
    );
    let approval = pending_approvals(&rig.storage, &other_tid)
        .await
        .into_iter()
        .next()
        .expect("pending approval");

    let started = std::time::Instant::now();
    let (renamed, approved, cancelled) = tokio::time::timeout(Duration::from_millis(100), async {
        tokio::join!(
            rig.handle.submit(envelope(
                "slow-rename",
                Command::ThreadRename {
                    thread_id: rig.tid.clone(),
                    title: "Renamed during start".to_owned(),
                },
            )),
            rig.handle.submit(envelope(
                "slow-approval-respond",
                Command::ApprovalRespond {
                    thread_id: other_tid.clone(),
                    approval_id: approval.approval_id.clone(),
                    decision: decision(ApprovalOutcome::Approved),
                    client_id: None,
                },
            )),
            rig.handle.submit(envelope(
                "slow-cancel",
                Command::TurnCancel {
                    thread_id: rig.tid.clone(),
                    turn_id: slow_id.clone(),
                    hold_queue: false,
                },
            )),
        )
    })
    .await
    .expect("control commands must not queue behind the slow provider start");
    assert!(
        started.elapsed() < Duration::from_millis(100),
        "rename, approval and cancel must complete in under 100ms: {:?}",
        started.elapsed()
    );
    assert_eq!(renamed.expect("rename").status, CommandStatus::Accepted);
    assert_eq!(approved.expect("approval").status, CommandStatus::Accepted);
    assert_eq!(cancelled.expect("cancel").status, CommandStatus::Accepted);

    let renamed_thread = rig
        .storage
        .get_thread(&rig.tid)
        .await
        .expect("thread lookup")
        .expect("thread exists");
    assert_eq!(renamed_thread.title, "Renamed during start");
    assert!(
        rig.status(&slow_id, TurnStatus::Cancelled).await,
        "the slow-starting turn must be cancelled"
    );
    assert!(
        wait_until(|| {
            let provider = rig.provider.clone();
            async move { provider.cancel_calls() >= 1 }
        })
        .await,
        "the preempted provider start must be cancelled"
    );
    assert!(
        wait_until(|| {
            let provider = rig.provider.clone();
            async move { !provider.approval_decisions().is_empty() }
        })
        .await,
        "the approval answer must reach the provider"
    );

    // Let any wrongly scheduled late start surface before asserting the turn stayed terminal.
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert_eq!(
        turn_status(&rig.storage, &slow_id).await,
        Some(TurnStatus::Cancelled),
        "no late provider start may resurrect a cancelled turn"
    );
    let events = rig
        .storage
        .events_after(&format!("thread:{}", rig.tid), 0, i64::MAX)
        .await
        .expect("thread events");
    assert!(
        !events.iter().any(|envelope| matches!(
            &envelope.event,
            ServerEvent::TurnStarted { turn }
                if turn.turn_id == slow_id && turn.status == TurnStatus::Running
        )),
        "a preempted slow start must not emit a late TurnStarted"
    );

    // The worker must be gone: a fresh turn is the only new provider start and shutdown returns.
    let next = rig.send("slow-start-next", "after cancel").await;
    assert_eq!(next.status, CommandStatus::Accepted);
    let next_id = next.data["turn_id"]
        .as_str()
        .expect("next turn id")
        .to_owned();
    assert!(rig.status(&next_id, TurnStatus::Completed).await);
    assert_eq!(
        rig.provider.start_calls(),
        3,
        "only the slow start, the approval thread and the fresh turn may reach the provider"
    );
    tokio::time::timeout(Duration::from_secs(2), rig.handle.shutdown())
        .await
        .expect("shutdown must not wait on a leaked worker");
}

/// WP-1a: a streamed delta burst reads the in-memory active-turn table and never queries SQLite.
#[tokio::test]
async fn streaming_deltas_use_zero_delta_sql_queries() {
    let events = (0..10_000)
        .map(|_| NormalizedAgentEvent::TextDelta {
            text: "x".to_owned(),
            segment_id: None,
        })
        .collect();
    let rig = Rig::new(
        caps(true, true, true),
        Some(MockTurnScript {
            events,
            ..Default::default()
        }),
    )
    .await;
    let before = braid_core::metrics::global().snapshot().delta_sql_queries;
    let response = rig.send("delta-burst", "stream ten thousand deltas").await;
    assert_eq!(response.status, CommandStatus::Accepted);
    let turn_id = response.data["turn_id"]
        .as_str()
        .expect("turn id")
        .to_owned();
    assert!(
        rig.status(&turn_id, TurnStatus::Completed).await,
        "the ten thousand delta turn must complete"
    );
    let after = braid_core::metrics::global().snapshot().delta_sql_queries;
    assert_eq!(
        after, before,
        "streaming deltas must perform zero SQLite queries"
    );
    rig.handle.shutdown().await;
}

/// WP-1a/WP-3: both subscription entry points share the paginated snapshot helper, clamping the
/// requested turn window and reporting truncation through the new additive result fields.
#[tokio::test]
async fn shared_subscribe_snapshot_honors_turn_window_for_both_entry_points() {
    let rig = Rig::new(caps(true, true, true), None).await;
    let thread_id = rig.tid.replace('\'', "''");
    rig.storage
        .execute_write(&format!(
            "WITH RECURSIVE n(value) AS (SELECT 1 UNION ALL SELECT value + 1 FROM n WHERE value < 30) \
             INSERT INTO proj_turns \
             (turn_id, thread_id, ordinal, status, provider, model, reasoning_effort, \
              user_message_json, created_at, started_at, finished_at, assistant_message, \
              tool_calls_json, items_json) \
             SELECT 'page-turn-' || value, '{thread_id}', value, 'completed', 'codex', 'model-a', \
              NULL, '{{\"text\":\"seed\",\"attachments\":[]}}', value, value, value, 'reply', \
              '[]', '[]' FROM n"
        ))
        .await
        .expect("seed thirty completed turns");

    let full = rig
        .handle
        .subscribe_thread(&rig.tid, 0)
        .await
        .expect("direct subscribe snapshot");
    assert_eq!(full.turns.len(), 30);
    assert!(!full.turns_truncated);
    assert_eq!(full.oldest_turn_ordinal, Some(1));

    let response = rig
        .submit(
            "paged-subscribe",
            Command::ThreadSubscribe(braid_protocol::rpc::ThreadSubscribeParams {
                thread_id: rig.tid.clone(),
                last_seq: 0,
                limit: Some(1),
            }),
        )
        .await;
    assert_eq!(response.status, CommandStatus::Accepted);
    let paged: braid_protocol::rpc::ThreadSubscribeResult =
        serde_json::from_value(response.data).expect("paged subscribe result");
    assert_eq!(
        paged.turns.len(),
        20,
        "a limit below the minimum must clamp to 20 newest turns"
    );
    assert!(paged.turns_truncated);
    assert_eq!(paged.oldest_turn_ordinal, Some(11));
    assert_eq!(paged.turns.first().expect("first paged turn").ordinal, 11);
    assert_eq!(paged.turns.last().expect("last paged turn").ordinal, 30);
    rig.handle.shutdown().await;
}

// A completion frame that streamed only reasoning and tool evidence carries no answer, so it must
// degrade to the failed turn path while keeping the evidence it did stream.
#[tokio::test]
async fn completion_without_answer_text_fails_the_turn_and_keeps_evidence() {
    let rig = Rig::new(
        caps(true, true, true),
        Some(MockTurnScript {
            no_answer: true,
            events: vec![
                NormalizedAgentEvent::ReasoningDelta {
                    text: "weighing options".to_owned(),
                    segment_id: None,
                },
                NormalizedAgentEvent::ToolStarted {
                    tool_call_id: "tc-1".to_owned(),
                    name: "shell".to_owned(),
                    input: json!({"command": "pwd"}),
                },
                NormalizedAgentEvent::ToolCompleted {
                    tool_call_id: "tc-1".to_owned(),
                    status: ToolCallStatus::Completed,
                    output_preview: Some("/tmp".to_owned()),
                    exit_code: None,
                    metadata: None,
                },
            ],
            ..Default::default()
        }),
    )
    .await;

    let response = rig.send("no-answer", "explain it").await;
    assert_eq!(response.status, CommandStatus::Accepted);
    let turn_id = response.data["turn_id"]
        .as_str()
        .expect("turn id")
        .to_owned();
    assert!(
        rig.status(&turn_id, TurnStatus::Failed).await,
        "a completion with no answer text must fail the turn"
    );

    let turn = rig
        .storage
        .get_turn(&turn_id)
        .await
        .expect("turn lookup")
        .expect("turn exists");
    assert_eq!(turn.status, TurnStatus::Failed);
    assert_eq!(turn.error_code.as_deref(), Some("empty_response"));
    assert!(
        turn.error_message
            .as_deref()
            .is_some_and(|message| !message.is_empty()),
        "an empty completion must carry a reader-facing reason"
    );
    assert!(turn.assistant_message.is_none());
    assert!(
        turn.reasoning_summary
            .as_deref()
            .unwrap_or("")
            .contains("weighing options"),
        "streamed reasoning must survive the failure transition"
    );
    assert_eq!(turn.tool_calls.len(), 1);
    assert_eq!(turn.tool_calls[0].status, ToolCallStatus::Completed);
    assert!(turn.tool_calls[0].finished_at.is_some());

    let thread = rig
        .storage
        .get_thread(&rig.tid)
        .await
        .expect("thread lookup")
        .expect("thread exists");
    assert_eq!(thread.status, ThreadStatus::Error);
    assert!(thread.queue_held);

    let events = rig
        .storage
        .events_after(&format!("thread:{}", rig.tid), 0, i64::MAX)
        .await
        .expect("events");
    assert!(
        !events
            .iter()
            .any(|entry| matches!(&entry.event, ServerEvent::TurnCompleted { .. })),
        "a turn that never answered must not be announced as completed"
    );
    assert!(
        events.iter().any(|entry| matches!(
            &entry.event,
            ServerEvent::TurnUpdated { turn }
                if turn.turn_id == turn_id
                    && turn.status == TurnStatus::Failed
                    && turn.error_code.as_deref() == Some("empty_response")
        )),
        "the failure must be announced as a turn update"
    );
    rig.handle.shutdown().await;
}

// Control: a completion that did stream answer text still completes normally.
#[tokio::test]
async fn completion_with_answer_text_still_completes() {
    let rig = Rig::new(
        caps(true, true, true),
        Some(MockTurnScript {
            events: vec![NormalizedAgentEvent::TextDelta {
                text: "The answer.".to_owned(),
                segment_id: None,
            }],
            ..Default::default()
        }),
    )
    .await;

    let response = rig.send("with-answer", "explain it").await;
    assert_eq!(response.status, CommandStatus::Accepted);
    let turn_id = response.data["turn_id"]
        .as_str()
        .expect("turn id")
        .to_owned();
    assert!(
        rig.status(&turn_id, TurnStatus::Completed).await,
        "a completion with answer text must complete"
    );

    let turn = rig
        .storage
        .get_turn(&turn_id)
        .await
        .expect("turn lookup")
        .expect("turn exists");
    assert_eq!(turn.status, TurnStatus::Completed);
    assert_eq!(turn.assistant_message.as_deref(), Some("The answer."));
    assert!(turn.error_code.is_none());

    let thread = rig
        .storage
        .get_thread(&rig.tid)
        .await
        .expect("thread lookup")
        .expect("thread exists");
    assert_eq!(thread.status, ThreadStatus::Idle);
    rig.handle.shutdown().await;
}
