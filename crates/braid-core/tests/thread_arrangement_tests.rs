use std::future::Future;
use std::path::Path;
use std::process::{Command as ProcessCommand, Stdio};
use std::sync::Arc;
use std::time::Duration;

use braid_core::blob_store::BlobStore;
use braid_core::runtime::{Runtime, RuntimeConfig, RuntimeHandle, SESSION_PROCESS_TAG_ENV};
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
                worktree_base_branch: None,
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
        confirmed_path_grants: Vec::new(),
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
        let root = dir.path().join("project");
        std::fs::create_dir_all(&root).expect("project root");
        let pid = storage
            .create_project("Demo", root.to_str().expect("project root utf-8"), "main")
            .await
            .expect("project should be created")
            .project_id;
        let tid = create_thread(&handle, "thread-create", &pid).await;
        Self {
            _dir: dir,
            storage,
            handle,
            provider,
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
async fn archived_thread_rejects_pin_without_storing_changes() {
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

    let stored = rig
        .storage
        .get_thread(&rig.tid)
        .await
        .expect("get thread")
        .expect("thread exists");
    assert_eq!(stored.pinned_at, None, "rejected pin must not persist");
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
    assert!(unarchived_thread.archived_at.is_none());
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn archiving_cancels_queued_and_running_turns() {
    // Queued turn case: hold the active turn so a second message becomes queued.
    let gated = MockTurnScript {
        gate_start: true,
        hold_until_cancel: true,
        ..Default::default()
    };
    let queued_rig = Rig::new(Some(gated)).await;
    let first = queued_rig.send("m-1", "hold").await;
    let turn_id = first.data["turn_id"].as_str().expect("turn id").to_owned();
    let provider = queued_rig.provider.clone();
    let process_tag = queued_rig.tid.clone();
    assert!(
        wait_until(move || {
            let provider = provider.clone();
            let process_tag = process_tag.clone();
            async move {
                provider.contexts().iter().any(|context| {
                    context
                        .env
                        .iter()
                        .any(|(key, value)| key == SESSION_PROCESS_TAG_ENV && value == &process_tag)
                })
            }
        })
        .await,
        "every provider turn must carry the thread's process tag"
    );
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
        .unwrap_or_else(|| panic!("queued response: {queued:?}"))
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
    assert_eq!(
        archive_queued.status,
        CommandStatus::Accepted,
        "archiving a live thread must succeed: {archive_queued:?}"
    );
    let stored = queued_rig
        .storage
        .get_thread(&tid)
        .await
        .expect("get thread")
        .expect("thread exists");
    assert!(
        stored.archived_at.is_some(),
        "archive must stamp the thread"
    );
    assert!(
        !stored.queue_held,
        "cancelling the queue during archive must not leave the thread queue-held"
    );
    assert_eq!(
        turn_status(&queued_rig.storage, &turn_id).await,
        Some(TurnStatus::Cancelled),
        "the running turn must be cancelled"
    );
    assert_eq!(
        turn_status(&queued_rig.storage, &queued_turn).await,
        Some(TurnStatus::Cancelled),
        "the queued turn must be cancelled"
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
    assert_eq!(
        archive_running.status,
        CommandStatus::Accepted,
        "archiving a running turn must succeed: {archive_running:?}"
    );
    let stored = running_rig
        .storage
        .get_thread(&running_rig.tid)
        .await
        .expect("get thread")
        .expect("thread exists");
    assert!(
        stored.archived_at.is_some(),
        "running-turn archive must persist the archive"
    );
    assert_eq!(
        turn_status(&running_rig.storage, &running_turn).await,
        Some(TurnStatus::Cancelled),
        "the running turn must be cancelled"
    );
    running_rig.handle.shutdown().await;
}

#[tokio::test]
async fn thread_projection_reports_queued_count_and_new_workspaces_have_no_merge_conflict() {
    // Hold the active turn so later messages stay queued behind it.
    let gated = MockTurnScript {
        gate_start: true,
        hold_until_cancel: true,
        ..Default::default()
    };
    let rig = Rig::new(Some(gated)).await;
    let first = rig.send("m-first", "hold").await;
    let turn_id = first.data["turn_id"].as_str().expect("turn id").to_owned();
    rig.provider.release_start();
    let storage = rig.storage.clone();
    let active_turn = turn_id.clone();
    assert!(
        wait_until(move || {
            let storage = storage.clone();
            let turn_id = active_turn.clone();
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

    for (command_id, text) in [("m-second", "queued one"), ("m-third", "queued two")] {
        let response = rig.send(command_id, text).await;
        assert_eq!(
            response.status,
            CommandStatus::Accepted,
            "unexpected response: {response:?}"
        );
    }

    let storage = rig.storage.clone();
    let tid_for_count = rig.tid.clone();
    assert!(
        wait_until(move || {
            let storage = storage.clone();
            let thread_id = tid_for_count.clone();
            async move {
                storage
                    .get_thread(&thread_id)
                    .await
                    .ok()
                    .flatten()
                    .is_some_and(|thread| thread.queued_count == 2)
            }
        })
        .await,
        "both waiting turns must be counted as queued"
    );

    let thread = rig
        .storage
        .get_thread(&rig.tid)
        .await
        .expect("get thread")
        .expect("thread exists");
    assert_eq!(thread.queued_count, 2);
    let listed = rig
        .storage
        .list_threads(&thread.project_id)
        .await
        .expect("list threads");
    let listed = listed
        .iter()
        .find(|candidate| candidate.thread_id == rig.tid)
        .expect("thread appears in the project list");
    assert_eq!(listed.queued_count, 2);

    let workspaces = rig
        .storage
        .list_workspaces(&thread.project_id)
        .await
        .expect("list workspaces");
    assert_eq!(workspaces.len(), 1, "a fresh project has one workspace");
    assert_eq!(workspaces[0].merge_conflict, None);

    rig.handle.shutdown().await;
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
}

#[test]
fn archive_process_helper() {
    let Ok(mode) = std::env::var("BRAID_ARCHIVE_TEST_MODE") else {
        return;
    };
    if mode != "tree" {
        return;
    }
    // SAFETY: setsid only affects this dedicated helper process.
    unsafe {
        libc::setsid();
    }
    let pid_file = std::env::var("BRAID_ARCHIVE_TEST_PID_FILE").expect("pid file env");
    std::fs::write(&pid_file, std::process::id().to_string()).expect("write helper pid");
    let child_file = format!("{pid_file}.child");
    let script = format!("/bin/sleep 30 >/dev/null 2>&1 & echo $! > {}", child_file);
    let status = ProcessCommand::new("/bin/sh")
        .args(["-c", &script])
        .status()
        .expect("spawn background child");
    assert!(status.success());
    std::thread::sleep(Duration::from_secs(30));
}

fn read_pid_file(path: &Path) -> u32 {
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        if let Ok(text) = std::fs::read_to_string(path)
            && let Ok(pid) = text.trim().parse::<u32>()
        {
            return pid;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "pid file {path:?} was not written"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn process_running(pid: u32) -> bool {
    // SAFETY: `kill(pid, 0)` only probes existence of the target process.
    unsafe { libc::kill(pid as libc::pid_t, 0) == 0 }
}

#[tokio::test]
async fn archiving_stops_every_process_the_thread_started() {
    let rig = Rig::new(None).await;
    let dir = tempfile::tempdir().expect("temp dir");
    let pid_file = dir.path().join("helper.pid");
    let mut helper = ProcessCommand::new(std::env::current_exe().expect("test executable"))
        .args(["--exact", "archive_process_helper", "--nocapture"])
        .env("BRAID_ARCHIVE_TEST_MODE", "tree")
        .env("BRAID_ARCHIVE_TEST_PID_FILE", &pid_file)
        .env(SESSION_PROCESS_TAG_ENV, &rig.tid)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn tagged helper");
    let helper_pid = read_pid_file(&pid_file);
    let child_pid = read_pid_file(Path::new(&format!("{}.child", pid_file.display())));
    assert!(process_running(helper_pid));
    assert!(process_running(child_pid));

    let archived = rig
        .submit(
            "archive-processes",
            Command::ThreadArchive {
                thread_id: rig.tid.clone(),
            },
        )
        .await;
    assert_eq!(
        archived.status,
        CommandStatus::Accepted,
        "archive should succeed after stopping the tree: {archived:?}"
    );
    let stopped_helper = helper.wait().expect("reap helper");
    assert!(stopped_helper.success() || stopped_helper.code().is_none());
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    while process_running(child_pid) && std::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        !process_running(child_pid),
        "reparented child sleep should be stopped"
    );
    let stored = rig
        .storage
        .get_thread(&rig.tid)
        .await
        .expect("get thread")
        .expect("thread exists");
    assert!(stored.archived_at.is_some());
    rig.handle.shutdown().await;
}
