use super::*;

use braid_protocol::domain::ContextUsage;

// AC-003: maintenance runs on a background timer and prunes only receipts older than seven days.
#[tokio::test]
async fn background_maintenance_purges_only_expired_receipts() {
    let rig = Rig::new_background(caps(true, true, true), None).await;
    let now = now_ms();
    let expired = "maintenance-expired";
    let recent = "maintenance-recent";
    rig.storage
        .execute_write(&format!(
            "INSERT INTO command_receipts (command_id, accepted_at, result_json) \
             VALUES ('{expired}', {}, '{{}}')",
            now - 8 * 24 * 60 * 60 * 1000
        ))
        .await
        .expect("insert expired receipt");
    rig.storage
        .execute_write(&format!(
            "INSERT INTO command_receipts (command_id, accepted_at, result_json) \
             VALUES ('{recent}', {now}, '{{}}')"
        ))
        .await
        .expect("insert recent receipt");

    let storage = rig.storage.clone();
    assert!(
        wait_until(move || {
            let storage = storage.clone();
            async move {
                storage
                    .read_scalar_i64(&format!(
                        "SELECT COUNT(*) FROM command_receipts WHERE command_id='{expired}'"
                    ))
                    .await
                    .is_ok_and(|count| count == 0)
            }
        })
        .await,
        "background maintenance must purge a receipt older than seven days"
    );
    assert_eq!(
        rig.storage
            .read_scalar_i64(&format!(
                "SELECT COUNT(*) FROM command_receipts WHERE command_id='{recent}'"
            ))
            .await
            .expect("recent receipt count"),
        1,
        "a recent receipt must survive background maintenance"
    );
    rig.handle.shutdown().await;
}

// AC-003: shutdown completes promptly, stops the loops and drops the command channel.
#[tokio::test]
async fn shutdown_stops_background_loops_and_rejects_later_commands() {
    let rig = Rig::new_background(caps(true, true, true), Some(gated())).await;
    let submitted = rig.send("bg-shutdown-first", "hold this turn").await;
    assert_eq!(submitted.status, CommandStatus::Accepted);

    tokio::time::timeout(Duration::from_secs(2), rig.handle.shutdown())
        .await
        .expect("shutdown must finish within the bounded timeout");
    let late = rig
        .handle
        .submit(envelope(
            "after-shutdown",
            message(
                &rig.tid,
                "late message",
                DispatchMode::StartImmediately,
                DeliveryIntent::Auto,
                None,
                None,
                None,
            ),
        ))
        .await;
    assert!(
        late.is_err(),
        "a shut-down runtime must reject commands because its actor is gone"
    );
}

// AC-002: crash reconciliation keeps every persisted output of an interrupted turn intact.
#[tokio::test]
async fn startup_reconciliation_preserves_persisted_turn_outputs() {
    const TURN_ID: &str = "turn-crashed-with-outputs";
    const ANSWER: &str = "answer that survived the crash";
    const REASONING: &str = "reasoning that survived the crash";
    const BLOB_SHA: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const CHECKPOINT: &str = "checkpoint-7";

    let rig = Rig::new(caps(true, true, true), None).await;
    let now = now_ms();
    let msg = "{\"text\":\"start\",\"attachments\":[]}";
    let tool_calls_json = serde_json::to_string(&json!([{
        "tool_call_id": "call-preserved",
        "name": "Bash",
        "status": "completed",
        "output_preview": "ok",
        "blob_sha256": null
    }]))
    .expect("tool calls json");
    rig.storage
        .execute_write(&format!(
            "INSERT INTO proj_turns \
             (turn_id, thread_id, ordinal, status, provider, model, user_message_json, \
              assistant_message, reasoning_summary, assistant_blob_sha256, checkpoint_id, \
              tool_calls_json, created_at) \
             VALUES ('{TURN_ID}', '{}', 1, 'running', 'codex', 'model-a', '{msg}', \
              '{ANSWER}', '{REASONING}', '{BLOB_SHA}', '{CHECKPOINT}', '{tool_calls_json}', {now})",
            rig.tid
        ))
        .await
        .expect("insert running turn with persisted outputs");

    let bus = EventBus::new();
    let report = ActiveRunSupervisor::reconcile_startup(&rig.storage, &bus)
        .await
        .expect("reconciliation");
    assert_eq!(report.turns_interrupted, 1);
    let turn = rig
        .storage
        .get_turn(TURN_ID)
        .await
        .expect("turn lookup")
        .expect("turn exists");
    assert_eq!(turn.status, TurnStatus::Interrupted);
    assert_eq!(turn.assistant_message.as_deref(), Some(ANSWER));
    assert_eq!(turn.reasoning_summary.as_deref(), Some(REASONING));
    assert_eq!(turn.assistant_blob_sha256.as_deref(), Some(BLOB_SHA));
    assert_eq!(turn.checkpoint_id.as_deref(), Some(CHECKPOINT));
    assert_eq!(turn.tool_calls.len(), 1);
    assert_eq!(turn.tool_calls[0].tool_call_id, "call-preserved");
    assert_eq!(turn.tool_calls[0].name, "Bash");

    let types = committed_event_types(&rig.storage, &rig.tid).await;
    assert_eq!(
        types
            .iter()
            .filter(|event_type| event_type.as_str() == "turn_interrupted")
            .count(),
        1,
        "reconciliation must append exactly one turn_interrupted event for the crashed turn"
    );
    rig.handle.shutdown().await;
}

// REQ-002 / AC-002: a normally completed turn persists its hot-buffer outputs and the committed
// turn_completed event carries the same values.
#[tokio::test]
async fn completed_turn_persists_buffered_outputs_and_event_carries_them() {
    const REASONING: &str = "reasoning before answering";
    const ANSWER: &str = "assembled answer";
    const TOOL_ID: &str = "call-complete";

    let script = MockTurnScript {
        events: vec![
            NormalizedAgentEvent::ReasoningDelta {
                text: REASONING.to_owned(),
                segment_id: None,
            },
            NormalizedAgentEvent::TextDelta {
                text: "assembled ".to_owned(),
                segment_id: None,
            },
            NormalizedAgentEvent::TextDelta {
                text: "answer".to_owned(),
                segment_id: None,
            },
            NormalizedAgentEvent::ToolStarted {
                tool_call_id: TOOL_ID.to_owned(),
                name: "Bash".to_owned(),
                input: json!({}),
            },
            NormalizedAgentEvent::ToolOutput {
                tool_call_id: TOOL_ID.to_owned(),
                chunk: "ls output".to_owned(),
            },
            NormalizedAgentEvent::ToolCompleted {
                tool_call_id: TOOL_ID.to_owned(),
                status: ToolCallStatus::Completed,
                output_preview: None,
                exit_code: None,
                metadata: None,
            },
        ],
        ..Default::default()
    };
    let rig = Rig::new(caps(true, true, true), Some(script)).await;
    let submitted = rig.send("complete-outputs", "hello").await;
    assert_eq!(submitted.status, CommandStatus::Accepted);
    let turn_id = submitted.data["turn_id"]
        .as_str()
        .expect("turn id")
        .to_owned();
    assert!(
        rig.status(&turn_id, TurnStatus::Completed).await,
        "the ungated script must complete deterministically"
    );

    let persisted = rig
        .storage
        .get_turn(&turn_id)
        .await
        .expect("turn lookup")
        .expect("turn exists");
    assert_eq!(persisted.status, TurnStatus::Completed);
    assert!(
        persisted.finished_at.is_some(),
        "a completed turn must record finished_at"
    );
    let answer = persisted
        .assistant_message
        .as_deref()
        .expect("completed turn must persist the buffered assistant text");
    assert_eq!(answer, ANSWER, "assistant text deltas must be concatenated");
    let reasoning = persisted
        .reasoning_summary
        .as_deref()
        .expect("completed turn must persist the buffered reasoning summary");
    assert_eq!(
        reasoning, REASONING,
        "reasoning deltas must be concatenated"
    );
    let call = persisted
        .tool_calls
        .iter()
        .find(|call| call.tool_call_id == TOOL_ID)
        .expect("completed turn must persist the emitted tool call");
    assert_eq!(call.name, "Bash");
    assert_eq!(call.status, ToolCallStatus::Completed);
    assert_eq!(call.output_preview.as_deref(), Some("ls output"));

    let payloads = committed_payloads(&rig.storage, &rig.tid, "turn_completed").await;
    assert_eq!(
        payloads.len(),
        1,
        "the committed stream must contain exactly one turn_completed"
    );
    let event = serde_json::from_value::<ServerEvent>(payloads[0].clone())
        .expect("turn_completed payload must decode through the protocol type");
    let ServerEvent::TurnCompleted { turn } = event else {
        panic!("expected a TurnCompleted event");
    };
    assert_eq!(turn.turn_id, turn_id);
    assert_eq!(turn.assistant_message.as_deref(), Some(answer));
    assert_eq!(turn.reasoning_summary.as_deref(), Some(reasoning));
    assert_eq!(
        turn.tool_calls, persisted.tool_calls,
        "the event must carry the same tool calls as the persisted row"
    );

    let handle = rig.handle.clone();
    let tid = rig.tid.clone();
    assert!(
        wait_until(move || {
            let handle = handle.clone();
            let tid = tid.clone();
            async move { handle.bus().buffer_for(&tid).is_none() }
        })
        .await,
        "the hot buffer must be released after completion"
    );
    rig.handle.shutdown().await;
}

// REQ-002 / AC-002: an oversized completed answer keeps only the trailing window in the durable
// row while its assistant_blob_sha256 still addresses the complete original text.
#[tokio::test]
async fn completed_overflow_turn_persists_trailing_window_and_full_blob() {
    const KIB: usize = 1024;
    const TRAILER: &str = "FINAL-TAIL-MARKER";
    let original = format!("{}{TRAILER}", "x".repeat(4 * KIB * KIB + 8 * KIB));
    let script = MockTurnScript {
        events: vec![NormalizedAgentEvent::TextDelta {
            text: original.clone(),
            segment_id: None,
        }],
        ..Default::default()
    };
    let rig = Rig::new(caps(true, true, true), Some(script)).await;
    let submitted = rig.send("complete-overflow", "hello").await;
    assert_eq!(submitted.status, CommandStatus::Accepted);
    let turn_id = submitted.data["turn_id"]
        .as_str()
        .expect("turn id")
        .to_owned();
    assert!(
        rig.status(&turn_id, TurnStatus::Completed).await,
        "the overflow turn must complete deterministically"
    );

    let persisted = rig
        .storage
        .get_turn(&turn_id)
        .await
        .expect("turn lookup")
        .expect("turn exists");
    assert_eq!(persisted.status, TurnStatus::Completed);
    let trailing = persisted
        .assistant_message
        .as_deref()
        .expect("overflow turn must persist a trailing text window");
    assert!(!trailing.is_empty());
    assert!(
        trailing.len() <= 64 * KIB,
        "the persisted trailing window must be at most 64 KiB"
    );
    assert!(
        original.ends_with(trailing),
        "the persisted window must be the newest bytes of the answer"
    );
    let digest = persisted
        .assistant_blob_sha256
        .as_deref()
        .expect("overflow turn must persist a non-null assistant blob digest");
    let store = BlobStore::new(rig._dir.path().join("blobs"));
    let bytes = store
        .get(digest)
        .await
        .expect("persisted digest must be readable through BlobStore");
    assert_eq!(
        String::from_utf8(bytes).expect("spilled text must be UTF-8"),
        original,
        "the persisted digest must address the complete original answer"
    );
    rig.handle.shutdown().await;
}

// Slice B1: workspace lifecycle, non-active guardrails, filtered watcher fan-out and queue
// manipulation, exercised through the public command/result surface and event bus.

