//! Startup resume of turns that a previous host left interrupted.

use super::*;
use braid_protocol::domain::{
    BackgroundTaskClass, BackgroundTaskKind, BackgroundTaskSource, BackgroundTaskStatus,
    BackgroundTaskSummary, BackgroundTaskWakePolicy, TurnOrigin,
};

fn armed_running_task(
    thread_id: &str,
    turn_id: &str,
    task_id: &str,
    now: i64,
) -> BackgroundTaskSummary {
    BackgroundTaskSummary {
        task_id: task_id.to_owned(),
        thread_id: thread_id.to_owned(),
        turn_id: turn_id.to_owned(),
        turn_ordinal: Some(1),
        kind: BackgroundTaskKind::ProviderJob,
        source: BackgroundTaskSource::ProviderJob,
        status: BackgroundTaskStatus::Running,
        title: "Restart job".to_owned(),
        badge: Some("Background".to_owned()),
        command: Some("pnpm verify".to_owned()),
        cwd: None,
        output_preview: None,
        output_blob_sha256: None,
        output_truncated: false,
        exit_code: None,
        returned_to_session: false,
        can_cancel: false,
        class: BackgroundTaskClass::Task,
        wake_policy: BackgroundTaskWakePolicy::OnCompletion,
        service_ready: false,
        service_url: None,
        started_at: now,
        finished_at: None,
        updated_at: now,
    }
}

async fn provider_session(storage: &Storage, thread_id: &str) -> Option<String> {
    storage
        .get_thread(thread_id)
        .await
        .ok()
        .flatten()
        .and_then(|thread| thread.provider_session_id)
}

async fn status_is(storage: &Storage, turn_id: &str, expected: TurnStatus) -> bool {
    turn_status(storage, turn_id).await == Some(expected)
}

// A crashed turn that already started reuses its id and provider session and continues with the
// restart prompt instead of replaying the original request; the persisted message stays untouched.
#[tokio::test]
async fn started_turn_resumes_with_session_and_continuation_prompt() {
    let dir = tempfile::tempdir().expect("temp dir");
    let provider = Arc::new(MockProvider::new("codex", caps(true, true, true)));
    provider.queue_turn(MockTurnScript {
        gate_start: true,
        hold_until_cancel: true,
        ..Default::default()
    });
    let (storage, handle) =
        runtime_with_config(dir.path(), vec![provider.clone()], RuntimeConfig::default()).await;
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

    let original_text = "Audit the release notes and summarise the risks";
    let response = handle
        .submit(envelope(
            "message-1",
            message(
                &tid,
                original_text,
                DispatchMode::StartImmediately,
                DeliveryIntent::Auto,
                None,
                None,
                None,
            ),
        ))
        .await
        .expect("submit");
    assert_eq!(response.status, CommandStatus::Accepted);
    let turn_id = response.data["turn_id"]
        .as_str()
        .expect("turn id")
        .to_owned();

    provider.release_start();
    {
        let storage = storage.clone();
        let tid = tid.clone();
        let turn_id = turn_id.clone();
        assert!(
            wait_until(move || {
                let storage = storage.clone();
                let tid = tid.clone();
                let turn_id = turn_id.clone();
                async move {
                    status_is(&storage, &turn_id, TurnStatus::Running).await
                        && provider_session(&storage, &tid).await.is_some()
                }
            })
            .await,
            "the first host must leave the turn running with a persisted session"
        );
    }
    let session = provider_session(&storage, &tid)
        .await
        .expect("the provider session must be persisted");

    // A crash leaves the running row behind; shutdown stops the runtime without finishing it.
    handle.shutdown().await;
    assert_eq!(
        turn_status(&storage, &turn_id).await,
        Some(TurnStatus::Running),
        "shutdown must leave the DB row running so the test models a crash"
    );

    let provider2 = Arc::new(MockProvider::new("codex", caps(true, true, true)));
    provider2.queue_turn(MockTurnScript {
        hold_until_cancel: true,
        ..Default::default()
    });
    let (storage2, handle2) = runtime_with_config(
        dir.path(),
        vec![provider2.clone()],
        RuntimeConfig::default(),
    )
    .await;
    let report = handle2
        .reconcile_and_resume()
        .await
        .expect("reconcile and resume");
    assert_eq!(report.turns_interrupted, 1);

    {
        let storage = storage2.clone();
        let turn_id = turn_id.clone();
        assert!(
            wait_until(move || {
                let storage = storage.clone();
                let turn_id = turn_id.clone();
                async move { status_is(&storage, &turn_id, TurnStatus::Running).await }
            })
            .await,
            "the crashed turn must be dispatched again"
        );
    }
    assert!(provider2.start_calls() == 1, "the turn must start once");
    assert_eq!(
        provider2.contexts().len(),
        1,
        "the resumed dispatch must reach the provider exactly once"
    );
    let context = &provider2.contexts()[0];
    assert_eq!(context.turn_id, turn_id, "the resumed turn keeps its id");
    assert_eq!(
        context.provider_session_id.as_deref(),
        Some(session.as_str()),
        "the resumed turn continues in the same provider session"
    );
    assert_eq!(
        context.session_instructions.as_deref(),
        Some(braid_core::ports::TURN_INSTRUCTIONS),
        "a host-restart continuation still carries the turn instruction for per-process prompts"
    );
    assert_ne!(
        context.user_message.text, original_text,
        "a started turn must not replay the original request"
    );
    assert!(
        context
            .user_message
            .text
            .to_ascii_lowercase()
            .contains("host restarted"),
        "a started turn must receive the host-restart continuation prompt: {}",
        context.user_message.text
    );
    assert!(
        context.user_message.attachments.is_empty(),
        "a started turn must not re-upload its original attachments"
    );
    let persisted = storage2
        .get_turn(&turn_id)
        .await
        .expect("read resumed turn")
        .expect("resumed turn survives");
    assert_eq!(
        persisted.user_message.text, original_text,
        "resume must never rewrite the persisted user message"
    );
}

