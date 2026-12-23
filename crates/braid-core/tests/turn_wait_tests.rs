//! Host runtime projection of provider background waits: actor lifecycle, terminal closure,
//! host deadline backstop and startup reconciliation.

use std::future::Future;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use braid_core::blob_store::BlobStore;
use braid_core::ports::{NormalizedAgentEvent, ProviderRegistry, WaitOutcome};
use braid_core::runtime::event_bus::{EventBus, thread_stream_id};
use braid_core::runtime::supervisor::ActiveRunSupervisor;
use braid_core::runtime::{Runtime, RuntimeConfig, RuntimeHandle};
use braid_core::storage::{Storage, StorageConfig};
use braid_core::testing::{MockProvider, MockRegistry, MockTurnScript};
use braid_protocol::domain::{
    DeliveryIntent, DispatchMode, InteractionMode, PermissionMode, ServerEvent, TurnStatus,
    TurnWaitKind, TurnWaitSummary, UserMessage, WorkspaceKind,
};
use braid_protocol::host::ProviderCapabilities;
use braid_protocol::rpc::{
    Command, CommandEnvelope, CommandStatus, MessageSubmitParams, ThreadCreateParams,
};

fn config(dir: &Path) -> StorageConfig {
    StorageConfig {
        data_dir: dir.to_path_buf(),
        read_timeout: Duration::from_secs(5),
        receipt_ttl: Duration::from_secs(7 * 24 * 60 * 60),
    }
}

fn envelope(command_id: &str, command: Command) -> CommandEnvelope {
    CommandEnvelope {
        command_id: command_id.to_owned(),
        command,
    }
}

