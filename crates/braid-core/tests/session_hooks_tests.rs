//! End-to-end proof that a committed lifecycle event reaches a host hook.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use braid_core::blob_store::BlobStore;
use braid_core::ports::{NormalizedAgentEvent, ProviderRegistry};
use braid_core::runtime::hooks::{
    HookCondition, HookCwd, HookEvent, HookEventKind, HookSpec, parse_hooks,
};
use braid_core::runtime::{Runtime, RuntimeConfig};
use braid_core::storage::{Storage, StorageConfig};
use braid_core::testing::{MockProvider, MockRegistry, MockTurnScript};
use braid_protocol::browser::{
    BrowserApproval, BrowserApprovalActionKind, BrowserApprovalStatus, BrowserSession,
};
use braid_protocol::domain::{
    ApprovalKind, ApprovalRequest, BackgroundTaskStatus, BackgroundTaskSummary, DeliveryIntent,
    DispatchMode, InteractionMode, PermissionMode, ServerEvent, ThreadStatus, UserMessage,
};
use braid_protocol::host::ProviderCapabilities;
use braid_protocol::rpc::{
    Command, CommandEnvelope, CommandStatus, MessageSubmitParams, ThreadCreateParams,
};
use sqlx::Row;

#[test]
fn checked_in_example_parses_with_stable_hooks() {
    let specs = parse_hooks(
        include_str!("../../../hooks.example.toml"),
        Path::new("hooks.example.toml"),
    )
    .expect("hooks.example.toml parses");
    let ids: Vec<&str> = specs.iter().map(|spec| spec.id.as_str()).collect();
    assert_eq!(
        ids,
        vec![
            "notify-approval",
            "notify-question",
            "webhook-turn-ended",
            "webhook-changes-pushed",
            "lint-after-turn",
        ]
    );
    let by_id: BTreeMap<&str, &HookSpec> =
        specs.iter().map(|spec| (spec.id.as_str(), spec)).collect();
    assert!(
        by_id["notify-approval"]
            .event
            .matches(HookEventKind::ApprovalWaiting)
    );
    assert_eq!(by_id["notify-approval"].cwd, HookCwd::Host);
    assert_eq!(by_id["notify-approval"].timeout, Duration::from_secs(10));
    assert!(by_id["notify-approval"].enabled);
    assert!(
        by_id["notify-question"]
            .event
            .matches(HookEventKind::QuestionWaiting)
    );
    assert!(
        by_id["webhook-turn-ended"]
            .event
            .matches(HookEventKind::TurnEnded)
    );
    assert!(!by_id["webhook-turn-ended"].enabled);
    assert!(
        by_id["webhook-changes-pushed"]
            .event
            .matches(HookEventKind::ChangesPushed)
    );
    assert!(!by_id["webhook-changes-pushed"].enabled);
    assert!(
        by_id["lint-after-turn"]
            .event
            .matches(HookEventKind::TurnEnded)
    );
    assert_eq!(by_id["lint-after-turn"].cwd, HookCwd::Thread);
    assert_eq!(by_id["lint-after-turn"].timeout, Duration::from_secs(60));
    assert!(!by_id["lint-after-turn"].enabled);
    for spec in &specs {
        assert!(
            HookEventKind::ALL
                .iter()
                .any(|kind| spec.event.matches(*kind))
        );
    }
}

#[test]
fn legacy_minimal_hooks_document_parses_to_expected_specs() {
    let legacy = r#"
[[hooks]]
id = "approval-observer"
event = "approval.waiting"
command = "/usr/bin/true"

[[hooks]]
id = "turn-observer"
event = "turn.ended"
command = "/bin/echo"
args = ["done"]
cwd = "thread"
timeout_secs = 5
enabled = false

[hooks.env]
BRAID_NOTIFY = "1"
"#;
    let specs = parse_hooks(legacy, Path::new("hooks.toml")).expect("legacy hooks parse");
    assert_eq!(
        specs,
        vec![
            HookSpec {
                id: "approval-observer".to_owned(),
                event: HookEventKind::ApprovalWaiting.into(),
                when: HookCondition::default(),
                command: "/usr/bin/true".to_owned(),
                args: Vec::new(),
                cwd: HookCwd::Thread,
                timeout: Duration::from_secs(10),
                env: BTreeMap::new(),
                enabled: true,
            },
            HookSpec {
                id: "turn-observer".to_owned(),
                event: HookEventKind::TurnEnded.into(),
                when: HookCondition::default(),
                command: "/bin/echo".to_owned(),
                args: vec!["done".to_owned()],
                cwd: HookCwd::Thread,
                timeout: Duration::from_secs(5),
                env: BTreeMap::from([("BRAID_NOTIFY".to_owned(), "1".to_owned())]),
                enabled: false,
            },
        ]
    );
}

