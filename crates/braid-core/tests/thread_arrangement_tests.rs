use std::future::Future;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use braid_core::blob_store::BlobStore;
use braid_core::now_ms;
use braid_core::runtime::{Runtime, RuntimeConfig, RuntimeHandle};
use braid_core::storage::{Storage, StorageConfig};
use braid_core::testing::{MockProvider, MockRegistry, MockTurnScript};
use braid_protocol::domain::{
    DeliveryIntent, DispatchMode, InteractionMode, PermissionMode, ServerEvent, Thread, TurnStatus,
    UserMessage,
};
use braid_protocol::error::ErrorCode;
use braid_protocol::host::ProviderCapabilities;
use braid_protocol::rpc::{
    Command, CommandEnvelope, CommandResponse, CommandStatus, MessageSubmitParams,
    ThreadCreateParams,
};
use serde_json::json;

fn config(dir: &Path) -> StorageConfig {
    StorageConfig {
        data_dir: dir.to_path_buf(),
        read_timeout: Duration::from_secs(5),
        receipt_ttl: Duration::from_secs(7 * 24 * 60 * 60),
    }
}

async fn open_storage(dir: &Path) -> Storage {
    Storage::open(config(dir))
        .await
        .expect("storage should open")
}

fn caps(steer: bool, queue: bool, restart: bool) -> ProviderCapabilities {
    ProviderCapabilities {
        supports_active_steering: steer,
        supports_queued_messages: queue,
        supports_interrupt_restart: restart,
        ..Default::default()
    }
}

fn envelope(command_id: &str, command: Command) -> CommandEnvelope {
    CommandEnvelope {
        command_id: command_id.to_owned(),
        command,
    }
}

fn fast_runtime_config() -> RuntimeConfig {
    RuntimeConfig {
        outbox_poll_interval: Duration::from_millis(20),
        maintenance_interval: Duration::from_millis(50),
        ..RuntimeConfig::default()
    }
}

async fn runtime_with_config(
    dir: &Path,
    providers: Vec<Arc<MockProvider>>,
    runtime_config: RuntimeConfig,
) -> (Storage, RuntimeHandle) {
    let storage = open_storage(dir).await;
    let blobs = BlobStore::new(dir.join("blobs"));
    let registry: Arc<dyn braid_core::ports::ProviderRegistry> =
        Arc::new(MockRegistry::new(providers));
    let handle = Runtime::spawn(storage.clone(), registry, blobs, runtime_config)
        .await
        .expect("runtime should spawn");
    (storage, handle)
}

