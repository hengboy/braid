use super::*;
use braid_core::error::CoreError;
use braid_core::ports::{
    GitWorkspacePort, LightweightKind, LightweightRequest, QuickActionRunnerPort,
    WorkspaceWatcherPort,
};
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

fn title_script(title: &str) -> MockTurnScript {
    MockTurnScript {
        events: vec![NormalizedAgentEvent::TitleSuggested {
            title: title.to_owned(),
        }],
        ..Default::default()
    }
}

async fn wait_for_title(rig: &HandoffRig, tid: &str, expected: &str) -> bool {
    let storage = rig.storage.clone();
    let tid = tid.to_owned();
    let expected = expected.to_owned();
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
                .is_some_and(|thread| thread.title == expected)
        }
    })
    .await
}

async fn wait_for_turn_completion(storage: &Storage, turn_id: &str) -> bool {
    let storage = storage.clone();
    let turn_id = turn_id.to_owned();
    wait_until(move || {
        let storage = storage.clone();
        let turn_id = turn_id.clone();
        async move { turn_status(&storage, &turn_id).await == Some(TurnStatus::Completed) }
    })
    .await
}

fn assistant_script(text: &str) -> MockTurnScript {
    MockTurnScript {
        events: vec![NormalizedAgentEvent::TextDelta {
            text: text.to_owned(),
            segment_id: None,
        }],
        ..Default::default()
    }
}