// A turn the provider never started has no session to continue, so the original message and its
// attachments are replayed verbatim.
#[tokio::test]
async fn never_started_turn_replays_original_message() {
    let dir = tempfile::tempdir().expect("temp dir");
    let provider = Arc::new(MockProvider::new("codex", caps(true, true, true)));
    provider.queue_turn(MockTurnScript {
        hold_until_cancel: true,
        ..Default::default()
    });
    let (storage, handle) =
        runtime_with_config(dir.path(), vec![provider.clone()], RuntimeConfig::default()).await;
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

    let now = now_ms();
    let attachment_id = "att-restart";
    let sha256 = "a".repeat(64);
    storage
        .execute_write(&format!(
            "INSERT INTO attachments \
             (attachment_id, thread_id, sha256, filename, mime_type, size_bytes, created_at) \
             VALUES ('{attachment_id}', '{tid}', '{sha256}', 'notes.txt', 'text/plain', 12, {now})"
        ))
        .await
        .expect("seed attachment");

    let turn_id = "turn-never-started";
    let original_text = "Summarise the attached notes";
    let user_message = json!({
        "text": original_text,
        "attachments": [attachment_id],
    })
    .to_string();
    storage
        .execute_write(&format!(
            "INSERT INTO proj_turns (turn_id, thread_id, ordinal, status, queue_position, \
             steer_when_ready_turn_id, provider, model, reasoning_effort, user_message_json, \
             created_at) VALUES ('{turn_id}', '{tid}', 1, 'interrupted', NULL, NULL, 'codex', \
             'model-a', NULL, '{user_message}', {now})"
        ))
        .await
        .expect("seed interrupted turn");
    storage
        .execute_write(&format!(
            "UPDATE proj_threads SET status = 'interrupted', queue_held = 1 \
             WHERE thread_id = '{tid}'"
        ))
        .await
        .expect("mark thread interrupted");

    let report = handle
        .reconcile_and_resume()
        .await
        .expect("reconcile and resume");
    assert_eq!(
        report.turns_interrupted, 0,
        "an already interrupted turn is not interrupted twice"
    );

    {
        let storage = storage.clone();
        let turn_id = turn_id.to_owned();
        assert!(
            wait_until(move || {
                let storage = storage.clone();
                let turn_id = turn_id.clone();
                async move { status_is(&storage, &turn_id, TurnStatus::Running).await }
            })
            .await,
            "the never-started turn must be dispatched"
        );
    }
    assert!(provider.start_calls() == 1, "the turn must start once");
    let context = &provider.contexts()[0];
    assert_eq!(context.turn_id, turn_id);
    assert_eq!(
        context.user_message.text, original_text,
        "a never-started turn replays its original message"
    );
    assert_eq!(
        context.user_message.attachments,
        vec![attachment_id.to_owned()],
        "a never-started turn replays its original attachments"
    );
}

/// Seed a thread's newest turn as interrupted, optionally marking it rolled back.
async fn seed_interrupted_turn(
    storage: &Storage,
    thread_id: &str,
    turn_id: &str,
    rolled_back_at: Option<i64>,
) {
    let now = now_ms();
    let user_message = json!({ "text": "seeded interrupted turn", "attachments": [] }).to_string();
    let rolled_back = rolled_back_at
        .map(|value| value.to_string())
        .unwrap_or_else(|| "NULL".to_owned());
    storage
        .execute_write(&format!(
            "INSERT INTO proj_turns (turn_id, thread_id, ordinal, status, queue_position, \
             steer_when_ready_turn_id, provider, model, reasoning_effort, user_message_json, \
             created_at, rolled_back_at) VALUES ('{turn_id}', '{thread_id}', 1, 'interrupted', \
             NULL, NULL, 'codex', 'model-a', NULL, '{user_message}', {now}, {rolled_back})"
        ))
        .await
        .expect("seed interrupted turn");
    storage
        .execute_write(&format!(
            "UPDATE proj_threads SET status = 'interrupted', queue_held = 1 \
             WHERE thread_id = '{thread_id}'"
        ))
        .await
        .expect("mark thread interrupted");
}