async fn wait_until<F, Fut>(mut predicate: F) -> bool
where
    F: FnMut() -> Fut,
    Fut: Future<Output = bool>,
{
    for _ in 0..800 {
        if predicate().await {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    false
}

/// Poll the persisted turn until its active wait matches `matches`, returning that projection.
async fn wait_for_wait<F>(
    storage: &Storage,
    turn_id: &str,
    mut matches: F,
) -> Option<TurnWaitSummary>
where
    F: FnMut(&TurnWaitSummary) -> bool,
{
    for _ in 0..800 {
        if let Some(turn) = storage.get_turn(turn_id).await.expect("turn lookup")
            && let Some(wait) = turn.wait.as_ref()
            && matches(wait)
        {
            return Some(wait.clone());
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    None
}

struct Rig {
    _dir: tempfile::TempDir,
    storage: Storage,
    handle: RuntimeHandle,
    provider: Arc<MockProvider>,
    thread_id: String,
}

impl Rig {
    async fn new(script: Option<MockTurnScript>) -> Self {
        let dir = tempfile::tempdir().expect("temp dir");
        let storage = Storage::open(config(dir.path()))
            .await
            .expect("storage opens");
        let provider = Arc::new(MockProvider::new("codex", ProviderCapabilities::default()));
        if let Some(script) = script {
            provider.queue_turn(script);
        }
        let registry: Arc<dyn ProviderRegistry> =
            Arc::new(MockRegistry::new(vec![provider.clone()]));
        let repository = dir.path().join("repo");
        std::fs::create_dir_all(&repository).expect("fixture repository");
        let handle = Runtime::spawn(
            storage.clone(),
            registry,
            BlobStore::new(dir.path().join("blobs")),
            RuntimeConfig {
                outbox_poll_interval: Duration::from_millis(20),
                maintenance_interval: Duration::from_millis(50),
                ..RuntimeConfig::default()
            },
        )
        .await
        .expect("runtime starts");
        let project = storage
            .create_project("Demo", repository.to_str().expect("utf-8 path"), "main")
            .await
            .expect("project is created");
        let response = handle
            .submit(envelope(
                "thread-create",
                Command::ThreadCreate(ThreadCreateParams {
                    project_id: project.project_id,
                    title: "Draft".to_owned(),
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
        let thread_id = response.data["thread_id"]
            .as_str()
            .expect("thread id")
            .to_owned();
        Self {
            _dir: dir,
            storage,
            handle,
            provider,
            thread_id,
        }
    }

    async fn send(&self) -> String {
        self.send_with_id("message-submit").await
    }

    async fn send_with_id(&self, command_id: &str) -> String {
        let response = self
            .handle
            .submit(envelope(
                command_id,
                Command::MessageSubmit(MessageSubmitParams {
                    thread_id: self.thread_id.clone(),
                    message: UserMessage {
                        text: "run it".to_owned(),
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
            .expect("message submit");
        assert_eq!(response.status, CommandStatus::Accepted);
        response.data["turn_id"]
            .as_str()
            .expect("turn id")
            .to_owned()
    }

    async fn wait_rows(&self, select: &str) -> Vec<String> {
        self.storage
            .read_string_column(&format!(
                "SELECT {select} FROM proj_turn_waits WHERE thread_id = '{}'",
                self.thread_id
            ))
            .await
            .expect("turn waits query")
    }

    async fn shutdown(self) {
        self.handle.shutdown().await;
    }
}

#[tokio::test]
async fn actor_projects_the_wait_lifecycle_and_bounds_provider_fields() {
    let deadline = braid_core::now_ms() + 60_000;
    let oversized_summary = "s".repeat(2000);
    let oversized_references: Vec<String> = (0..70)
        .map(|index| format!("{index:03}-{}", "r".repeat(300)))
        .collect();
    let rig = Rig::new(Some(MockTurnScript {
        events: vec![
            NormalizedAgentEvent::WaitStarted {
                wait_id: "wait-1".to_owned(),
                kind: TurnWaitKind::Subagent,
                summary: oversized_summary,
                references: oversized_references,
                deadline_at: deadline,
            },
            NormalizedAgentEvent::WaitUpdated {
                wait_id: "wait-1".to_owned(),
                kind: TurnWaitKind::Subagent,
                summary: "waiting on child".to_owned(),
                references: vec!["child-2".to_owned()],
                deadline_at: deadline,
            },
            NormalizedAgentEvent::WaitEnded {
                wait_id: "wait-1".to_owned(),
                outcome: WaitOutcome::Completed,
            },
        ],
        inter_event_delay: Some(Duration::from_millis(300)),
        ..MockTurnScript::default()
    }))
    .await;
    let turn_id = rig.send().await;

    let bounded_summary = "s".repeat(512);
    let started = wait_for_wait(&rig.storage, &turn_id, |wait| {
        wait.wait_id == "wait-1"
            && wait.kind == TurnWaitKind::Subagent
            && wait.summary == bounded_summary
    })
    .await
    .expect("the actor must project the started wait with bounded fields");
    assert_eq!(started.deadline_at, deadline);
    let refs_json: Vec<String> = rig
        .storage
        .read_string_column("SELECT refs_json FROM proj_turn_waits WHERE wait_id = 'wait-1'")
        .await
        .expect("refs query");
    let refs: Vec<String> = serde_json::from_str(&refs_json[0]).expect("refs json");
    assert_eq!(refs.len(), 64, "provider references must be capped at 64");
    assert!(refs.iter().all(|reference| reference.len() == 256));

    let updated = wait_for_wait(&rig.storage, &turn_id, |wait| {
        wait.wait_id == "wait-1" && wait.summary == "waiting on child"
    })
    .await
    .expect("the actor must project the updated wait");
    assert_eq!(
        updated.deadline_at, deadline,
        "a wait update must keep the deadline the provider reported"
    );
    let refs_json: Vec<String> = rig
        .storage
        .read_string_column("SELECT refs_json FROM proj_turn_waits WHERE wait_id = 'wait-1'")
        .await
        .expect("refs query");
    let refs: Vec<String> = serde_json::from_str(&refs_json[0]).expect("refs json");
    assert_eq!(refs, vec!["child-2".to_owned()]);

    let cleared = wait_until(|| async {
        let turn = rig
            .storage
            .get_turn(&turn_id)
            .await
            .expect("turn lookup")
            .expect("turn exists");
        turn.status == TurnStatus::Completed && turn.wait.is_none()
    })
    .await;
    assert!(
        cleared,
        "WaitEnded and completion must clear the active wait"
    );

    let statuses = rig
        .storage
        .read_string_column("SELECT status FROM proj_turn_waits WHERE wait_id = 'wait-1'")
        .await
        .expect("status query");
    assert_eq!(statuses, vec!["completed".to_owned()]);
    let ended = rig
        .storage
        .read_scalar_i64(
            "SELECT COUNT(*) FROM proj_turn_waits \
             WHERE wait_id = 'wait-1' AND ended_at IS NOT NULL",
        )
        .await
        .expect("ended query");
    assert_eq!(ended, 1);

    let events = rig
        .storage
        .events_after(&thread_stream_id(&rig.thread_id), 0, i64::MAX)
        .await
        .expect("thread events");
    let wait_updates: Vec<&TurnWaitSummary> = events
        .iter()
        .filter_map(|envelope| match &envelope.event {
            ServerEvent::TurnUpdated { turn } if turn.turn_id == turn_id => turn.wait.as_ref(),
            _ => None,
        })
        .collect();
    assert!(
        wait_updates
            .iter()
            .any(|wait| wait.summary == bounded_summary),
        "the started wait projection must be published as a turn_updated event"
    );
    assert!(
        wait_updates
            .iter()
            .any(|wait| wait.summary == "waiting on child"),
        "the updated wait projection must be published as a turn_updated event"
    );
    assert!(
        wait_updates.len() >= 2,
        "wait start and update must each publish turn_updated"
    );

    rig.shutdown().await;
}

#[tokio::test]
async fn wait_update_changes_persisted_kind_and_projects_it() {
    let deadline = braid_core::now_ms() + 60_000;
    let rig = Rig::new(Some(MockTurnScript {
        events: vec![
            NormalizedAgentEvent::WaitStarted {
                wait_id: "wait-kind".to_owned(),
                kind: TurnWaitKind::BackgroundCommand,
                summary: "running command".to_owned(),
                references: vec!["call-bg".to_owned()],
                deadline_at: deadline,
            },
            NormalizedAgentEvent::WaitUpdated {
                wait_id: "wait-kind".to_owned(),
                kind: TurnWaitKind::AwaitedSubagent,
                summary: "waiting on subagent".to_owned(),
                references: vec!["invoke_subagent".to_owned()],
                deadline_at: deadline,
            },
            NormalizedAgentEvent::WaitUpdated {
                wait_id: "wait-kind".to_owned(),
                kind: TurnWaitKind::BackgroundCommand,
                summary: "command resumed".to_owned(),
                references: vec!["call-bg".to_owned()],
                deadline_at: deadline,
            },
            NormalizedAgentEvent::WaitEnded {
                wait_id: "wait-kind".to_owned(),
                outcome: WaitOutcome::Completed,
            },
        ],
        inter_event_delay: Some(Duration::from_millis(600)),
        ..MockTurnScript::default()
    }))
    .await;
    let turn_id = rig.send().await;

    let started = wait_for_wait(&rig.storage, &turn_id, |wait| {
        wait.kind == TurnWaitKind::BackgroundCommand && wait.summary == "running command"
    })
    .await
    .expect("the started background command wait must project");
    assert_eq!(started.wait_id, "wait-kind");

    let awaited = wait_for_wait(&rig.storage, &turn_id, |wait| {
        wait.wait_id == "wait-kind"
            && wait.kind == TurnWaitKind::AwaitedSubagent
            && wait.summary == "waiting on subagent"
    })
    .await
    .expect("a WaitUpdated kind change must persist and project the new kind");

    let resumed = wait_for_wait(&rig.storage, &turn_id, |wait| {
        wait.wait_id == "wait-kind"
            && wait.kind == TurnWaitKind::BackgroundCommand
            && wait.summary == "command resumed"
    })
    .await
    .expect("a second WaitUpdated must switch the kind back");

    let completed = wait_until(|| async {
        let turn = rig
            .storage
            .get_turn(&turn_id)
            .await
            .expect("turn lookup")
            .expect("turn exists");
        turn.status == TurnStatus::Completed && turn.wait.is_none()
    })
    .await;
    assert!(completed, "the turn must complete and clear its wait");

    let events = rig
        .storage
        .events_after(&thread_stream_id(&rig.thread_id), 0, i64::MAX)
        .await
        .expect("thread events");
    let wait_events: Vec<&TurnWaitSummary> = events
        .iter()
        .filter_map(|envelope| match &envelope.event {
            ServerEvent::TurnUpdated { turn } if turn.turn_id == turn_id => turn.wait.as_ref(),
            _ => None,
        })
        .collect();
    assert!(
        wait_events.iter().any(|wait| {
            wait.wait_id == awaited.wait_id && wait.kind == TurnWaitKind::AwaitedSubagent
        }),
        "the awaited_subagent kind must be published in a turn_updated event"
    );
    assert!(
        wait_events.iter().any(|wait| {
            wait.wait_id == resumed.wait_id
                && wait.kind == TurnWaitKind::BackgroundCommand
                && wait.summary == "command resumed"
        }),
        "the switched-back kind must be published in a turn_updated event"
    );

    rig.shutdown().await;
}

#[tokio::test]
async fn wait_id_reuse_on_same_turn_updates_started_at_and_kind() {
    let deadline = braid_core::now_ms() + 60_000;
    let rig = Rig::new(Some(MockTurnScript {
        events: vec![
            NormalizedAgentEvent::WaitStarted {
                wait_id: "wait-reuse".to_owned(),
                kind: TurnWaitKind::BackgroundCommand,
                summary: "first run".to_owned(),
                references: vec!["call-bg".to_owned()],
                deadline_at: deadline,
            },
            NormalizedAgentEvent::WaitEnded {
                wait_id: "wait-reuse".to_owned(),
                outcome: WaitOutcome::Completed,
            },
            NormalizedAgentEvent::WaitStarted {
                wait_id: "wait-reuse".to_owned(),
                kind: TurnWaitKind::AwaitedSubagent,
                summary: "second run".to_owned(),
                references: vec!["invoke_subagent".to_owned()],
                deadline_at: deadline + 60_000,
            },
            NormalizedAgentEvent::WaitEnded {
                wait_id: "wait-reuse".to_owned(),
                outcome: WaitOutcome::Completed,
            },
        ],
        inter_event_delay: Some(Duration::from_millis(500)),
        ..MockTurnScript::default()
    }))
    .await;
    let turn_id = rig.send().await;

    let first = wait_for_wait(&rig.storage, &turn_id, |wait| {
        wait.wait_id == "wait-reuse"
            && wait.kind == TurnWaitKind::BackgroundCommand
            && wait.summary == "first run"
    })
    .await
    .expect("the first wait must project");

    let second = wait_for_wait(&rig.storage, &turn_id, |wait| {
        wait.wait_id == "wait-reuse"
            && wait.kind == TurnWaitKind::AwaitedSubagent
            && wait.summary == "second run"
    })
    .await
    .expect("a reused wait id on the same turn must project the new start");
    assert!(
        second.started_at > first.started_at,
        "reusing a closed wait id must update started_at"
    );

    let completed = wait_until(|| async {
        let turn = rig
            .storage
            .get_turn(&turn_id)
            .await
            .expect("turn lookup")
            .expect("turn exists");
        turn.status == TurnStatus::Completed
    })
    .await;
    assert!(completed, "the turn must complete");

    let rows = rig
        .storage
        .read_scalar_i64("SELECT COUNT(*) FROM proj_turn_waits WHERE wait_id = 'wait-reuse'")
        .await
        .expect("row count");
    assert_eq!(rows, 1, "the reused wait id must update its single row");
    let kinds = rig
        .storage
        .read_string_column(
            "SELECT kind FROM proj_turn_waits WHERE wait_id = 'wait-reuse' AND status = 'completed'",
        )
        .await
        .expect("kind query");
    assert_eq!(
        kinds,
        vec![TurnWaitKind::AwaitedSubagent.as_str().to_owned()]
    );
    let started_at = rig
        .storage
        .read_scalar_i64(
            "SELECT started_at FROM proj_turn_waits WHERE wait_id = 'wait-reuse' AND status = 'completed'",
        )
        .await
        .expect("started_at query");
    assert_eq!(started_at, second.started_at);

    rig.shutdown().await;
}

#[tokio::test]
async fn wait_id_reused_on_a_different_turn_keeps_composite_rows() {
    let deadline = braid_core::now_ms() + 60_000;
    let rig = Rig::new(None).await;
    rig.provider.queue_turn(MockTurnScript {
        events: vec![
            NormalizedAgentEvent::WaitStarted {
                wait_id: "shared-wait".to_owned(),
                kind: TurnWaitKind::BackgroundCommand,
                summary: "first turn".to_owned(),
                references: vec!["call-bg".to_owned()],
                deadline_at: deadline,
            },
            NormalizedAgentEvent::WaitEnded {
                wait_id: "shared-wait".to_owned(),
                outcome: WaitOutcome::Completed,
            },
        ],
        ..MockTurnScript::default()
    });
    let first_turn = rig.send_with_id("message-submit-1").await;
    let first_done = wait_until(|| async {
        rig.storage
            .get_turn(&first_turn)
            .await
            .expect("turn lookup")
            .expect("turn exists")
            .status
            == TurnStatus::Completed
    })
    .await;
    assert!(first_done, "the first turn must complete");

    rig.provider.queue_turn(MockTurnScript {
        events: vec![
            NormalizedAgentEvent::WaitStarted {
                wait_id: "shared-wait".to_owned(),
                kind: TurnWaitKind::AwaitedSubagent,
                summary: "second turn".to_owned(),
                references: vec!["invoke_subagent".to_owned()],
                deadline_at: deadline + 60_000,
            },
            NormalizedAgentEvent::WaitEnded {
                wait_id: "shared-wait".to_owned(),
                outcome: WaitOutcome::Completed,
            },
        ],
        ..MockTurnScript::default()
    });
    let second_turn = rig.send_with_id("message-submit-2").await;
    let second_done = wait_until(|| async {
        rig.storage
            .get_turn(&second_turn)
            .await
            .expect("turn lookup")
            .expect("turn exists")
            .status
            == TurnStatus::Completed
    })
    .await;
    assert!(second_done, "the second turn must complete");

    let rows = rig
        .storage
        .read_scalar_i64("SELECT COUNT(*) FROM proj_turn_waits WHERE wait_id = 'shared-wait'")
        .await
        .expect("row count");
    assert_eq!(rows, 2, "wait ids are unique per turn, not globally");
    let first_kinds = rig
        .storage
        .read_string_column(&format!(
            "SELECT kind FROM proj_turn_waits WHERE wait_id = 'shared-wait' \
             AND turn_id = '{first_turn}'"
        ))
        .await
        .expect("first kind query");
    assert_eq!(
        first_kinds,
        vec![TurnWaitKind::BackgroundCommand.as_str().to_owned()]
    );
    let second_kinds = rig
        .storage
        .read_string_column(&format!(
            "SELECT kind FROM proj_turn_waits WHERE wait_id = 'shared-wait' \
             AND turn_id = '{second_turn}'"
        ))
        .await
        .expect("second kind query");
    assert_eq!(
        second_kinds,
        vec![TurnWaitKind::AwaitedSubagent.as_str().to_owned()]
    );

    rig.shutdown().await;
}

#[tokio::test]
async fn terminal_turn_closes_an_open_wait_without_wait_ended() {
    let deadline = braid_core::now_ms() + 60_000;
    let rig = Rig::new(Some(MockTurnScript {
        events: vec![NormalizedAgentEvent::WaitStarted {
            wait_id: "wait-2".to_owned(),
            kind: TurnWaitKind::BackgroundCommand,
            summary: "running command".to_owned(),
            references: vec![],
            deadline_at: deadline,
        }],
        ..MockTurnScript::default()
    }))
    .await;
    let turn_id = rig.send().await;

    let completed = wait_until(|| async {
        let turn = rig
            .storage
            .get_turn(&turn_id)
            .await
            .expect("turn lookup")
            .expect("turn exists");
        turn.status == TurnStatus::Completed
    })
    .await;
    assert!(completed, "the scripted turn must complete");

    let turn = rig
        .storage
        .get_turn(&turn_id)
        .await
        .expect("turn lookup")
        .expect("turn exists");
    assert!(
        turn.wait.is_none(),
        "a terminal turn must not keep an active wait"
    );
    let statuses = rig
        .storage
        .read_string_column("SELECT status FROM proj_turn_waits WHERE wait_id = 'wait-2'")
        .await
        .expect("status query");
    assert_eq!(statuses, vec!["completed".to_owned()]);
    let waiting = rig
        .storage
        .read_scalar_i64("SELECT COUNT(*) FROM proj_turn_waits WHERE status = 'waiting'")
        .await
        .expect("waiting count");
    assert_eq!(waiting, 0);

    let events = rig
        .storage
        .events_after(&thread_stream_id(&rig.thread_id), 0, i64::MAX)
        .await
        .expect("thread events");
    assert!(
        events.iter().any(|envelope| matches!(
            &envelope.event,
            ServerEvent::TurnUpdated { turn }
                if turn.turn_id == turn_id && turn.wait.is_some()
        )),
        "the wait must have been projected before completion closed it"
    );

    rig.shutdown().await;
}

#[tokio::test]
async fn host_deadline_backstop_fails_a_stuck_wait_once() {
    let deadline = braid_core::now_ms() + 150;
    let rig = Rig::new(Some(MockTurnScript {
        events: vec![NormalizedAgentEvent::WaitStarted {
            wait_id: "wait-timeout".to_owned(),
            kind: TurnWaitKind::BackgroundCommand,
            summary: "long command".to_owned(),
            references: vec![],
            deadline_at: deadline,
        }],
        hold_until_cancel: true,
        ..MockTurnScript::default()
    }))
    .await;
    let turn_id = rig.send().await;

    let failed = wait_until(|| async {
        let turn = rig
            .storage
            .get_turn(&turn_id)
            .await
            .expect("turn lookup")
            .expect("turn exists");
        turn.status == TurnStatus::Failed
    })
    .await;
    assert!(failed, "the host deadline guard must fail the stuck turn");
    let turn = rig
        .storage
        .get_turn(&turn_id)
        .await
        .expect("turn lookup")
        .expect("turn exists");
    assert_eq!(turn.error_code.as_deref(), Some("background_wait_timeout"));
    assert!(turn.wait.is_none());

    let cancelled = wait_until(|| async { rig.provider.cancel_calls() >= 1 }).await;
    assert!(
        cancelled,
        "the deadline backstop must cancel the stuck adapter"
    );

    let rows = rig.wait_rows("status").await;
    assert_eq!(rows, vec!["failed".to_owned()]);
    let waiting = rig
        .storage
        .read_scalar_i64("SELECT COUNT(*) FROM proj_turn_waits WHERE status = 'waiting'")
        .await
        .expect("waiting count");
    assert_eq!(waiting, 0);

    // Give any racing terminal path time to land, then assert one terminal transition won.
    tokio::time::sleep(Duration::from_millis(250)).await;
    let events = rig
        .storage
        .events_after(&thread_stream_id(&rig.thread_id), 0, i64::MAX)
        .await
        .expect("thread events");
    let terminal_updates = events
        .iter()
        .filter(|envelope| {
            matches!(
                &envelope.event,
                ServerEvent::TurnUpdated { turn }
                    if turn.turn_id == turn_id
                        && matches!(
                            turn.status,
                            TurnStatus::Completed
                                | TurnStatus::Failed
                                | TurnStatus::Cancelled
                                | TurnStatus::Interrupted
                        )
            )
        })
        .count();
    assert_eq!(
        terminal_updates, 1,
        "exactly one terminal transition must be persisted"
    );

    rig.shutdown().await;
}

#[tokio::test]
async fn startup_reconciliation_closes_waiting_rows_with_their_turns() {
    let dir = tempfile::tempdir().expect("temp dir");
    let storage = Storage::open(config(dir.path()))
        .await
        .expect("storage opens");
    let project = storage
        .create_project("Demo", "/tmp/braid-turn-waits", "main")
        .await
        .expect("project is created");
    let workspace_id = storage
        .list_workspaces(&project.project_id)
        .await
        .expect("workspaces list")
        .into_iter()
        .find(|workspace| matches!(workspace.kind, WorkspaceKind::Main))
        .map(|workspace| workspace.workspace_id)
        .expect("main workspace exists");
    storage
        .execute_write(&format!(
            "INSERT INTO proj_threads \
             (thread_id, project_id, workspace_id, title, status, provider, model, \
              permission_mode, interaction_mode, updated_at) \
             VALUES ('thread-orphan', '{}', '{workspace_id}', 'seed', 'active', 'codex', \
             'gpt-5', 'supervised', 'normal', 1)",
            project.project_id
        ))
        .await
        .expect("thread row inserted");
    for (turn_id, status) in [("turn-running", "running"), ("turn-done", "completed")] {
        storage
            .execute_write(&format!(
                "INSERT INTO proj_turns \
                 (turn_id, thread_id, ordinal, status, provider, model, user_message_json, \
                  created_at) \
                 VALUES ('{turn_id}', 'thread-orphan', 1, '{status}', 'codex', 'gpt-5', \
                 '{{}}', 1)"
            ))
            .await
            .expect("turn row inserted");
    }
    for (wait_id, turn_id) in [("wait-running", "turn-running"), ("wait-done", "turn-done")] {
        storage
            .execute_write(&format!(
                "INSERT INTO proj_turn_waits \
                 (wait_id, turn_id, thread_id, kind, status, summary, refs_json, started_at, \
                  last_activity_at, deadline_at) \
                 VALUES ('{wait_id}', '{turn_id}', 'thread-orphan', 'subagent', 'waiting', \
                 'orphan', '[]', 1, 1, 9999999999999)"
            ))
            .await
            .expect("wait row inserted");
    }

    let bus = EventBus::new();
    let report = ActiveRunSupervisor::reconcile_startup(&storage, &bus)
        .await
        .expect("startup reconciliation succeeds");
    assert_eq!(report.turns_interrupted, 1);

    let interrupted = storage
        .get_turn("turn-running")
        .await
        .expect("turn lookup")
        .expect("turn exists");
    assert_eq!(interrupted.status, TurnStatus::Interrupted);
    assert!(interrupted.wait.is_none());
    let completed = storage
        .get_turn("turn-done")
        .await
        .expect("turn lookup")
        .expect("turn exists");
    assert_eq!(completed.status, TurnStatus::Completed);

    let statuses = storage
        .read_string_column("SELECT status FROM proj_turn_waits ORDER BY wait_id")
        .await
        .expect("wait status query");
    assert_eq!(
        statuses,
        vec!["interrupted".to_owned(), "interrupted".to_owned()]
    );
    let ended = storage
        .read_scalar_i64("SELECT COUNT(*) FROM proj_turn_waits WHERE ended_at IS NOT NULL")
        .await
        .expect("ended count");
    assert_eq!(ended, 2);
    let waiting = storage
        .read_scalar_i64("SELECT COUNT(*) FROM proj_turn_waits WHERE status = 'waiting'")
        .await
        .expect("waiting count");
    assert_eq!(waiting, 0);
}