#[tokio::test]
async fn provider_title_replaces_the_new_thread_placeholder() {
    let rig = HandoffRig::new(fast_runtime_config()).await;
    rig.codex.queue_turn(title_script("Native session title"));
    let first = rig
        .send("title-first", "Fix the flaky checkpoint tests please", None)
        .await;
    assert_eq!(first.status, CommandStatus::Accepted);
    assert!(
        wait_for_title(&rig, &rig.tid, "Native session title").await,
        "the provider-suggested title must replace the placeholder"
    );
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn code_only_prompt_fallback_titles_the_placeholder() {
    let rig = HandoffRig::new(fast_runtime_config()).await;
    let pid = rig
        .storage
        .list_projects()
        .await
        .expect("projects")
        .into_iter()
        .next()
        .expect("project")
        .project_id;
    let created = rig
        .handle
        .submit(envelope(
            "local-title-create",
            Command::ThreadCreate(ThreadCreateParams {
                project_id: pid,
                title: String::new(),
                provider: "codex".to_owned(),
                model: "model-a".to_owned(),
                reasoning_effort: None,
                permission_mode: PermissionMode::Supervised,
                interaction_mode: InteractionMode::Normal,
                workspace_mode: None,
                worktree_base_branch: None,
            }),
        ))
        .await
        .expect("thread create");
    assert_eq!(created.status, CommandStatus::Accepted);
    assert_eq!(created.data["title"], "New Thread");
    let tid = created.data["thread_id"]
        .as_str()
        .expect("thread id")
        .to_owned();

    rig.codex.queue_turn(assistant_script(
        "会话标题：本地生成，不额外调用模型\n\n更多细节",
    ));
    let first = rig
        .handle
        .submit(envelope(
            "local-title-message",
            message(
                &tid,
                "```rust\nfn main() {}\n```",
                DispatchMode::StartImmediately,
                DeliveryIntent::Auto,
                None,
                None,
                None,
            ),
        ))
        .await
        .expect("message submit");
    assert_eq!(first.status, CommandStatus::Accepted);
    let thread = rig
        .storage
        .get_thread(&tid)
        .await
        .expect("thread lookup")
        .expect("thread exists");
    assert_eq!(
        thread.title, "fn main() {}",
        "a code-only prompt must fall back to a non-empty title immediately"
    );
    let turn_id = first.data["turn_id"].as_str().expect("turn id").to_owned();
    assert!(
        wait_for_turn_completion(&rig.storage, &turn_id).await,
        "the turn must finish"
    );
    let thread = rig
        .storage
        .get_thread(&tid)
        .await
        .expect("thread lookup")
        .expect("thread exists");
    assert_eq!(
        thread.title, "fn main() {}",
        "the prompt fallback title must stay over a later reply derivation"
    );
    assert!(
        rig.codex.lightweight_requests().is_empty(),
        "local derivation must not call a model"
    );
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn short_first_prompt_titles_the_placeholder_thread_immediately() {
    let rig = HandoffRig::new(fast_runtime_config()).await;
    let pid = rig
        .storage
        .list_projects()
        .await
        .expect("projects")
        .into_iter()
        .next()
        .expect("project")
        .project_id;
    for (index, (prompt, expected)) in [
        ("hi", "hi"),
        ("测试", "测试"),
        ("New Thread", "New Thread prompt"),
    ]
    .into_iter()
    .enumerate()
    {
        let created = rig
            .handle
            .submit(envelope(
                &format!("short-title-create-{index}"),
                Command::ThreadCreate(ThreadCreateParams {
                    project_id: pid.clone(),
                    title: String::new(),
                    provider: "codex".to_owned(),
                    model: "model-a".to_owned(),
                    reasoning_effort: None,
                    permission_mode: PermissionMode::Supervised,
                    interaction_mode: InteractionMode::Normal,
                    workspace_mode: None,
                    worktree_base_branch: None,
                }),
            ))
            .await
            .expect("thread create");
        assert_eq!(created.status, CommandStatus::Accepted);
        assert_eq!(created.data["title"], "New Thread");
        let tid = created.data["thread_id"]
            .as_str()
            .expect("thread id")
            .to_owned();

        let submitted = rig
            .handle
            .submit(envelope(
                &format!("short-title-message-{index}"),
                message(
                    &tid,
                    prompt,
                    DispatchMode::StartImmediately,
                    DeliveryIntent::Auto,
                    None,
                    None,
                    None,
                ),
            ))
            .await
            .expect("message submit");
        assert_eq!(submitted.status, CommandStatus::Accepted);
        let thread = rig
            .storage
            .get_thread(&tid)
            .await
            .expect("thread lookup")
            .expect("thread exists");
        assert_eq!(
            thread.title, expected,
            "a short first prompt must replace the placeholder on accepted submit"
        );
        assert_ne!(thread.title, "New Thread");
    }
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn short_first_prompt_plans_the_placeholder_worktree_branch() {
    let dir = tempfile::tempdir().expect("temp dir");
    let root = dir.path().join("repo-root");
    std::fs::create_dir_all(root.join("worktree")).expect("usable worktree root");
    let storage = open_storage(dir.path()).await;
    let provider = Arc::new(MockProvider::new("codex", caps(true, true, true)));
    provider.queue_lightweight(Ok("feature/hello\n".to_owned()));
    let registry: Arc<dyn ProviderRegistry> = Arc::new(MockRegistry::new(vec![provider.clone()]));
    let ports = Arc::new(super::slice_b1::FakePorts::default());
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
            "short-branch-create",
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

    let submitted = handle
        .submit(envelope(
            "short-branch-message",
            message(
                &tid,
                "hi",
                DispatchMode::StartImmediately,
                DeliveryIntent::Auto,
                None,
                None,
                None,
            ),
        ))
        .await
        .expect("submit message");
    assert_eq!(submitted.status, CommandStatus::Accepted, "{submitted:?}");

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
                    .is_some_and(|workspace| workspace.branch_name == "feature/hello")
            }
        })
        .await,
        "a short first prompt must still plan the placeholder worktree branch rename"
    );
    let renamed = ports.calls().renamed;
    assert_eq!(renamed.len(), 1);
    assert_eq!(renamed[0].branch_name, placeholder);
    assert_eq!(renamed[0].proposed_branch, "feature/hello");
    let thread = storage
        .get_thread(&tid)
        .await
        .expect("thread")
        .expect("persisted thread");
    assert_eq!(thread.title, "hi");
    let requests = provider.lightweight_requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].kind, LightweightKind::BranchName);
    assert!(requests[0].prompt.contains("hi"));
    handle.shutdown().await;
}