// A cancel that commits while a detached resume is still opening the provider must stop the late
// run instead of letting it start with nobody listening.
#[tokio::test]
async fn cancel_during_start_cancels_the_late_starting_resumed_turn() {
    let dir = tempfile::tempdir().expect("temp dir");
    let provider = Arc::new(MockProvider::new("codex", caps(true, true, true)));
    provider.queue_turn(MockTurnScript {
        gate_start: true,
        hold_until_cancel: true,
        ..Default::default()
    });
    let (storage, handle) =
        runtime_with_config(dir.path(), vec![provider.clone()], RuntimeConfig::default()).await;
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
    let response = handle
        .submit(envelope(
            "message-1",
            message(
                &tid,
                "Open the provider session",
                DispatchMode::StartImmediately,
                DeliveryIntent::Auto,
                None,
                None,
                None,
            ),
        ))
        .await
        .expect("submit");
    let turn_id = response.data["turn_id"]
        .as_str()
        .expect("turn id")
        .to_owned();
    provider.release_start();
    {
        let storage = storage.clone();
        let tid = tid.clone();
        let turn_id = turn_id.clone();
        assert!(
            wait_until(move || {
                let storage = storage.clone();
                let tid = tid.clone();
                let turn_id = turn_id.clone();
                async move {
                    status_is(&storage, &turn_id, TurnStatus::Running).await
                        && provider_session(&storage, &tid).await.is_some()
                }
            })
            .await,
            "the first host must leave the turn running with a persisted session"
        );
    }
    handle.shutdown().await;

    let provider2 = Arc::new(MockProvider::new("codex", caps(true, true, true)));
    provider2.queue_turn(MockTurnScript {
        block_start_call: true,
        hold_until_cancel: true,
        ..Default::default()
    });
    let (storage2, handle2) = runtime_with_config(
        dir.path(),
        vec![provider2.clone()],
        RuntimeConfig::default(),
    )
    .await;
    let report = handle2
        .reconcile_and_resume()
        .await
        .expect("reconcile and resume");
    assert_eq!(report.turns_interrupted, 1);

    // The detached dispatch is now blocked inside `adapter.start_turn`, before it registers a run.
    {
        let provider = provider2.clone();
        let turn_id = turn_id.clone();
        assert!(
            wait_until(move || {
                let provider = provider.clone();
                let turn_id = turn_id.clone();
                async move {
                    provider
                        .contexts()
                        .iter()
                        .any(|context| context.turn_id == turn_id)
                }
            })
            .await,
            "the resumed dispatch must enter start_turn"
        );
    }
    let cancel = handle2
        .submit(envelope(
            "cancel-1",
            Command::TurnCancel {
                thread_id: tid.clone(),
                turn_id: turn_id.clone(),
                hold_queue: true,
            },
        ))
        .await
        .expect("cancel");
    assert_eq!(cancel.status, CommandStatus::Accepted);
    assert_eq!(
        turn_status(&storage2, &turn_id).await,
        Some(TurnStatus::Cancelled),
        "the cancel must commit even though no run is supervised yet"
    );

    provider2.release_start_call();
    {
        let provider = provider2.clone();
        assert!(
            wait_until(move || {
                let provider = provider.clone();
                async move { provider.cancel_calls() >= 1 }
            })
            .await,
            "the late-starting run must be cancelled after it registers"
        );
    }
    assert_eq!(
        turn_status(&storage2, &turn_id).await,
        Some(TurnStatus::Cancelled),
        "the late provider start must not resurrect a cancelled turn"
    );
}

// A rolled-back turn was already reverted by the operator, so startup resume must leave it alone.
#[tokio::test]
async fn rolled_back_interrupted_turn_stays_terminal() {
    let dir = tempfile::tempdir().expect("temp dir");
    let provider = Arc::new(MockProvider::new("codex", caps(true, true, true)));
    let (storage, handle) =
        runtime_with_config(dir.path(), vec![provider.clone()], RuntimeConfig::default()).await;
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
    let turn_id = "turn-rolled-back";
    seed_interrupted_turn(&storage, &tid, turn_id, Some(now_ms())).await;

    let report = handle
        .reconcile_and_resume()
        .await
        .expect("reconcile and resume");
    assert_eq!(report.turns_interrupted, 0);
    assert_eq!(
        provider.start_calls(),
        0,
        "a rolled-back turn must never be dispatched"
    );
    assert_eq!(
        turn_status(&storage, turn_id).await,
        Some(TurnStatus::Interrupted),
        "a rolled-back turn stays interrupted"
    );
}

// An archived thread keeps its interrupted turn terminal.
#[tokio::test]
async fn archived_thread_interrupted_turn_stays_terminal() {
    let dir = tempfile::tempdir().expect("temp dir");
    let provider = Arc::new(MockProvider::new("codex", caps(true, true, true)));
    let (storage, handle) =
        runtime_with_config(dir.path(), vec![provider.clone()], RuntimeConfig::default()).await;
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
    let turn_id = "turn-archived";
    seed_interrupted_turn(&storage, &tid, turn_id, None).await;
    storage
        .execute_write(&format!(
            "UPDATE proj_threads SET archived_at = {} WHERE thread_id = '{tid}'",
            now_ms()
        ))
        .await
        .expect("archive thread");

    let report = handle
        .reconcile_and_resume()
        .await
        .expect("reconcile and resume");
    assert_eq!(report.turns_interrupted, 0);
    assert_eq!(
        provider.start_calls(),
        0,
        "an archived thread must never resume a turn"
    );
    assert_eq!(
        turn_status(&storage, turn_id).await,
        Some(TurnStatus::Interrupted),
        "an archived thread keeps its interrupted turn"
    );
}

// A cleaned workspace no longer accepts mutations, so its interrupted turn stays terminal.
#[tokio::test]
async fn cleaned_workspace_interrupted_turn_stays_terminal() {
    let dir = tempfile::tempdir().expect("temp dir");
    let provider = Arc::new(MockProvider::new("codex", caps(true, true, true)));
    let (storage, handle) =
        runtime_with_config(dir.path(), vec![provider.clone()], RuntimeConfig::default()).await;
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
    let turn_id = "turn-cleaned";
    seed_interrupted_turn(&storage, &tid, turn_id, None).await;
    storage
        .execute_write(&format!(
            "UPDATE proj_workspaces SET status = 'cleaned' WHERE workspace_id = \
             (SELECT workspace_id FROM proj_threads WHERE thread_id = '{tid}')"
        ))
        .await
        .expect("clean workspace");

    let report = handle
        .reconcile_and_resume()
        .await
        .expect("reconcile and resume");
    assert_eq!(report.turns_interrupted, 0);
    assert_eq!(
        provider.start_calls(),
        0,
        "a cleaned workspace must never resume a turn"
    );
    assert_eq!(
        turn_status(&storage, turn_id).await,
        Some(TurnStatus::Interrupted),
        "a cleaned workspace keeps its interrupted turn"
    );
}