#[tokio::test]
async fn dispatch_and_completion_commit_thread_updated_for_preparing_and_idle() {
    let rig = Rig::new(
        caps(true, true, true),
        Some(MockTurnScript {
            gate_start: true,
            ..Default::default()
        }),
    )
    .await;
    let created = rig
        .storage
        .events_after(&format!("thread:{}", rig.tid), 0, i64::MAX)
        .await
        .expect("thread events");
    assert!(
        created
            .iter()
            .any(|entry| matches!(&entry.event, ServerEvent::ThreadCreated { thread } if thread.thread_id == rig.tid)),
        "thread creation must commit a ThreadCreated carrying the thread row"
    );

    let cursor = max_event_seq(&rig.storage).await;
    let first = rig.send("status-first", "first turn").await;
    let first_id = first.data["turn_id"].as_str().expect("turn id").to_owned();
    assert!(
        wait_until(|| {
            let storage = rig.storage.clone();
            let tid = rig.tid.clone();
            async move {
                storage
                    .get_thread(&tid)
                    .await
                    .ok()
                    .flatten()
                    .is_some_and(|thread| thread.status == ThreadStatus::Preparing)
            }
        })
        .await,
        "the gated turn must leave the thread preparing"
    );
    let preparing_dispatch_seq = committed_status_update(
        &rig.storage,
        &rig.tid,
        ThreadStatus::Preparing,
        "turn_started",
        cursor,
    )
    .await;

    let queued = rig.queue("status-queued", "queued turn").await;
    let queued_id = queued.data["queued_turn_id"]
        .as_str()
        .expect("queued turn id")
        .to_owned();
    assert_eq!(
        turn_status(&rig.storage, &queued_id).await,
        Some(TurnStatus::Queued)
    );
    rig.provider.release_start();
    assert!(
        rig.status(&first_id, TurnStatus::Completed).await,
        "the first turn must complete"
    );
    let (_, first_completed_created_at) =
        event_for_turn(&rig.storage, &rig.tid, "turn_completed", &first_id).await;
    let preparing_queued_seq = committed_status_update_seq(
        &rig.storage,
        &rig.tid,
        ThreadStatus::Preparing,
        first_completed_created_at,
        cursor,
    )
    .await;

    assert!(
        rig.status(&queued_id, TurnStatus::Completed).await,
        "the queued turn must be dispatched and complete"
    );
    let (_, queued_completed_created_at) =
        event_for_turn(&rig.storage, &rig.tid, "turn_completed", &queued_id).await;
    let idle_seq = committed_status_update_seq(
        &rig.storage,
        &rig.tid,
        ThreadStatus::Idle,
        queued_completed_created_at,
        cursor,
    )
    .await;
    assert!(
        preparing_dispatch_seq < preparing_queued_seq && preparing_queued_seq < idle_seq,
        "thread_updated transitions must commit in preparing -> preparing -> idle order: \
         {preparing_dispatch_seq}, {preparing_queued_seq}, {idle_seq}"
    );
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn approval_waiting_and_working_commit_thread_updated_for_each_transition() {
    let rig = Rig::new(
        supervised_caps(),
        Some(MockTurnScript {
            events: vec![NormalizedAgentEvent::ApprovalRequested {
                request_id: "status-req".to_owned(),
                kind: ApprovalKind::ToolApproval,
                request: ApprovalRequest {
                    tool_name: Some("Bash".to_owned()),
                    command: Some("ls".to_owned()),
                    payload: json!({}),
                },
            }],
            await_approval: true,
            hold_until_cancel: true,
            ..Default::default()
        }),
    )
    .await;
    let cursor = max_event_seq(&rig.storage).await;
    let submitted = rig.send("status-approval", "ask for approval").await;
    let turn_id = submitted.data["turn_id"]
        .as_str()
        .expect("turn id")
        .to_owned();
    let approval = wait_for_pending(&rig.storage, &rig.tid).await;
    assert_status_thread_update(
        &rig.storage,
        &rig.tid,
        ThreadStatus::WaitingApproval,
        "approval_requested",
        cursor,
    )
    .await;

    let cursor = max_event_seq(&rig.storage).await;
    let response = rig
        .submit(
            "status-approve",
            Command::ApprovalRespond {
                thread_id: rig.tid.clone(),
                approval_id: approval.approval_id,
                decision: decision(ApprovalOutcome::Approved),
                client_id: Some("status-test".to_owned()),
            },
        )
        .await;
    assert_eq!(response.status, CommandStatus::Accepted);
    assert!(
        wait_until(|| {
            let storage = rig.storage.clone();
            let tid = rig.tid.clone();
            async move {
                storage
                    .get_thread(&tid)
                    .await
                    .ok()
                    .flatten()
                    .is_some_and(|thread| thread.status == ThreadStatus::Working)
            }
        })
        .await,
        "an approved turn must put the thread back to working"
    );
    assert_status_thread_update(
        &rig.storage,
        &rig.tid,
        ThreadStatus::Working,
        "approval_resolved",
        cursor,
    )
    .await;

    let cursor = max_event_seq(&rig.storage).await;
    let cancelled = rig
        .submit(
            "status-cancel",
            Command::TurnCancel {
                thread_id: rig.tid.clone(),
                turn_id,
                hold_queue: true,
            },
        )
        .await;
    assert_eq!(cancelled.status, CommandStatus::Accepted);
    assert!(
        wait_until(|| {
            let storage = rig.storage.clone();
            let tid = rig.tid.clone();
            async move {
                storage
                    .get_thread(&tid)
                    .await
                    .ok()
                    .flatten()
                    .is_some_and(|thread| thread.status == ThreadStatus::Idle)
            }
        })
        .await,
        "cancelling the last turn must return the thread to idle"
    );
    assert_status_thread_update(
        &rig.storage,
        &rig.tid,
        ThreadStatus::Idle,
        "thread_updated",
        cursor,
    )
    .await;
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn error_and_auth_required_terminal_states_commit_thread_updated() {
    let failing = Rig::new(
        caps(true, true, true),
        Some(MockTurnScript {
            fail: Some(("provider_error".to_owned(), "boom".to_owned())),
            ..Default::default()
        }),
    )
    .await;
    let cursor = max_event_seq(&failing.storage).await;
    failing.send("status-error", "fail this turn").await;
    assert!(
        wait_until(|| {
            let storage = failing.storage.clone();
            let tid = failing.tid.clone();
            async move {
                storage
                    .get_thread(&tid)
                    .await
                    .ok()
                    .flatten()
                    .is_some_and(|thread| thread.status == ThreadStatus::Error)
            }
        })
        .await,
        "a failed turn must leave the thread in error"
    );
    assert_status_thread_update(
        &failing.storage,
        &failing.tid,
        ThreadStatus::Error,
        "turn_updated",
        cursor,
    )
    .await;
    failing.handle.shutdown().await;

    let auth = Rig::new(
        caps(true, true, true),
        Some(MockTurnScript {
            events: vec![NormalizedAgentEvent::AuthRequired {
                message: "login expired".to_owned(),
            }],
            ..Default::default()
        }),
    )
    .await;
    let cursor = max_event_seq(&auth.storage).await;
    auth.send("status-auth", "needs credentials").await;
    assert!(
        wait_until(|| {
            let storage = auth.storage.clone();
            let tid = auth.tid.clone();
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
        "an auth abort must leave the thread in auth_required"
    );
    assert_status_thread_update(
        &auth.storage,
        &auth.tid,
        ThreadStatus::AuthRequired,
        "auth_required",
        cursor,
    )
    .await;
    auth.handle.shutdown().await;
}

// Regression: startup reconciliation rewrites a started workspace_missing failure to
// workspace_removed while keeping the already-persisted failure message intact.
#[tokio::test]
async fn startup_reconciliation_keeps_error_message_when_rewriting_workspace_code() {
    let rig = Rig::new(
        caps(true, true, true),
        Some(MockTurnScript {
            fail: Some((
                "provider_error".to_owned(),
                "the provider stopped with the checkout still present".to_owned(),
            )),
            ..Default::default()
        }),
    )
    .await;
    let response = rig.send("workspace-removed-message", "do the work").await;
    let turn_id = response.data["turn_id"]
        .as_str()
        .expect("turn id")
        .to_owned();
    assert!(rig.status(&turn_id, TurnStatus::Failed).await);

    // Model a row persisted by a build that recorded the legacy pre-dispatch code even though the
    // provider had already started.
    rig.storage
        .execute_write(&format!(
            "UPDATE proj_turns SET error_code = 'workspace_missing' WHERE turn_id = '{}'",
            turn_id.replace('\'', "''")
        ))
        .await
        .expect("rewrite the legacy failure code");

    let thread = rig
        .storage
        .get_thread(&rig.tid)
        .await
        .expect("thread lookup")
        .expect("thread exists");
    let gone = rig._dir.path().join("removed-checkout");
    assert!(!gone.is_dir());
    rig.storage
        .execute_write(&format!(
            "UPDATE proj_workspaces SET kind = 'worktree', worktree_path = '{}' \
             WHERE workspace_id = '{}'",
            gone.to_string_lossy(),
            thread.workspace_id.replace('\'', "''")
        ))
        .await
        .expect("make the workspace a removed worktree");

    rig.handle
        .reconcile_and_resume()
        .await
        .expect("startup reconciliation");

    let failed = rig
        .storage
        .get_turn(&turn_id)
        .await
        .expect("turn lookup")
        .expect("turn exists");
    assert!(failed.started_at.is_some());
    assert_eq!(failed.error_code.as_deref(), Some("workspace_removed"));
    assert_eq!(
        failed.error_message.as_deref(),
        Some("the provider stopped with the checkout still present")
    );
    assert!(
        committed_payloads(&rig.storage, &rig.tid, "turn_updated")
            .await
            .iter()
            .any(|payload| {
                payload["turn"]["turn_id"].as_str() == Some(turn_id.as_str())
                    && payload["turn"]["error_code"].as_str() == Some("workspace_removed")
                    && payload["turn"]["error_message"].as_str()
                        == Some("the provider stopped with the checkout still present")
            }),
        "the repaired turn_updated must keep the persisted failure message"
    );
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn reconciliation_commits_thread_updated_for_interrupted_status() {
    let rig = Rig::new(caps(true, true, true), None).await;
    let cursor = max_event_seq(&rig.storage).await;
    let now = now_ms();
    rig.storage
        .execute_write(&format!(
            "INSERT INTO proj_turns \
             (turn_id, thread_id, ordinal, status, provider, model, user_message_json, created_at) \
             VALUES ('status-crashed', '{}', 1, 'running', 'codex', 'model-a', \
             '{{\"text\":\"x\",\"attachments\":[]}}', {now})",
            rig.tid
        ))
        .await
        .expect("seed interrupted turn");
    let bus = EventBus::new();
    let report = ActiveRunSupervisor::reconcile_startup(&rig.storage, &bus)
        .await
        .expect("reconciliation");
    assert_eq!(report.turns_interrupted, 1);
    assert_status_thread_update(
        &rig.storage,
        &rig.tid,
        ThreadStatus::Interrupted,
        "turn_interrupted",
        cursor,
    )
    .await;
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn context_compaction_frames_persist_a_divider_activity_without_tool_work() {
    let rig = Rig::new(caps(true, true, true), None).await;
    rig.provider.queue_turn(MockTurnScript {
        events: vec![
            serde_json::from_value(json!({
                "type": "context_compacted",
                "before_tokens": 120000,
                "after_tokens": 24000,
                "failed": false,
                "reason": null
            }))
            .expect("a successful compaction frame must normalize"),
        ],
        ..Default::default()
    });
    let response = rig.send("compact-1", "hello").await;
    assert_eq!(response.status, CommandStatus::Accepted, "{response:?}");
    let first_turn = response.data["turn_id"]
        .as_str()
        .expect("turn id")
        .to_owned();
    assert!(rig.status(&first_turn, TurnStatus::Completed).await);

    rig.provider.queue_turn(MockTurnScript {
        events: vec![
            serde_json::from_value(json!({
                "type": "context_compacted",
                "before_tokens": null,
                "after_tokens": null,
                "failed": true,
                "reason": "summary model unavailable"
            }))
            .expect("a failed compaction frame must normalize"),
        ],
        ..Default::default()
    });
    let response = rig.send("compact-2", "again").await;
    assert_eq!(response.status, CommandStatus::Accepted, "{response:?}");
    let second_turn = response.data["turn_id"]
        .as_str()
        .expect("turn id")
        .to_owned();
    assert!(rig.status(&second_turn, TurnStatus::Completed).await);

    let activities = committed_payloads(&rig.storage, &rig.tid, "activity").await;
    let compactions: Vec<&Value> = activities
        .iter()
        .filter(|event| event["activity"]["kind"] == json!("context_compaction"))
        .collect();
    assert_eq!(
        compactions.len(),
        2,
        "each provider compaction frame must persist a divider activity: {activities:?}"
    );

    let success = compactions[0]["activity"]["payload"].clone();
    assert_eq!(success["before_tokens"], json!(120000));
    assert_eq!(success["after_tokens"], json!(24000));
    assert_eq!(
        success.get("failed").and_then(Value::as_bool),
        Some(false),
        "a successful compaction carries no failure tone: {success}"
    );

    let failure = compactions[1]["activity"]["payload"].clone();
    assert_eq!(failure["failed"], json!(true));
    assert_eq!(failure["reason"], json!("summary model unavailable"));

    let turns = rig.storage.list_turns(&rig.tid).await.expect("turns");
    for turn in turns
        .iter()
        .filter(|turn| turn.turn_id == first_turn || turn.turn_id == second_turn)
    {
        assert!(
            turn.tool_calls.is_empty(),
            "a compaction divider must not count as tool work: {:?}",
            turn.tool_calls
        );
    }
    rig.handle.shutdown().await;
}

// ---------------------------------------------------------------------------
// Main-context occupancy: persistence, live ThreadUpdated broadcast, compaction rollback and
// session/provider cleanup.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn context_usage_updates_persist_broadcast_and_reach_subscribe_snapshots() {
    let usage = ContextUsage {
        used_tokens: 12_000,
        window_tokens: 200_000,
    };
    let rig = Rig::new(caps(true, true, true), None).await;
    rig.provider.queue_turn(MockTurnScript {
        events: vec![NormalizedAgentEvent::ContextUsageUpdated {
            used_tokens: usage.used_tokens,
            window_tokens: usage.window_tokens,
        }],
        hold_until_cancel: true,
        ..Default::default()
    });
    let response = rig.send("context-usage-live", "measure context").await;
    assert_eq!(response.status, CommandStatus::Accepted, "{response:?}");
    let turn_id = response.data["turn_id"]
        .as_str()
        .expect("turn id")
        .to_owned();

    let storage = rig.storage.clone();
    let tid = rig.tid.clone();
    let expected_usage = usage.clone();
    assert!(
        wait_until(move || {
            let storage = storage.clone();
            let tid = tid.clone();
            let expected_usage = expected_usage.clone();
            async move {
                storage
                    .get_thread(&tid)
                    .await
                    .ok()
                    .flatten()
                    .and_then(|thread| thread.context_usage)
                    == Some(expected_usage)
            }
        })
        .await,
        "context usage must persist while the turn is still running"
    );

    let payloads = committed_payloads(&rig.storage, &rig.tid, "thread_updated").await;
    assert!(
        payloads.iter().any(|event| {
            event["thread"]["status"] == json!("working")
                && event["thread"]["context_usage"]
                    == json!({ "used_tokens": 12000, "window_tokens": 200000 })
        }),
        "a live thread_updated must carry the reported context usage: {payloads:?}"
    );

    let snapshot = rig
        .handle
        .subscribe_thread(&rig.tid, 0)
        .await
        .expect("subscribe snapshot");
    assert_eq!(snapshot.thread.context_usage, Some(usage));

    let cancelled = rig
        .submit(
            "context-usage-cancel",
            Command::TurnCancel {
                thread_id: rig.tid.clone(),
                turn_id: turn_id.clone(),
                hold_queue: false,
            },
        )
        .await;
    assert_eq!(cancelled.status, CommandStatus::Accepted, "{cancelled:?}");
    assert!(rig.status(&turn_id, TurnStatus::Cancelled).await);
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn repeated_identical_context_usage_is_skipped() {
    let rig = Rig::new(
        caps(true, true, true),
        Some(MockTurnScript {
            events: vec![
                NormalizedAgentEvent::ContextUsageUpdated {
                    used_tokens: 1_000,
                    window_tokens: 100_000,
                },
                NormalizedAgentEvent::ContextUsageUpdated {
                    used_tokens: 1_000,
                    window_tokens: 100_000,
                },
            ],
            ..Default::default()
        }),
    )
    .await;
    let response = rig.send("context-usage-duplicate", "measure twice").await;
    assert_eq!(response.status, CommandStatus::Accepted, "{response:?}");
    let turn_id = response.data["turn_id"]
        .as_str()
        .expect("turn id")
        .to_owned();
    assert!(rig.status(&turn_id, TurnStatus::Completed).await);

    let payloads = committed_payloads(&rig.storage, &rig.tid, "thread_updated").await;
    let working_updates = payloads
        .iter()
        .filter(|event| {
            event["thread"]["status"] == json!("working")
                && event["thread"]["context_usage"]
                    == json!({ "used_tokens": 1000, "window_tokens": 100000 })
        })
        .count();
    assert_eq!(
        working_updates, 1,
        "an unchanged context usage must not broadcast again: {payloads:?}"
    );
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn zero_window_context_usage_is_ignored() {
    let rig = Rig::new(
        caps(true, true, true),
        Some(MockTurnScript {
            events: vec![NormalizedAgentEvent::ContextUsageUpdated {
                used_tokens: 500,
                window_tokens: 0,
            }],
            ..Default::default()
        }),
    )
    .await;
    let response = rig.send("context-usage-zero-window", "no window").await;
    assert_eq!(response.status, CommandStatus::Accepted, "{response:?}");
    let turn_id = response.data["turn_id"]
        .as_str()
        .expect("turn id")
        .to_owned();
    assert!(rig.status(&turn_id, TurnStatus::Completed).await);

    let thread = rig
        .storage
        .get_thread(&rig.tid)
        .await
        .expect("thread lookup")
        .expect("thread exists");
    assert_eq!(thread.context_usage, None);
    let payloads = committed_payloads(&rig.storage, &rig.tid, "thread_updated").await;
    assert!(
        payloads
            .iter()
            .all(|event| event["thread"]["context_usage"].is_null()),
        "a zero window must not persist or broadcast context usage: {payloads:?}"
    );
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn successful_compaction_lowers_used_tokens_and_failed_compaction_keeps_it() {
    let rig = Rig::new(
        caps(true, true, true),
        Some(MockTurnScript {
            events: vec![
                NormalizedAgentEvent::ContextUsageUpdated {
                    used_tokens: 150_000,
                    window_tokens: 200_000,
                },
                NormalizedAgentEvent::ContextCompacted {
                    before_tokens: Some(150_000),
                    after_tokens: Some(30_000),
                    failed: false,
                    reason: None,
                },
                NormalizedAgentEvent::ContextCompacted {
                    before_tokens: Some(30_000),
                    after_tokens: Some(5_000),
                    failed: true,
                    reason: Some("summary model unavailable".to_owned()),
                },
            ],
            ..Default::default()
        }),
    )
    .await;
    let response = rig.send("context-usage-compact", "compact").await;
    assert_eq!(response.status, CommandStatus::Accepted, "{response:?}");
    let turn_id = response.data["turn_id"]
        .as_str()
        .expect("turn id")
        .to_owned();
    assert!(rig.status(&turn_id, TurnStatus::Completed).await);

    let thread = rig
        .storage
        .get_thread(&rig.tid)
        .await
        .expect("thread lookup")
        .expect("thread exists");
    assert_eq!(
        thread.context_usage,
        Some(ContextUsage {
            used_tokens: 30_000,
            window_tokens: 200_000,
        }),
        "successful compaction lowers used tokens and keeps the window; a failed one leaves it"
    );

    let activities = committed_payloads(&rig.storage, &rig.tid, "activity").await;
    assert_eq!(
        activities
            .iter()
            .filter(|event| event["activity"]["kind"] == json!("context_compaction"))
            .count(),
        2,
        "both compaction dividers must stay in the timeline"
    );
    let updates = committed_payloads(&rig.storage, &rig.tid, "thread_updated").await;
    assert!(updates.iter().any(|event| {
        event["thread"]["context_usage"] == json!({ "used_tokens": 30000, "window_tokens": 200000 })
    }));
    assert!(
        updates
            .iter()
            .all(|event| event["thread"]["context_usage"]["used_tokens"] != json!(5000)),
        "a failed compaction must not lower context usage: {updates:?}"
    );
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn compaction_without_existing_context_usage_leaves_it_absent() {
    let rig = Rig::new(
        caps(true, true, true),
        Some(MockTurnScript {
            events: vec![NormalizedAgentEvent::ContextCompacted {
                before_tokens: None,
                after_tokens: Some(1_000),
                failed: false,
                reason: None,
            }],
            ..Default::default()
        }),
    )
    .await;
    let response = rig.send("context-usage-compact-absent", "compact").await;
    assert_eq!(response.status, CommandStatus::Accepted, "{response:?}");
    let turn_id = response.data["turn_id"]
        .as_str()
        .expect("turn id")
        .to_owned();
    assert!(rig.status(&turn_id, TurnStatus::Completed).await);

    let thread = rig
        .storage
        .get_thread(&rig.tid)
        .await
        .expect("thread lookup")
        .expect("thread exists");
    assert_eq!(thread.context_usage, None);
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn switching_model_clears_context_usage() {
    let rig = Rig::new(
        caps(true, true, true),
        Some(MockTurnScript {
            events: vec![NormalizedAgentEvent::ContextUsageUpdated {
                used_tokens: 12_000,
                window_tokens: 200_000,
            }],
            ..Default::default()
        }),
    )
    .await;
    let first = rig.send("model-switch-first", "first").await;
    assert_eq!(first.status, CommandStatus::Accepted, "{first:?}");
    let first_turn = first.data["turn_id"].as_str().expect("turn id").to_owned();
    assert!(rig.status(&first_turn, TurnStatus::Completed).await);
    assert_eq!(
        rig.storage
            .get_thread(&rig.tid)
            .await
            .expect("thread lookup")
            .expect("thread exists")
            .context_usage,
        Some(ContextUsage {
            used_tokens: 12_000,
            window_tokens: 200_000,
        })
    );

    let switched = rig
        .submit(
            "model-switch-second",
            Command::MessageSubmit(MessageSubmitParams {
                thread_id: rig.tid.clone(),
                message: UserMessage {
                    text: "second".to_owned(),
                    attachments: vec![],
                },
                dispatch_mode: DispatchMode::StartImmediately,
                delivery_intent: DeliveryIntent::Auto,
                provider: None,
                model: Some("model-b".to_owned()),
                reasoning_effort: None,
                permission_mode: None,
                interaction_mode: None,
            }),
        )
        .await;
    assert_eq!(switched.status, CommandStatus::Accepted, "{switched:?}");
    let second_turn = switched.data["turn_id"]
        .as_str()
        .expect("turn id")
        .to_owned();
    assert!(rig.status(&second_turn, TurnStatus::Completed).await);

    let after = rig
        .storage
        .get_thread(&rig.tid)
        .await
        .expect("thread lookup")
        .expect("thread exists");
    assert_eq!(after.model, "model-b");
    assert_eq!(after.context_usage, None);
    let snapshot = rig
        .handle
        .subscribe_thread(&rig.tid, 0)
        .await
        .expect("subscribe snapshot");
    assert_eq!(snapshot.thread.context_usage, None);
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn switching_provider_clears_context_usage_without_a_session() {
    let dir = tempfile::tempdir().expect("temp dir");
    let alpha = Arc::new(MockProvider::new("alpha", caps(true, true, true)));
    let beta = Arc::new(MockProvider::new("beta", caps(true, true, true)));
    alpha.queue_turn(MockTurnScript {
        events: vec![NormalizedAgentEvent::ContextUsageUpdated {
            used_tokens: 9_000,
            window_tokens: 100_000,
        }],
        ..Default::default()
    });
    let (storage, handle) = runtime(dir.path(), vec![alpha, beta]).await;
    let pid = project(&storage).await;
    let tid = create_thread(
        &handle,
        "provider-context-create",
        &pid,
        "alpha",
        PermissionMode::Supervised,
        InteractionMode::Normal,
    )
    .await;
    let first = handle
        .submit(envelope(
            "provider-context-first",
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
    assert_eq!(first.status, CommandStatus::Accepted, "{first:?}");
    let first_turn = first.data["turn_id"].as_str().expect("turn id").to_owned();
    let storage_done = storage.clone();
    let first_id = first_turn.clone();
    assert!(
        wait_until(move || {
            let storage = storage_done.clone();
            let turn_id = first_id.clone();
            async move { turn_status(&storage, &turn_id).await == Some(TurnStatus::Completed) }
        })
        .await
    );
    assert_eq!(
        storage
            .get_thread(&tid)
            .await
            .expect("thread lookup")
            .expect("thread exists")
            .context_usage,
        Some(ContextUsage {
            used_tokens: 9_000,
            window_tokens: 100_000,
        })
    );
    // The clearing must not depend on an existing provider session being dropped.
    storage
        .execute_write(&format!(
            "UPDATE proj_threads SET provider_session_id = NULL WHERE thread_id = '{}'",
            tid.replace('\'', "''")
        ))
        .await
        .expect("clear provider session");

    let switched = handle
        .submit(envelope(
            "provider-context-second",
            message(
                &tid,
                "second",
                DispatchMode::StartImmediately,
                DeliveryIntent::Auto,
                Some("beta"),
                None,
                None,
            ),
        ))
        .await
        .expect("switch submit");
    assert_eq!(switched.status, CommandStatus::Accepted, "{switched:?}");
    let second_turn = switched.data["turn_id"]
        .as_str()
        .expect("turn id")
        .to_owned();
    let storage_done = storage.clone();
    let second_id = second_turn.clone();
    assert!(
        wait_until(move || {
            let storage = storage_done.clone();
            let turn_id = second_id.clone();
            async move { turn_status(&storage, &turn_id).await == Some(TurnStatus::Completed) }
        })
        .await
    );

    let after = storage
        .get_thread(&tid)
        .await
        .expect("thread lookup")
        .expect("thread exists");
    assert_eq!(after.provider, "beta");
    assert_eq!(after.context_usage, None);
    let snapshot = handle
        .subscribe_thread(&tid, 0)
        .await
        .expect("subscribe snapshot");
    assert_eq!(snapshot.thread.context_usage, None);
    handle.shutdown().await;
}

#[tokio::test]
async fn thread_fork_does_not_copy_context_usage() {
    let rig = Rig::new(fork_caps(), None).await;
    let first = rig.send("fork-context-start", "hello").await;
    assert_eq!(first.status, CommandStatus::Accepted, "{first:?}");
    let first_turn = first.data["turn_id"].as_str().expect("turn id").to_owned();
    assert!(rig.status(&first_turn, TurnStatus::Completed).await);
    rig.storage
        .execute_write(&format!(
            "UPDATE proj_threads SET context_usage_json = '{}' WHERE thread_id = '{}'",
            json!({ "used_tokens": 4000, "window_tokens": 100000 }).to_string(),
            rig.tid.replace('\'', "''")
        ))
        .await
        .expect("seed source context usage");

    let response = rig
        .submit("fork-context", thread_fork_command(&rig.tid))
        .await;
    assert_eq!(response.status, CommandStatus::Accepted, "{response:?}");
    let new_thread_id = response.data["thread_id"]
        .as_str()
        .expect("fork result thread id")
        .to_owned();
    let new_thread = rig
        .storage
        .get_thread(&new_thread_id)
        .await
        .expect("forked thread lookup")
        .expect("forked thread exists");
    assert_eq!(new_thread.context_usage, None);
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn stale_context_usage_from_replaced_turn_is_ignored_after_model_switch() {
    let dir = tempfile::tempdir().expect("temp dir");
    let storage = open_storage(dir.path()).await;
    let provider = DrivingProvider::new(caps(false, true, true));
    provider.queue_turn(MockTurnScript {
        hold_until_cancel: true,
        ..Default::default()
    });
    let registry: Arc<dyn ProviderRegistry> = Arc::new(DrivingRegistry {
        provider: provider.clone(),
    });
    let handle = Runtime::spawn(
        storage.clone(),
        registry,
        BlobStore::new(dir.path().join("blobs")),
        RuntimeConfig::default(),
    )
    .await
    .expect("runtime should spawn");
    let pid = project(&storage).await;
    let tid = create_thread(
        &handle,
        "stale-usage-create",
        &pid,
        "codex",
        PermissionMode::Supervised,
        InteractionMode::Normal,
    )
    .await;
    let first = handle
        .submit(envelope(
            "stale-usage-first",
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
    assert_eq!(first.status, CommandStatus::Accepted, "{first:?}");
    let first_turn = first.data["turn_id"].as_str().expect("turn id").to_owned();
    let storage_running = storage.clone();
    let turn_running = first_turn.clone();
    assert!(
        wait_until(move || {
            let storage = storage_running.clone();
            let turn_id = turn_running.clone();
            async move { turn_status(&storage, &turn_id).await == Some(TurnStatus::Running) }
        })
        .await,
        "the first turn must be running before the switch"
    );
    let baseline = ContextUsage {
        used_tokens: 1_000,
        window_tokens: 100_000,
    };
    provider
        .emit(NormalizedAgentEvent::ContextUsageUpdated {
            used_tokens: baseline.used_tokens,
            window_tokens: baseline.window_tokens,
        })
        .await;
    let storage_baseline = storage.clone();
    let tid_baseline = tid.clone();
    let expected_baseline = baseline.clone();
    assert!(
        wait_until(move || {
            let storage = storage_baseline.clone();
            let tid = tid_baseline.clone();
            let expected = expected_baseline.clone();
            async move {
                storage
                    .get_thread(&tid)
                    .await
                    .ok()
                    .flatten()
                    .and_then(|thread| thread.context_usage)
                    == Some(expected)
            }
        })
        .await,
        "the old turn usage must persist before the switch"
    );

    let switched = handle
        .submit(envelope(
            "stale-usage-switch",
            Command::MessageSubmit(MessageSubmitParams {
                thread_id: tid.clone(),
                message: UserMessage {
                    text: "second".to_owned(),
                    attachments: vec![],
                },
                dispatch_mode: DispatchMode::StartImmediately,
                delivery_intent: DeliveryIntent::Auto,
                provider: None,
                model: Some("model-b".to_owned()),
                reasoning_effort: None,
                permission_mode: None,
                interaction_mode: None,
            }),
        ))
        .await
        .expect("switch submit");
    assert_eq!(switched.status, CommandStatus::Accepted, "{switched:?}");
    assert_eq!(switched.data["dispatch"], "queue_after_active");
    let after_switch = storage
        .get_thread(&tid)
        .await
        .expect("thread lookup")
        .expect("thread exists");
    assert_eq!(after_switch.model, "model-b");
    assert_eq!(after_switch.context_usage, None);

    provider
        .emit(NormalizedAgentEvent::ContextUsageUpdated {
            used_tokens: 77_777,
            window_tokens: 100_000,
        })
        .await;
    provider
        .emit(NormalizedAgentEvent::ContextCompacted {
            before_tokens: Some(1_000),
            after_tokens: Some(42),
            failed: false,
            reason: None,
        })
        .await;
    provider
        .emit(NormalizedAgentEvent::TitleSuggested {
            title: "stale-usage-fence".to_owned(),
        })
        .await;
    let storage_fence = storage.clone();
    let tid_fence = tid.clone();
    assert!(
        wait_until(move || {
            let storage = storage_fence.clone();
            let tid = tid_fence.clone();
            async move {
                storage
                    .get_thread(&tid)
                    .await
                    .ok()
                    .flatten()
                    .is_some_and(|thread| thread.title == "stale-usage-fence")
            }
        })
        .await,
        "the title fence must commit after the stale events were handled"
    );
    let after_stale = storage
        .get_thread(&tid)
        .await
        .expect("thread lookup")
        .expect("thread exists");
    assert_eq!(after_stale.context_usage, None);
    let payloads = committed_payloads(&storage, &tid, "thread_updated").await;
    assert!(
        payloads
            .iter()
            .all(|event| event["thread"]["context_usage"]["used_tokens"] != json!(77777)),
        "a stale turn usage must never be persisted or broadcast: {payloads:?}"
    );

    let cancelled = handle
        .submit(envelope(
            "stale-usage-cancel",
            Command::TurnCancel {
                thread_id: tid.clone(),
                turn_id: first_turn.clone(),
                hold_queue: false,
            },
        ))
        .await
        .expect("cancel");
    assert_eq!(cancelled.status, CommandStatus::Accepted, "{cancelled:?}");
    handle.shutdown().await;
}

#[tokio::test]
async fn auto_dequeue_across_models_clears_stale_context_usage() {
    let rig = Rig::new(
        caps(true, true, true),
        Some(MockTurnScript {
            events: vec![NormalizedAgentEvent::ContextUsageUpdated {
                used_tokens: 9_000,
                window_tokens: 100_000,
            }],
            ..Default::default()
        }),
    )
    .await;
    sqlx::query(
        "INSERT INTO proj_turns \
         (turn_id, thread_id, ordinal, status, queue_position, provider, model, \
          user_message_json, created_at) \
         VALUES ('queued-model-b', ?, 1, 'queued', 0, 'codex', 'model-b', \
          '{\"text\":\"queued\",\"attachments\":[]}', ?)",
    )
    .bind(&rig.tid)
    .bind(now_ms())
    .execute(rig.storage.write_pool())
    .await
    .expect("seed a queued model switch");

    let first = rig.send("auto-dequeue-first", "first").await;
    assert_eq!(first.status, CommandStatus::Accepted, "{first:?}");
    let first_turn = first.data["turn_id"].as_str().expect("turn id").to_owned();
    assert!(rig.status(&first_turn, TurnStatus::Completed).await);
    assert!(
        wait_until(|| {
            let storage = rig.storage.clone();
            async move {
                turn_status(&storage, "queued-model-b").await == Some(TurnStatus::Completed)
            }
        })
        .await,
        "the queued model-b turn must dispatch through auto_dequeue"
    );

    let thread = rig
        .storage
        .get_thread(&rig.tid)
        .await
        .expect("thread lookup")
        .expect("thread exists");
    assert_eq!(thread.model, "model-b");
    assert_eq!(
        thread.context_usage, None,
        "auto_dequeue across a model switch must clear the old context usage"
    );
    let payloads = committed_payloads(&rig.storage, &rig.tid, "thread_updated").await;
    assert!(
        payloads.iter().any(|event| {
            event["thread"]["status"] == json!("preparing")
                && event["thread"]["model"] == json!("model-b")
                && event["thread"]["context_usage"].is_null()
        }),
        "the auto_dequeue thread_updated must project the cleared context usage: {payloads:?}"
    );
    rig.handle.shutdown().await;
}

// ---------------------------------------------------------------------------
// Current-state thread fork (AC-028/AC-029). The new command is decoded through JSON so the
// assertions observe the public wire contract rather than a compile-time private type.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn thread_fork_copies_completed_conversation_and_publishes_source_divider() {
    let rig = Rig::new(fork_caps(), None).await;
    let first = rig.send("fork-source-turn", "hello").await;
    assert_eq!(first.status, CommandStatus::Accepted, "{first:?}");
    let first_turn = first.data["turn_id"].as_str().expect("turn id").to_owned();
    assert!(rig.status(&first_turn, TurnStatus::Completed).await);

    let source = rig
        .storage
        .get_thread(&rig.tid)
        .await
        .expect("source thread")
        .expect("source thread exists");
    let source_session = source
        .provider_session_id
        .clone()
        .expect("a completed turn records a provider session");

    rig.storage
        .insert_attachment(
            "att-fork",
            Some(&rig.tid),
            &"a".repeat(64),
            "notes.txt",
            "text/plain",
            12,
            now_ms(),
        )
        .await
        .expect("seed source attachment");
    rig.storage
        .execute_write(&format!(
            "UPDATE proj_turns SET user_message_json = \
             '{{\"text\":\"hello\",\"attachments\":[\"att-fork\"]}}' WHERE turn_id = '{}'",
            first_turn.replace('\'', "''")
        ))
        .await
        .expect("bind the attachment to the completed turn");

    let threads_before = thread_count(&rig.storage, &rig.pid).await;
    let response = rig.submit("fork-1", thread_fork_command(&rig.tid)).await;
    assert_eq!(response.status, CommandStatus::Accepted, "{response:?}");
    let new_thread_id = response.data["thread_id"]
        .as_str()
        .expect("the fork result carries the new thread id")
        .to_owned();
    assert_ne!(new_thread_id, rig.tid);
    assert_eq!(
        thread_count(&rig.storage, &rig.pid).await,
        threads_before + 1,
        "a successful fork commits exactly one new thread"
    );

    let new_thread = rig
        .storage
        .get_thread(&new_thread_id)
        .await
        .expect("forked thread")
        .expect("forked thread exists");
    assert_eq!(new_thread.project_id, rig.pid);
    assert_eq!(new_thread.workspace_id, source.workspace_id);
    let expected_forked_session = format!("{source_session}-fork");
    assert_eq!(
        new_thread.provider_session_id.as_deref(),
        Some(expected_forked_session.as_str()),
        "the adapter's forked session must be stored"
    );
    let new_value = serde_json::to_value(&new_thread).expect("forked thread serializes");
    assert_eq!(
        new_value["forked_from_thread_id"],
        json!(rig.tid),
        "the forked thread must record its source link: {new_value}"
    );

    let source_turns: Vec<_> = rig
        .storage
        .list_turns(&rig.tid)
        .await
        .expect("source turns")
        .into_iter()
        .filter(|turn| turn.status == TurnStatus::Completed)
        .collect();
    let copied_turns = rig
        .storage
        .list_turns(&new_thread_id)
        .await
        .expect("forked turns");
    assert_eq!(copied_turns.len(), source_turns.len());
    for (source_turn, copied) in source_turns.iter().zip(copied_turns.iter()) {
        // The prompt text is copied, but attachments become target-owned rows, so the
        // copied message carries different attachment identifiers.
        assert_eq!(copied.user_message.text, source_turn.user_message.text);
        assert_eq!(copied.assistant_message, source_turn.assistant_message);
        assert_eq!(copied.reasoning_summary, source_turn.reasoning_summary);
        assert_eq!(copied.provider, source_turn.provider);
        assert_eq!(copied.model, source_turn.model);
        assert_eq!(copied.tool_calls, source_turn.tool_calls);
    }

    let source_attachments = rig
        .storage
        .list_attachments(&rig.tid)
        .await
        .expect("source attachments");
    assert_eq!(
        source_attachments.len(),
        1,
        "forking must not change the source thread's attachment rows"
    );
    assert_eq!(source_attachments[0].attachment_id, "att-fork");
    assert_eq!(
        source_attachments[0].thread_id.as_deref(),
        Some(rig.tid.as_str())
    );

    let copied_turn = copied_turns.first().expect("one copied turn");
    assert_eq!(copied_turn.user_message.attachments.len(), 1);
    let copied_attachment_id = copied_turn.user_message.attachments[0].clone();
    assert_ne!(
        copied_attachment_id, "att-fork",
        "a copied turn must reference a target-owned attachment row"
    );

    let copied_attachments = rig
        .storage
        .list_attachments(&new_thread_id)
        .await
        .expect("forked attachments");
    assert_eq!(copied_attachments.len(), 1);
    assert_eq!(copied_attachments[0].attachment_id, copied_attachment_id);
    assert_eq!(copied_attachments[0].sha256, "a".repeat(64));
    assert_eq!(copied_attachments[0].filename, "notes.txt");
    assert_eq!(
        copied_attachments[0].thread_id.as_deref(),
        Some(new_thread_id.as_str())
    );

    let activities = committed_payloads(&rig.storage, &rig.tid, "activity").await;
    let divider = activities
        .iter()
        .find(|event| event["activity"]["kind"] == json!("fork"))
        .unwrap_or_else(|| panic!("source fork divider missing: {activities:?}"));
    assert_eq!(
        divider["activity"]["payload"]["target_thread_id"],
        json!(new_thread_id),
        "the source divider must open the fork"
    );
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn thread_fork_keeps_source_attachments_and_copies_them_for_the_target() {
    const SOURCE_ATTACHMENT: &str = "att-retained";
    const SHA: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

    let rig = Rig::new(fork_caps(), None).await;
    let first = rig.send("fork-attach-turn", "hello").await;
    assert_eq!(first.status, CommandStatus::Accepted, "{first:?}");
    let first_turn = first.data["turn_id"].as_str().expect("turn id").to_owned();
    assert!(rig.status(&first_turn, TurnStatus::Completed).await);

    rig.storage
        .insert_attachment(
            SOURCE_ATTACHMENT,
            Some(&rig.tid),
            SHA,
            "diagram.png",
            "image/png",
            42,
            now_ms(),
        )
        .await
        .expect("seed source attachment");
    rig.storage
        .execute_write(&format!(
            "UPDATE proj_turns SET user_message_json = \
             '{{\"text\":\"hello\",\"attachments\":[\"{SOURCE_ATTACHMENT}\"]}}' \
             WHERE turn_id = '{}'",
            first_turn.replace('\'', "''")
        ))
        .await
        .expect("bind the attachment to the completed turn");

    let response = rig
        .submit("fork-attachment", thread_fork_command(&rig.tid))
        .await;
    assert_eq!(response.status, CommandStatus::Accepted, "{response:?}");
    let target_thread_id = response.data["thread_id"]
        .as_str()
        .expect("fork result thread id")
        .to_owned();

    // The source keeps its own attachment row and reference after the fork.
    let source_attachments = rig
        .storage
        .list_attachments(&rig.tid)
        .await
        .expect("source attachments");
    assert_eq!(
        source_attachments.len(),
        1,
        "forking must not remove the source thread's attachment rows"
    );
    assert_eq!(source_attachments[0].attachment_id, SOURCE_ATTACHMENT);
    assert_eq!(
        source_attachments[0].thread_id.as_deref(),
        Some(rig.tid.as_str())
    );
    let source_turn = rig
        .storage
        .get_turn(&first_turn)
        .await
        .expect("source turn")
        .expect("source turn exists");
    assert_eq!(
        source_turn.user_message.attachments,
        vec![SOURCE_ATTACHMENT.to_owned()],
        "the source turn keeps pointing at its own attachment"
    );

    // The target carries a loadable copy with the same blob and metadata.
    let target_attachments = rig
        .storage
        .list_attachments(&target_thread_id)
        .await
        .expect("target attachments");
    assert_eq!(
        target_attachments.len(),
        1,
        "the fork must copy the attachment into the target thread"
    );
    let target_attachment = &target_attachments[0];
    assert_ne!(
        target_attachment.attachment_id, SOURCE_ATTACHMENT,
        "a copied attachment needs its own row identifier"
    );
    assert_eq!(
        target_attachment.thread_id.as_deref(),
        Some(target_thread_id.as_str())
    );
    assert_eq!(target_attachment.sha256, SHA, "the blob digest is shared");
    assert_eq!(target_attachment.filename, "diagram.png");
    assert_eq!(target_attachment.mime_type, "image/png");
    assert_eq!(target_attachment.size_bytes, 42);

    // The copy is loadable through the public attachment lookup.
    let loaded = rig
        .storage
        .get_attachment(&target_attachment.attachment_id)
        .await
        .expect("target attachment lookup")
        .expect("the copied attachment is loadable");
    assert_eq!(loaded.sha256, SHA);
    assert_eq!(loaded.thread_id.as_deref(), Some(target_thread_id.as_str()));
    assert!(
        rig.storage
            .resolve_attachments(
                &target_thread_id,
                std::slice::from_ref(&loaded.attachment_id),
            )
            .await
            .expect("the target thread resolves its copy")
            .len()
            == 1,
        "the provider path resolves the copied attachment for the target thread"
    );

    // Every copied turn references the target's attachment identifier, not the source row.
    let copied_turn = rig
        .storage
        .list_turns(&target_thread_id)
        .await
        .expect("forked turns")
        .into_iter()
        .next()
        .expect("one copied turn");
    assert_eq!(
        copied_turn.user_message.attachments,
        vec![loaded.attachment_id],
        "copied turns must reference the target's attachment row"
    );
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn thread_fork_without_a_provider_session_copies_the_conversation() {
    let rig = Rig::new(fork_caps(), None).await;
    let first = rig.send("fork-no-session-start", "hello").await;
    assert_eq!(first.status, CommandStatus::Accepted, "{first:?}");
    let first_turn = first.data["turn_id"].as_str().expect("turn id").to_owned();
    assert!(rig.status(&first_turn, TurnStatus::Completed).await);
    rig.storage
        .execute_write(&format!(
            "UPDATE proj_threads SET provider_session_id = NULL WHERE thread_id = '{}'",
            rig.tid.replace('\'', "''")
        ))
        .await
        .expect("clear the provider session");

    let response = rig
        .submit("fork-no-session", thread_fork_command(&rig.tid))
        .await;
    assert_eq!(response.status, CommandStatus::Accepted, "{response:?}");
    let new_thread_id = response.data["thread_id"]
        .as_str()
        .expect("fork result thread id")
        .to_owned();
    let new_thread = rig
        .storage
        .get_thread(&new_thread_id)
        .await
        .expect("forked thread")
        .expect("forked thread exists");
    assert_eq!(
        new_thread.provider_session_id, None,
        "without a source session no provider session can be forked"
    );
    assert_eq!(
        rig.storage
            .list_turns(&new_thread_id)
            .await
            .expect("forked turns")
            .len(),
        1,
        "the conversation copy still succeeds"
    );
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn thread_fork_refuses_worktree_and_non_forkable_sources_without_rows() {
    let non_forkable = Rig::new(caps(true, true, true), None).await;
    let before_threads = thread_count(&non_forkable.storage, &non_forkable.pid).await;
    let before_turns = turn_count(&non_forkable.storage, &non_forkable.tid).await;
    let before_activities = activity_count(&non_forkable.storage, &non_forkable.tid).await;
    let response = non_forkable
        .submit("fork-unsupported", thread_fork_command(&non_forkable.tid))
        .await;
    assert!(
        is_fork_refusal(&response),
        "a provider without fork support must refuse: {response:?}"
    );
    assert_eq!(
        thread_count(&non_forkable.storage, &non_forkable.pid).await,
        before_threads
    );
    assert_eq!(
        turn_count(&non_forkable.storage, &non_forkable.tid).await,
        before_turns
    );
    assert_eq!(
        activity_count(&non_forkable.storage, &non_forkable.tid).await,
        before_activities
    );
    non_forkable.handle.shutdown().await;

    let worktree = Rig::new(fork_caps(), None).await;
    let thread = worktree
        .storage
        .get_thread(&worktree.tid)
        .await
        .expect("worktree thread")
        .expect("thread exists");
    worktree
        .storage
        .execute_write(&format!(
            "UPDATE proj_workspaces SET kind = 'worktree' WHERE workspace_id = '{}'",
            thread.workspace_id.replace('\'', "''")
        ))
        .await
        .expect("mark the source workspace isolated");
    let before_threads = thread_count(&worktree.storage, &worktree.pid).await;
    let response = worktree
        .submit("fork-worktree", thread_fork_command(&worktree.tid))
        .await;
    assert!(
        is_fork_refusal(&response),
        "an isolated worktree source must refuse: {response:?}"
    );
    assert_eq!(
        thread_count(&worktree.storage, &worktree.pid).await,
        before_threads,
        "a refused worktree fork writes no target thread"
    );
    worktree.handle.shutdown().await;
}

#[tokio::test]
async fn thread_fork_refuses_running_queued_and_approval_waiting_sources() {
    let running = Rig::new(fork_caps(), Some(gated())).await;
    let response = running.send("fork-running-start", "hold").await;
    assert_eq!(response.status, CommandStatus::Accepted, "{response:?}");
    let running_turn = response.data["turn_id"]
        .as_str()
        .expect("turn id")
        .to_owned();
    assert!(running.started(&running_turn).await);
    let before_threads = thread_count(&running.storage, &running.pid).await;
    let refused = running
        .submit("fork-running", thread_fork_command(&running.tid))
        .await;
    assert!(
        is_fork_refusal(&refused),
        "a running source must refuse: {refused:?}"
    );
    assert_eq!(
        thread_count(&running.storage, &running.pid).await,
        before_threads
    );
    running.handle.shutdown().await;

    let queued = Rig::new(fork_caps(), None).await;
    sqlx::query(
        "INSERT INTO proj_turns \
         (turn_id, thread_id, ordinal, status, queue_position, provider, model, \
          user_message_json, created_at) \
         VALUES ('fork-queued-turn', ?, 1, 'queued', 0, 'codex', 'model-a', \
          '{\"text\":\"queued\",\"attachments\":[]}', ?)",
    )
    .bind(&queued.tid)
    .bind(now_ms())
    .execute(queued.storage.write_pool())
    .await
    .expect("seed a queued turn");
    let refused = queued
        .submit("fork-queued", thread_fork_command(&queued.tid))
        .await;
    assert!(
        is_fork_refusal(&refused),
        "a queued source must refuse: {refused:?}"
    );
    queued.handle.shutdown().await;

    let waiting = Rig::new(
        fork_caps(),
        Some(MockTurnScript {
            events: vec![NormalizedAgentEvent::ApprovalRequested {
                request_id: "fork-approval".to_owned(),
                kind: ApprovalKind::ToolApproval,
                request: ApprovalRequest {
                    tool_name: Some("shell".to_owned()),
                    command: Some("ls".to_owned()),
                    payload: json!({}),
                },
            }],
            await_approval: true,
            ..Default::default()
        }),
    )
    .await;
    let response = waiting.send("fork-waiting-start", "approve").await;
    assert_eq!(response.status, CommandStatus::Accepted, "{response:?}");
    let waiting_turn = response.data["turn_id"]
        .as_str()
        .expect("turn id")
        .to_owned();
    let _approval = wait_for_pending(&waiting.storage, &waiting.tid).await;
    assert!(waiting.started(&waiting_turn).await);
    let before_threads = thread_count(&waiting.storage, &waiting.pid).await;
    let refused = waiting
        .submit("fork-waiting", thread_fork_command(&waiting.tid))
        .await;
    assert!(
        is_fork_refusal(&refused),
        "an approval-waiting source must refuse: {refused:?}"
    );
    assert_eq!(
        thread_count(&waiting.storage, &waiting.pid).await,
        before_threads
    );
    waiting.handle.shutdown().await;
}

// Portable Handoff, fast-model titles and commit-message generation (AC-016/AC-017).

// Hidden "No Project" space: each new thread gets its own loose folder even when it explicitly
// asks for a worktree, and a completed turn must skip checkpoints and pull-request sync entirely.
#[tokio::test]
async fn hidden_space_thread_gets_a_loose_workspace_and_skips_checkpoints_and_pr_sync() {
    let dir = tempfile::tempdir().expect("temp dir");
    let data_dir = dir.path().join("db");
    let storage = open_storage(&data_dir).await;
    let space = storage
        .ensure_no_project_space()
        .await
        .expect("hidden space");
    assert_eq!(space.project_id, NO_PROJECT_ID);
    let mains = storage
        .list_workspaces(NO_PROJECT_ID)
        .await
        .expect("hidden workspaces");
    assert_eq!(
        mains.len(),
        1,
        "hidden space starts with one main workspace"
    );
    let main_ws = &mains[0];
    assert_eq!(
        main_ws.worktree_path, space.root_path,
        "the initial main workspace is the loose root"
    );

    let provider = Arc::new(MockProvider::new("codex", caps(true, true, true)));
    let registry: Arc<dyn ProviderRegistry> = Arc::new(MockRegistry::new(vec![provider]));
    let handle = Runtime::spawn_with_ports(
        storage.clone(),
        registry,
        BlobStore::new(dir.path().join("blobs")),
        fast_runtime_config(),
        RuntimePorts::default(),
    )
    .await
    .expect("runtime with default ports");

    let response = handle
        .submit(envelope(
            "hidden-thread-create",
            Command::ThreadCreate(ThreadCreateParams {
                project_id: NO_PROJECT_ID.to_owned(),
                title: "Scratch".to_owned(),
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
        .expect("submit hidden thread create");
    assert_eq!(response.status, CommandStatus::Accepted, "{response:?}");
    let tid = response.data["thread_id"]
        .as_str()
        .expect("thread id")
        .to_owned();
    let thread = storage
        .get_thread(&tid)
        .await
        .expect("get hidden thread")
        .expect("hidden thread persisted");
    assert_ne!(
        thread.workspace_id, main_ws.workspace_id,
        "a new hidden thread must not share the loose root workspace"
    );
    let workspaces = storage
        .list_workspaces(NO_PROJECT_ID)
        .await
        .expect("workspaces after create");
    assert_eq!(
        workspaces.len(),
        2,
        "the hidden thread adds one loose workspace row"
    );
    let loose_workspace = workspaces
        .iter()
        .find(|workspace| workspace.workspace_id == thread.workspace_id)
        .expect("the thread's loose workspace");
    let expected = data_dir.join("loose").join(&tid);
    assert_eq!(
        loose_workspace.worktree_path,
        expected.to_string_lossy(),
        "the thread workspace is its own loose folder"
    );
    assert!(
        expected.is_dir(),
        "the thread's loose folder must be created"
    );
    assert_eq!(
        loose_workspace.kind,
        braid_protocol::domain::WorkspaceKind::Main,
        "a No Project folder is a main workspace, not a Git worktree"
    );
    assert!(
        workspaces
            .iter()
            .all(|workspace| workspace.kind != braid_protocol::domain::WorkspaceKind::Worktree),
        "no worktree workspace row may be created for the hidden space"
    );

    let second_response = handle
        .submit(envelope(
            "hidden-thread-create-2",
            Command::ThreadCreate(ThreadCreateParams {
                project_id: NO_PROJECT_ID.to_owned(),
                title: "Scratch 2".to_owned(),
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
        .expect("submit second hidden thread create");
    assert_eq!(
        second_response.status,
        CommandStatus::Accepted,
        "{second_response:?}"
    );
    let second_tid = second_response.data["thread_id"]
        .as_str()
        .expect("second thread id")
        .to_owned();
    let second_thread = storage
        .get_thread(&second_tid)
        .await
        .expect("get second hidden thread")
        .expect("second hidden thread persisted");
    assert_ne!(
        second_thread.workspace_id, thread.workspace_id,
        "two No Project threads must not share a loose folder"
    );
    let second_workspace = storage
        .get_workspace(&second_thread.workspace_id)
        .await
        .expect("get second loose workspace")
        .expect("second loose workspace exists");
    assert_eq!(
        second_workspace.worktree_path,
        data_dir.join("loose").join(&second_tid).to_string_lossy(),
        "the second thread gets its own loose folder"
    );
    assert!(
        data_dir.join("loose").join(&second_tid).is_dir(),
        "the second thread's loose folder must be created"
    );

    let turn = handle
        .submit(envelope(
            "hidden-message",
            message(
                &tid,
                "answer me",
                DispatchMode::StartImmediately,
                DeliveryIntent::Auto,
                None,
                None,
                None,
            ),
        ))
        .await
        .expect("submit hidden message");
    assert_eq!(turn.status, CommandStatus::Accepted, "{turn:?}");
    let turn_id = turn.data["turn_id"].as_str().expect("turn id").to_owned();
    let storage_for_wait = storage.clone();
    let expected_turn = turn_id.clone();
    assert!(
        wait_until(move || {
            let storage = storage_for_wait.clone();
            let turn_id = expected_turn.clone();
            async move { turn_status(&storage, &turn_id).await == Some(TurnStatus::Completed) }
        })
        .await,
        "the hidden turn must complete"
    );
    handle.run_outbox_once().await.expect("drive outbox once");

    let checkpoints: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM checkpoints WHERE thread_id = ?")
            .bind(&tid)
            .fetch_one(storage.write_pool())
            .await
            .expect("checkpoint count");
    assert_eq!(checkpoints, 0, "a hidden turn must create no checkpoints");
    let pr_rows: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM proj_pull_requests WHERE thread_id = ?")
            .bind(&tid)
            .fetch_one(storage.write_pool())
            .await
            .expect("pull request row count");
    assert_eq!(pr_rows, 0, "a hidden turn must create no pull-request rows");
    let pr_effects: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM outbox_effects WHERE effect_type = 'sync_pr' AND payload_json LIKE ?",
    )
    .bind(format!("%{tid}%"))
    .fetch_one(storage.write_pool())
    .await
    .expect("sync effect count");
    assert_eq!(
        pr_effects, 0,
        "a hidden turn must enqueue no pull-request sync effect"
    );
    let deleted = handle
        .submit(envelope(
            "hidden-thread-delete",
            Command::ThreadDelete {
                thread_id: tid.clone(),
            },
        ))
        .await
        .expect("delete hidden thread");
    assert_eq!(deleted.status, CommandStatus::Accepted, "{deleted:?}");
    assert!(
        expected.is_dir(),
        "deleting a No Project thread must keep its loose folder"
    );
    handle.shutdown().await;
}

// Thread lifecycle: archive/unarchive/delete command handling.
#[tokio::test]
async fn thread_archive_and_unarchive_emit_thread_updated_with_archived_at() {
    let rig = Rig::new(caps(true, true, true), None).await;
    let archived = rig
        .submit(
            "archive-1",
            Command::ThreadArchive {
                thread_id: rig.tid.clone(),
            },
        )
        .await;
    assert_eq!(archived.status, CommandStatus::Accepted);
    let thread: braid_protocol::domain::Thread =
        serde_json::from_value(archived.data.clone()).expect("archived thread");
    assert_eq!(thread.thread_id, rig.tid);
    assert!(
        thread.archived_at.is_some(),
        "archive must return an archived thread"
    );
    let stored = rig
        .storage
        .get_thread(&rig.tid)
        .await
        .expect("get_thread")
        .expect("thread exists");
    assert!(stored.archived_at.is_some());

    let unarchived = rig
        .submit(
            "unarchive-1",
            Command::ThreadUnarchive {
                thread_id: rig.tid.clone(),
            },
        )
        .await;
    assert_eq!(unarchived.status, CommandStatus::Accepted);
    let thread: braid_protocol::domain::Thread =
        serde_json::from_value(unarchived.data.clone()).expect("unarchived thread");
    assert!(
        thread.archived_at.is_none(),
        "unarchive must clear archived_at"
    );
    let events = rig
        .storage
        .events_after(&format!("thread:{}", rig.tid), 0, i64::MAX)
        .await
        .expect("events");
    assert!(
        events.iter().any(|e| matches!(
            &e.event,
            ServerEvent::ThreadUpdated { thread } if thread.thread_id == rig.tid && thread.archived_at.is_some()
        )),
        "archive must commit ThreadUpdated with archived_at"
    );
    assert!(
        events.iter().any(|e| matches!(
            &e.event,
            ServerEvent::ThreadUpdated { thread } if thread.thread_id == rig.tid && thread.archived_at.is_none()
        )),
        "unarchive must commit ThreadUpdated with cleared archived_at"
    );
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn thread_delete_commits_deleted_event_and_closes_provider_session() {
    let rig = Rig::new(
        caps(true, true, true),
        Some(MockTurnScript {
            gate_start: true,
            hold_until_cancel: true,
            ..Default::default()
        }),
    )
    .await;
    let first = rig.send("m-del", "hold").await;
    let turn_id = first.data["turn_id"].as_str().expect("turn id").to_owned();
    assert!(rig.active(&turn_id).await);
    rig.provider.release_start();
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
                    .and_then(|t| t.provider_session_id)
                    .is_some()
            }
        })
        .await
    );
    rig.handle
        .submit(envelope(
            "cancel-del",
            Command::TurnCancel {
                thread_id: rig.tid.clone(),
                turn_id: turn_id.clone(),
                hold_queue: false,
            },
        ))
        .await
        .expect("cancel");
    assert!(rig.status(&turn_id, TurnStatus::Cancelled).await);

    let session_before_delete = rig.provider.close_session_calls().len();
    let deleted = rig
        .submit(
            "delete-1",
            Command::ThreadDelete {
                thread_id: rig.tid.clone(),
            },
        )
        .await;
    assert_eq!(deleted.status, CommandStatus::Accepted);
    let events = rig
        .storage
        .events_after(&format!("thread:{}", rig.tid), 0, i64::MAX)
        .await
        .expect("events");
    assert!(
        events.iter().any(|e| matches!(
            &e.event,
            ServerEvent::ThreadDeleted { thread_id } if thread_id == &rig.tid
        )),
        "delete must commit ThreadDeleted"
    );
    let closed = rig.provider.close_session_calls();
    assert!(
        closed.len() > session_before_delete,
        "delete must close the thread provider session, not merely reuse an earlier close"
    );
    assert!(
        closed.iter().any(|id| id.starts_with("mock-session-")),
        "delete must close the session that belonged to the deleted thread"
    );
    assert!(
        rig.storage
            .get_thread(&rig.tid)
            .await
            .expect("get_thread")
            .is_none(),
        "deleted thread row must be removed"
    );
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn thread_archive_cancels_active_turns_while_unarchive_and_delete_still_reject_them() {
    let held_script = || MockTurnScript {
        gate_start: true,
        hold_until_cancel: true,
        ..Default::default()
    };
    let rig = Rig::new(caps(true, true, true), Some(held_script())).await;
    let first = rig.send("m-active", "hold").await;
    let turn_id = first.data["turn_id"].as_str().expect("turn id").to_owned();
    assert!(rig.active(&turn_id).await);

    let archive_active = rig
        .submit(
            "archive-active",
            Command::ThreadArchive {
                thread_id: rig.tid.clone(),
            },
        )
        .await;
    assert_eq!(
        archive_active.status,
        CommandStatus::Accepted,
        "archiving an active thread must cancel it: {archive_active:?}"
    );
    assert_eq!(
        turn_status(&rig.storage, &turn_id).await,
        Some(TurnStatus::Cancelled),
        "archiving must cancel the active turn"
    );
    let stored = rig
        .storage
        .get_thread(&rig.tid)
        .await
        .expect("get_thread")
        .expect("thread exists");
    assert!(
        stored.archived_at.is_some(),
        "accepted archive must stamp archived_at"
    );

    let unarchive = rig
        .submit(
            "unarchive-archived",
            Command::ThreadUnarchive {
                thread_id: rig.tid.clone(),
            },
        )
        .await;
    assert_eq!(unarchive.status, CommandStatus::Accepted, "{unarchive:?}");

    rig.provider.queue_turn(held_script());
    let second = rig.send("m-active-2", "hold again").await;
    let second_turn = second.data["turn_id"]
        .as_str()
        .expect("second turn id")
        .to_owned();
    assert!(rig.active(&second_turn).await);

    for (id, command) in [
        (
            "unarchive-active",
            Command::ThreadUnarchive {
                thread_id: rig.tid.clone(),
            },
        ),
        (
            "delete-active",
            Command::ThreadDelete {
                thread_id: rig.tid.clone(),
            },
        ),
    ] {
        let response = rig.submit(id, command).await;
        assert_eq!(
            response.status,
            CommandStatus::Rejected,
            "{id} must be rejected while a turn is active"
        );
        assert_eq!(
            response
                .error
                .as_ref()
                .expect("rejected command carries error")
                .code,
            braid_protocol::error::ErrorCode::InvalidState,
            "{id} must report invalid_state"
        );
    }
    let stored = rig
        .storage
        .get_thread(&rig.tid)
        .await
        .expect("get_thread")
        .expect("thread exists");
    assert!(
        stored.archived_at.is_none(),
        "rejected lifecycle commands must not mutate the thread"
    );
    rig.handle.shutdown().await;
}

// REQ-001/REQ-003: enriched tool evidence is classified, bounded and persisted in start order.
#[tokio::test]
async fn turn_persists_enriched_tool_evidence_and_bounds_large_input() {
    const KIB: usize = 1024;
    const CMD_ID: &str = "cmd-z";
    const READ_ID: &str = "read-a";

    let large_command = format!("cargo test {}", "x".repeat(100 * KIB));
    let script = MockTurnScript {
        events: vec![
            // Starts arrive in reverse lexicographic id order to prove chronological persistence.
            NormalizedAgentEvent::ToolStarted {
                tool_call_id: CMD_ID.to_owned(),
                name: "shell".to_owned(),
                input: json!({ "command": large_command }),
            },
            NormalizedAgentEvent::ToolOutput {
                tool_call_id: CMD_ID.to_owned(),
                chunk: "test result".to_owned(),
            },
            NormalizedAgentEvent::ToolCompleted {
                tool_call_id: CMD_ID.to_owned(),
                status: ToolCallStatus::Completed,
                output_preview: None,
                exit_code: Some(1),
                metadata: Some(ToolCallMetadata::default()),
            },
            NormalizedAgentEvent::ToolStarted {
                tool_call_id: READ_ID.to_owned(),
                name: "read_file".to_owned(),
                input: json!({ "path": "src/app.ts" }),
            },
            NormalizedAgentEvent::ToolCompleted {
                tool_call_id: READ_ID.to_owned(),
                status: ToolCallStatus::Completed,
                output_preview: Some("first line".to_owned()),
                exit_code: None,
                metadata: Some(ToolCallMetadata {
                    files: vec![ToolFileChange {
                        path: "src/app.ts".to_owned(),
                        additions: Some(2),
                        deletions: Some(1),
                        diff: Some("+new\n-old".to_owned()),
                        is_new: None,
                        edit_count: None,
                    }],
                    ..Default::default()
                }),
            },
        ],
        ..Default::default()
    };
    let rig = Rig::new(caps(true, true, true), Some(script)).await;
    let submitted = rig.send("enriched-tools", "hello").await;
    assert_eq!(submitted.status, CommandStatus::Accepted);
    let turn_id = submitted.data["turn_id"]
        .as_str()
        .expect("turn id")
        .to_owned();
    assert!(rig.status(&turn_id, TurnStatus::Completed).await);

    let persisted = rig
        .storage
        .get_turn(&turn_id)
        .await
        .expect("turn lookup")
        .expect("turn must exist");
    let calls = &persisted.tool_calls;
    assert_eq!(calls.len(), 2, "both tools must persist");
    let ids: Vec<&str> = calls.iter().map(|c| c.tool_call_id.as_str()).collect();
    assert_eq!(ids, vec![CMD_ID, READ_ID], "start order must be persisted");

    let cmd = &calls[0];
    assert_eq!(cmd.category, Some(ToolCallCategory::Command));
    assert!(
        cmd.title.is_some(),
        "a title must be derived for the command"
    );
    assert_eq!(
        cmd.input_truncated,
        Some(true),
        "oversized input must be marked"
    );
    let input = cmd.input.as_deref().expect("truncated input preview");
    assert!(
        input.len() <= 8 * KIB + 256,
        "inline input must stay bounded"
    );
    assert!(
        input.starts_with("cargo test"),
        "preview must keep the leading command"
    );
    assert!(cmd.started_at.is_some() && cmd.finished_at.is_some());
    assert!(cmd.finished_at.unwrap() >= cmd.started_at.unwrap());
    assert_eq!(cmd.exit_code, Some(1));

    let read = &calls[1];
    assert_eq!(read.category, Some(ToolCallCategory::FileRead));
    let files = &read.metadata.as_ref().expect("read metadata").files;
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].path, "src/app.ts");

    rig.handle.shutdown().await;
}

// --- Subagent child controls (Step 10 material amendment) ---

#[tokio::test]
async fn ac023_steer_and_cancel_forward_to_a_live_child_and_answer_its_run() {
    let rig = ChildControlRig::new(child_capabilities(true, true), false).await;
    let turn_id = rig.start_parent_turn().await;
    let run = rig.wait_for_run(SubagentStatus::Running).await;
    assert!(
        rig.status(&turn_id, TurnStatus::Running).await,
        "the parent turn stays live"
    );

    let steered = rig
        .control(
            "steer-live",
            steer_command(&rig.thread_id, "focus on tests"),
        )
        .await;
    assert_eq!(steered.status, CommandStatus::Accepted);
    assert_eq!(steered.data["subagent_id"], json!(CHILD_ID));
    assert_eq!(
        rig.provider.subagent_steers(),
        vec![(CHILD_ID.to_owned(), "focus on tests".to_owned())],
        "the child text must reach the adapter bound to the live run"
    );

    let cancelled = rig
        .control("cancel-live", cancel_command(&rig.thread_id))
        .await;
    assert_eq!(cancelled.status, CommandStatus::Accepted);
    assert_eq!(cancelled.data["subagent_id"], json!(CHILD_ID));
    assert_eq!(
        rig.provider.subagent_cancels(),
        vec![CHILD_ID.to_owned()],
        "the cancel must reach the child session"
    );

    let after = rig.storage.get_subagent(CHILD_ID).await.unwrap().unwrap();
    assert_eq!(after.thread_id, run.thread_id);
    assert_eq!(after.parent_turn_id, Some(turn_id));
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn ac023_unsupported_and_ended_child_controls_are_rejected_without_side_effects() {
    let unsupported = ChildControlRig::new(child_capabilities(false, false), false).await;
    let _unsupported_turn = unsupported.start_parent_turn().await;
    let before = unsupported.wait_for_run(SubagentStatus::Running).await;

    let steer = unsupported
        .control(
            "steer-unsupported",
            steer_command(&unsupported.thread_id, "too late"),
        )
        .await;
    assert_eq!(steer.status, CommandStatus::Rejected);
    let error = steer.error.expect("steer rejection body");
    assert_eq!(error.code, ErrorCode::InvalidState);
    assert!(
        error.message.to_lowercase().contains("unsupported"),
        "an unsupported control names the missing capability: {}",
        error.message
    );
    assert!(
        unsupported.provider.subagent_steers().is_empty(),
        "an unsupported steer must not call the adapter"
    );

    let cancel = unsupported
        .control("cancel-unsupported", cancel_command(&unsupported.thread_id))
        .await;
    assert_eq!(cancel.status, CommandStatus::Rejected);
    assert_eq!(
        cancel.error.expect("cancel rejection body").code,
        ErrorCode::InvalidState
    );
    assert!(
        unsupported.provider.subagent_cancels().is_empty(),
        "an unsupported cancel must not call the adapter"
    );
    assert_eq!(
        unsupported
            .storage
            .get_subagent(CHILD_ID)
            .await
            .unwrap()
            .unwrap(),
        before,
        "a rejected control must not change the run"
    );
    unsupported.handle.shutdown().await;

    let ended = ChildControlRig::new(child_capabilities(true, true), true).await;
    let ended_turn = ended.start_parent_turn().await;
    ended.wait_for_run(SubagentStatus::Completed).await;
    assert!(ended.status(&ended_turn, TurnStatus::Completed).await);

    let steer = ended
        .control(
            "steer-ended",
            steer_command(&ended.thread_id, "still there?"),
        )
        .await;
    assert_eq!(steer.status, CommandStatus::Rejected);
    let error = steer.error.expect("ended steer rejection body");
    assert_eq!(error.code, ErrorCode::InvalidState);
    assert!(
        error
            .message
            .to_lowercase()
            .contains("no longer actionable"),
        "an ended run reports that it is no longer actionable: {}",
        error.message
    );
    assert!(
        ended.provider.subagent_steers().is_empty(),
        "an ended run accepts no steer"
    );
    assert_eq!(
        ended
            .storage
            .get_subagent(CHILD_ID)
            .await
            .unwrap()
            .unwrap()
            .status,
        SubagentStatus::Completed,
        "a rejected control must not reopen an ended run"
    );
    ended.handle.shutdown().await;
}

#[tokio::test]
async fn startup_reconciliation_closes_nonterminal_subagent_runs() {
    let rig = Rig::new(child_provider_capabilities(), None).await;
    let now = now_ms();
    rig.storage
        .execute_write(&format!(
            "INSERT INTO proj_turns \
             (turn_id, thread_id, ordinal, status, provider, model, user_message_json, created_at) \
             VALUES ('{RECONCILE_TURN_ID}', '{}', 1, 'running', 'codex', 'model-a', \
              '{{\"text\":\"x\",\"attachments\":[]}}', {now})",
            rig.tid
        ))
        .await
        .expect("seed the running turn");
    let run = SubagentRun {
        subagent_id: RECONCILE_CHILD_ID.to_owned(),
        thread_id: rig.tid.clone(),
        parent_turn_id: Some(RECONCILE_TURN_ID.to_owned()),
        parent_tool_call_id: Some("call-reconcile".to_owned()),
        provider: "codex".to_owned(),
        model: "model-a".to_owned(),
        title: "Survived child".to_owned(),
        prompt: "inspect".to_owned(),
        status: SubagentStatus::Running,
        progress: Some("still working".to_owned()),
        result_preview: None,
        error_code: None,
        started_at: now,
        finished_at: None,
        capabilities: child_capabilities(false, false),
        item_count: 0,
        last_sequence: 0,
        changed_files: Vec::new(),
        browser_session_id: None,
        browser_run_id: None,
        isolated_browser_only: false,
    };
    seed_running_child_run(&rig.storage, &run).await;

    let bus = EventBus::new();
    let report = ActiveRunSupervisor::reconcile_startup(&rig.storage, &bus)
        .await
        .expect("reconciliation");
    assert_eq!(report.turns_interrupted, 1);

    let reconciled = rig
        .storage
        .get_subagent(RECONCILE_CHILD_ID)
        .await
        .expect("run lookup")
        .expect("run survives reconciliation");
    assert!(
        run_is_terminal(reconciled.status),
        "reconciliation must close a nonterminal child run: {reconciled:?}"
    );
    assert!(
        reconciled.finished_at.is_some(),
        "a closed run records when it finished: {reconciled:?}"
    );
    assert_eq!(reconciled.progress, None);

    let completed = committed_payloads(&rig.storage, &rig.tid, "subagent_completed").await;
    assert_eq!(
        completed.len(),
        1,
        "reconciliation commits one subagent_completed event per closed run"
    );
    assert_eq!(
        completed[0]["run"]["subagent_id"],
        json!(RECONCILE_CHILD_ID)
    );
    assert_eq!(
        completed[0]["run"]["status"],
        json!(reconciled.status.as_str())
    );
    assert!(
        !completed[0]["run"]["finished_at"].is_null(),
        "the committed event carries the finish time"
    );

    let snapshot = rig
        .storage
        .list_subagent_summaries(&rig.tid)
        .await
        .expect("parent snapshot");
    let reported = snapshot
        .iter()
        .find(|summary| summary.subagent_id == RECONCILE_CHILD_ID)
        .expect("the closed run stays in the snapshot");
    assert_ne!(
        reported.status,
        SubagentStatus::Running,
        "a fresh snapshot no longer reports the run as running"
    );
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn cancelling_a_turn_closes_its_nonterminal_subagent_runs() {
    let rig = ChildControlRig::new(child_capabilities(false, false), false).await;
    let turn_id = rig.start_parent_turn().await;
    rig.wait_for_run(SubagentStatus::Running).await;
    assert!(rig.status(&turn_id, TurnStatus::Running).await);

    let cancelled = rig
        .control(
            "cancel-parent-turn",
            Command::TurnCancel {
                thread_id: rig.thread_id.clone(),
                turn_id: turn_id.clone(),
                hold_queue: false,
            },
        )
        .await;
    assert_eq!(cancelled.status, CommandStatus::Accepted, "{cancelled:?}");
    assert!(rig.status(&turn_id, TurnStatus::Cancelled).await);

    let wait_storage = rig.storage.clone();
    assert!(
        wait_until(move || {
            let storage = wait_storage.clone();
            async move {
                storage
                    .get_subagent(CHILD_ID)
                    .await
                    .ok()
                    .flatten()
                    .is_some_and(|run| run_is_terminal(run.status))
            }
        })
        .await,
        "cancelling the parent turn must close its live child run"
    );

    let closed = rig
        .storage
        .get_subagent(CHILD_ID)
        .await
        .expect("run lookup")
        .expect("run exists");
    assert!(
        closed.finished_at.is_some(),
        "a cancelled child records its finish time: {closed:?}"
    );
    assert_eq!(closed.progress, None);

    let completed = committed_payloads(&rig.storage, &rig.thread_id, "subagent_completed").await;
    assert_eq!(
        completed.len(),
        1,
        "the cancel commits one subagent_completed event for the run"
    );
    assert_eq!(completed[0]["run"]["subagent_id"], json!(CHILD_ID));
    assert!(!completed[0]["run"]["finished_at"].is_null());

    let activities = committed_payloads(&rig.storage, &rig.thread_id, "activity").await;
    assert_eq!(
        activities.len(),
        1,
        "the cancel commits one system activity for the stopped turn"
    );
    let activity = &activities[0]["activity"];
    assert_eq!(activity["kind"], json!("system"));
    assert_eq!(activity["turn_id"], json!(turn_id));
    assert_eq!(
        activity["summary"],
        json!("Turn stopped by user; stopped 1 running subagent.")
    );
    assert_eq!(
        activity["payload"],
        json!({
            "reason": "turn_cancelled",
            "stopped_subagents": 1,
            "stopped_subagent_ids": [CHILD_ID],
        })
    );

    let snapshot = rig
        .storage
        .list_subagent_summaries(&rig.thread_id)
        .await
        .expect("parent snapshot");
    assert!(
        snapshot
            .iter()
            .all(|summary| summary.status != SubagentStatus::Running),
        "a fresh snapshot no longer reports the cancelled run as running: {snapshot:?}"
    );
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn cancelling_a_turn_without_subagents_records_a_system_activity() {
    let script = MockTurnScript {
        hold_until_cancel: true,
        ..Default::default()
    };
    let rig = Rig::new(caps(false, false, false), Some(script)).await;
    let submitted = rig.send("cancel-no-children", "work").await;
    assert_eq!(submitted.status, CommandStatus::Accepted, "{submitted:?}");
    let turn_id = submitted.data["turn_id"]
        .as_str()
        .expect("turn id")
        .to_owned();
    assert!(rig.status(&turn_id, TurnStatus::Running).await);

    let cancelled = rig
        .submit(
            "cancel-no-children-turn",
            Command::TurnCancel {
                thread_id: rig.tid.clone(),
                turn_id: turn_id.clone(),
                hold_queue: false,
            },
        )
        .await;
    assert_eq!(cancelled.status, CommandStatus::Accepted, "{cancelled:?}");
    assert!(rig.status(&turn_id, TurnStatus::Cancelled).await);

    let activities = committed_payloads(&rig.storage, &rig.tid, "activity").await;
    assert_eq!(
        activities.len(),
        1,
        "a cancel without children still records one system activity"
    );
    let activity = &activities[0]["activity"];
    assert_eq!(activity["kind"], json!("system"));
    assert_eq!(activity["turn_id"], json!(turn_id));
    assert_eq!(activity["summary"], json!("Turn stopped by user."));
    assert_eq!(
        activity["payload"],
        json!({
            "reason": "turn_cancelled",
            "stopped_subagents": 0,
            "stopped_subagent_ids": [],
        })
    );
    rig.handle.shutdown().await;
}

// WP-2: a failed turn seals only the spilled prefix, excluding the retained trailing window.
#[tokio::test]
async fn failed_overflow_turn_persists_prefix_digest_without_tail() {
    const KIB: usize = 1024;
    let original = format!(
        "{}{}",
        "x".repeat(4 * KIB * KIB + 8 * KIB),
        "FAILED-TAIL-MARKER"
    );
    let script = MockTurnScript {
        events: vec![NormalizedAgentEvent::TextDelta {
            text: original.clone(),
            segment_id: None,
        }],
        fail: Some(("provider_error".to_owned(), "boom".to_owned())),
        ..Default::default()
    };
    let rig = Rig::new(caps(true, true, true), Some(script)).await;
    let submitted = rig.send("fail-overflow", "hello").await;
    assert_eq!(submitted.status, CommandStatus::Accepted);
    let turn_id = submitted.data["turn_id"]
        .as_str()
        .expect("turn id")
        .to_owned();
    assert!(
        rig.status(&turn_id, TurnStatus::Failed).await,
        "the overflow turn must fail deterministically"
    );
    let persisted = rig
        .storage
        .get_turn(&turn_id)
        .await
        .expect("turn lookup")
        .expect("turn exists");
    let trailing = persisted
        .assistant_message
        .as_deref()
        .expect("failed overflow turn keeps the trailing window");
    assert!(trailing.len() <= 64 * KIB);
    assert!(original.ends_with(trailing));
    let digest = persisted
        .assistant_blob_sha256
        .as_deref()
        .expect("failed overflow turn seals its spilled prefix");
    let store = BlobStore::new(rig._dir.path().join("blobs"));
    let stored = store.get(digest).await.expect("prefix blob readable");
    let prefix = &original.as_bytes()[..original.len() - trailing.len()];
    assert_eq!(
        stored, prefix,
        "failed digest addresses the prefix only and never includes the tail window"
    );
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn completed_at_tracks_idle_completion_and_clears_while_active_or_failed() {
    let rig = Rig::new(
        caps(true, true, true),
        Some(MockTurnScript {
            events: vec![NormalizedAgentEvent::TextDelta {
                text: "first answer".to_owned(),
                segment_id: None,
            }],
            ..Default::default()
        }),
    )
    .await;

    let before_first = now_ms();
    let first = rig.send("completed-at-first", "first run").await;
    assert_eq!(first.status, CommandStatus::Accepted);
    let first_id = first.data["turn_id"].as_str().expect("turn id").to_owned();
    assert!(rig.status(&first_id, TurnStatus::Completed).await);

    let after_first = rig
        .storage
        .get_thread(&rig.tid)
        .await
        .expect("thread lookup")
        .expect("thread exists");
    assert_eq!(after_first.status, ThreadStatus::Idle);
    let first_completed_at = after_first
        .completed_at
        .expect("a completed run must persist completed_at");
    assert!(
        first_completed_at >= before_first,
        "completed_at must come from the host clock"
    );

    // Gate the next turn before it reports TurnStarted so the preparing window is observable.
    rig.provider.queue_turn(MockTurnScript {
        gate_start: true,
        events: vec![NormalizedAgentEvent::TextDelta {
            text: "second answer".to_owned(),
            segment_id: None,
        }],
        ..Default::default()
    });
    let second = rig.send("completed-at-second", "second run").await;
    assert_eq!(second.status, CommandStatus::Accepted);
    let second_id = second.data["turn_id"].as_str().expect("turn id").to_owned();

    let wait_storage = rig.storage.clone();
    let wait_tid = rig.tid.clone();
    assert!(
        wait_until(move || {
            let storage = wait_storage.clone();
            let tid = wait_tid.clone();
            async move {
                storage
                    .get_thread(&tid)
                    .await
                    .ok()
                    .flatten()
                    .is_some_and(|thread| {
                        thread.status == ThreadStatus::Preparing && thread.completed_at.is_none()
                    })
            }
        })
        .await,
        "starting another run must clear completed_at while preparing"
    );

    tokio::time::sleep(Duration::from_millis(5)).await;
    rig.provider.release_start();
    assert!(rig.status(&second_id, TurnStatus::Completed).await);

    let after_second = rig
        .storage
        .get_thread(&rig.tid)
        .await
        .expect("thread lookup")
        .expect("thread exists");
    assert_eq!(after_second.status, ThreadStatus::Idle);
    let second_completed_at = after_second
        .completed_at
        .expect("the second completed run must persist completed_at");
    assert!(
        second_completed_at > first_completed_at,
        "a later completion must record a newer host timestamp"
    );

    rig.provider.queue_turn(MockTurnScript {
        fail: Some(("provider_error".to_owned(), "boom".to_owned())),
        ..Default::default()
    });
    let failed = rig.send("completed-at-failed", "third run").await;
    assert_eq!(failed.status, CommandStatus::Accepted);
    let failed_id = failed.data["turn_id"].as_str().expect("turn id").to_owned();
    assert!(rig.status(&failed_id, TurnStatus::Failed).await);

    let wait_storage = rig.storage.clone();
    let wait_tid = rig.tid.clone();
    assert!(
        wait_until(move || {
            let storage = wait_storage.clone();
            let tid = wait_tid.clone();
            async move {
                storage
                    .get_thread(&tid)
                    .await
                    .ok()
                    .flatten()
                    .is_some_and(|thread| {
                        thread.status == ThreadStatus::Error && thread.completed_at.is_none()
                    })
            }
        })
        .await,
        "a failed run must clear completed_at"
    );

    rig.handle.shutdown().await;
}