#[tokio::test]
async fn first_message_derives_the_title_immediately_and_provider_title_still_wins() {
    let rig = HandoffRig::new(fast_runtime_config()).await;
    let pid = rig
        .storage
        .list_projects()
        .await
        .expect("projects")
        .into_iter()
        .next()
        .expect("project")
        .project_id;
    let created = rig
        .handle
        .submit(envelope(
            "instant-title-create",
            Command::ThreadCreate(ThreadCreateParams {
                project_id: pid,
                title: String::new(),
                provider: "codex".to_owned(),
                model: "model-a".to_owned(),
                reasoning_effort: None,
                permission_mode: PermissionMode::Supervised,
                interaction_mode: InteractionMode::Normal,
                workspace_mode: None,
                worktree_base_branch: None,
            }),
        ))
        .await
        .expect("thread create");
    assert_eq!(created.status, CommandStatus::Accepted);
    let tid = created.data["thread_id"]
        .as_str()
        .expect("thread id")
        .to_owned();

    rig.codex.queue_turn(MockTurnScript {
        gate_start: true,
        events: vec![NormalizedAgentEvent::TitleSuggested {
            title: "Provider refined title".to_owned(),
        }],
        ..Default::default()
    });
    let first = rig
        .handle
        .submit(envelope(
            "instant-title-message",
            message(
                &tid,
                "Fix the flaky checkpoint tests please",
                DispatchMode::StartImmediately,
                DeliveryIntent::Auto,
                None,
                None,
                None,
            ),
        ))
        .await
        .expect("message submit");
    assert_eq!(first.status, CommandStatus::Accepted);
    let thread = rig
        .storage
        .get_thread(&tid)
        .await
        .expect("thread lookup")
        .expect("thread exists");
    assert_eq!(
        thread.title, "Fix the flaky checkpoint tests please",
        "the first accepted message must replace the placeholder before the provider starts"
    );
    let events = rig
        .storage
        .events_after(&format!("thread:{tid}"), 0, i64::MAX)
        .await
        .expect("events");
    assert!(
        events.iter().any(|entry| matches!(
            &entry.event,
            ServerEvent::ThreadUpdated { thread }
                if thread.title == "Fix the flaky checkpoint tests please"
        )),
        "the committed thread stream must carry the derived title immediately"
    );

    rig.codex.release_start();
    assert!(
        wait_for_title(&rig, &tid, "Provider refined title").await,
        "a later provider title must still replace the local title"
    );
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn first_message_keeps_a_manual_title_lock() {
    let rig = HandoffRig::new(fast_runtime_config()).await;
    let pid = rig
        .storage
        .list_projects()
        .await
        .expect("projects")
        .into_iter()
        .next()
        .expect("project")
        .project_id;
    let created = rig
        .handle
        .submit(envelope(
            "locked-title-create",
            Command::ThreadCreate(ThreadCreateParams {
                project_id: pid,
                title: String::new(),
                provider: "codex".to_owned(),
                model: "model-a".to_owned(),
                reasoning_effort: None,
                permission_mode: PermissionMode::Supervised,
                interaction_mode: InteractionMode::Normal,
                workspace_mode: None,
                worktree_base_branch: None,
            }),
        ))
        .await
        .expect("thread create");
    assert_eq!(created.status, CommandStatus::Accepted);
    let tid = created.data["thread_id"]
        .as_str()
        .expect("thread id")
        .to_owned();
    let renamed = rig
        .handle
        .submit(envelope(
            "locked-title-rename",
            Command::ThreadRename {
                thread_id: tid.clone(),
                title: "Manual title".to_owned(),
            },
        ))
        .await
        .expect("rename submit");
    assert_eq!(renamed.status, CommandStatus::Accepted);

    rig.codex
        .queue_turn(assistant_script("Assistant reply title"));
    let first = rig
        .handle
        .submit(envelope(
            "locked-title-message",
            message(
                &tid,
                "Fix the flaky checkpoint tests please",
                DispatchMode::StartImmediately,
                DeliveryIntent::Auto,
                None,
                None,
                None,
            ),
        ))
        .await
        .expect("message submit");
    assert_eq!(first.status, CommandStatus::Accepted);
    let turn_id = first.data["turn_id"].as_str().expect("turn id").to_owned();
    assert!(
        wait_for_turn_completion(&rig.storage, &turn_id).await,
        "the turn must finish"
    );
    let thread = rig
        .storage
        .get_thread(&tid)
        .await
        .expect("thread lookup")
        .expect("thread exists");
    assert_eq!(
        thread.title, "Manual title",
        "a locked title must not be replaced by the prompt derivation"
    );
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn native_title_already_present_skips_derivation() {
    let config = RuntimeConfig {
        // Keep the background worker out of the way so the explicit passes below are the ones that
        // process the generation effect.
        outbox_poll_interval: Duration::from_secs(3600),
        ..fast_runtime_config()
    };
    let rig = HandoffRig::new(config).await;
    rig.codex.queue_turn(title_script("Native title"));
    let first = rig.send("title-first", "first native turn", None).await;
    assert_eq!(first.status, CommandStatus::Accepted);
    assert!(
        wait_for_title(&rig, &rig.tid, "Native title").await,
        "the native title must apply before derivation runs"
    );
    let turn_id = first.data["turn_id"].as_str().expect("turn id").to_owned();
    assert!(
        wait_for_turn_completion(&rig.storage, &turn_id).await,
        "the turn must complete so its title effect is scheduled"
    );
    let mut processed = false;
    for _ in 0..5 {
        if rig
            .handle
            .run_outbox_once()
            .await
            .expect("outbox pass")
            .as_deref()
            == Some("gen_title")
        {
            processed = true;
            break;
        }
    }
    assert!(processed, "the title effect must be processed");
    let thread = rig
        .storage
        .get_thread(&rig.tid)
        .await
        .expect("thread lookup")
        .expect("thread exists");
    assert_eq!(
        thread.title, "Native title",
        "a title that already landed must not be replaced"
    );
    assert!(
        rig.codex.lightweight_requests().is_empty(),
        "title derivation must not call a model once a title is present"
    );
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn later_provider_title_keeps_manual_title() {
    let rig = HandoffRig::new(fast_runtime_config()).await;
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
    assert_eq!(title_locked(&rig.storage, &rig.tid).await, "1");

    rig.codex.queue_turn(title_script("Later native title"));
    let response = rig
        .send("title-after-lock", "another turn after rename", None)
        .await;
    assert_eq!(response.status, CommandStatus::Accepted);
    let turn_id = response.data["turn_id"]
        .as_str()
        .expect("turn id")
        .to_owned();
    assert!(
        wait_for_turn_completion(&rig.storage, &turn_id).await,
        "the later turn must finish after applying its provider title"
    );
    let thread = rig
        .storage
        .get_thread(&rig.tid)
        .await
        .expect("thread lookup")
        .expect("thread exists");
    assert_eq!(
        thread.title, "Manual title",
        "a manual rename must keep later provider titles out"
    );
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn later_provider_title_replaces_earlier_provider_title() {
    let rig = HandoffRig::new(fast_runtime_config()).await;
    rig.codex.queue_turn(title_script("First native title"));
    let first = rig.send("title-first", "first native turn", None).await;
    assert_eq!(first.status, CommandStatus::Accepted);
    assert!(
        wait_for_title(&rig, &rig.tid, "First native title").await,
        "the first provider title must apply"
    );

    rig.codex
        .queue_turn(title_script("Second   native\ntitle line two"));
    let second = rig.send("title-second", "second native turn", None).await;
    assert_eq!(second.status, CommandStatus::Accepted);
    assert!(
        wait_for_title(&rig, &rig.tid, "Second native").await,
        "an unlocked thread must keep only the newest provider title"
    );
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn empty_provider_title_keeps_the_current_title() {
    let rig = HandoffRig::new(fast_runtime_config()).await;
    rig.codex.queue_turn(title_script("Kept title"));
    let first = rig.send("title-first", "first native turn", None).await;
    assert_eq!(first.status, CommandStatus::Accepted);
    assert!(
        wait_for_title(&rig, &rig.tid, "Kept title").await,
        "the first provider title must apply"
    );

    rig.codex.queue_turn(title_script("  \n\t "));
    let second = rig.send("title-empty", "second native turn", None).await;
    assert_eq!(second.status, CommandStatus::Accepted);
    let turn_id = second.data["turn_id"].as_str().expect("turn id").to_owned();
    assert!(
        wait_for_turn_completion(&rig.storage, &turn_id).await,
        "the empty-title turn must finish"
    );
    let thread = rig
        .storage
        .get_thread(&rig.tid)
        .await
        .expect("thread lookup")
        .expect("thread exists");
    assert_eq!(
        thread.title, "Kept title",
        "an empty provider title must not clear the current title"
    );
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn untitled_thread_takes_its_title_from_the_first_prompt() {
    let dir = tempfile::tempdir().expect("temp dir");
    let provider = Arc::new(MockProvider::new("codex", caps(true, true, true)));
    let (storage, handle) =
        runtime_with_config(dir.path(), vec![provider], fast_runtime_config()).await;
    let pid = project(&storage).await;
    let response = handle
        .submit(envelope(
            "empty-title-create",
            Command::ThreadCreate(ThreadCreateParams {
                project_id: pid,
                title: String::new(),
                provider: "codex".to_owned(),
                model: "model-a".to_owned(),
                reasoning_effort: None,
                permission_mode: PermissionMode::Supervised,
                interaction_mode: InteractionMode::Normal,
                workspace_mode: None,
                worktree_base_branch: None,
            }),
        ))
        .await
        .expect("thread create");
    assert_eq!(response.status, CommandStatus::Accepted);
    assert_eq!(response.data["title"], "New Thread");
    let thread_id = response.data["thread_id"]
        .as_str()
        .expect("thread id")
        .to_owned();
    let thread = storage
        .get_thread(&thread_id)
        .await
        .expect("thread lookup")
        .expect("thread exists");
    assert_eq!(thread.title, "New Thread");

    let submitted = handle
        .submit(envelope(
            "empty-title-message",
            message(
                &thread_id,
                "first prompt without a provider title",
                DispatchMode::StartImmediately,
                DeliveryIntent::Auto,
                None,
                None,
                None,
            ),
        ))
        .await
        .expect("message submit");
    assert_eq!(submitted.status, CommandStatus::Accepted);
    let turn_id = submitted.data["turn_id"]
        .as_str()
        .expect("turn id")
        .to_owned();
    assert!(
        wait_for_turn_completion(&storage, &turn_id).await,
        "the first turn must complete"
    );
    let thread = storage
        .get_thread(&thread_id)
        .await
        .expect("thread lookup")
        .expect("thread exists");
    assert_eq!(
        thread.title, "first prompt without a provider title",
        "the first prompt must title the thread before the provider reports one"
    );
    handle.shutdown().await;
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
    for provider in [&rig.codex, &rig.claude] {
        assert!(
            !provider
                .lightweight_requests()
                .iter()
                .any(|request| request.kind == LightweightKind::HandoffSummary),
            "the queued path must use a deterministic local handoff without waiting on a fast model"
        );
    }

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
        queued_context
            .user_message
            .text
            .contains("Portable handoff")
            && queued_context
                .user_message
                .text
                .contains("Previous provider: codex")
            && queued_context
                .user_message
                .text
                .contains("Next provider: claude")
            && queued_context
                .user_message
                .text
                .contains("first handoff turn"),
        "the deterministic local handoff must reach the queued turn's provider context: {}",
        queued_context.user_message.text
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
    let activity = handoff_activities(&rig.storage, &rig.tid)
        .await
        .into_iter()
        .find(|activity| activity.turn_id.as_deref() == Some(queued_id.as_str()))
        .expect("queued handoff card");
    assert_eq!(activity.payload["source"], "local_fallback");
    rig.handle.shutdown().await;
}