// A running turn's streamed output survives a clean host shutdown, and the startup resume keeps
// that history and appends the continuation instead of clearing the turn.
#[tokio::test]
async fn clean_shutdown_persists_running_output_and_resume_appends() {
    let dir = tempfile::tempdir().expect("temp dir");
    let provider = Arc::new(MockProvider::new("codex", caps(true, true, true)));
    provider.queue_turn(MockTurnScript {
        events: vec![
            NormalizedAgentEvent::TextDelta {
                text: "first half of the answer".to_owned(),
                segment_id: None,
            },
            NormalizedAgentEvent::ToolStarted {
                tool_call_id: "tool-1".to_owned(),
                name: "bash".to_owned(),
                input: json!({ "command": "echo hi" }),
            },
            NormalizedAgentEvent::ToolCompleted {
                tool_call_id: "tool-1".to_owned(),
                status: ToolCallStatus::Completed,
                output_preview: Some("hi".to_owned()),
                exit_code: Some(0),
                metadata: None,
            },
        ],
        hold_until_cancel: true,
        ..Default::default()
    });
    let (storage, handle) =
        runtime_with_config(dir.path(), vec![provider.clone()], RuntimeConfig::default()).await;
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
    let response = handle
        .submit(envelope(
            "message-1",
            message(
                &tid,
                "write the report",
                DispatchMode::StartImmediately,
                DeliveryIntent::Auto,
                None,
                None,
                None,
            ),
        ))
        .await
        .expect("submit");
    let turn_id = response.data["turn_id"]
        .as_str()
        .expect("turn id")
        .to_owned();
    {
        let bus = handle.bus();
        let thread_id = tid.clone();
        assert!(
            wait_until(move || {
                let bus = bus.clone();
                let thread_id = thread_id.clone();
                async move {
                    bus.hot_snapshot(&thread_id).is_some_and(|snapshot| {
                        snapshot.text.contains("first half")
                            && snapshot.active_tools.iter().any(|tool| {
                                tool.tool_call_id == "tool-1"
                                    && tool.status == ToolCallStatus::Completed
                            })
                    })
                }
            })
            .await,
            "the first streamed output and tool result must reach the hot buffer"
        );
    }
    handle.shutdown().await;

    let persisted = storage
        .get_turn(&turn_id)
        .await
        .expect("read turn after shutdown")
        .expect("turn survives shutdown");
    assert_eq!(
        persisted.status,
        TurnStatus::Running,
        "shutdown leaves the row active for startup reconciliation"
    );
    assert_eq!(
        persisted.assistant_message.as_deref(),
        Some("first half of the answer"),
        "shutdown must persist the partial answer"
    );
    assert!(
        !persisted.items.as_deref().unwrap_or(&[]).is_empty(),
        "shutdown must persist the partial timeline items"
    );

    let provider2 = Arc::new(MockProvider::new("codex", caps(true, true, true)));
    provider2.queue_turn(MockTurnScript {
        events: vec![NormalizedAgentEvent::TextDelta {
            text: " second half".to_owned(),
            segment_id: None,
        }],
        ..Default::default()
    });
    let (storage2, handle2) = runtime_with_config(
        dir.path(),
        vec![provider2.clone()],
        RuntimeConfig::default(),
    )
    .await;
    let report = handle2
        .reconcile_and_resume()
        .await
        .expect("reconcile and resume");
    assert_eq!(report.turns_interrupted, 1);
    {
        let storage = storage2.clone();
        let turn_id = turn_id.clone();
        assert!(
            wait_until(move || {
                let storage = storage.clone();
                let turn_id = turn_id.clone();
                async move { status_is(&storage, &turn_id, TurnStatus::Completed).await }
            })
            .await,
            "the resumed turn must finish after streaming its continuation"
        );
    }

    let completed = storage2
        .get_turn(&turn_id)
        .await
        .expect("read resumed turn")
        .expect("resumed turn survives");
    let answer = completed.assistant_message.expect("completed answer");
    assert!(
        answer.contains("first half of the answer"),
        "resume must keep the pre-exit output: {answer}"
    );
    assert!(
        answer.contains("second half"),
        "resume must append the new output: {answer}"
    );
    let item_text = completed
        .items
        .as_deref()
        .unwrap_or(&[])
        .iter()
        .filter_map(|item| item.text.as_deref())
        .collect::<Vec<_>>()
        .join("");
    assert!(
        item_text.contains("first half of the answer") && item_text.contains("second half"),
        "the persisted timeline must retain both halves: {item_text}"
    );
    assert!(
        completed.tool_calls.iter().any(|tool| {
            tool.tool_call_id == "tool-1"
                && tool.status == ToolCallStatus::Completed
                && tool.output_preview.as_deref() == Some("hi")
        }),
        "the persisted tool evidence must survive the restart"
    );
    assert_eq!(
        completed.user_message.text, "write the report",
        "resume must keep the original user message"
    );
    handle2.shutdown().await;
}