async fn wait_until<F, Fut>(mut predicate: F) -> bool
where
    F: FnMut() -> Fut,
    Fut: Future<Output = bool>,
{
    for _ in 0..500 {
        if predicate().await {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    false
}

async fn project(storage: &Storage) -> String {
    storage
        .create_project("Demo", "/tmp/braid-demo", "main")
        .await
        .expect("project should be created")
        .project_id
}

async fn create_thread(handle: &RuntimeHandle, command_id: &str, project_id: &str) -> String {
    let response = handle
        .submit(envelope(
            command_id,
            Command::ThreadCreate(ThreadCreateParams {
                project_id: project_id.to_owned(),
                title: "Draft".to_owned(),
                provider: "codex".to_owned(),
                model: "model-a".to_owned(),
                reasoning_effort: None,
                permission_mode: PermissionMode::Supervised,
                interaction_mode: InteractionMode::Normal,
                workspace_mode: None,
            }),
        ))
        .await
        .expect("thread create should succeed");
    assert_eq!(response.status, CommandStatus::Accepted);
    response.data["thread_id"]
        .as_str()
        .expect("thread id")
        .to_owned()
}

fn message(thread_id: &str, text: &str) -> Command {
    Command::MessageSubmit(MessageSubmitParams {
        thread_id: thread_id.to_owned(),
        message: UserMessage {
            text: text.to_owned(),
            attachments: vec![],
        },
        dispatch_mode: DispatchMode::StartImmediately,
        delivery_intent: DeliveryIntent::Explicit,
        provider: None,
        model: None,
        reasoning_effort: None,
        permission_mode: None,
        interaction_mode: None,
    })
}

async fn turn_status(storage: &Storage, turn_id: &str) -> Option<TurnStatus> {
    storage
        .get_turn(turn_id)
        .await
        .ok()
        .flatten()
        .map(|turn| turn.status)
}

fn assert_rejected_invalid_state(response: &CommandResponse) {
    assert_eq!(
        response.status,
        CommandStatus::Rejected,
        "unexpected response: {response:?}"
    );
    assert_eq!(
        response.error.as_ref().expect("structured error").code,
        ErrorCode::InvalidState,
        "unexpected response: {response:?}"
    );
}

struct Rig {
    _dir: tempfile::TempDir,
    storage: Storage,
    handle: RuntimeHandle,
    provider: Arc<MockProvider>,
    pid: String,
    tid: String,
}

impl Rig {
    async fn new(script: Option<MockTurnScript>) -> Self {
        let dir = tempfile::tempdir().expect("temp dir");
        let provider = Arc::new(MockProvider::new("codex", caps(true, true, true)));
        if let Some(script) = script {
            provider.queue_turn(script);
        }
        let (storage, handle) =
            runtime_with_config(dir.path(), vec![provider.clone()], fast_runtime_config()).await;
        let pid = project(&storage).await;
        let tid = create_thread(&handle, "thread-create", &pid).await;
        Self {
            _dir: dir,
            storage,
            handle,
            provider,
            pid,
            tid,
        }
    }

    async fn submit(&self, id: &str, command: Command) -> CommandResponse {
        self.handle
            .submit(envelope(id, command))
            .await
            .expect("submit")
    }

    async fn send(&self, id: &str, text: &str) -> CommandResponse {
        self.submit(id, message(&self.tid, text)).await
    }
}

async fn committed_thread_updated(storage: &Storage, thread_id: &str) -> bool {
    let rows = sqlx::query(
        "SELECT payload_json FROM events \
         WHERE stream_id = ? AND event_type = 'thread_updated' ORDER BY seq",
    )
    .bind(format!("thread:{thread_id}"))
    .fetch_all(storage.read_pool())
    .await
    .expect("thread_updated events");
    rows.iter().any(|row| {
        let raw: String = sqlx::Row::try_get(row, "payload_json").expect("payload");
        serde_json::from_str::<ServerEvent>(&raw)
            .is_ok_and(|event| matches!(event, ServerEvent::ThreadUpdated { .. }))
    })
}

#[tokio::test]
async fn fresh_storage_opens_with_arrangement_migration_and_new_threads_default_to_unarranged() {
    let dir = tempfile::tempdir().expect("temp dir");
    let data_dir = dir.path().to_path_buf();
    let (storage, handle) = runtime_with_config(
        &data_dir,
        vec![Arc::new(MockProvider::new("codex", caps(true, true, true)))],
        fast_runtime_config(),
    )
    .await;
    let pid = project(&storage).await;
    let tid = create_thread(&handle, "fresh-thread-create", &pid).await;
    let thread = storage
        .get_thread(&tid)
        .await
        .expect("get thread")
        .expect("thread exists");

    assert_eq!(thread.pinned_at, None, "new thread must start unpinned");
    assert_eq!(
        thread.snoozed_until, None,
        "new thread must start unsnoozed"
    );

    let applied = storage
        .read_scalar_i64("SELECT COUNT(*) FROM _sqlx_migrations WHERE version = 6 AND success = 1")
        .await
        .expect("migration query");
    assert_eq!(
        applied, 1,
        "fresh storage must apply migration 6 successfully"
    );
    handle.shutdown().await;
}

#[tokio::test]
async fn pin_and_unpin_persist_refreshed_thread_publish_update_and_survive_reopen() {
    let dir = tempfile::tempdir().expect("temp dir");
    let data_dir = dir.path().to_path_buf();
    let (storage, handle) = runtime_with_config(
        &data_dir,
        vec![Arc::new(MockProvider::new("codex", caps(true, true, true)))],
        fast_runtime_config(),
    )
    .await;
    let pid = project(&storage).await;
    let tid = create_thread(&handle, "thread-create", &pid).await;

    let pinned = handle
        .submit(envelope(
            "pin-1",
            Command::ThreadPin {
                thread_id: tid.clone(),
            },
        ))
        .await
        .expect("pin submit");
    assert_eq!(pinned.status, CommandStatus::Accepted);
    let pinned_thread: Thread = serde_json::from_value(pinned.data.clone()).expect("pinned thread");
    let pinned_at = pinned_thread.pinned_at.expect("pinned_at set");
    assert!(pinned_at > 0, "pinned_at must be a timestamp");
    assert_eq!(
        pinned_thread.snoozed_until, None,
        "pin must not change snooze"
    );
    assert!(
        committed_thread_updated(&storage, &tid).await,
        "pin must publish thread_updated"
    );

    drop(handle);
    let reopened = open_storage(&data_dir).await;
    let after_reopen = reopened
        .get_thread(&tid)
        .await
        .expect("get thread")
        .expect("thread exists");
    assert_eq!(after_reopen.pinned_at, Some(pinned_at));

    let (storage2, handle2) = runtime_with_config(
        &data_dir,
        vec![Arc::new(MockProvider::new("codex", caps(true, true, true)))],
        fast_runtime_config(),
    )
    .await;
    let unpinned = handle2
        .submit(envelope(
            "unpin-1",
            Command::ThreadUnpin {
                thread_id: tid.clone(),
            },
        ))
        .await
        .expect("unpin submit");
    assert_eq!(unpinned.status, CommandStatus::Accepted);
    let unpinned_thread: Thread =
        serde_json::from_value(unpinned.data.clone()).expect("unpinned thread");
    assert_eq!(
        unpinned_thread.pinned_at, None,
        "unpin must clear pinned_at"
    );
    assert!(
        committed_thread_updated(&storage2, &tid).await,
        "unpin must publish thread_updated"
    );

    drop(handle2);
    let reopened2 = open_storage(&data_dir).await;
    let after_unpin = reopened2
        .get_thread(&tid)
        .await
        .expect("get thread")
        .expect("thread exists");
    assert_eq!(after_unpin.pinned_at, None);
}

#[tokio::test]
async fn snooze_and_wake_persist_refreshed_thread_and_survive_reopen() {
    let dir = tempfile::tempdir().expect("temp dir");
    let data_dir = dir.path().to_path_buf();
    let (storage, handle) = runtime_with_config(
        &data_dir,
        vec![Arc::new(MockProvider::new("codex", caps(true, true, true)))],
        fast_runtime_config(),
    )
    .await;
    let pid = project(&storage).await;
    let tid = create_thread(&handle, "thread-create", &pid).await;

    let snoozed_until = now_ms() + 60 * 60 * 1000;
    let snoozed = handle
        .submit(envelope(
            "snooze-1",
            Command::ThreadSnooze {
                thread_id: tid.clone(),
                snoozed_until,
            },
        ))
        .await
        .expect("snooze submit");
    assert_eq!(snoozed.status, CommandStatus::Accepted);
    let snoozed_thread: Thread =
        serde_json::from_value(snoozed.data.clone()).expect("snoozed thread");
    assert_eq!(snoozed_thread.snoozed_until, Some(snoozed_until));
    assert_eq!(snoozed_thread.pinned_at, None, "snooze must not change pin");
    assert!(
        committed_thread_updated(&storage, &tid).await,
        "snooze must publish thread_updated"
    );

    drop(handle);
    let reopened = open_storage(&data_dir).await;
    let after_reopen = reopened
        .get_thread(&tid)
        .await
        .expect("get thread")
        .expect("thread exists");
    assert_eq!(after_reopen.snoozed_until, Some(snoozed_until));

    let (storage2, handle2) = runtime_with_config(
        &data_dir,
        vec![Arc::new(MockProvider::new("codex", caps(true, true, true)))],
        fast_runtime_config(),
    )
    .await;
    let woken = handle2
        .submit(envelope(
            "wake-1",
            Command::ThreadWake {
                thread_id: tid.clone(),
            },
        ))
        .await
        .expect("wake submit");
    assert_eq!(woken.status, CommandStatus::Accepted);
    let woken_thread: Thread = serde_json::from_value(woken.data.clone()).expect("woken thread");
    assert_eq!(
        woken_thread.snoozed_until, None,
        "wake must clear snoozed_until"
    );
    assert!(
        committed_thread_updated(&storage2, &tid).await,
        "wake must publish thread_updated"
    );

    drop(handle2);
    let reopened2 = open_storage(&data_dir).await;
    let after_wake = reopened2
        .get_thread(&tid)
        .await
        .expect("get thread")
        .expect("thread exists");
    assert_eq!(after_wake.snoozed_until, None);
}

#[tokio::test]
async fn snooze_rejects_invalid_timestamps_without_storing_changes() {
    let rig = Rig::new(None).await;
    let now = now_ms();
    let ten_years_ms: i64 = 10 * 365 * 24 * 60 * 60 * 1000;

    let invalid = [
        ("snooze-eq-now", now),
        ("snooze-past", now - 60_000),
        ("snooze-already-past-at-submit", 1i64),
    ];

    for (id, ts) in invalid {
        let response = rig
            .submit(
                id,
                Command::ThreadSnooze {
                    thread_id: rig.tid.clone(),
                    snoozed_until: ts,
                },
            )
            .await;
        assert_rejected_invalid_state(&response);
        let stored = rig
            .storage
            .get_thread(&rig.tid)
            .await
            .expect("get thread")
            .expect("thread exists");
        assert_eq!(
            stored.snoozed_until, None,
            "{id} must leave snoozed_until unchanged"
        );
    }

    // Compute at submit time with margin outside scheduler jitter so the
    // fixture remains over the ten-year limit at receipt.
    let snoozed_until = now_ms() + ten_years_ms + 60_000;
    let response = rig
        .submit(
            "snooze-over-ten-years",
            Command::ThreadSnooze {
                thread_id: rig.tid.clone(),
                snoozed_until,
            },
        )
        .await;
    assert_rejected_invalid_state(&response);
    let stored = rig
        .storage
        .get_thread(&rig.tid)
        .await
        .expect("get thread")
        .expect("thread exists");
    assert_eq!(
        stored.snoozed_until, None,
        "snooze-over-ten-years must leave snoozed_until unchanged"
    );

    rig.handle.shutdown().await;
}

#[tokio::test]
async fn snooze_accepts_exact_ten_year_boundary() {
    let rig = Rig::new(None).await;
    let ten_years_ms: i64 = 10 * 365 * 24 * 60 * 60 * 1000;
    // Compute immediately before submit; exact boundary is accepted because
    // receipt-time advance only makes the value further within the allowed window.
    let snoozed_until = now_ms() + ten_years_ms;
    let response = rig
        .submit(
            "snooze-exact-ten-years",
            Command::ThreadSnooze {
                thread_id: rig.tid.clone(),
                snoozed_until,
            },
        )
        .await;
    assert_eq!(response.status, CommandStatus::Accepted);
    let thread: Thread = serde_json::from_value(response.data.clone()).expect("thread");
    assert_eq!(thread.snoozed_until, Some(snoozed_until));
    let stored = rig
        .storage
        .get_thread(&rig.tid)
        .await
        .expect("get thread")
        .expect("thread exists");
    assert_eq!(stored.snoozed_until, Some(snoozed_until));
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn archived_thread_rejects_pin_and_snooze_without_storing_changes() {
    let rig = Rig::new(None).await;
    let archived = rig
        .submit(
            "archive-1",
            Command::ThreadArchive {
                thread_id: rig.tid.clone(),
            },
        )
        .await;
    assert_eq!(archived.status, CommandStatus::Accepted);

    let pin = rig
        .submit(
            "pin-archived",
            Command::ThreadPin {
                thread_id: rig.tid.clone(),
            },
        )
        .await;
    assert_rejected_invalid_state(&pin);

    let snooze = rig
        .submit(
            "snooze-archived",
            Command::ThreadSnooze {
                thread_id: rig.tid.clone(),
                snoozed_until: now_ms() + 60_000,
            },
        )
        .await;
    assert_rejected_invalid_state(&snooze);

    let stored = rig
        .storage
        .get_thread(&rig.tid)
        .await
        .expect("get thread")
        .expect("thread exists");
    assert_eq!(stored.pinned_at, None, "rejected pin must not persist");
    assert_eq!(
        stored.snoozed_until, None,
        "rejected snooze must not persist"
    );
    assert!(
        stored.archived_at.is_some(),
        "rejected commands must not unarchive"
    );
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn archiving_and_unarchiving_preserve_arrangement_fields() {
    let rig = Rig::new(None).await;

    let pinned = rig
        .submit(
            "pin-1",
            Command::ThreadPin {
                thread_id: rig.tid.clone(),
            },
        )
        .await;
    assert_eq!(pinned.status, CommandStatus::Accepted);
    let pinned_at = serde_json::from_value::<Thread>(pinned.data.clone())
        .expect("thread")
        .pinned_at
        .expect("pinned_at");

    let snoozed_until = now_ms() + 60 * 60 * 1000;
    let snoozed = rig
        .submit(
            "snooze-1",
            Command::ThreadSnooze {
                thread_id: rig.tid.clone(),
                snoozed_until,
            },
        )
        .await;
    assert_eq!(snoozed.status, CommandStatus::Accepted);

    let archived = rig
        .submit(
            "archive-1",
            Command::ThreadArchive {
                thread_id: rig.tid.clone(),
            },
        )
        .await;
    assert_eq!(archived.status, CommandStatus::Accepted);
    let archived_thread: Thread =
        serde_json::from_value(archived.data.clone()).expect("archived thread");
    assert_eq!(archived_thread.pinned_at, Some(pinned_at));
    assert_eq!(archived_thread.snoozed_until, Some(snoozed_until));
    assert!(archived_thread.archived_at.is_some());

    let unarchived = rig
        .submit(
            "unarchive-1",
            Command::ThreadUnarchive {
                thread_id: rig.tid.clone(),
            },
        )
        .await;
    assert_eq!(unarchived.status, CommandStatus::Accepted);
    let unarchived_thread: Thread =
        serde_json::from_value(unarchived.data.clone()).expect("unarchived thread");
    assert_eq!(unarchived_thread.pinned_at, Some(pinned_at));
    assert_eq!(unarchived_thread.snoozed_until, Some(snoozed_until));
    assert!(unarchived_thread.archived_at.is_none());
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn archiving_rejects_threads_with_queued_or_running_turns_without_storing_changes() {
    // Queued turn case: hold the active turn so a second message becomes queued.
    let gated = MockTurnScript {
        gate_start: true,
        hold_until_cancel: true,
        ..Default::default()
    };
    let queued_rig = Rig::new(Some(gated)).await;
    let first = queued_rig.send("m-1", "hold").await;
    let turn_id = first.data["turn_id"].as_str().expect("turn id").to_owned();
    queued_rig.provider.release_start();
    let storage = queued_rig.storage.clone();
    let tid = queued_rig.tid.clone();
    let turn_for_status = turn_id.clone();
    assert!(
        wait_until(move || {
            let storage = storage.clone();
            let turn_id = turn_for_status.clone();
            async move {
                matches!(
                    turn_status(&storage, &turn_id).await,
                    Some(TurnStatus::Preparing) | Some(TurnStatus::Running)
                )
            }
        })
        .await,
        "first turn must become active"
    );

    let queued = queued_rig.send("m-2", "queued").await;
    assert_eq!(queued.status, CommandStatus::Accepted);
    let queued_turn = queued.data["queued_turn_id"]
        .as_str()
        .expect("queued turn id")
        .to_owned();
    let storage = queued_rig.storage.clone();
    let queued_for_status = queued_turn.clone();
    assert!(
        wait_until(move || {
            let storage = storage.clone();
            let turn_id = queued_for_status.clone();
            async move { turn_status(&storage, &turn_id).await == Some(TurnStatus::Queued) }
        })
        .await,
        "second turn must be queued"
    );

    let archive_queued = queued_rig
        .submit(
            "archive-queued",
            Command::ThreadArchive {
                thread_id: tid.clone(),
            },
        )
        .await;
    assert_rejected_invalid_state(&archive_queued);
    let stored = queued_rig
        .storage
        .get_thread(&tid)
        .await
        .expect("get thread")
        .expect("thread exists");
    assert!(
        stored.archived_at.is_none(),
        "rejected archive must not persist"
    );
    queued_rig.handle.shutdown().await;

    // Running turn case: provider gates at start; release it so turn becomes running.
    let running_script = MockTurnScript {
        gate_start: true,
        hold_until_cancel: true,
        ..Default::default()
    };
    let running_rig = Rig::new(Some(running_script)).await;
    let running_msg = running_rig.send("m-run", "run").await;
    let running_turn = running_msg.data["turn_id"]
        .as_str()
        .expect("turn id")
        .to_owned();
    running_rig.provider.release_start();
    let storage = running_rig.storage.clone();
    let running_turn_for_status = running_turn.clone();
    assert!(
        wait_until(move || {
            let storage = storage.clone();
            let turn_id = running_turn_for_status.clone();
            async move { turn_status(&storage, &turn_id).await == Some(TurnStatus::Running) }
        })
        .await,
        "turn must be running"
    );

    let archive_running = running_rig
        .submit(
            "archive-running",
            Command::ThreadArchive {
                thread_id: running_rig.tid.clone(),
            },
        )
        .await;
    assert_rejected_invalid_state(&archive_running);
    let stored = running_rig
        .storage
        .get_thread(&running_rig.tid)
        .await
        .expect("get thread")
        .expect("thread exists");
    assert!(
        stored.archived_at.is_none(),
        "running-turn archive rejection must not persist"
    );
    running_rig.handle.shutdown().await;
}

#[test]
fn thread_json_without_arrangement_fields_deserializes_with_null_defaults() {
    let value = json!({
        "thread_id": "t1",
        "project_id": "p1",
        "workspace_id": "w1",
        "title": "Legacy",
        "status": "idle",
        "provider": "codex",
        "provider_session_id": null,
        "model": "model-a",
        "reasoning_effort": null,
        "permission_mode": "supervised",
        "interaction_mode": "normal",
        "queue_held": false,
        "last_event_seq": 0,
        "updated_at": 1,
        "archived_at": null
    });
    let thread: Thread = serde_json::from_value(value).expect("legacy thread deserializes");
    assert_eq!(thread.pinned_at, None);
    assert_eq!(thread.snoozed_until, None);
}
