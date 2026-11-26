use std::future::Future;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use braid_core::blob_store::BlobStore;
use braid_core::now_ms;
use braid_core::ports::{NormalizedAgentEvent, ProviderRegistry, SteerInput, TurnContext};
use braid_core::runtime::dispatch_policy::{decide, ActiveTurn, DispatchDecision, DispatchRequest};
use braid_core::runtime::event_bus::EventBus;
use braid_core::runtime::supervisor::{ActiveRunSupervisor, ReconcileReport};
use braid_core::runtime::worker::{EffectHandler, Heartbeat, OutboxWorker};
use braid_core::runtime::{Runtime, RuntimeConfig, RuntimeHandle};
use braid_core::storage::{Storage, StorageConfig};
use braid_core::testing::{MockProvider, MockRegistry, MockTurnScript};
use braid_protocol::domain::{
    Approval, ApprovalDecision, ApprovalKind, ApprovalOutcome, ApprovalRequest, ApprovalStatus,
    DispatchMode, DeliveryIntent, InteractionMode, PermissionMode, ServerEvent, ThreadStatus,
    TurnStatus, UserMessage,
};
use braid_protocol::host::ProviderCapabilities;
use braid_protocol::rpc::{
    Command, CommandEnvelope, CommandResponse, CommandStatus, MessageSubmitParams, ThreadCreateParams,
};
use serde_json::{json, Value};

fn config(dir: &Path) -> StorageConfig {
    StorageConfig {
        data_dir: dir.to_path_buf(),
        read_timeout: Duration::from_secs(5),
        receipt_ttl: Duration::from_secs(7 * 24 * 60 * 60),
    }
}

async fn open_storage(dir: &Path) -> Storage {
    Storage::open(config(dir)).await.expect("storage should open")
}

fn caps(steer: bool, queue: bool, restart: bool) -> ProviderCapabilities {
    ProviderCapabilities {
        supports_active_steering: steer,
        supports_queued_messages: queue,
        supports_interrupt_restart: restart,
        ..Default::default()
    }
}

fn gated() -> MockTurnScript {
    MockTurnScript {
        gate_start: true,
        ..Default::default()
    }
}

fn envelope(command_id: &str, command: Command) -> CommandEnvelope {
    CommandEnvelope {
        command_id: command_id.to_owned(),
        command,
    }
}