// A resumed turn keeps the output it already persisted so a restart never clears the detail view;
// only the terminal error metadata of the interrupted row is cleared before re-dispatch.
#[tokio::test]
async fn resumed_turn_keeps_persisted_outputs_before_redispatch() {
    let dir = tempfile::tempdir().expect("temp dir");
    let provider = Arc::new(MockProvider::new("codex", caps(true, true, true)));
    let (storage, handle) =
        runtime_with_config(dir.path(), vec![provider], RuntimeConfig::default()).await;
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
    let turn_id = "turn-stale-output";
    seed_interrupted_turn(&storage, &tid, turn_id, None).await;
    storage
        .execute_write(&format!(
            "UPDATE proj_turns SET assistant_message = 'partial report', \
             reasoning_summary = 'partial reasoning', \
             usage_json = '{{\"input_tokens\":1,\"output_tokens\":2,\"total_tokens\":3,\"cost_usd\":null}}', \
             first_token_at = 123, error_message = 'old failure', error_code = 'old_code', \
             finished_at = 456, checkpoint_id = 'old-checkpoint', tool_calls_json = '[]', \
             items_json = '[{{\"item_id\":\"turn-stale-output:item:0\",\"ordinal\":0,\
             \"kind\":\"assistant_text\",\"text\":\"partial report\",\"created_at\":1,\
             \"finished_at\":1}}]' \
             WHERE turn_id = '{turn_id}'"
        ))
        .await
        .expect("seed persisted outputs");
    handle.shutdown().await;

    let provider2 = Arc::new(MockProvider::new("codex", caps(true, true, true)));
    provider2.queue_turn(MockTurnScript {
        hold_until_cancel: true,
        ..Default::default()
    });
    let (storage2, handle2) = runtime_with_config(
        dir.path(),
        vec![provider2.clone()],
        RuntimeConfig::default(),
    )
    .await;
    handle2
        .reconcile_and_resume()
        .await
        .expect("reconcile and resume");
    {
        let storage = storage2.clone();
        let turn_id = turn_id.to_owned();
        assert!(
            wait_until(move || {
                let storage = storage.clone();
                let turn_id = turn_id.clone();
                async move { status_is(&storage, &turn_id, TurnStatus::Running).await }
            })
            .await,
            "the resumed turn must reach the provider"
        );
    }

    let persisted = storage2
        .get_turn(turn_id)
        .await
        .expect("read resumed turn")
        .expect("resumed turn survives");
    assert_eq!(persisted.status, TurnStatus::Running);
    assert_eq!(
        persisted.assistant_message.as_deref(),
        Some("partial report"),
        "the resumed turn must keep its assistant output"
    );
    assert_eq!(
        persisted.reasoning_summary.as_deref(),
        Some("partial reasoning")
    );
    assert_eq!(persisted.first_token_at, Some(123));
    assert_eq!(persisted.usage, None);
    assert_eq!(persisted.error_code, None);
    assert_eq!(persisted.error_message, None);
    assert_eq!(persisted.finished_at, None);
    assert_eq!(persisted.checkpoint_id, None);
    assert!(persisted.tool_calls.is_empty());
    let items = persisted.items.expect("persisted items survive");
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].text.as_deref(), Some("partial report"));
    assert_eq!(
        persisted.user_message.text, "seeded interrupted turn",
        "resume must keep the original persisted user message"
    );
    handle2.shutdown().await;
}

// Startup resume restarts at most the configured budget of turns and keeps the provider starts
// inside the configured concurrency limit; a turn beyond the budget stays interrupted.
#[tokio::test]
async fn startup_resume_honours_budget_and_concurrency_limit() {
    let dir = tempfile::tempdir().expect("temp dir");
    let provider = Arc::new(MockProvider::new("codex", caps(true, true, true)));
    for _ in 0..2 {
        provider.queue_turn(MockTurnScript {
            start_delay: Some(Duration::from_millis(120)),
            ..Default::default()
        });
    }
    let config = RuntimeConfig {
        resume_max_concurrency: 1,
        resume_budget: 2,
        ..RuntimeConfig::default()
    };
    let (storage, handle) = runtime_with_config(dir.path(), vec![provider.clone()], config).await;
    let pid = project(&storage).await;

    // `list_latest_interrupted_turns` orders by the thread's last activity, newest first, so the
    // budget keeps the two threads touched last and leaves the oldest turn for manual recovery.
    let mut seeded = Vec::new();
    for (position, label) in ["oldest", "middle", "newest"].iter().enumerate() {
        let tid = create_thread(
            &handle,
            &format!("thread-create-{label}"),
            &pid,
            "codex",
            PermissionMode::Supervised,
            InteractionMode::Normal,
        )
        .await;
        let turn_id = format!("turn-{label}");
        seed_interrupted_turn(&storage, &tid, &turn_id, None).await;
        storage
            .execute_write(&format!(
                "UPDATE proj_threads SET updated_at = {} WHERE thread_id = '{tid}'",
                1_000 + position as i64
            ))
            .await
            .expect("order the thread");
        seeded.push((tid, turn_id));
    }

    let report = handle
        .reconcile_and_resume()
        .await
        .expect("reconcile and resume");
    assert_eq!(
        report.turns_interrupted, 0,
        "already interrupted turns are not interrupted twice"
    );

    for (_, turn_id) in &seeded[1..] {
        let storage = storage.clone();
        let label = turn_id.clone();
        let expected = turn_id.clone();
        assert!(
            wait_until(move || {
                let storage = storage.clone();
                let label = label.clone();
                async move { status_is(&storage, &label, TurnStatus::Completed).await }
            })
            .await,
            "a turn inside the resume budget must be restored and completed: {expected}"
        );
    }
    assert_eq!(
        provider.start_calls(),
        2,
        "only the two budgeted turns reach the provider"
    );
    assert_eq!(
        turn_status(&storage, &seeded[0].1).await,
        Some(TurnStatus::Interrupted),
        "a turn beyond the budget keeps its interrupted state for manual recovery"
    );
    assert!(
        provider.max_concurrent_starts() <= 1,
        "resume dispatches must never exceed the configured concurrency: {}",
        provider.max_concurrent_starts()
    );
}

