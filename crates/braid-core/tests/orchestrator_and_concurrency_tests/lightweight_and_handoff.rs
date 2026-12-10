use super::*;

use super::*;
use braid_core::error::CoreError;
use braid_core::ports::{LightweightKind, LightweightRequest};
use braid_core::runtime::handoff::generate_commit_message;
use braid_protocol::domain::{Activity, ActivityKind};
use braid_protocol::http::TextGenerationSource;

async fn handoff_activities(storage: &Storage, thread_id: &str) -> Vec<Activity> {
    let rows = storage
        .read_string_column(&format!(
            "SELECT payload_json FROM events WHERE stream_id = 'thread:{thread_id}' \
                 AND event_type = 'activity' ORDER BY seq"
        ))
        .await
        .expect("committed activity payloads");
    rows.into_iter()
        .filter_map(|raw| serde_json::from_str::<ServerEvent>(&raw).ok())
        .filter_map(|event| match event {
            ServerEvent::Activity { activity } if activity.kind == ActivityKind::Handoff => {
                Some(activity)
            }
            _ => None,
        })
        .collect()
}

async fn title_locked(storage: &Storage, thread_id: &str) -> String {
    storage
        .read_string_column(&format!(
            "SELECT CAST(title_locked AS TEXT) FROM proj_threads WHERE thread_id = '{thread_id}'"
        ))
        .await
        .expect("title_locked column")
        .into_iter()
        .next()
        .unwrap_or_default()
}

async fn first_claude_context(claude: &Arc<MockProvider>) -> TurnContext {
    let provider = claude.clone();
    assert!(
        wait_until(move || {
            let provider = provider.clone();
            async move { !provider.contexts().is_empty() }
        })
        .await,
        "the new provider must start a turn"
    );
    claude.contexts().into_iter().next().expect("first context")
}

struct HandoffRig {
    _dir: tempfile::TempDir,
    storage: Storage,
    handle: RuntimeHandle,
    codex: Arc<MockProvider>,
    claude: Arc<MockProvider>,
    tid: String,
}

impl HandoffRig {
    async fn new(config: RuntimeConfig) -> Self {
        let dir = tempfile::tempdir().expect("temp dir");
        let codex = Arc::new(MockProvider::new("codex", caps(true, true, true)));
        let claude = Arc::new(MockProvider::new("claude", caps(true, true, true)));
        let (storage, handle) =
            runtime_with_config(dir.path(), vec![codex.clone(), claude.clone()], config).await;
        let pid = project(&storage).await;
        let tid = create_thread(
            &handle,
            "handoff-thread-create",
            &pid,
            "codex",
            PermissionMode::Supervised,
            InteractionMode::Normal,
        )
        .await;
        Self {
            _dir: dir,
            storage,
            handle,
            codex,
            claude,
            tid,
        }
    }

    async fn send(&self, id: &str, text: &str, provider: Option<&str>) -> CommandResponse {
        self.handle
            .submit(envelope(
                id,
                message(
                    &self.tid,
                    text,
                    DispatchMode::StartImmediately,
                    DeliveryIntent::Auto,
                    provider,
                    None,
                    None,
                ),
            ))
            .await
            .expect("submit")
    }

    async fn complete_two_turns(&self) {
        for (index, text) in ["first handoff turn", "second handoff turn"]
            .into_iter()
            .enumerate()
        {
            let response = self
                .send(&format!("handoff-turn-{index}"), text, None)
                .await;
            assert_eq!(response.status, CommandStatus::Accepted);
            let turn_id = response.data["turn_id"]
                .as_str()
                .expect("turn id")
                .to_owned();
            let storage = self.storage.clone();
            assert!(
                    wait_until(move || {
                        let storage = storage.clone();
                        let turn_id = turn_id.clone();
                        async move {
                            turn_status(&storage, &turn_id).await == Some(TurnStatus::Completed)
                        }
                    })
                    .await,
                    "prior turns must complete before a provider switch"
                );
        }
    }
}