async fn runtime(dir: &Path, providers: Vec<Arc<MockProvider>>) -> (Storage, RuntimeHandle) {
    let storage = open_storage(dir).await;
    let blobs = BlobStore::new(dir.join("blobs"));
    let registry: Arc<dyn ProviderRegistry> = Arc::new(MockRegistry::new(providers));
    let handle = Runtime::spawn(storage.clone(), registry, blobs, RuntimeConfig::default())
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

async fn create_thread(
    handle: &RuntimeHandle,
    command_id: &str,
    project_id: &str,
    provider: &str,
    permission: PermissionMode,
    interaction: InteractionMode,
) -> String {
    let response = handle
        .submit(envelope(
            command_id,
            Command::ThreadCreate(ThreadCreateParams {
                project_id: project_id.to_owned(),
                title: "Draft".to_owned(),
                provider: provider.to_owned(),
                model: "model-a".to_owned(),
                reasoning_effort: None,
                permission_mode: permission,
                interaction_mode: interaction,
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

fn message(
    thread_id: &str,
    text: &str,
    dispatch_mode: DispatchMode,
    delivery_intent: DeliveryIntent,
    provider: Option<&str>,
) -> Command {
    Command::MessageSubmit(MessageSubmitParams {
        thread_id: thread_id.to_owned(),
        message: UserMessage {
            text: text.to_owned(),
            attachments: vec![],
        },
        dispatch_mode,
        delivery_intent,
        provider: provider.map(str::to_owned),
        model: None,
        reasoning_effort: None,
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

async fn pending_approvals(storage: &Storage, thread_id: &str) -> Vec<Approval> {
    storage
        .list_pending_approvals(thread_id)
        .await
        .expect("pending approvals")
}

async fn outbox_status(storage: &Storage, effect_id: &str) -> String {
    storage
        .read_string_column(&format!(
            "SELECT status FROM outbox_effects WHERE effect_id='{effect_id}'"
        ))
        .await
        .expect("outbox status")
        .into_iter()
        .next()
        .unwrap_or_default()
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
    async fn new(capabilities: ProviderCapabilities, script: Option<MockTurnScript>) -> Self {
        let dir = tempfile::tempdir().expect("temp dir");
        let provider = Arc::new(MockProvider::new("codex", capabilities));
        if let Some(script) = script {
            provider.queue_turn(script);
        }
        let (storage, handle) = runtime(dir.path(), vec![provider.clone()]).await;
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
        self.handle.submit(envelope(id, command)).await.expect("submit")
    }

    async fn message(
        &self,
        id: &str,
        text: &str,
        mode: DispatchMode,
        intent: DeliveryIntent,
        provider: Option<&str>,
    ) -> CommandResponse {
        self.submit(id, message(&self.tid, text, mode, intent, provider))
            .await
    }

    async fn send(&self, id: &str, text: &str) -> CommandResponse {
        self.message(id, text, DispatchMode::StartImmediately, DeliveryIntent::Auto, None)
            .await
    }

    async fn send_explicit(&self, id: &str, text: &str) -> CommandResponse {
        self.message(id, text, DispatchMode::StartImmediately, DeliveryIntent::Explicit, None)
            .await
    }

    async fn steer(&self, id: &str, text: &str) -> CommandResponse {
        self.message(id, text, DispatchMode::SteerActive, DeliveryIntent::Explicit, None)
            .await
    }

    async fn queue(&self, id: &str, text: &str) -> CommandResponse {
        self.message(id, text, DispatchMode::QueueAfterActive, DeliveryIntent::Explicit, None)
            .await
    }

    async fn status(&self, turn_id: &str, expected: TurnStatus) -> bool {
        let storage = self.storage.clone();
        let turn_id = turn_id.to_owned();
        wait_until(move || {
            let storage = storage.clone();
            let turn_id = turn_id.clone();
            async move { turn_status(&storage, &turn_id).await == Some(expected) }
        })
        .await
    }

    async fn active(&self, turn_id: &str) -> bool {
        let storage = self.storage.clone();
        let turn_id = turn_id.to_owned();
        wait_until(move || {
            let storage = storage.clone();
            let turn_id = turn_id.clone();
            async move {
                matches!(
                    turn_status(&storage, &turn_id).await,
                    Some(TurnStatus::Preparing) | Some(TurnStatus::Running)
                )
            }
        })
        .await
    }

    async fn started(&self, turn_id: &str) -> bool {
        let storage = self.storage.clone();
        let turn_id = turn_id.to_owned();
        wait_until(move || {
            let storage = storage.clone();
            let turn_id = turn_id.clone();
            async move {
                matches!(
                    turn_status(&storage, &turn_id).await,
                    Some(TurnStatus::Preparing)
                        | Some(TurnStatus::Running)
                        | Some(TurnStatus::Completed)
                )
            }
        })
        .await
    }

    async fn queued_held(&self) -> bool {
        let storage = self.storage.clone();
        let tid = self.tid.clone();
        wait_until(move || {
            let storage = storage.clone();
            let tid = tid.clone();
            async move {
                storage
                    .get_thread(&tid)
                    .await
                    .ok()
                    .flatten()
                    .is_some_and(|thread| thread.queue_held)
            }
        })
        .await
    }

    async fn steered(&self, text: &str) -> bool {
        let provider = self.provider.clone();
        let text = text.to_owned();
        wait_until(move || {
            let provider = provider.clone();
            let text = text.clone();
            async move {
                provider
                    .steer_inputs()
                    .iter()
                    .any(|input: &SteerInput| input.text == text)
            }
        })
        .await
    }

    async fn start_calls(&self, expected: usize) -> bool {
        let provider = self.provider.clone();
        wait_until(move || {
            let provider = provider.clone();
            async move { provider.start_calls() >= expected }
        })
        .await
    }
}

struct SleepyHandler;

impl EffectHandler for SleepyHandler {
    fn handle(&self, _payload: &Value, _heartbeat: &Heartbeat) -> Result<(), String> {
        std::thread::sleep(Duration::from_millis(400));
        Ok(())
    }
}

struct FastHandler;

impl EffectHandler for FastHandler {
    fn handle(&self, _payload: &Value, _heartbeat: &Heartbeat) -> Result<(), String> {
        Ok(())
    }
}

struct FailingHandler;

impl EffectHandler for FailingHandler {
    fn handle(&self, _payload: &Value, _heartbeat: &Heartbeat) -> Result<(), String> {
        Err("effect failed".to_owned())
    }
}

#[tokio::test]
async fn idle_message_starts_immediately() {
    let rig = Rig::new(caps(true, true, true), None).await;
    let response = rig.send("m-1", "hello").await;
    assert_eq!(response.status, CommandStatus::Accepted);
    assert_eq!(response.data["dispatch"], "start_immediately");
    let turn_id = response.data["turn_id"].as_str().expect("turn id").to_owned();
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
    let rig = Rig::new(caps(true, true, true), Some(gated())).await;
    let first = rig.send("m-1", "first").await;
    assert!(rig.active(first.data["turn_id"].as_str().expect("turn id")).await);
    let second = rig.send("m-2", "steer me").await;
    assert_eq!(second.data["dispatch"], "steer_active");
    assert_eq!(rig.storage.list_turns(&rig.tid).await.expect("turns").len(), 1);
    assert!(rig.steered("steer me").await);
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn race_a_explicit_queues_when_active() {
    let rig = Rig::new(caps(true, true, true), Some(gated())).await;
    let first = rig.send("m-1", "first").await;
    assert!(rig.active(first.data["turn_id"].as_str().expect("turn id")).await);
    let second = rig.send_explicit("m-2", "queue me").await;
    assert_eq!(second.data["dispatch"], "queue_after_active");
    assert_eq!(rig.storage.list_queued_turns(&rig.tid).await.expect("queued").len(), 1);
    assert!(rig.provider.steer_inputs().is_empty());
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn race_b_late_steer_starts_immediately() {
    let rig = Rig::new(caps(true, true, true), None).await;
    let first = rig.send("m-1", "first").await;
    assert!(rig.status(first.data["turn_id"].as_str().expect("turn id"), TurnStatus::Completed).await);
    let late = rig.steer("m-2", "after completion").await;
    assert_eq!(late.data["dispatch"], "start_immediately");
    let new_id = late.data["turn_id"].as_str().expect("new turn id").to_owned();
    assert!(rig.started(&new_id).await);
    assert_eq!(rig.provider.start_calls(), 2);
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn race_c_steer_during_preparing_stages_until_ready() {
    let rig = Rig::new(caps(true, true, true), Some(MockTurnScript {
        gate_start: true,
        hold_until_cancel: true,
        ..Default::default()
    })).await;
    let first = rig.send("m-1", "first").await;
    let first_id = first.data["turn_id"].as_str().expect("turn id").to_owned();
    assert!(rig.status(&first_id, TurnStatus::Preparing).await);
    let staged = rig.steer("m-2", "stage this").await;
    assert_eq!(staged.data["dispatch"], "stage_for_ready");
    let turns = rig.storage.list_turns(&rig.tid).await.expect("turns");
    assert!(turns.iter().any(|t| t.steer_when_ready_turn_id.as_deref() == Some(first_id.as_str())));
    rig.provider.release_start();
    assert!(rig.steered("stage this").await);
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn unsupported_steer_downgrades_to_restart() {
    let rig = Rig::new(caps(false, true, true), Some(gated())).await;
    let first = rig.send("m-1", "first").await;
    assert!(rig.active(first.data["turn_id"].as_str().expect("turn id")).await);
    let second = rig.steer("m-2", "restart me").await;
    assert_eq!(second.data["dispatch"], "restart_active");
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn unsupported_steer_without_restart_queues() {
    let rig = Rig::new(caps(false, false, false), Some(gated())).await;
    let first = rig.send("m-1", "first").await;
    assert!(rig.active(first.data["turn_id"].as_str().expect("turn id")).await);
    let second = rig.steer("m-2", "queue instead").await;
    assert_eq!(second.data["dispatch"], "queue_after_active");
    assert_eq!(rig.storage.list_queued_turns(&rig.tid).await.expect("queued").len(), 1);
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
    let tid = create_thread(&handle, "thread-create-slash", &pid, "codex", PermissionMode::Supervised, InteractionMode::Normal).await;
    let submit = |id: &str, text: &str, provider: Option<&str>| {
        handle.submit(envelope(id, message(&tid, text, DispatchMode::StartImmediately, DeliveryIntent::Auto, provider)))
    };
    let first = submit("m-1", "first", None).await.expect("first submit");
    let first_id = first.data["turn_id"].as_str().expect("turn id").to_owned();
    let wait_storage = storage.clone();
    assert!(wait_until(move || {
        let storage = wait_storage.clone();
        let id = first_id.clone();
        async move { matches!(turn_status(&storage, &id).await, Some(TurnStatus::Preparing) | Some(TurnStatus::Running)) }
    })
    .await);
    let slash = submit("m-2", "/compact", None).await.expect("slash submit");
    assert_eq!(slash.data["dispatch"], "queue_after_active");
    let switched = submit("m-3", "switch provider", Some("claude")).await.expect("switch submit");
    assert_eq!(switched.data["dispatch"], "queue_after_active");
    let queued = storage.list_queued_turns(&tid).await.expect("queued");
    let changed = queued.iter().find(|turn| turn.user_message.text == "switch provider").expect("queued switch");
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
    assert!(matches!(decide(Some(&stopping), &caps(true, true, true), &request, "codex"), DispatchDecision::QueueAfterActive));
    let normal = ActiveTurn { stopping: false, ..stopping };
    let slash = DispatchRequest { requested: DispatchMode::QueueAfterActive, text: "/compact".to_owned(), ..request };
    assert!(matches!(decide(Some(&normal), &caps(true, true, true), &slash, "codex"), DispatchDecision::QueueAfterActive));
}

#[tokio::test]
async fn queued_turn_cancel_then_completion_dequeues_in_order() {
    let rig = Rig::new(caps(true, true, true), Some(gated())).await;
    let first = rig.send("m-1", "first").await;
    assert!(rig.active(first.data["turn_id"].as_str().expect("turn id")).await);
    let first_queued = rig.queue("m-2", "queued one").await;
    let cancelled_id = first_queued.data["queued_turn_id"].as_str().expect("id").to_owned();
    let second_queued = rig.queue("m-3", "queued two").await;
    let survivor_id = second_queued.data["queued_turn_id"].as_str().expect("id").to_owned();
    let cancelled = rig.submit("cancel-queued", Command::QueuedTurnCancel {
        thread_id: rig.tid.clone(), turn_id: cancelled_id.clone(),
    }).await;
    assert_eq!(cancelled.status, CommandStatus::Accepted);
    assert!(rig.status(&cancelled_id, TurnStatus::Cancelled).await);
    rig.provider.release_start();
    assert!(rig.start_calls(2).await);
    let survivor = rig.storage.get_turn(&survivor_id).await.expect("survivor lookup").expect("survivor exists");
    assert!(matches!(survivor.status, TurnStatus::Preparing | TurnStatus::Running | TurnStatus::Completed));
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
    let queued_id = queued.data["queued_turn_id"].as_str().expect("id").to_owned();
    let stop = rig.submit("stop", Command::TurnCancel {
        thread_id: rig.tid.clone(), turn_id: first_id, hold_queue: true,
    }).await;
    assert_eq!(stop.status, CommandStatus::Accepted);
    assert!(rig.queued_held().await);
    assert_eq!(turn_status(&rig.storage, &queued_id).await, Some(TurnStatus::Queued));
    let resumed = rig.submit("resume", Command::QueueResume { thread_id: rig.tid.clone() }).await;
    assert_eq!(resumed.status, CommandStatus::Accepted);
    assert!(rig.start_calls(2).await);
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn failed_turn_holds_queue() {
    let rig = Rig::new(caps(true, true, true), Some(MockTurnScript {
        gate_start: true,
        fail: Some(("provider_error".to_owned(), "boom".to_owned())),
        ..Default::default()
    })).await;
    let first = rig.send("m-1", "first").await;
    let first_id = first.data["turn_id"].as_str().expect("turn id").to_owned();
    assert!(rig.active(&first_id).await);
    let queued = rig.queue("m-2", "after failure").await;
    let queued_id = queued.data["queued_turn_id"].as_str().expect("id").to_owned();
    rig.provider.release_start();
    assert!(rig.queued_held().await);
    assert_eq!(turn_status(&rig.storage, &first_id).await, Some(TurnStatus::Failed));
    assert_eq!(turn_status(&rig.storage, &queued_id).await, Some(TurnStatus::Queued));
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn duplicate_command_id_emits_once() {
    let rig = Rig::new(caps(true, true, true), None).await;
    let command = envelope("same-command", Command::ThreadCreate(ThreadCreateParams {
        project_id: rig.pid.clone(),
        title: "Another Draft".to_owned(),
        provider: "codex".to_owned(),
        model: "model-a".to_owned(),
        reasoning_effort: None,
        permission_mode: PermissionMode::Supervised,
        interaction_mode: InteractionMode::Normal,
    }));
    let first = rig.handle.submit(command.clone()).await.expect("first submit");
    let duplicate = rig.handle.submit(command).await.expect("duplicate submit");
    assert_eq!(first.status, CommandStatus::Accepted);
    assert_eq!(duplicate.status, CommandStatus::AlreadyAccepted);
    let tid = first.data["thread_id"].as_str().expect("thread id").to_owned();
    assert_eq!(rig.storage.read_scalar_i64("SELECT COUNT(*) FROM proj_projects").await.expect("project count"), 1);
    assert_eq!(rig.storage.read_scalar_i64("SELECT COUNT(*) FROM proj_threads").await.expect("thread count"), 2);
    let events = rig.storage.events_after(&format!("thread:{tid}"), 0, i64::MAX).await.expect("events");
    assert_eq!(events.iter().filter(|e| matches!(e.event, ServerEvent::ThreadCreated { .. })).count(), 1);
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn start_turn_never_enters_outbox() {
    let rig = Rig::new(caps(true, true, true), None).await;
    let response = rig.send("m-1", "hello").await;
    let turn_id = response.data["turn_id"].as_str().expect("turn id").to_owned();
    assert!(rig.status(&turn_id, TurnStatus::Completed).await);
    assert_eq!(rig.storage.read_scalar_i64("SELECT COUNT(*) FROM outbox_effects WHERE effect_type='start_turn'").await.expect("outbox count"), 0);
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn gen_title_updates_thread() {
    let rig = Rig::new(caps(true, true, true), None).await;
    rig.send("m-1", "Fix the flaky checkpoint tests please").await;
    let mut title_effect = false;
    for _ in 0..3 {
        if rig.handle.run_outbox_once().await.expect("outbox pass").as_deref() == Some("gen_title") {
            title_effect = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(title_effect, "gen_title effect should be processed");
    let storage = rig.storage.clone();
    let tid = rig.tid.clone();
    assert!(wait_until(move || {
        let storage = storage.clone();
        let tid = tid.clone();
        async move {
            storage.get_thread(&tid).await.ok().flatten().is_some_and(|thread| {
                !thread.title.is_empty() && thread.title != "Draft" && thread.title.contains("Fix the flaky")
            })
        }
    })
    .await);
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn outbox_lease_renewal_and_expired_takeover() {
    let dir = tempfile::tempdir().expect("temp dir");
    let storage = open_storage(dir.path()).await;
    let worker = OutboxWorker::new(storage.clone(), Duration::from_millis(120));
    worker.register("slow", Arc::new(SleepyHandler));
    worker.register("fast", Arc::new(FastHandler));
    let effect_id = worker.enqueue("slow", None, json!({}), 2).await.expect("enqueue");
    let start = now_ms();
    let running = worker.clone();
    let task = tokio::spawn(async move { running.run_once(start).await.expect("slow run") });
    tokio::time::sleep(Duration::from_millis(220)).await;
    let locked_until = storage.read_scalar_i64(&format!("SELECT locked_until FROM outbox_effects WHERE effect_id='{effect_id}'")).await.expect("lease");
    assert!(locked_until > start + 200, "lease must be renewed during work");
    assert_eq!(outbox_status(&storage, &effect_id).await, "processing");
    let other = OutboxWorker::new(storage.clone(), Duration::from_millis(120));
    assert!(other.run_once(start).await.expect("second worker").is_none());
    assert_eq!(task.await.expect("join").as_deref(), Some(effect_id.as_str()));
    assert_eq!(outbox_status(&storage, &effect_id).await, "done");
    storage.execute_write(&format!(
        "INSERT INTO outbox_effects \
         (effect_id, effect_type, payload_json, status, locked_until, retry_count, max_retries, created_at, updated_at) \
         VALUES ('expired', 'fast', '{{}}', 'processing', {}, 0, 2, {}, {})",
        start - 1_000, start, start
    )).await.expect("insert expired lease");
    assert_eq!(worker.run_once(start).await.expect("takeover").as_deref(), Some("expired"));
    assert_eq!(outbox_status(&storage, "expired").await, "done");
}

#[tokio::test]
async fn outbox_dead_letters_after_retries() {
    let dir = tempfile::tempdir().expect("temp dir");
    let storage = open_storage(dir.path()).await;
    let worker = OutboxWorker::new(storage.clone(), Duration::from_millis(120));
    worker.register("flaky", Arc::new(FailingHandler));
    let effect_id = worker.enqueue("flaky", None, json!({}), 2).await.expect("enqueue");
    let start = now_ms();
    for attempt in 0..3 {
        worker.run_once(start + attempt).await.expect("retry pass");
    }
    assert_eq!(outbox_status(&storage, &effect_id).await, "dead_letter");
    assert_eq!(storage.read_scalar_i64(&format!("SELECT retry_count FROM outbox_effects WHERE effect_id='{effect_id}'")).await.expect("retry count"), 3);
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
        storage.execute_write(&format!(
            "INSERT INTO proj_turns \
             (turn_id, thread_id, ordinal, status, provider, model, user_message_json, created_at) \
             VALUES ('{turn_id}', '{tid}', 1, '{status}', 'codex', 'model-a', '{msg}', {now})"
        )).await.expect("insert unfinished turn");
    }
    storage.execute_write(&format!(
        "INSERT INTO proj_turns \
         (turn_id, thread_id, ordinal, status, queue_position, provider, model, user_message_json, created_at) \
         VALUES ('turn-queued', '{tid}', 4, 'queued', 1, 'codex', 'model-a', '{msg}', {now})"
    )).await.expect("insert queued turn");
    storage.execute_write(&format!(
        "INSERT INTO proj_approvals \
         (approval_id, thread_id, turn_id, kind, status, request_json, created_at) \
         VALUES ('approval-pending', '{tid}', 'turn-approval', 'tool_approval', 'pending', \
         '{{\"tool_name\":\"Bash\",\"command\":\"ls\",\"payload\":{{}}}}', {now})"
    )).await.expect("insert pending approval");
    let bus = EventBus::new();
    let report: ReconcileReport = ActiveRunSupervisor::reconcile_startup(storage, &bus).await.expect("reconciliation");
    assert_eq!(report.turns_interrupted, 3);
    assert_eq!(report.approvals_cancelled, 1);
    assert_eq!(report.queued_preserved, 1);
    for turn_id in ["turn-preparing", "turn-running", "turn-approval"] {
        assert_eq!(turn_status(storage, turn_id).await, Some(TurnStatus::Interrupted));
    }
    assert_eq!(turn_status(storage, "turn-queued").await, Some(TurnStatus::Queued));
    let approval = storage.get_approval("approval-pending").await.expect("approval lookup").expect("approval exists");
    assert_eq!(approval.status, ApprovalStatus::Cancelled);
    let thread = storage.get_thread(tid).await.expect("thread lookup").expect("thread exists");
    assert_eq!(thread.status, ThreadStatus::Interrupted);
    assert!(thread.queue_held);
    let events = storage.events_after(&format!("thread:{tid}"), 0, i64::MAX).await.expect("events");
    assert!(events.iter().any(|e| matches!(e.event, ServerEvent::TurnInterrupted { .. })));
    assert!(events.iter().any(|e| matches!(e.event, ServerEvent::ApprovalResolved { .. })));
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
        let tid = create_thread(&handle, &command_id, &pid, "codex", *permission, *interaction).await;
        let stored = storage.get_thread(&tid).await.expect("thread").expect("exists");
        assert_eq!(&stored.permission_mode, permission);
        assert_eq!(&stored.interaction_mode, interaction);
        handle.submit(envelope(&format!("m-{index}"), message(&tid, "go", DispatchMode::StartImmediately, DeliveryIntent::Auto, None))).await.expect("submit");
        assert!(wait_until(|| {
            let provider = provider.clone();
            async move { provider.contexts().len() > index }
        })
        .await);
        let contexts: Vec<TurnContext> = provider.contexts();
        assert_eq!(&contexts[index].permission_mode, permission);
        assert_eq!(&contexts[index].interaction_mode, interaction);
    }
    handle.shutdown().await;
}

fn approval_script(tool_event: bool) -> MockTurnScript {
    let mut events = Vec::new();
    if tool_event {
        events.push(NormalizedAgentEvent::ToolStarted {
            tool_call_id: "call-1".to_owned(),
            name: "Bash".to_owned(),
            input: json!({}),
        });
    }
    events.push(NormalizedAgentEvent::ApprovalRequested {
        request_id: "req-1".to_owned(),
        kind: ApprovalKind::ToolApproval,
        request: ApprovalRequest {
            tool_name: Some("Bash".to_owned()),
            command: Some("ls".to_owned()),
            payload: json!({}),
        },
    });
    MockTurnScript { events, await_approval: true, ..Default::default() }
}

fn supervised_caps() -> ProviderCapabilities {
    ProviderCapabilities { supports_active_approval: true, ..caps(true, true, true) }
}

fn decision(outcome: ApprovalOutcome) -> ApprovalDecision {
    ApprovalDecision { outcome, modified_input: None, answer: None }
}

#[tokio::test]
async fn supervised_tool_request_pends_until_approval() {
    let rig = Rig::new(supervised_caps(), Some(approval_script(true))).await;
    let submitted = rig.send("m-1", "run a command").await;
    let turn_id = submitted.data["turn_id"].as_str().expect("turn id").to_owned();
    let storage = rig.storage.clone();
    let tid = rig.tid.clone();
    assert!(wait_until(move || {
        let storage = storage.clone();
        let tid = tid.clone();
        async move { pending_approvals(&storage, &tid).await.len() == 1 }
    })
    .await);
    let approval = pending_approvals(&rig.storage, &rig.tid).await[0].clone();
    assert_eq!(rig.storage.get_thread(&rig.tid).await.expect("thread").expect("exists").status, ThreadStatus::WaitingApproval);
    let responded = rig.submit("approve", Command::ApprovalRespond {
        thread_id: rig.tid.clone(),
        approval_id: approval.approval_id.clone(),
        decision: decision(ApprovalOutcome::Approved),
    }).await;
    assert_eq!(responded.data["status"], "approved");
    assert_eq!(responded.data["already_resolved"], false);
    let storage = rig.storage.clone();
    let approval_id = approval.approval_id.clone();
    assert!(wait_until(move || {
        let storage = storage.clone();
        let approval_id = approval_id.clone();
        async move {
            storage.get_approval(&approval_id).await.ok().flatten()
                .is_some_and(|row| row.status == ApprovalStatus::Approved)
        }
    })
    .await);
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
    assert!(wait_until(move || {
        let storage = storage.clone();
        let tid = tid.clone();
        async move { pending_approvals(&storage, &tid).await.len() == 1 }
    })
    .await);
    let approval_id = pending_approvals(&rig.storage, &rig.tid).await[0].approval_id.clone();
    let (approve, deny) = tokio::join!(
        rig.submit("approve-1", Command::ApprovalRespond {
            thread_id: rig.tid.clone(),
            approval_id: approval_id.clone(),
            decision: decision(ApprovalOutcome::Approved),
        }),
        rig.submit("deny-1", Command::ApprovalRespond {
            thread_id: rig.tid.clone(),
            approval_id: approval_id.clone(),
            decision: decision(ApprovalOutcome::Denied),
        })
    );
    let statuses = [approve.status, deny.status];
    assert_eq!(statuses.iter().filter(|s| **s == CommandStatus::Accepted).count(), 1);
    assert_eq!(statuses.iter().filter(|s| **s == CommandStatus::AlreadyAccepted).count(), 1);
    let outcome = rig.storage.get_approval(&approval_id).await.expect("approval").expect("exists").decision.expect("decision").outcome;
    assert!(outcome == ApprovalOutcome::Approved || outcome == ApprovalOutcome::Denied);
    assert_eq!(rig.provider.approval_decisions().len(), 1);
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn auth_required_marks_thread_and_emits_event() {
    let rig = Rig::new(caps(true, true, true), Some(MockTurnScript {
        events: vec![NormalizedAgentEvent::AuthRequired { message: "login expired".to_owned() }],
        ..Default::default()
    })).await;
    rig.send("m-1", "hello").await;
    let storage = rig.storage.clone();
    let tid = rig.tid.clone();
    assert!(wait_until(move || {
        let storage = storage.clone();
        let tid = tid.clone();
        async move {
            storage.get_thread(&tid).await.ok().flatten()
                .is_some_and(|thread| thread.status == ThreadStatus::AuthRequired)
        }
    })
    .await);
    let events = rig.storage.events_after(&format!("thread:{}", rig.tid), 0, i64::MAX).await.expect("events");
    assert!(events.iter().any(|e| matches!(e.event, ServerEvent::AuthRequired { .. })));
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
    assert!(rig.storage.list_turns(&rig.tid).await.expect("turns").is_empty());
    assert_eq!(rig.provider.start_calls(), 0);
    rig.handle.shutdown().await;
}