#[tokio::test]
async fn startup_dispatches_idle_unheld_queue_and_keeps_held_queue() {
    let dir = tempfile::tempdir().expect("temp dir");
    let provider = Arc::new(MockProvider::new("codex", caps(true, true, true)));
    let (storage, handle) =
        runtime_with_config(dir.path(), vec![provider], RuntimeConfig::default()).await;
    let pid = project(&storage).await;
    let unheld_tid = create_thread(
        &handle,
        "thread-create-unheld",
        &pid,
        "codex",
        PermissionMode::Supervised,
        InteractionMode::Normal,
    )
    .await;
    let held_tid = create_thread(
        &handle,
        "thread-create-held",
        &pid,
        "codex",
        PermissionMode::Supervised,
        InteractionMode::Normal,
    )
    .await;
    let now = now_ms();
    let message_json = json!({ "text": "legacy queued message", "attachments": [] }).to_string();
    for (thread_id, turn_id, queue_held) in [
        (&unheld_tid, "turn-legacy-unheld", 0),
        (&held_tid, "turn-legacy-held", 1),
    ] {
        storage
            .execute_write(&format!(
                "UPDATE proj_threads SET status = 'idle', queue_held = {queue_held} \
                 WHERE thread_id = '{thread_id}'"
            ))
            .await
            .expect("seed thread queue state");
        storage
            .execute_write(&format!(
                "INSERT INTO proj_turns \
                 (turn_id, thread_id, ordinal, status, queue_position, steer_when_ready_turn_id, \
                  provider, model, user_message_json, created_at) \
                 VALUES ('{turn_id}', '{thread_id}', 1, 'queued', 1, NULL, 'codex', 'model-a', \
                  '{message_json}', {now})"
            ))
            .await
            .expect("seed queued turn");
    }
    handle.shutdown().await;

    let provider2 = Arc::new(MockProvider::new("codex", caps(true, true, true)));
    let (storage2, handle2) = runtime_with_config(
        dir.path(),
        vec![provider2.clone()],
        RuntimeConfig::default(),
    )
    .await;
    handle2
        .reconcile_and_resume()
        .await
        .expect("reconcile and resume");
    let wait_storage = storage2.clone();
    assert!(
        wait_until(move || {
            let storage = wait_storage.clone();
            async move {
                turn_status(&storage, "turn-legacy-unheld").await == Some(TurnStatus::Completed)
            }
        })
        .await,
        "a legacy idle thread with an unheld queued turn must dispatch at startup"
    );
    assert_eq!(provider2.start_calls(), 1);
    assert_eq!(
        turn_status(&storage2, "turn-legacy-held").await,
        Some(TurnStatus::Queued),
        "a held queue must remain held at startup"
    );
    let held_thread = storage2
        .get_thread(&held_tid)
        .await
        .expect("held thread lookup")
        .expect("held thread exists");
    assert!(held_thread.queue_held);
    assert_eq!(held_thread.queued_count, 1);
    handle2.shutdown().await;
}

#[tokio::test]
async fn startup_reconciliation_notifies_armed_task_of_completed_turn() {
    let dir = tempfile::tempdir().expect("temp dir");
    let provider = Arc::new(MockProvider::new("codex", caps(true, true, true)));
    let (storage, handle) =
        runtime_with_config(dir.path(), vec![provider.clone()], fast_runtime_config()).await;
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
    let response = handle
        .submit(envelope(
            "message-1",
            message(
                &tid,
                "Run the verification",
                DispatchMode::StartImmediately,
                DeliveryIntent::Auto,
                None,
                None,
                None,
            ),
        ))
        .await
        .expect("submit");
    let turn_id = response.data["turn_id"]
        .as_str()
        .expect("turn id")
        .to_owned();
    let wait_storage = storage.clone();
    let wait_turn = turn_id.clone();
    assert!(
        wait_until(move || {
            let storage = wait_storage.clone();
            let turn = wait_turn.clone();
            async move { status_is(&storage, &turn, TurnStatus::Completed).await }
        })
        .await,
        "the source turn should complete"
    );
    let task = armed_running_task(&tid, &turn_id, "job-restart", now_ms());
    storage
        .upsert_background_task(&task)
        .await
        .expect("task stored");
    handle.shutdown().await;
    assert_eq!(
        storage
            .get_background_task("job-restart")
            .await
            .expect("task lookup")
            .expect("task exists")
            .status,
        BackgroundTaskStatus::Running
    );

    let provider2 = Arc::new(MockProvider::new("codex", caps(true, true, true)));
    let (storage2, handle2) =
        runtime_with_config(dir.path(), vec![provider2.clone()], fast_runtime_config()).await;
    let report = handle2
        .reconcile_and_resume()
        .await
        .expect("reconcile and resume");
    assert_eq!(report.turns_interrupted, 0);
    assert_eq!(report.armed_closed_tasks.len(), 1);
    assert_eq!(report.armed_closed_tasks[0].task_id, "job-restart");
    let closed = storage2
        .get_background_task("job-restart")
        .await
        .expect("task lookup")
        .expect("task exists");
    assert_eq!(closed.status, BackgroundTaskStatus::Cancelled);
    assert_eq!(closed.wake_policy, BackgroundTaskWakePolicy::OnCompletion);
    assert!(closed.finished_at.is_some());

    let wait_storage = storage2.clone();
    let wait_tid = tid.clone();
    assert!(
        wait_until(move || {
            let storage = wait_storage.clone();
            let tid = wait_tid.clone();
            async move {
                storage.list_turns(&tid).await.is_ok_and(|turns| {
                    turns.len() == 2
                        && turns.iter().any(|turn| {
                            turn.origin == Some(TurnOrigin::DirectedWake)
                                && turn.status == TurnStatus::Completed
                        })
                })
            }
        })
        .await,
        "startup reconcile must enqueue one host-directed wake for the armed task"
    );
    let turns = storage2.list_turns(&tid).await.expect("turns");
    let directed = turns
        .iter()
        .find(|turn| turn.origin == Some(TurnOrigin::DirectedWake))
        .expect("directed wake turn");
    assert_eq!(directed.wake_of_turn_id.as_deref(), Some(turn_id.as_str()));
    assert_eq!(
        directed.user_message.text,
        "Background task finished: Restart job\nStatus: cancelled"
    );
    assert!(provider2.start_calls() >= 1);
    let report_again = handle2
        .reconcile_and_resume()
        .await
        .expect("second reconcile");
    assert!(report_again.armed_closed_tasks.is_empty());
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(
        storage2
            .list_turns(&tid)
            .await
            .expect("turns")
            .iter()
            .filter(|turn| turn.origin == Some(TurnOrigin::DirectedWake))
            .count(),
        1,
        "the terminal task must notify only once"
    );
    handle2.shutdown().await;
}