#[tokio::test]
async fn provider_switch_generates_and_injects_portable_handoff() {
    let rig = HandoffRig::new(fast_runtime_config()).await;
    rig.complete_two_turns().await;
    rig.codex
        .queue_lightweight(Ok("Portable handoff: prior work".to_owned()));
    rig.claude
        .queue_lightweight(Ok("Portable handoff: prior work".to_owned()));

    let switched = rig
        .send("handoff-switch", "continue on claude", Some("claude"))
        .await;
    assert_eq!(switched.status, CommandStatus::Accepted);
    let context = first_claude_context(&rig.claude).await;
    assert!(
        context
            .user_message
            .text
            .contains("Portable handoff: prior work"),
        "the fast-model handoff must be injected into the new provider's first turn"
    );
    assert!(
        !rig.codex.close_session_calls().is_empty(),
        "the replaced provider session must be closed"
    );

    let storage = rig.storage.clone();
    let tid = rig.tid.clone();
    assert!(
        wait_until(move || {
            let storage = storage.clone();
            let tid = tid.clone();
            async move { !handoff_activities(&storage, &tid).await.is_empty() }
        })
        .await,
        "a handoff activity card must be persisted"
    );
    let handoff = handoff_activities(&rig.storage, &rig.tid)
        .await
        .into_iter()
        .next()
        .expect("handoff card");
    assert_eq!(handoff.payload["previous_provider"], "codex");
    assert_eq!(handoff.payload["next_provider"], "claude");
    assert_eq!(handoff.payload["source"], "provider_fast");
    assert!(
        serde_json::to_string(&handoff)
            .expect("handoff json")
            .contains("Portable handoff: prior work"),
        "the activity must carry the generated summary text"
    );
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn empty_thread_provider_switch_skips_handoff() {
    let rig = HandoffRig::new(fast_runtime_config()).await;
    let response = rig
        .send("empty-switch", "first message on claude", Some("claude"))
        .await;
    assert_eq!(response.status, CommandStatus::Accepted);
    let context = first_claude_context(&rig.claude).await;
    assert_eq!(context.user_message.text, "first message on claude");
    assert!(
        handoff_activities(&rig.storage, &rig.tid).await.is_empty(),
        "a zero-turn thread must not create an empty handoff card"
    );
    for provider in [&rig.codex, &rig.claude] {
        assert!(
            !provider
                .lightweight_requests()
                .iter()
                .any(|request| request.kind == LightweightKind::HandoffSummary),
            "no handoff summary may be requested on an empty thread"
        );
    }
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn handoff_falls_back_locally_on_error() {
    let rig = HandoffRig::new(fast_runtime_config()).await;
    rig.complete_two_turns().await;
    rig.codex.queue_lightweight(Err("unavailable".to_owned()));
    rig.claude.queue_lightweight(Err("unavailable".to_owned()));

    let switched = rig
        .send("handoff-error-switch", "continue on claude", Some("claude"))
        .await;
    assert_eq!(switched.status, CommandStatus::Accepted);
    let context = first_claude_context(&rig.claude).await;
    assert!(
        context.user_message.text.contains("Portable handoff"),
        "a deterministic local handoff section must be injected"
    );
    assert!(
        context.user_message.text.contains("first handoff turn")
            || context.user_message.text.contains("second handoff turn"),
        "the local fallback must be derived from prior turns"
    );
    let storage = rig.storage.clone();
    let tid = rig.tid.clone();
    assert!(
        wait_until(move || {
            let storage = storage.clone();
            let tid = tid.clone();
            async move { !handoff_activities(&storage, &tid).await.is_empty() }
        })
        .await,
        "the fallback handoff must still persist an activity"
    );
    let handoff = handoff_activities(&rig.storage, &rig.tid)
        .await
        .into_iter()
        .next()
        .expect("handoff card");
    assert_eq!(handoff.payload["source"], "local_fallback");
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn handoff_falls_back_locally_on_timeout() {
    let config = RuntimeConfig {
        lightweight_generation_timeout: Duration::from_millis(20),
        ..fast_runtime_config()
    };
    let rig = HandoffRig::new(config).await;
    rig.complete_two_turns().await;
    rig.codex.set_lightweight_delay(Duration::from_millis(200));
    rig.claude.set_lightweight_delay(Duration::from_millis(200));

    let switched = rig
        .send(
            "handoff-timeout-switch",
            "continue on claude",
            Some("claude"),
        )
        .await;
    assert_eq!(switched.status, CommandStatus::Accepted);
    let storage = rig.storage.clone();
    let tid = rig.tid.clone();
    let settled = tokio::time::timeout(Duration::from_secs(2), async {
        wait_until(move || {
            let storage = storage.clone();
            let tid = tid.clone();
            async move { !handoff_activities(&storage, &tid).await.is_empty() }
        })
        .await
    })
    .await
    .expect("timeout fallback must settle within a bounded wait");
    assert!(settled, "a local_fallback activity must appear");
    assert!(
        !rig.claude.contexts().is_empty(),
        "the turn must not be blocked"
    );
    let handoff = handoff_activities(&rig.storage, &rig.tid)
        .await
        .into_iter()
        .next()
        .expect("handoff card");
    assert_eq!(handoff.payload["source"], "local_fallback");
    rig.handle.shutdown().await;
}

async fn drive_title(storage: &Storage, handle: &RuntimeHandle, tid: &str, expected: &str) -> bool {
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    while std::time::Instant::now() < deadline {
        let _ = handle.run_outbox_once().await.expect("outbox pass");
        if storage
            .get_thread(tid)
            .await
            .ok()
            .flatten()
            .is_some_and(|thread| thread.title == expected)
        {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    false
}

#[tokio::test]
async fn gen_title_uses_fast_model_and_respects_manual_lock() {
    let rig = HandoffRig::new(fast_runtime_config()).await;
    rig.codex
        .queue_lightweight(Ok("Fast model title".to_owned()));
    let first = rig
        .send("title-first", "Fix the flaky checkpoint tests please", None)
        .await;
    assert_eq!(first.status, CommandStatus::Accepted);
    assert!(
        drive_title(&rig.storage, &rig.handle, &rig.tid, "Fast model title").await,
        "the fast model title must be persisted"
    );
    assert!(
        rig.codex
            .lightweight_requests()
            .iter()
            .any(|request| request.kind == LightweightKind::ThreadTitle),
        "title generation must request the ThreadTitle lightweight kind"
    );

    let renamed = rig
        .handle
        .submit(envelope(
            "manual-rename",
            Command::ThreadRename {
                thread_id: rig.tid.clone(),
                title: "Manual title".to_owned(),
            },
        ))
        .await
        .expect("rename submit");
    assert_eq!(renamed.status, CommandStatus::Accepted);
    let thread = rig
        .storage
        .get_thread(&rig.tid)
        .await
        .expect("thread lookup")
        .expect("thread exists");
    assert_eq!(thread.title, "Manual title");
    assert_eq!(title_locked(&rig.storage, &rig.tid).await, "1");
    let events = rig
        .storage
        .events_after(&format!("thread:{}", rig.tid), 0, i64::MAX)
        .await
        .expect("events");
    assert!(
        events.iter().any(|entry| matches!(
            &entry.event,
            ServerEvent::ThreadRenamed { thread } if thread.title == "Manual title"
        )),
        "a thread_renamed event must be persisted"
    );

    rig.send("title-after-lock", "another turn after rename", None)
        .await;
    for _ in 0..20 {
        let _ = rig.handle.run_outbox_once().await.expect("outbox pass");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(
        rig.storage
            .get_thread(&rig.tid)
            .await
            .expect("thread lookup")
            .expect("thread exists")
            .title,
        "Manual title",
        "a manual title must survive later title generation"
    );
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn gen_title_falls_back_to_first_message_on_provider_error() {
    let rig = HandoffRig::new(fast_runtime_config()).await;
    rig.codex.queue_lightweight(Err("down".to_owned()));
    let first_line = "Fallback title from first line";
    let first = rig
        .send(
            "title-error-first",
            &format!("{first_line}\nsecond line"),
            None,
        )
        .await;
    assert_eq!(first.status, CommandStatus::Accepted);
    let storage = rig.storage.clone();
    let tid = rig.tid.clone();
    let expected = first_line.to_owned();
    assert!(
        wait_until(move || {
            let storage = storage.clone();
            let tid = tid.clone();
            let expected = expected.clone();
            async move {
                storage
                    .get_thread(&tid)
                    .await
                    .ok()
                    .flatten()
                    .is_some_and(|thread| thread.title.contains(&expected))
            }
        })
        .await,
        "the derived first line must become the title when the fast model fails"
    );
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn commit_message_uses_fast_model_and_rejects_clean_diff() {
    let provider = Arc::new(MockProvider::new("codex", caps(true, true, true)));
    let diff = "diff --git a/src/lib.rs b/src/lib.rs\n+added line\n";
    provider.queue_lightweight(Ok("feat(core): add fast commit suggestion".to_owned()));
    let (message, source) =
        generate_commit_message(provider.as_ref(), diff, Duration::from_secs(1))
            .await
            .expect("fast-model commit message");
    assert_eq!(message, "feat(core): add fast commit suggestion");
    assert!(matches!(source, TextGenerationSource::ProviderFast));
    let requests: Vec<LightweightRequest> = provider.lightweight_requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].kind, LightweightKind::CommitMessage);
    assert!(requests[0].prompt.contains("+added line"));

    provider.queue_lightweight(Err("down".to_owned()));
    let (fallback, source) =
        generate_commit_message(provider.as_ref(), diff, Duration::from_secs(1))
            .await
            .expect("local commit-message fallback");
    assert!(
        !fallback.trim().is_empty(),
        "the fallback must be non-empty"
    );
    assert!(
        fallback.contains(':'),
        "the fallback must keep a Conventional Commit shape"
    );
    assert!(matches!(source, TextGenerationSource::LocalFallback));

    let error = generate_commit_message(provider.as_ref(), "  \n\t", Duration::from_secs(1))
        .await
        .expect_err("a whitespace-only diff must be rejected");
    assert!(matches!(error, CoreError::InvalidState(_)));
}

#[tokio::test]
async fn queued_provider_switch_injects_handoff_into_queued_turn() {
    let rig = HandoffRig::new(fast_runtime_config()).await;
    rig.complete_two_turns().await;

    // Hold a codex turn open so the provider switch cannot start beside it.
    rig.codex.queue_turn(gated());
    let active = rig
        .send("queued-handoff-active", "work still in progress", None)
        .await;
    assert_eq!(active.status, CommandStatus::Accepted);
    let active_id = active.data["turn_id"]
        .as_str()
        .expect("active turn id")
        .to_owned();
    let active_probe = active_id.clone();
    let storage = rig.storage.clone();
    assert!(
        wait_until(move || {
            let storage = storage.clone();
            let active_id = active_probe.clone();
            async move {
                matches!(
                    turn_status(&storage, &active_id).await,
                    Some(TurnStatus::Preparing) | Some(TurnStatus::Running)
                )
            }
        })
        .await,
        "the codex turn must be active before the provider switch"
    );

    let summary = "Portable handoff: queued switch keeps prior work";
    rig.codex.queue_lightweight(Ok(summary.to_owned()));
    rig.claude.queue_lightweight(Ok(summary.to_owned()));

    let switched = rig
        .send(
            "queued-handoff-switch",
            "continue on claude",
            Some("claude"),
        )
        .await;
    assert_eq!(switched.status, CommandStatus::Accepted);
    assert_eq!(switched.data["dispatch"], "queue_after_active");
    let queued_id = switched.data["queued_turn_id"]
        .as_str()
        .expect("queued turn id")
        .to_owned();
    let claude_probe = rig.claude.clone();
    assert!(
        wait_until(move || {
            let claude = claude_probe.clone();
            async move {
                claude
                    .lightweight_requests()
                    .iter()
                    .any(|request| request.kind == LightweightKind::HandoffSummary)
            }
        })
        .await,
        "the cross-provider switch must prepare a handoff summary"
    );

    rig.codex.release_start();
    let active_done = active_id.clone();
    let storage = rig.storage.clone();
    assert!(
        wait_until(move || {
            let storage = storage.clone();
            let active_id = active_done.clone();
            async move { turn_status(&storage, &active_id).await == Some(TurnStatus::Completed) }
        })
        .await,
        "releasing the gate must complete the active turn"
    );

    let queued_probe = queued_id.clone();
    let claude_probe = rig.claude.clone();
    assert!(
        wait_until(move || {
            let claude = claude_probe.clone();
            let queued_id = queued_probe.clone();
            async move {
                claude
                    .contexts()
                    .iter()
                    .any(|context| context.turn_id == queued_id)
            }
        })
        .await,
        "the queued turn must start on claude"
    );
    let queued_context = rig
        .claude
        .contexts()
        .into_iter()
        .find(|context| context.turn_id == queued_id)
        .expect("queued turn context");
    assert!(
        queued_context.user_message.text.contains(summary),
        "the prepared handoff must reach the queued turn's provider context"
    );

    let activity_turn = queued_id.clone();
    let storage = rig.storage.clone();
    let tid = rig.tid.clone();
    assert!(
        wait_until(move || {
            let storage = storage.clone();
            let tid = tid.clone();
            let turn_id = activity_turn.clone();
            async move {
                handoff_activities(&storage, &tid)
                    .await
                    .iter()
                    .any(|activity| activity.turn_id.as_deref() == Some(turn_id.as_str()))
            }
        })
        .await,
        "a handoff activity must be committed for the queued turn"
    );
    rig.handle.shutdown().await;
}