#[tokio::test]
async fn thread_started_reaches_a_host_hook() {
    let dir = tempfile::tempdir().expect("temp dir");
    let storage = Storage::open(StorageConfig {
        data_dir: dir.path().to_path_buf(),
        ..StorageConfig::default()
    })
    .await
    .expect("storage");
    let project = storage
        .create_project("Hooks", &dir.path().to_string_lossy(), "main")
        .await
        .expect("project");
    let provider = Arc::new(MockProvider::new("codex", ProviderCapabilities::default()));
    let registry: Arc<dyn ProviderRegistry> = Arc::new(MockRegistry::new(vec![provider]));
    let spec = HookSpec {
        id: "capture-started".to_owned(),
        event: HookEventKind::ThreadStarted.into(),
        when: HookCondition::default(),
        command: "/bin/sh".to_owned(),
        args: vec!["-c".to_owned(), "cat > started.json".to_owned()],
        cwd: HookCwd::Host,
        timeout: std::time::Duration::from_secs(5),
        env: BTreeMap::new(),
        enabled: true,
    };
    let runtime = Runtime::spawn(
        storage.clone(),
        registry,
        BlobStore::new(dir.path().join("blobs")),
        RuntimeConfig {
            hooks: vec![spec],
            data_dir: dir.path().to_path_buf(),
            host_id: Some("test-host".to_owned()),
            outbox_poll_interval: std::time::Duration::from_millis(10),
            ..RuntimeConfig::default()
        },
    )
    .await
    .expect("runtime");

    let response = runtime
        .submit(CommandEnvelope {
            command_id: "create-thread".to_owned(),
            command: Command::ThreadCreate(ThreadCreateParams {
                project_id: project.project_id,
                title: "Hooked thread".to_owned(),
                provider: "codex".to_owned(),
                model: "gpt-5".to_owned(),
                reasoning_effort: None,
                permission_mode: PermissionMode::Supervised,
                interaction_mode: InteractionMode::Normal,
                workspace_mode: None,
                worktree_base_branch: None,
            }),
        })
        .await
        .expect("create thread");
    assert_eq!(
        response.status,
        braid_protocol::rpc::CommandStatus::Accepted
    );

    let effect_file = dir.path().join("started.json");
    let mut captured = None;
    for _ in 0..500 {
        // The hook shell creates the file before the redirection writes the payload; accept only
        // a non-empty document so a mid-write read cannot fail JSON parsing.
        if effect_file.exists() {
            let output = std::fs::read_to_string(&effect_file).expect("hook output");
            if !output.trim().is_empty() {
                captured = Some(output);
                break;
            }
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    let captured = captured.expect("hook output written by the background worker");
    let parsed: serde_json::Value = serde_json::from_str(&captured).expect("hook JSON");
    assert_eq!(parsed["event"], "thread.started");
    assert_eq!(parsed["thread_id"], response.data["thread_id"]);
    assert_eq!(parsed["host_id"], "test-host");

    runtime.shutdown().await;
}

#[tokio::test]
async fn checkout_hooks_reach_a_host_hook() {
    let dir = tempfile::tempdir().expect("temp dir");
    let storage = Storage::open(StorageConfig {
        data_dir: dir.path().to_path_buf(),
        ..StorageConfig::default()
    })
    .await
    .expect("storage");
    let provider = Arc::new(MockProvider::new("codex", ProviderCapabilities::default()));
    let registry: Arc<dyn ProviderRegistry> = Arc::new(MockRegistry::new(vec![provider]));
    let specs = vec![
        HookSpec {
            id: "capture-committed".to_owned(),
            event: HookEventKind::ChangesCommitted.into(),
            when: HookCondition::default(),
            command: "/bin/sh".to_owned(),
            args: vec!["-c".to_owned(), "cat > committed.json".to_owned()],
            cwd: HookCwd::Host,
            timeout: std::time::Duration::from_secs(5),
            env: BTreeMap::new(),
            enabled: true,
        },
        HookSpec {
            id: "capture-pushed".to_owned(),
            event: HookEventKind::ChangesPushed.into(),
            when: HookCondition::default(),
            command: "/bin/sh".to_owned(),
            args: vec!["-c".to_owned(), "cat > pushed.json".to_owned()],
            cwd: HookCwd::Host,
            timeout: std::time::Duration::from_secs(5),
            env: BTreeMap::new(),
            enabled: true,
        },
    ];
    let runtime = Runtime::spawn(
        storage.clone(),
        registry,
        BlobStore::new(dir.path().join("blobs")),
        RuntimeConfig {
            hooks: specs,
            data_dir: dir.path().to_path_buf(),
            host_id: Some("test-host".to_owned()),
            outbox_poll_interval: std::time::Duration::from_millis(10),
            ..RuntimeConfig::default()
        },
    )
    .await
    .expect("runtime");

    runtime
        .notify_checkout_committed(
            "ws-1",
            Some("thread-1"),
            "braid/thread-1",
            "abc123",
            Some("Tighten the hook payload"),
        )
        .await;
    runtime
        .notify_checkout_pushed("ws-1", Some("thread-1"), "braid/thread-1", "abc123")
        .await;

    let committed_path = dir.path().join("committed.json");
    let pushed_path = dir.path().join("pushed.json");
    let mut committed = None;
    let mut pushed = None;
    for _ in 0..500 {
        // The hook shell creates each file before its redirection writes the payload, so a file
        // that exists may still be empty; accept it only once the payload has landed.
        if committed.is_none() && committed_path.exists() {
            let output = std::fs::read_to_string(&committed_path).expect("committed output");
            if !output.trim().is_empty() {
                committed = Some(output);
            }
        }
        if pushed.is_none() && pushed_path.exists() {
            let output = std::fs::read_to_string(&pushed_path).expect("pushed output");
            if !output.trim().is_empty() {
                pushed = Some(output);
            }
        }
        if committed.is_some() && pushed.is_some() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }

    let committed: serde_json::Value =
        serde_json::from_str(&committed.expect("committed hook output")).expect("committed JSON");
    assert_eq!(committed["event"], "changes.committed");
    assert_eq!(committed["hook_version"], "braid.hook.v1");
    assert_eq!(committed["thread_id"], "thread-1");
    assert_eq!(committed["data"]["workspace_id"], "ws-1");
    assert_eq!(committed["data"]["branch"], "braid/thread-1");
    assert_eq!(committed["data"]["head"], "abc123");
    assert_eq!(committed["data"]["subject"], "Tighten the hook payload");

    let pushed: serde_json::Value =
        serde_json::from_str(&pushed.expect("pushed hook output")).expect("pushed JSON");
    assert_eq!(pushed["event"], "changes.pushed");
    assert_eq!(pushed["hook_version"], "braid.hook.v1");
    assert_eq!(pushed["thread_id"], "thread-1");
    assert_eq!(pushed["data"]["workspace_id"], "ws-1");
    assert_eq!(pushed["data"]["branch"], "braid/thread-1");
    assert_eq!(pushed["data"]["head"], "abc123");
    assert!(pushed["data"].get("subject").is_none());

    runtime.shutdown().await;
}

async fn wait_for_hook_event(
    receiver: &mut tokio::sync::broadcast::Receiver<HookEvent>,
    mut predicate: impl FnMut(&HookEvent) -> bool,
) -> HookEvent {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        let event = tokio::time::timeout(remaining, receiver.recv())
            .await
            .expect("timed out waiting for a hook event")
            .expect("hook subscription closed");
        if predicate(&event) {
            return event;
        }
    }
}

fn message_envelope(command_id: &str, thread_id: &str, text: &str) -> CommandEnvelope {
    CommandEnvelope {
        command_id: command_id.to_owned(),
        command: Command::MessageSubmit(MessageSubmitParams {
            thread_id: thread_id.to_owned(),
            message: UserMessage {
                text: text.to_owned(),
                attachments: Vec::new(),
            },
            dispatch_mode: DispatchMode::StartImmediately,
            delivery_intent: DeliveryIntent::Auto,
            provider: None,
            model: None,
            reasoning_effort: None,
            permission_mode: None,
            interaction_mode: None,
        }),
    }
}

#[tokio::test]
async fn empty_specs_still_derive_for_builtin_subscribers() {
    let dir = tempfile::tempdir().expect("temp dir");
    let storage = Storage::open(StorageConfig {
        data_dir: dir.path().to_path_buf(),
        ..StorageConfig::default()
    })
    .await
    .expect("storage");
    let project = storage
        .create_project("Hooks", &dir.path().to_string_lossy(), "main")
        .await
        .expect("project");
    let provider = Arc::new(MockProvider::new("codex", ProviderCapabilities::default()));
    let registry: Arc<dyn ProviderRegistry> = Arc::new(MockRegistry::new(vec![provider.clone()]));
    let runtime = Runtime::spawn(
        storage.clone(),
        registry,
        BlobStore::new(dir.path().join("blobs")),
        RuntimeConfig {
            hooks: Vec::new(),
            data_dir: dir.path().to_path_buf(),
            host_id: Some("test-host".to_owned()),
            outbox_poll_interval: Duration::from_millis(10),
            ..RuntimeConfig::default()
        },
    )
    .await
    .expect("runtime");
    let mut events = runtime.subscribe_hook_events();

    let created = runtime
        .submit(CommandEnvelope {
            command_id: "create-thread".to_owned(),
            command: Command::ThreadCreate(ThreadCreateParams {
                project_id: project.project_id,
                title: "Unconfigured hooks".to_owned(),
                provider: "codex".to_owned(),
                model: "gpt-5".to_owned(),
                reasoning_effort: None,
                permission_mode: PermissionMode::Supervised,
                interaction_mode: InteractionMode::Normal,
                workspace_mode: None,
                worktree_base_branch: None,
            }),
        })
        .await
        .expect("create thread");
    assert_eq!(created.status, CommandStatus::Accepted);
    let thread_id = created.data["thread_id"]
        .as_str()
        .expect("thread id")
        .to_owned();

    let started = wait_for_hook_event(&mut events, |event| {
        event.event == HookEventKind::ThreadStarted
    })
    .await;
    assert_eq!(started.thread_id.as_deref(), Some(thread_id.as_str()));
    assert_eq!(started.host_id.as_deref(), Some("test-host"));
    assert_eq!(started.hook_version, "braid.hook.v1");
    assert!(started.event_id.starts_with(&format!("{thread_id}:")));
    assert_eq!(started.data["thread"]["thread_id"], thread_id.as_str());

    let submitted = runtime
        .submit(message_envelope("submit-1", &thread_id, "hello"))
        .await
        .expect("submit message");
    assert_eq!(submitted.status, CommandStatus::Accepted);
    let ended =
        wait_for_hook_event(&mut events, |event| event.event == HookEventKind::TurnEnded).await;
    assert_eq!(ended.thread_id.as_deref(), Some(thread_id.as_str()));
    assert_eq!(ended.data["outcome"], "completed");

    for _ in 0..500 {
        if storage
            .get_thread(&thread_id)
            .await
            .expect("thread")
            .is_some_and(|thread| thread.status == ThreadStatus::Idle)
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(
        storage
            .get_thread(&thread_id)
            .await
            .expect("thread")
            .is_some_and(|thread| thread.status == ThreadStatus::Idle)
    );

    provider.queue_turn(MockTurnScript {
        events: vec![NormalizedAgentEvent::ApprovalRequested {
            request_id: "req-1".to_owned(),
            kind: ApprovalKind::ToolApproval,
            request: ApprovalRequest::default(),
        }],
        await_approval: true,
        ..MockTurnScript::default()
    });
    let submitted = runtime
        .submit(message_envelope("submit-2", &thread_id, "needs approval"))
        .await
        .expect("submit message");
    assert_eq!(submitted.status, CommandStatus::Accepted);
    let waiting = wait_for_hook_event(&mut events, |event| {
        event.event == HookEventKind::ApprovalWaiting
    })
    .await;
    assert_eq!(waiting.thread_id.as_deref(), Some(thread_id.as_str()));
    assert_eq!(waiting.data["kind"], "tool_approval");

    let run_hook_effects: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM outbox_effects WHERE effect_type = 'run_hook'")
            .fetch_one(storage.read_pool())
            .await
            .expect("count");
    assert_eq!(
        run_hook_effects, 0,
        "empty hooks.toml must not enqueue any run_hook effect"
    );

    runtime.shutdown().await;
}

#[tokio::test]
async fn detached_checkout_events_reach_builtin_subscribers_without_specs() {
    let dir = tempfile::tempdir().expect("temp dir");
    let storage = Storage::open(StorageConfig {
        data_dir: dir.path().to_path_buf(),
        ..StorageConfig::default()
    })
    .await
    .expect("storage");
    let provider = Arc::new(MockProvider::new("codex", ProviderCapabilities::default()));
    let registry: Arc<dyn ProviderRegistry> = Arc::new(MockRegistry::new(vec![provider]));
    let runtime = Runtime::spawn(
        storage.clone(),
        registry,
        BlobStore::new(dir.path().join("blobs")),
        RuntimeConfig {
            hooks: Vec::new(),
            data_dir: dir.path().to_path_buf(),
            host_id: Some("test-host".to_owned()),
            outbox_poll_interval: Duration::from_millis(10),
            ..RuntimeConfig::default()
        },
    )
    .await
    .expect("runtime");
    let mut events = runtime.subscribe_hook_events();

    runtime
        .notify_checkout_committed(
            "ws-1",
            Some("thread-1"),
            "braid/thread-1",
            "abc123",
            Some("Detached event"),
        )
        .await;
    let committed = wait_for_hook_event(&mut events, |event| {
        event.event == HookEventKind::ChangesCommitted
    })
    .await;
    assert!(committed.event_id.starts_with("detached:"));
    assert_eq!(committed.thread_id.as_deref(), Some("thread-1"));
    assert_eq!(committed.data["workspace_id"], "ws-1");
    assert_eq!(committed.data["branch"], "braid/thread-1");
    assert_eq!(committed.data["head"], "abc123");
    assert_eq!(committed.data["subject"], "Detached event");

    runtime
        .notify_checkout_pushed("ws-1", Some("thread-1"), "braid/thread-1", "abc123")
        .await;
    let pushed = wait_for_hook_event(&mut events, |event| {
        event.event == HookEventKind::ChangesPushed
    })
    .await;
    assert!(pushed.event_id.starts_with("detached:"));
    assert_eq!(pushed.thread_id.as_deref(), Some("thread-1"));
    assert_eq!(pushed.data["workspace_id"], "ws-1");
    assert!(pushed.data.get("subject").is_none());

    let run_hook_effects: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM outbox_effects WHERE effect_type = 'run_hook'")
            .fetch_one(storage.read_pool())
            .await
            .expect("count");
    assert_eq!(run_hook_effects, 0);

    runtime.shutdown().await;
}

fn background_task(
    task_id: &str,
    status: BackgroundTaskStatus,
    updated_at: i64,
) -> BackgroundTaskSummary {
    BackgroundTaskSummary {
        task_id: task_id.to_owned(),
        thread_id: "thread-1".to_owned(),
        turn_id: "turn-1".to_owned(),
        status,
        title: "Background task".to_owned(),
        updated_at,
        ..BackgroundTaskSummary::default()
    }
}

fn browser_approval(status: BrowserApprovalStatus) -> BrowserApproval {
    BrowserApproval {
        approval_id: "ba-1".to_owned(),
        session_id: "bs-1".to_owned(),
        thread_id: Some("thread-1".to_owned()),
        turn_id: Some("turn-1".to_owned()),
        action_kind: BrowserApprovalActionKind::UploadFile,
        target_origin: "https://example.test".to_owned(),
        status,
        ..BrowserApproval::default()
    }
}

async fn assert_no_hook_event(receiver: &mut tokio::sync::broadcast::Receiver<HookEvent>) {
    assert!(
        tokio::time::timeout(Duration::from_millis(80), receiver.recv())
            .await
            .is_err(),
        "unexpected extra hook event"
    );
}

#[tokio::test]
async fn direct_source_events_reach_builtin_subscribers_without_specs() {
    let dir = tempfile::tempdir().expect("temp dir");
    let storage = Storage::open(StorageConfig {
        data_dir: dir.path().to_path_buf(),
        ..StorageConfig::default()
    })
    .await
    .expect("storage");
    let provider = Arc::new(MockProvider::new("codex", ProviderCapabilities::default()));
    let registry: Arc<dyn ProviderRegistry> = Arc::new(MockRegistry::new(vec![provider]));
    let runtime = Runtime::spawn(
        storage.clone(),
        registry,
        BlobStore::new(dir.path().join("blobs")),
        RuntimeConfig {
            hooks: Vec::new(),
            data_dir: dir.path().to_path_buf(),
            host_id: Some("test-host".to_owned()),
            outbox_poll_interval: Duration::from_millis(10),
            ..RuntimeConfig::default()
        },
    )
    .await
    .expect("runtime");
    let mut events = runtime.subscribe_hook_events();
    let mut wire = runtime.events();

    runtime
        .publish_observer_event(
            "host:test",
            ServerEvent::ProvidersUpdated {
                providers: Vec::new(),
            },
        )
        .await;
    let providers = wait_for_hook_event(&mut events, |event| {
        event.event == HookEventKind::ProvidersUpdated
    })
    .await;
    assert!(providers.event_id.starts_with("detached:"));
    assert!(providers.thread_id.is_none());
    assert_eq!(providers.data["providers"], serde_json::json!([]));
    let envelope = tokio::time::timeout(Duration::from_secs(2), wire.recv())
        .await
        .expect("wire event")
        .expect("bus open");
    assert_eq!(envelope.stream_id, "host:test");
    assert_eq!(envelope.seq, 0);
    assert!(envelope.hook_event_id.is_none());
    assert_eq!(
        envelope.event,
        ServerEvent::ProvidersUpdated {
            providers: Vec::new(),
        }
    );

    runtime
        .publish_observer_event(
            "host:test",
            ServerEvent::RemoteHostsUpdated { hosts: Vec::new() },
        )
        .await;
    let remote_hosts = wait_for_hook_event(&mut events, |event| {
        event.event == HookEventKind::RemoteHostsUpdated
    })
    .await;
    assert_eq!(remote_hosts.data["hosts"], serde_json::json!([]));

    runtime
        .publish_observer_event(
            "browser",
            ServerEvent::BrowserApprovalRequested {
                approval: browser_approval(BrowserApprovalStatus::Pending),
            },
        )
        .await;
    let waiting = wait_for_hook_event(&mut events, |event| {
        event.event == HookEventKind::BrowserApprovalWaiting
    })
    .await;
    assert_eq!(waiting.thread_id.as_deref(), Some("thread-1"));
    assert_eq!(waiting.data["approval_id"], "ba-1");

    runtime
        .publish_observer_event(
            "browser",
            ServerEvent::BrowserApprovalResolved {
                approval: browser_approval(BrowserApprovalStatus::Approved),
            },
        )
        .await;
    let resolved = wait_for_hook_event(&mut events, |event| {
        event.event == HookEventKind::BrowserApprovalResolved
    })
    .await;
    assert_eq!(resolved.data["status"], "approved");

    runtime
        .publish_observer_event(
            "browser",
            ServerEvent::BrowserSessionOpenedByAgent {
                session: BrowserSession {
                    session_id: "bs-1".to_owned(),
                    thread_id: Some("thread-1".to_owned()),
                    ..BrowserSession::default()
                },
                project_id: Some("project-1".to_owned()),
            },
        )
        .await;
    let opened = wait_for_hook_event(&mut events, |event| {
        event.event == HookEventKind::BrowserSessionOpenedByAgent
    })
    .await;
    assert_eq!(opened.thread_id.as_deref(), Some("thread-1"));
    assert_eq!(opened.data["project_id"], "project-1");

    runtime
        .publish_observer_event(
            "thread:thread-1",
            ServerEvent::BackgroundTaskUpdated {
                task: background_task("task-1", BackgroundTaskStatus::Running, 10),
            },
        )
        .await;
    let started = wait_for_hook_event(&mut events, |event| {
        event.event == HookEventKind::BackgroundTaskStarted
    })
    .await;
    assert_eq!(started.data["task"]["task_id"], "task-1");
    runtime
        .publish_observer_event(
            "thread:thread-1",
            ServerEvent::BackgroundTaskUpdated {
                task: background_task("task-1", BackgroundTaskStatus::Running, 20),
            },
        )
        .await;
    runtime
        .publish_observer_event(
            "thread:thread-1",
            ServerEvent::BackgroundTaskUpdated {
                task: background_task("task-1", BackgroundTaskStatus::Completed, 30),
            },
        )
        .await;
    let finished = wait_for_hook_event(&mut events, |event| {
        event.event == HookEventKind::BackgroundTaskFinished
    })
    .await;
    assert_eq!(finished.data["status"], "completed");
    runtime
        .publish_observer_event(
            "thread:thread-1",
            ServerEvent::BackgroundTaskUpdated {
                task: background_task("task-1", BackgroundTaskStatus::Completed, 40),
            },
        )
        .await;
    assert_no_hook_event(&mut events).await;

    runtime
        .publish_observer_event(
            "thread:thread-1",
            ServerEvent::CollabGuardrailBlocked {
                run_id: "run-1".to_owned(),
                reason: "read_only".to_owned(),
                detail: "blocked a write tool call".to_owned(),
            },
        )
        .await;
    let blocked = wait_for_hook_event(&mut events, |event| {
        event.event == HookEventKind::CollabGuardrailBlocked
    })
    .await;
    assert_eq!(blocked.data["run_id"], "run-1");
    assert_eq!(blocked.data["reason"], "read_only");

    let run_hook_effects: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM outbox_effects WHERE effect_type = 'run_hook'")
            .fetch_one(storage.read_pool())
            .await
            .expect("count");
    assert_eq!(
        run_hook_effects, 0,
        "empty hooks.toml must not enqueue any run_hook effect"
    );

    runtime.shutdown().await;
}

#[tokio::test]
async fn direct_source_events_match_configured_specs_once() {
    let dir = tempfile::tempdir().expect("temp dir");
    let storage = Storage::open(StorageConfig {
        data_dir: dir.path().to_path_buf(),
        ..StorageConfig::default()
    })
    .await
    .expect("storage");
    let provider = Arc::new(MockProvider::new("codex", ProviderCapabilities::default()));
    let registry: Arc<dyn ProviderRegistry> = Arc::new(MockRegistry::new(vec![provider]));
    let specs = vec![
        HookSpec {
            id: "task-started".to_owned(),
            event: HookEventKind::BackgroundTaskStarted.into(),
            when: HookCondition::default(),
            command: "/usr/bin/true".to_owned(),
            args: Vec::new(),
            cwd: HookCwd::Host,
            timeout: Duration::from_secs(5),
            env: BTreeMap::new(),
            enabled: true,
        },
        HookSpec {
            id: "task-finished".to_owned(),
            event: HookEventKind::BackgroundTaskFinished.into(),
            when: HookCondition::default(),
            command: "/usr/bin/true".to_owned(),
            args: Vec::new(),
            cwd: HookCwd::Host,
            timeout: Duration::from_secs(5),
            env: BTreeMap::new(),
            enabled: true,
        },
        HookSpec {
            id: "browser-approval".to_owned(),
            event: HookEventKind::BrowserApprovalWaiting.into(),
            when: HookCondition::default(),
            command: "/usr/bin/true".to_owned(),
            args: Vec::new(),
            cwd: HookCwd::Host,
            timeout: Duration::from_secs(5),
            env: BTreeMap::new(),
            enabled: true,
        },
        HookSpec {
            id: "providers".to_owned(),
            event: HookEventKind::ProvidersUpdated.into(),
            when: HookCondition::default(),
            command: "/usr/bin/true".to_owned(),
            args: Vec::new(),
            cwd: HookCwd::Host,
            timeout: Duration::from_secs(5),
            env: BTreeMap::new(),
            enabled: true,
        },
    ];
    let runtime = Runtime::spawn(
        storage.clone(),
        registry,
        BlobStore::new(dir.path().join("blobs")),
        RuntimeConfig {
            hooks: specs,
            data_dir: dir.path().to_path_buf(),
            host_id: Some("test-host".to_owned()),
            outbox_poll_interval: Duration::from_millis(10),
            ..RuntimeConfig::default()
        },
    )
    .await
    .expect("runtime");
    let mut events = runtime.subscribe_hook_events();

    runtime
        .publish_observer_event(
            "thread:thread-1",
            ServerEvent::BackgroundTaskUpdated {
                task: background_task("task-1", BackgroundTaskStatus::Running, 10),
            },
        )
        .await;
    runtime
        .publish_observer_event(
            "thread:thread-1",
            ServerEvent::BackgroundTaskUpdated {
                task: background_task("task-1", BackgroundTaskStatus::Running, 20),
            },
        )
        .await;
    runtime
        .publish_observer_event(
            "thread:thread-1",
            ServerEvent::BackgroundTaskUpdated {
                task: background_task("task-1", BackgroundTaskStatus::Failed, 30),
            },
        )
        .await;
    runtime
        .publish_observer_event(
            "thread:thread-1",
            ServerEvent::BackgroundTaskUpdated {
                task: background_task("task-1", BackgroundTaskStatus::Failed, 40),
            },
        )
        .await;
    runtime
        .publish_observer_event(
            "browser",
            ServerEvent::BrowserApprovalRequested {
                approval: browser_approval(BrowserApprovalStatus::Pending),
            },
        )
        .await;
    runtime
        .publish_observer_event(
            "host:test",
            ServerEvent::ProvidersUpdated {
                providers: Vec::new(),
            },
        )
        .await;
    runtime
        .publish_observer_event(
            "host:test",
            ServerEvent::RemoteHostsUpdated { hosts: Vec::new() },
        )
        .await;

    wait_for_hook_event(&mut events, |event| {
        event.event == HookEventKind::BackgroundTaskStarted
    })
    .await;
    wait_for_hook_event(&mut events, |event| {
        event.event == HookEventKind::BackgroundTaskFinished
    })
    .await;
    wait_for_hook_event(&mut events, |event| {
        event.event == HookEventKind::BrowserApprovalWaiting
    })
    .await;
    wait_for_hook_event(&mut events, |event| {
        event.event == HookEventKind::ProvidersUpdated
    })
    .await;
    let hosts = wait_for_hook_event(&mut events, |event| {
        event.event == HookEventKind::RemoteHostsUpdated
    })
    .await;
    assert_eq!(hosts.data["hosts"], serde_json::json!([]));

    let rows =
        sqlx::query("SELECT payload_json FROM outbox_effects WHERE effect_type = 'run_hook'")
            .fetch_all(storage.read_pool())
            .await
            .expect("run_hook rows");
    let mut hook_ids: Vec<String> = rows
        .iter()
        .map(|row| {
            let payload: serde_json::Value =
                serde_json::from_str(&row.get::<String, _>("payload_json")).expect("payload");
            payload["hook_id"].as_str().expect("hook_id").to_owned()
        })
        .collect();
    hook_ids.sort();
    assert_eq!(
        hook_ids,
        vec![
            "browser-approval".to_owned(),
            "providers".to_owned(),
            "task-finished".to_owned(),
            "task-started".to_owned(),
        ],
        "repeated progress and unmatched events must not enqueue extra hook runs"
    );

    runtime.shutdown().await;
}

#[test]
fn wildcard_and_when_hooks_parse_strictly() {
    let doc = r#"
[[hooks]]
id = "turn-failed"
event = "turn.*"
command = "/usr/bin/true"
when = { outcome = "failed", provider = "codex" }

[[hooks]]
id = "changes-alias"
event = "changes.*"
command = "/usr/bin/true"
filter = { workspace_id_contains = "ws-" }
"#;
    let specs = parse_hooks(doc, Path::new("hooks.toml")).expect("wildcard when hooks parse");
    assert_eq!(specs[0].event.as_str(), "turn.*");
    assert!(specs[0].event.matches(HookEventKind::TurnEnded));
    assert_eq!(specs[0].when.outcome.as_deref(), Some("failed"));
    assert_eq!(specs[0].when.provider.as_deref(), Some("codex"));
    assert_eq!(specs[1].event.as_str(), "changes.*");
    assert_eq!(specs[1].when.workspace_id_contains.as_deref(), Some("ws-"));

    for (name, doc) in [
        (
            "unknown key",
            "[[hooks]]\nid = \"bad\"\nevent = \"turn.ended\"\ncommand = \"/usr/bin/true\"\nwhen = { nope = \"x\" }\n",
        ),
        (
            "empty value",
            "[[hooks]]\nid = \"bad\"\nevent = \"turn.ended\"\ncommand = \"/usr/bin/true\"\nwhen = { outcome = \"\" }\n",
        ),
        (
            "wrong type",
            "[[hooks]]\nid = \"bad\"\nevent = \"turn.ended\"\ncommand = \"/usr/bin/true\"\nwhen = { provider = 7 }\n",
        ),
        (
            "unknown exact event",
            "[[hooks]]\nid = \"bad\"\nevent = \"turn.finish\"\ncommand = \"/usr/bin/true\"\n",
        ),
        (
            "illegal pattern",
            "[[hooks]]\nid = \"bad\"\nevent = \"turn.*.*\"\ncommand = \"/usr/bin/true\"\n",
        ),
        (
            "unknown namespace",
            "[[hooks]]\nid = \"bad\"\nevent = \"mystery.*\"\ncommand = \"/usr/bin/true\"\n",
        ),
        (
            "duplicate id",
            "[[hooks]]\nid = \"same\"\nevent = \"turn.ended\"\ncommand = \"/usr/bin/true\"\n\n[[hooks]]\nid = \"same\"\nevent = \"turn.started\"\ncommand = \"/usr/bin/true\"\n",
        ),
        (
            "relative cwd",
            "[[hooks]]\nid = \"bad\"\nevent = \"turn.ended\"\ncommand = \"/usr/bin/true\"\ncwd = \"relative/path\"\n",
        ),
    ] {
        assert!(
            parse_hooks(doc, Path::new("hooks.toml")).is_err(),
            "{name} must be rejected"
        );
    }
}

#[tokio::test]
async fn conditional_wildcard_hook_runs_for_matching_event_only() {
    let dir = tempfile::tempdir().expect("temp dir");
    let storage = Storage::open(StorageConfig {
        data_dir: dir.path().to_path_buf(),
        ..StorageConfig::default()
    })
    .await
    .expect("storage");
    let provider = Arc::new(MockProvider::new("codex", ProviderCapabilities::default()));
    let registry: Arc<dyn ProviderRegistry> = Arc::new(MockRegistry::new(vec![provider]));
    let specs = parse_hooks(
        r#"
[[hooks]]
id = "capture-ws1"
event = "changes.*"
command = "/bin/sh"
args = ["-c", "cat > ws1.json"]
cwd = "host"
when = { workspace_id = "ws-1" }

[[hooks]]
id = "capture-ws2"
event = "changes.*"
command = "/bin/sh"
args = ["-c", "cat > ws2.json"]
cwd = "host"
when = { workspace_id = "ws-2" }
"#,
        Path::new("hooks.toml"),
    )
    .expect("hooks");
    let runtime = Runtime::spawn(
        storage.clone(),
        registry,
        BlobStore::new(dir.path().join("blobs")),
        RuntimeConfig {
            hooks: specs,
            data_dir: dir.path().to_path_buf(),
            host_id: Some("test-host".to_owned()),
            outbox_poll_interval: Duration::from_millis(10),
            ..RuntimeConfig::default()
        },
    )
    .await
    .expect("runtime");

    runtime
        .notify_checkout_committed(
            "ws-1",
            Some("thread-1"),
            "braid/thread-1",
            "abc123",
            Some("First commit"),
        )
        .await;
    let ws1 = dir.path().join("ws1.json");
    let ws2 = dir.path().join("ws2.json");
    let mut captured = None;
    for _ in 0..500 {
        if ws1.exists() {
            let output = std::fs::read_to_string(&ws1).expect("ws1 output");
            if !output.trim().is_empty() {
                captured = Some(output);
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let captured = captured.expect("ws-1 hook output");
    let parsed: serde_json::Value = serde_json::from_str(&captured).expect("hook JSON");
    assert_eq!(parsed["event"], "changes.committed");
    assert_eq!(parsed["data"]["workspace_id"], "ws-1");
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(
        !ws2.exists(),
        "the ws-2 condition must not run for a ws-1 event"
    );

    runtime
        .notify_checkout_pushed("ws-2", Some("thread-2"), "braid/thread-2", "def456")
        .await;
    let mut pushed = None;
    for _ in 0..500 {
        if ws2.exists() {
            let output = std::fs::read_to_string(&ws2).expect("ws2 output");
            if !output.trim().is_empty() {
                pushed = Some(output);
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let pushed: serde_json::Value =
        serde_json::from_str(&pushed.expect("ws-2 hook output")).expect("hook JSON");
    assert_eq!(pushed["event"], "changes.pushed");
    assert_eq!(pushed["data"]["workspace_id"], "ws-2");

    runtime.shutdown().await;
}