#[tokio::test]
async fn startup_reconciliation_notifies_once_when_interrupted_turn_resumes() {
    let dir = tempfile::tempdir().expect("temp dir");
    let provider = Arc::new(MockProvider::new("codex", caps(true, true, true)));
    provider.queue_turn(MockTurnScript {
        gate_start: true,
        hold_until_cancel: true,
        ..Default::default()
    });
    let (storage, handle) =
        runtime_with_config(dir.path(), vec![provider.clone()], fast_runtime_config()).await;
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
    let response = handle
        .submit(envelope(
            "message-1",
            message(
                &tid,
                "Run the verification",
                DispatchMode::StartImmediately,
                DeliveryIntent::Auto,
                None,
                None,
                None,
            ),
        ))
        .await
        .expect("submit");
    let turn_id = response.data["turn_id"]
        .as_str()
        .expect("turn id")
        .to_owned();
    provider.release_start();
    let wait_storage = storage.clone();
    let wait_tid = tid.clone();
    let wait_turn = turn_id.clone();
    assert!(
        wait_until(move || {
            let storage = wait_storage.clone();
            let tid = wait_tid.clone();
            let turn = wait_turn.clone();
            async move {
                status_is(&storage, &turn, TurnStatus::Running).await
                    && provider_session(&storage, &tid).await.is_some()
            }
        })
        .await,
        "the first host must leave the turn running with a persisted session"
    );
    let task = armed_running_task(&tid, &turn_id, "job-interrupted", now_ms());
    storage
        .upsert_background_task(&task)
        .await
        .expect("task stored");
    handle.shutdown().await;

    let provider2 = Arc::new(MockProvider::new("codex", caps(true, true, true)));
    let (storage2, handle2) =
        runtime_with_config(dir.path(), vec![provider2.clone()], fast_runtime_config()).await;
    let report = handle2
        .reconcile_and_resume()
        .await
        .expect("reconcile and resume");
    assert_eq!(report.turns_interrupted, 1);
    assert_eq!(report.armed_closed_tasks.len(), 1);
    let closed = storage2
        .get_background_task("job-interrupted")
        .await
        .expect("task lookup")
        .expect("task exists");
    assert_eq!(closed.status, BackgroundTaskStatus::Cancelled);
    let wait_storage = storage2.clone();
    let wait_tid = tid.clone();
    assert!(
        wait_until(move || {
            let storage = wait_storage.clone();
            let tid = wait_tid.clone();
            async move {
                storage.list_turns(&tid).await.is_ok_and(|turns| {
                    turns
                        .iter()
                        .filter(|turn| turn.origin == Some(TurnOrigin::DirectedWake))
                        .count()
                        == 1
                })
            }
        })
        .await,
        "resuming the interrupted turn must not duplicate the armed task notification"
    );
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(
        storage2
            .list_turns(&tid)
            .await
            .expect("turns")
            .iter()
            .filter(|turn| turn.origin == Some(TurnOrigin::DirectedWake))
            .count(),
        1,
        "the terminal armed task must notify exactly once"
    );
    handle2.shutdown().await;
}

#[tokio::test]
async fn startup_reconciliation_derives_hook_events_and_keeps_single_wake() {
    use braid_core::runtime::hooks::{HookCondition, HookCwd, HookEventKind, HookSpec};
    use std::collections::BTreeMap;

    let dir = tempfile::tempdir().expect("temp dir");
    let provider = Arc::new(MockProvider::new("codex", caps(true, true, true)));
    provider.queue_turn(MockTurnScript {
        gate_start: true,
        hold_until_cancel: true,
        ..Default::default()
    });
    let (storage, handle) =
        runtime_with_config(dir.path(), vec![provider.clone()], fast_runtime_config()).await;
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
    let response = handle
        .submit(envelope(
            "message-1",
            message(
                &tid,
                "Run the verification",
                DispatchMode::StartImmediately,
                DeliveryIntent::Auto,
                None,
                None,
                None,
            ),
        ))
        .await
        .expect("submit");
    let turn_id = response.data["turn_id"]
        .as_str()
        .expect("turn id")
        .to_owned();
    provider.release_start();
    {
        let wait_storage = storage.clone();
        let wait_tid = tid.clone();
        let wait_turn = turn_id.clone();
        assert!(
            wait_until(move || {
                let storage = wait_storage.clone();
                let tid = wait_tid.clone();
                let turn = wait_turn.clone();
                async move {
                    status_is(&storage, &turn, TurnStatus::Running).await
                        && provider_session(&storage, &tid).await.is_some()
                }
            })
            .await,
            "the first host must leave the turn running with a persisted session"
        );
    }
    let now = now_ms();
    let task = armed_running_task(&tid, &turn_id, "job-hooked", now);
    storage
        .upsert_background_task(&task)
        .await
        .expect("task stored");
    storage
        .execute_write(&format!(
            "INSERT INTO proj_approvals \
             (approval_id, thread_id, turn_id, kind, status, request_json, created_at) \
             VALUES ('approval-hooked', '{tid}', '{turn_id}', 'tool_approval', 'pending', \
             '{{}}', {now})"
        ))
        .await
        .expect("pending approval stored");
    handle.shutdown().await;

    let hook_spec = |id: &str, event: HookEventKind, file: &str| HookSpec {
        id: id.to_owned(),
        event: event.into(),
        when: HookCondition::default(),
        command: "/bin/sh".to_owned(),
        args: vec!["-c".to_owned(), format!("cat > {file}")],
        cwd: HookCwd::Host,
        timeout: Duration::from_secs(5),
        env: BTreeMap::new(),
        enabled: true,
    };
    let config = RuntimeConfig {
        data_dir: dir.path().to_path_buf(),
        host_id: Some("test-host".to_owned()),
        hooks: vec![
            hook_spec(
                "capture-finished",
                HookEventKind::BackgroundTaskFinished,
                "finished.json",
            ),
            hook_spec(
                "capture-resolved",
                HookEventKind::ApprovalResolved,
                "resolved.json",
            ),
        ],
        ..fast_runtime_config()
    };
    let provider2 = Arc::new(MockProvider::new("codex", caps(true, true, true)));
    let (storage2, handle2) = runtime_with_config(dir.path(), vec![provider2], config).await;
    let mut hook_events = handle2.subscribe_hook_events();
    let report = handle2
        .reconcile_and_resume()
        .await
        .expect("reconcile and resume");
    assert_eq!(report.turns_interrupted, 1);
    assert_eq!(report.approvals_cancelled, 1);
    assert_eq!(report.armed_closed_tasks.len(), 1);

    let mut saw_turn_ended = false;
    let mut saw_finished = false;
    let mut saw_status_changed = false;
    let mut saw_resolved = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while !(saw_turn_ended && saw_finished && saw_status_changed && saw_resolved) {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        let event = tokio::time::timeout(remaining, hook_events.recv())
            .await
            .expect("timed out waiting for startup reconciliation hook events")
            .expect("hook event subscriber closed");
        match event.event {
            HookEventKind::TurnEnded
                if event.thread_id.as_deref() == Some(tid.as_str())
                    && event.data["outcome"] == "interrupted" =>
            {
                assert!(event.event_id.starts_with(&format!("{tid}:")));
                saw_turn_ended = true;
            }
            HookEventKind::BackgroundTaskFinished
                if event.data["status"] == "cancelled"
                    && event.data["task"]["task_id"] == "job-hooked" =>
            {
                assert_eq!(event.thread_id.as_deref(), Some(tid.as_str()));
                assert_eq!(event.turn_id.as_deref(), Some(turn_id.as_str()));
                assert!(event.event_id.starts_with(&format!("{tid}:")));
                saw_finished = true;
            }
            HookEventKind::ThreadStatusChanged
                if event.thread_id.as_deref() == Some(tid.as_str())
                    && event.data["to"] == "interrupted" =>
            {
                saw_status_changed = true;
            }
            HookEventKind::ApprovalResolved
                if event.data["status"] == "cancelled"
                    && event.data["approval"]["approval_id"] == "approval-hooked" =>
            {
                assert_eq!(event.thread_id.as_deref(), Some(tid.as_str()));
                saw_resolved = true;
            }
            _ => {}
        }
    }

    let finished_path = dir.path().join("finished.json");
    let resolved_path = dir.path().join("resolved.json");
    assert!(
        wait_until({
            let finished_path = finished_path.clone();
            move || {
                let finished_path = finished_path.clone();
                async move {
                    std::fs::read_to_string(finished_path).is_ok_and(|text| !text.trim().is_empty())
                }
            }
        })
        .await,
        "the background_task.finished hook must run"
    );
    assert!(
        wait_until({
            let resolved_path = resolved_path.clone();
            move || {
                let resolved_path = resolved_path.clone();
                async move {
                    std::fs::read_to_string(resolved_path).is_ok_and(|text| !text.trim().is_empty())
                }
            }
        })
        .await,
        "the approval.resolved hook must run"
    );
    let finished: Value = serde_json::from_str(
        &std::fs::read_to_string(&finished_path).expect("finished hook output"),
    )
    .expect("finished hook JSON");
    assert_eq!(finished["event"], "background_task.finished");
    assert_eq!(finished["thread_id"], tid.as_str());
    assert_eq!(finished["data"]["status"], "cancelled");
    let resolved: Value = serde_json::from_str(
        &std::fs::read_to_string(&resolved_path).expect("resolved hook output"),
    )
    .expect("resolved hook JSON");
    assert_eq!(resolved["event"], "approval.resolved");
    assert_eq!(resolved["data"]["status"], "cancelled");

    let finished_runs: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM outbox_effects WHERE effect_type = 'run_hook' \
         AND payload_json LIKE '%background_task.finished%'",
    )
    .fetch_one(storage2.read_pool())
    .await
    .expect("count finished hook runs");
    assert_eq!(finished_runs, 1, "the finished hook must enqueue once");

    let wait_storage = storage2.clone();
    let wait_tid = tid.clone();
    assert!(
        wait_until(move || {
            let storage = wait_storage.clone();
            let tid = wait_tid.clone();
            async move {
                storage.list_turns(&tid).await.is_ok_and(|turns| {
                    turns
                        .iter()
                        .filter(|turn| turn.origin == Some(TurnOrigin::DirectedWake))
                        .count()
                        == 1
                })
            }
        })
        .await,
        "startup reconciliation must still enqueue one host-directed wake"
    );
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(
        storage2
            .list_turns(&tid)
            .await
            .expect("turns")
            .iter()
            .filter(|turn| turn.origin == Some(TurnOrigin::DirectedWake))
            .count(),
        1,
        "hook derivation must not duplicate the startup armed task wake"
    );
    handle2.shutdown().await;
}
