use std::future::Future;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use braid_core::blob_store::BlobStore;
use braid_core::now_ms;
use braid_core::ports::{
    AdapterError, NormalizedAgentEvent, ProviderAdapter, ProviderRegistry, SteerAck, SteerInput,
    TurnContext, TurnHandle, UserInputAnswers,
};
use braid_core::runtime::dispatch_policy::{ActiveTurn, DispatchDecision, DispatchRequest, decide};
use braid_core::runtime::event_bus::EventBus;
use braid_core::runtime::supervisor::{ActiveRunSupervisor, ReconcileReport};
use braid_core::runtime::worker::{EffectHandler, Heartbeat, OutboxWorker};
use braid_core::runtime::{Runtime, RuntimeConfig, RuntimeHandle};
use braid_core::storage::{Storage, StorageConfig};
use braid_core::testing::{MockProvider, MockRegistry, MockTurnScript};
use braid_protocol::domain::{
    Approval, ApprovalDecision, ApprovalKind, ApprovalOutcome, ApprovalRequest, ApprovalStatus,
    DeliveryIntent, DispatchMode, InteractionMode, PermissionMode, ServerEvent, ThreadStatus,
    ToolCallStatus, TurnStatus, UserMessage,
};
use braid_protocol::host::{
    ModelDescriptor, ProviderCapabilities, ProviderHealth, ProviderSummary,
};
use braid_protocol::rpc::{
    Command, CommandEnvelope, CommandResponse, CommandStatus, MessageSubmitParams,
    ThreadCreateParams,
};
use serde_json::{Value, json};
use tokio::sync::mpsc;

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
    config: RuntimeConfig,
) -> (Storage, RuntimeHandle) {
    let storage = open_storage(dir).await;
    let blobs = BlobStore::new(dir.join("blobs"));
    let registry: Arc<dyn ProviderRegistry> = Arc::new(MockRegistry::new(providers));
    let handle = Runtime::spawn(storage.clone(), registry, blobs, config)
        .await
        .expect("runtime should spawn");
    (storage, handle)
}

async fn runtime(dir: &Path, providers: Vec<Arc<MockProvider>>) -> (Storage, RuntimeHandle) {
    runtime_with_config(dir, providers, RuntimeConfig::default()).await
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

fn message(
    thread_id: &str,
    text: &str,
    dispatch_mode: DispatchMode,
    delivery_intent: DeliveryIntent,
    provider: Option<&str>,
    permission_override: Option<PermissionMode>,
    interaction_override: Option<InteractionMode>,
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
        permission_mode: permission_override,
        interaction_mode: interaction_override,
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
        Self::new_with_config(capabilities, script, RuntimeConfig::default()).await
    }

    async fn new_background(
        capabilities: ProviderCapabilities,
        script: Option<MockTurnScript>,
    ) -> Self {
        Self::new_with_config(capabilities, script, fast_runtime_config()).await
    }

    async fn new_with_config(
        capabilities: ProviderCapabilities,
        script: Option<MockTurnScript>,
        config: RuntimeConfig,
    ) -> Self {
        let dir = tempfile::tempdir().expect("temp dir");
        let provider = Arc::new(MockProvider::new("codex", capabilities));
        if let Some(script) = script {
            provider.queue_turn(script);
        }
        let (storage, handle) =
            runtime_with_config(dir.path(), vec![provider.clone()], config).await;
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
        self.handle
            .submit(envelope(id, command))
            .await
            .expect("submit")
    }

    async fn message(
        &self,
        id: &str,
        text: &str,
        mode: DispatchMode,
        intent: DeliveryIntent,
        provider: Option<&str>,
    ) -> CommandResponse {
        self.submit(
            id,
            message(&self.tid, text, mode, intent, provider, None, None),
        )
        .await
    }

    async fn send(&self, id: &str, text: &str) -> CommandResponse {
        self.message(
            id,
            text,
            DispatchMode::StartImmediately,
            DeliveryIntent::Auto,
            None,
        )
        .await
    }

    async fn send_explicit(&self, id: &str, text: &str) -> CommandResponse {
        self.message(
            id,
            text,
            DispatchMode::StartImmediately,
            DeliveryIntent::Explicit,
            None,
        )
        .await
    }

    async fn steer(&self, id: &str, text: &str) -> CommandResponse {
        self.message(
            id,
            text,
            DispatchMode::SteerActive,
            DeliveryIntent::Explicit,
            None,
        )
        .await
    }

    async fn queue(&self, id: &str, text: &str) -> CommandResponse {
        self.message(
            id,
            text,
            DispatchMode::QueueAfterActive,
            DeliveryIntent::Explicit,
            None,
        )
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
    let turn_id = response.data["turn_id"]
        .as_str()
        .expect("turn id")
        .to_owned();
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
    let rig = Rig::new(
        caps(true, true, true),
        Some(MockTurnScript {
            gate_start: true,
            hold_until_cancel: true,
            ..Default::default()
        }),
    )
    .await;
    let first = rig.send("m-1", "first").await;
    assert!(
        rig.active(first.data["turn_id"].as_str().expect("turn id"))
            .await
    );
    let first_id = first.data["turn_id"].as_str().expect("turn id").to_owned();
    rig.provider.release_start();
    let wait_storage = rig.storage.clone();
    assert!(
        wait_until(move || {
            let storage = wait_storage.clone();
            let id = first_id.clone();
            async move { turn_status(&storage, &id).await == Some(TurnStatus::Running) }
        })
        .await
    );
    let second = rig.send("m-2", "steer me").await;
    assert_eq!(second.data["dispatch"], "steer_active");
    assert_eq!(
        rig.storage.list_turns(&rig.tid).await.expect("turns").len(),
        1
    );
    assert!(rig.steered("steer me").await);
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn race_a_explicit_queues_when_active() {
    let rig = Rig::new(caps(true, true, true), Some(gated())).await;
    let first = rig.send("m-1", "first").await;
    assert!(
        rig.active(first.data["turn_id"].as_str().expect("turn id"))
            .await
    );
    let second = rig.send_explicit("m-2", "queue me").await;
    assert_eq!(second.data["dispatch"], "queue_after_active");
    assert_eq!(
        rig.storage
            .list_queued_turns(&rig.tid)
            .await
            .expect("queued")
            .len(),
        1
    );
    assert!(rig.provider.steer_inputs().is_empty());
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn race_b_late_steer_starts_immediately() {
    let rig = Rig::new(caps(true, true, true), None).await;
    let first = rig.send("m-1", "first").await;
    assert!(
        rig.status(
            first.data["turn_id"].as_str().expect("turn id"),
            TurnStatus::Completed
        )
        .await
    );
    let late = rig.steer("m-2", "after completion").await;
    assert_eq!(late.data["dispatch"], "start_immediately");
    let new_id = late.data["turn_id"]
        .as_str()
        .expect("new turn id")
        .to_owned();
    assert!(rig.started(&new_id).await);
    assert_eq!(rig.provider.start_calls(), 2);
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn race_c_steer_during_preparing_stages_until_ready() {
    let rig = Rig::new(
        caps(true, true, true),
        Some(MockTurnScript {
            gate_start: true,
            hold_until_cancel: true,
            ..Default::default()
        }),
    )
    .await;
    let first = rig.send("m-1", "first").await;
    let first_id = first.data["turn_id"].as_str().expect("turn id").to_owned();
    assert!(rig.status(&first_id, TurnStatus::Preparing).await);
    let staged = rig.steer("m-2", "stage this").await;
    assert_eq!(staged.data["dispatch"], "stage_for_ready");
    let turns = rig.storage.list_turns(&rig.tid).await.expect("turns");
    assert!(
        turns
            .iter()
            .any(|t| t.steer_when_ready_turn_id.as_deref() == Some(first_id.as_str()))
    );
    rig.provider.release_start();
    assert!(rig.steered("stage this").await);
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn unsupported_steer_downgrades_to_restart() {
    let rig = Rig::new(caps(false, true, true), Some(gated())).await;
    let first = rig.send("m-1", "first").await;
    assert!(
        rig.active(first.data["turn_id"].as_str().expect("turn id"))
            .await
    );
    let second = rig.steer("m-2", "restart me").await;
    assert_eq!(second.data["dispatch"], "restart_active");
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn unsupported_steer_without_restart_queues() {
    let rig = Rig::new(caps(false, false, false), Some(gated())).await;
    let first = rig.send("m-1", "first").await;
    assert!(
        rig.active(first.data["turn_id"].as_str().expect("turn id"))
            .await
    );
    let second = rig.steer("m-2", "queue instead").await;
    assert_eq!(second.data["dispatch"], "queue_after_active");
    assert_eq!(
        rig.storage
            .list_queued_turns(&rig.tid)
            .await
            .expect("queued")
            .len(),
        1
    );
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
    let tid = create_thread(
        &handle,
        "thread-create-slash",
        &pid,
        "codex",
        PermissionMode::Supervised,
        InteractionMode::Normal,
    )
    .await;
    let submit = |id: &str, text: &str, provider: Option<&str>| {
        handle.submit(envelope(
            id,
            message(
                &tid,
                text,
                DispatchMode::StartImmediately,
                DeliveryIntent::Auto,
                provider,
                None,
                None,
            ),
        ))
    };
    let first = submit("m-1", "first", None).await.expect("first submit");
    let first_id = first.data["turn_id"].as_str().expect("turn id").to_owned();
    let wait_storage = storage.clone();
    assert!(
        wait_until(move || {
            let storage = wait_storage.clone();
            let id = first_id.clone();
            async move {
                matches!(
                    turn_status(&storage, &id).await,
                    Some(TurnStatus::Preparing) | Some(TurnStatus::Running)
                )
            }
        })
        .await
    );
    let slash = submit("m-2", "/compact", None).await.expect("slash submit");
    assert_eq!(slash.data["dispatch"], "queue_after_active");
    let switched = submit("m-3", "switch provider", Some("claude"))
        .await
        .expect("switch submit");
    assert_eq!(switched.data["dispatch"], "queue_after_active");
    let queued = storage.list_queued_turns(&tid).await.expect("queued");
    let changed = queued
        .iter()
        .find(|turn| turn.user_message.text == "switch provider")
        .expect("queued switch");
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
    assert!(matches!(
        decide(Some(&stopping), &caps(true, true, true), &request, "codex"),
        DispatchDecision::QueueAfterActive
    ));
    let normal = ActiveTurn {
        stopping: false,
        ..stopping
    };
    let slash = DispatchRequest {
        requested: DispatchMode::QueueAfterActive,
        text: "/compact".to_owned(),
        ..request
    };
    assert!(matches!(
        decide(Some(&normal), &caps(true, true, true), &slash, "codex"),
        DispatchDecision::QueueAfterActive
    ));
}

#[tokio::test]
async fn queued_turn_cancel_then_completion_dequeues_in_order() {
    let rig = Rig::new(caps(true, true, true), Some(gated())).await;
    let first = rig.send("m-1", "first").await;
    assert!(
        rig.active(first.data["turn_id"].as_str().expect("turn id"))
            .await
    );
    let first_queued = rig.queue("m-2", "queued one").await;
    let cancelled_id = first_queued.data["queued_turn_id"]
        .as_str()
        .expect("id")
        .to_owned();
    let second_queued = rig.queue("m-3", "queued two").await;
    let survivor_id = second_queued.data["queued_turn_id"]
        .as_str()
        .expect("id")
        .to_owned();
    let cancelled = rig
        .submit(
            "cancel-queued",
            Command::QueuedTurnCancel {
                thread_id: rig.tid.clone(),
                turn_id: cancelled_id.clone(),
            },
        )
        .await;
    assert_eq!(cancelled.status, CommandStatus::Accepted);
    assert!(rig.status(&cancelled_id, TurnStatus::Cancelled).await);
    rig.provider.release_start();
    assert!(rig.start_calls(2).await);
    let survivor = rig
        .storage
        .get_turn(&survivor_id)
        .await
        .expect("survivor lookup")
        .expect("survivor exists");
    assert!(matches!(
        survivor.status,
        TurnStatus::Preparing | TurnStatus::Running | TurnStatus::Completed
    ));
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
    let queued_id = queued.data["queued_turn_id"]
        .as_str()
        .expect("id")
        .to_owned();
    let stop = rig
        .submit(
            "stop",
            Command::TurnCancel {
                thread_id: rig.tid.clone(),
                turn_id: first_id,
                hold_queue: true,
            },
        )
        .await;
    assert_eq!(stop.status, CommandStatus::Accepted);
    assert!(rig.queued_held().await);
    assert_eq!(
        turn_status(&rig.storage, &queued_id).await,
        Some(TurnStatus::Queued)
    );
    let resumed = rig
        .submit(
            "resume",
            Command::QueueResume {
                thread_id: rig.tid.clone(),
            },
        )
        .await;
    assert_eq!(resumed.status, CommandStatus::Accepted);
    assert!(rig.start_calls(2).await);
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn failed_turn_holds_queue() {
    let rig = Rig::new(
        caps(true, true, true),
        Some(MockTurnScript {
            gate_start: true,
            fail: Some(("provider_error".to_owned(), "boom".to_owned())),
            ..Default::default()
        }),
    )
    .await;
    let first = rig.send("m-1", "first").await;
    let first_id = first.data["turn_id"].as_str().expect("turn id").to_owned();
    assert!(rig.active(&first_id).await);
    let queued = rig.queue("m-2", "after failure").await;
    let queued_id = queued.data["queued_turn_id"]
        .as_str()
        .expect("id")
        .to_owned();
    rig.provider.release_start();
    assert!(rig.queued_held().await);
    assert_eq!(
        turn_status(&rig.storage, &first_id).await,
        Some(TurnStatus::Failed)
    );
    assert_eq!(
        turn_status(&rig.storage, &queued_id).await,
        Some(TurnStatus::Queued)
    );
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn duplicate_command_id_emits_once() {
    let rig = Rig::new(caps(true, true, true), None).await;
    let command = envelope(
        "same-command",
        Command::ThreadCreate(ThreadCreateParams {
            project_id: rig.pid.clone(),
            title: "Another Draft".to_owned(),
            provider: "codex".to_owned(),
            model: "model-a".to_owned(),
            reasoning_effort: None,
            permission_mode: PermissionMode::Supervised,
            interaction_mode: InteractionMode::Normal,
            workspace_mode: None,
        }),
    );
    let first = rig
        .handle
        .submit(command.clone())
        .await
        .expect("first submit");
    let duplicate = rig.handle.submit(command).await.expect("duplicate submit");
    assert_eq!(first.status, CommandStatus::Accepted);
    assert_eq!(duplicate.status, CommandStatus::AlreadyAccepted);
    let tid = first.data["thread_id"]
        .as_str()
        .expect("thread id")
        .to_owned();
    assert_eq!(
        rig.storage
            .read_scalar_i64("SELECT COUNT(*) FROM proj_projects")
            .await
            .expect("project count"),
        1
    );
    assert_eq!(
        rig.storage
            .read_scalar_i64("SELECT COUNT(*) FROM proj_threads")
            .await
            .expect("thread count"),
        2
    );
    let events = rig
        .storage
        .events_after(&format!("thread:{tid}"), 0, i64::MAX)
        .await
        .expect("events");
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(e.event, ServerEvent::ThreadCreated { .. }))
            .count(),
        1
    );
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn start_turn_never_enters_outbox() {
    let rig = Rig::new(caps(true, true, true), None).await;
    let response = rig.send("m-1", "hello").await;
    let turn_id = response.data["turn_id"]
        .as_str()
        .expect("turn id")
        .to_owned();
    assert!(rig.status(&turn_id, TurnStatus::Completed).await);
    assert_eq!(
        rig.storage
            .read_scalar_i64("SELECT COUNT(*) FROM outbox_effects WHERE effect_type='start_turn'")
            .await
            .expect("outbox count"),
        0
    );
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn gen_title_updates_thread() {
    let rig = Rig::new(caps(true, true, true), None).await;
    rig.send("m-1", "Fix the flaky checkpoint tests please")
        .await;
    let mut title_effect = false;
    for _ in 0..3 {
        if rig
            .handle
            .run_outbox_once()
            .await
            .expect("outbox pass")
            .as_deref()
            == Some("gen_title")
        {
            title_effect = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(title_effect, "gen_title effect should be processed");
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
                    .is_some_and(|thread| {
                        !thread.title.is_empty()
                            && thread.title != "Draft"
                            && thread.title.contains("Fix the flaky")
                    })
            }
        })
        .await
    );
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn outbox_lease_renewal_and_expired_takeover() {
    let dir = tempfile::tempdir().expect("temp dir");
    let storage = open_storage(dir.path()).await;
    let worker = OutboxWorker::new(storage.clone(), Duration::from_millis(120));
    worker.register("slow", Arc::new(SleepyHandler));
    worker.register("fast", Arc::new(FastHandler));
    let effect_id = worker
        .enqueue("slow", None, json!({}), 2)
        .await
        .expect("enqueue");
    let start = now_ms();
    let running = worker.clone();
    let task = tokio::spawn(async move { running.run_once(start).await.expect("slow run") });
    tokio::time::sleep(Duration::from_millis(220)).await;
    let locked_until = storage
        .read_scalar_i64(&format!(
            "SELECT locked_until FROM outbox_effects WHERE effect_id='{effect_id}'"
        ))
        .await
        .expect("lease");
    assert!(
        locked_until > start + 200,
        "lease must be renewed during work"
    );
    assert_eq!(outbox_status(&storage, &effect_id).await, "processing");
    let other = OutboxWorker::new(storage.clone(), Duration::from_millis(120));
    assert!(
        other
            .run_once(start)
            .await
            .expect("second worker")
            .is_none()
    );
    assert_eq!(
        task.await.expect("join").as_deref(),
        Some(effect_id.as_str())
    );
    assert_eq!(outbox_status(&storage, &effect_id).await, "done");
    storage.execute_write(&format!(
        "INSERT INTO outbox_effects \
         (effect_id, effect_type, payload_json, status, locked_until, retry_count, max_retries, created_at, updated_at) \
         VALUES ('expired', 'fast', '{{}}', 'processing', {}, 0, 2, {}, {})",
        start - 1_000, start, start
    )).await.expect("insert expired lease");
    assert_eq!(
        worker.run_once(start).await.expect("takeover").as_deref(),
        Some("expired")
    );
    assert_eq!(outbox_status(&storage, "expired").await, "done");
}

#[tokio::test]
async fn outbox_dead_letters_after_retries() {
    let dir = tempfile::tempdir().expect("temp dir");
    let storage = open_storage(dir.path()).await;
    let worker = OutboxWorker::new(storage.clone(), Duration::from_millis(120));
    worker.register("flaky", Arc::new(FailingHandler));
    let effect_id = worker
        .enqueue("flaky", None, json!({}), 2)
        .await
        .expect("enqueue");
    let start = now_ms();
    for attempt in 0..3 {
        worker.run_once(start + attempt).await.expect("retry pass");
    }
    assert_eq!(outbox_status(&storage, &effect_id).await, "dead_letter");
    assert_eq!(
        storage
            .read_scalar_i64(&format!(
                "SELECT retry_count FROM outbox_effects WHERE effect_id='{effect_id}'"
            ))
            .await
            .expect("retry count"),
        3
    );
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
        storage
            .execute_write(&format!(
                "INSERT INTO proj_turns \
             (turn_id, thread_id, ordinal, status, provider, model, user_message_json, created_at) \
             VALUES ('{turn_id}', '{tid}', 1, '{status}', 'codex', 'model-a', '{msg}', {now})"
            ))
            .await
            .expect("insert unfinished turn");
    }
    storage.execute_write(&format!(
        "INSERT INTO proj_turns \
         (turn_id, thread_id, ordinal, status, queue_position, provider, model, user_message_json, created_at) \
         VALUES ('turn-queued', '{tid}', 4, 'queued', 1, 'codex', 'model-a', '{msg}', {now})"
    )).await.expect("insert queued turn");
    storage
        .execute_write(&format!(
            "INSERT INTO proj_approvals \
         (approval_id, thread_id, turn_id, kind, status, request_json, created_at) \
         VALUES ('approval-pending', '{tid}', 'turn-approval', 'tool_approval', 'pending', \
         '{{\"tool_name\":\"Bash\",\"command\":\"ls\",\"payload\":{{}}}}', {now})"
        ))
        .await
        .expect("insert pending approval");
    let bus = EventBus::new();
    let report: ReconcileReport = ActiveRunSupervisor::reconcile_startup(storage, &bus)
        .await
        .expect("reconciliation");
    assert_eq!(report.turns_interrupted, 3);
    assert_eq!(report.approvals_cancelled, 1);
    assert_eq!(report.queued_preserved, 1);
    for turn_id in ["turn-preparing", "turn-running", "turn-approval"] {
        assert_eq!(
            turn_status(storage, turn_id).await,
            Some(TurnStatus::Interrupted)
        );
    }
    assert_eq!(
        turn_status(storage, "turn-queued").await,
        Some(TurnStatus::Queued)
    );
    let approval = storage
        .get_approval("approval-pending")
        .await
        .expect("approval lookup")
        .expect("approval exists");
    assert_eq!(approval.status, ApprovalStatus::Cancelled);
    let thread = storage
        .get_thread(tid)
        .await
        .expect("thread lookup")
        .expect("thread exists");
    assert_eq!(thread.status, ThreadStatus::Interrupted);
    assert!(thread.queue_held);
    let events = storage
        .events_after(&format!("thread:{tid}"), 0, i64::MAX)
        .await
        .expect("events");
    assert!(
        events
            .iter()
            .any(|e| matches!(e.event, ServerEvent::TurnInterrupted { .. }))
    );
    assert!(
        events
            .iter()
            .any(|e| matches!(e.event, ServerEvent::ApprovalResolved { .. }))
    );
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
        let tid = create_thread(
            &handle,
            &command_id,
            &pid,
            "codex",
            *permission,
            *interaction,
        )
        .await;
        let stored = storage
            .get_thread(&tid)
            .await
            .expect("thread")
            .expect("exists");
        assert_eq!(&stored.permission_mode, permission);
        assert_eq!(&stored.interaction_mode, interaction);
        handle
            .submit(envelope(
                &format!("m-{index}"),
                message(
                    &tid,
                    "go",
                    DispatchMode::StartImmediately,
                    DeliveryIntent::Auto,
                    None,
                    None,
                    None,
                ),
            ))
            .await
            .expect("submit");
        assert!(
            wait_until(|| {
                let provider = provider.clone();
                async move { provider.contexts().len() > index }
            })
            .await
        );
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
    MockTurnScript {
        events,
        await_approval: true,
        ..Default::default()
    }
}

fn supervised_caps() -> ProviderCapabilities {
    ProviderCapabilities {
        supports_active_approval: true,
        ..caps(true, true, true)
    }
}

fn decision(outcome: ApprovalOutcome) -> ApprovalDecision {
    ApprovalDecision {
        outcome,
        modified_input: None,
        answer: None,
    }
}

#[tokio::test]
async fn supervised_tool_request_pends_until_approval() {
    let rig = Rig::new(supervised_caps(), Some(approval_script(true))).await;
    let submitted = rig.send("m-1", "run a command").await;
    let turn_id = submitted.data["turn_id"]
        .as_str()
        .expect("turn id")
        .to_owned();
    let storage = rig.storage.clone();
    let tid = rig.tid.clone();
    assert!(
        wait_until(move || {
            let storage = storage.clone();
            let tid = tid.clone();
            async move { pending_approvals(&storage, &tid).await.len() == 1 }
        })
        .await
    );
    let approval = pending_approvals(&rig.storage, &rig.tid).await[0].clone();
    assert_eq!(
        rig.storage
            .get_thread(&rig.tid)
            .await
            .expect("thread")
            .expect("exists")
            .status,
        ThreadStatus::WaitingApproval
    );
    let responded = rig
        .submit(
            "approve",
            Command::ApprovalRespond {
                thread_id: rig.tid.clone(),
                approval_id: approval.approval_id.clone(),
                decision: decision(ApprovalOutcome::Approved),
                client_id: None,
            },
        )
        .await;
    assert_eq!(responded.data["status"], "approved");
    assert_eq!(responded.data["already_resolved"], false);
    let storage = rig.storage.clone();
    let approval_id = approval.approval_id.clone();
    assert!(
        wait_until(move || {
            let storage = storage.clone();
            let approval_id = approval_id.clone();
            async move {
                storage
                    .get_approval(&approval_id)
                    .await
                    .ok()
                    .flatten()
                    .is_some_and(|row| row.status == ApprovalStatus::Approved)
            }
        })
        .await
    );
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
    assert!(
        wait_until(move || {
            let storage = storage.clone();
            let tid = tid.clone();
            async move { pending_approvals(&storage, &tid).await.len() == 1 }
        })
        .await
    );
    let approval_id = pending_approvals(&rig.storage, &rig.tid).await[0]
        .approval_id
        .clone();
    let (approve, deny) = tokio::join!(
        rig.submit(
            "approve-1",
            Command::ApprovalRespond {
                thread_id: rig.tid.clone(),
                approval_id: approval_id.clone(),
                decision: decision(ApprovalOutcome::Approved),
                client_id: None,
            }
        ),
        rig.submit(
            "deny-1",
            Command::ApprovalRespond {
                thread_id: rig.tid.clone(),
                approval_id: approval_id.clone(),
                decision: decision(ApprovalOutcome::Denied),
                client_id: None,
            }
        )
    );
    let statuses = [approve.status, deny.status];
    assert_eq!(
        statuses
            .iter()
            .filter(|s| **s == CommandStatus::Accepted)
            .count(),
        1
    );
    assert_eq!(
        statuses
            .iter()
            .filter(|s| **s == CommandStatus::AlreadyAccepted)
            .count(),
        1
    );
    let outcome = rig
        .storage
        .get_approval(&approval_id)
        .await
        .expect("approval")
        .expect("exists")
        .decision
        .expect("decision")
        .outcome;
    assert!(outcome == ApprovalOutcome::Approved || outcome == ApprovalOutcome::Denied);
    assert_eq!(rig.provider.approval_decisions().len(), 1);
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn auth_required_marks_thread_and_emits_event() {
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
    rig.send("m-1", "hello").await;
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
        .await
    );
    let events = rig
        .storage
        .events_after(&format!("thread:{}", rig.tid), 0, i64::MAX)
        .await
        .expect("events");
    assert!(
        events
            .iter()
            .any(|e| matches!(e.event, ServerEvent::AuthRequired { .. }))
    );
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
    assert!(
        rig.storage
            .list_turns(&rig.tid)
            .await
            .expect("turns")
            .is_empty()
    );
    assert_eq!(rig.provider.start_calls(), 0);
    rig.handle.shutdown().await;
}

// REQ-003 / AC-005: an interaction-only override persists plan and leaves supervised intact.
#[tokio::test]
async fn plan_interaction_override_preserves_supervised_permission_and_reaches_provider() {
    let rig = Rig::new(caps(true, true, true), None).await;
    let response = rig
        .submit(
            "mode-plan-only",
            message(
                &rig.tid,
                "draft a plan",
                DispatchMode::StartImmediately,
                DeliveryIntent::Auto,
                None,
                None,
                Some(InteractionMode::Plan),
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
    assert_eq!(stored.permission_mode, PermissionMode::Supervised);
    assert_eq!(stored.interaction_mode, InteractionMode::Plan);

    let events = rig
        .storage
        .events_after(&format!("thread:{}", rig.tid), 0, i64::MAX)
        .await
        .expect("events");
    assert!(
        events.iter().any(|entry| matches!(
            &entry.event,
            ServerEvent::ThreadUpdated { thread }
                if thread.permission_mode == PermissionMode::Supervised
                    && thread.interaction_mode == InteractionMode::Plan
        )),
        "a thread update carrying plan and supervised must be emitted"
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
    assert_eq!(context.permission_mode, PermissionMode::Supervised);
    assert_eq!(context.interaction_mode, InteractionMode::Plan);
    rig.handle.shutdown().await;
}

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
    assert!(
        context.env.is_empty(),
        "a fresh turn must start with no session-specific environment"
    );
    rig.handle.shutdown().await;
}

// AC-005(c): a submission made while a real cancellation is in flight must be forced into the
// queue, not steered into or started alongside the stopping turn.
#[tokio::test]
async fn stopping_teardown_forces_queued_submission_end_to_end() {
    let rig = Rig::new(
        caps(true, true, true),
        Some(MockTurnScript {
            gate_start: true,
            hold_until_cancel: true,
            gate_cancel: true,
            ..Default::default()
        }),
    )
    .await;
    let first = rig.send("stop-first", "hold this turn").await;
    let first_id = first.data["turn_id"].as_str().expect("turn id").to_owned();
    assert!(rig.active(&first_id).await);
    rig.provider.release_start();
    assert!(rig.status(&first_id, TurnStatus::Running).await);

    let handle = rig.handle.clone();
    let cancel_thread = rig.tid.clone();
    let cancel_turn = first_id.clone();
    let cancel_task = tokio::spawn(async move {
        handle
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
    assert!(
        wait_until(|| {
            let provider = rig.provider.clone();
            async move { provider.cancel_calls() >= 1 }
        })
        .await,
        "the provider cancel must be in flight"
    );

    let cancel_response = cancel_task.await.expect("cancel task join");
    assert_eq!(cancel_response.status, CommandStatus::Accepted);

    let handle = rig.handle.clone();
    let submit_thread = rig.tid.clone();
    let submit_task = tokio::spawn(async move {
        handle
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
    let queued = rig
        .storage
        .get_turn(&queued_id)
        .await
        .expect("queued lookup")
        .expect("queued turn exists");
    assert_eq!(queued.status, TurnStatus::Queued);
    assert_eq!(queued.user_message.text, "during teardown");
    assert!(queued.steer_when_ready_turn_id.is_none());
    assert_eq!(
        rig.provider.start_calls(),
        1,
        "no turn may start during teardown"
    );

    rig.provider.release_cancel();
    assert!(rig.status(&first_id, TurnStatus::Cancelled).await);
    rig.handle.shutdown().await;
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

// Test-local adapter double: question answers and tool decisions are recorded separately, so a
// tool-approval response can never be mistaken for an answer to a structured question.
#[derive(Default)]
struct RecordedResponses {
    user_inputs: Vec<(String, UserInputAnswers)>,
    tool_decisions: Vec<(String, ApprovalDecision)>,
}

struct RecordingProvider {
    inner: Arc<MockProvider>,
    recorded: Mutex<RecordedResponses>,
}

impl RecordingProvider {
    fn new(capabilities: ProviderCapabilities) -> Arc<Self> {
        Arc::new(Self {
            inner: Arc::new(MockProvider::new("codex", capabilities)),
            recorded: Mutex::new(RecordedResponses::default()),
        })
    }

    fn inner(&self) -> &Arc<MockProvider> {
        &self.inner
    }

    fn user_input_answers(&self) -> Vec<(String, UserInputAnswers)> {
        self.recorded
            .lock()
            .expect("recording lock")
            .user_inputs
            .clone()
    }

    fn tool_decisions(&self) -> Vec<(String, ApprovalDecision)> {
        self.recorded
            .lock()
            .expect("recording lock")
            .tool_decisions
            .clone()
    }
}

#[async_trait::async_trait]
impl ProviderAdapter for RecordingProvider {
    fn provider_id(&self) -> &'static str {
        self.inner.provider_id()
    }

    fn capabilities(&self) -> ProviderCapabilities {
        self.inner.capabilities()
    }

    async fn probe_health(&self) -> ProviderHealth {
        self.inner.probe_health().await
    }

    async fn list_models(&self) -> Result<Vec<ModelDescriptor>, AdapterError> {
        self.inner.list_models().await
    }

    async fn start_turn(
        &self,
        ctx: TurnContext,
        tx: mpsc::Sender<NormalizedAgentEvent>,
    ) -> Result<TurnHandle, AdapterError> {
        self.inner.start_turn(ctx, tx).await
    }

    async fn steer_turn(
        &self,
        handle: &TurnHandle,
        input: SteerInput,
    ) -> Result<SteerAck, AdapterError> {
        self.inner.steer_turn(handle, input).await
    }

    async fn cancel(&self, handle: &TurnHandle) -> Result<(), AdapterError> {
        self.inner.cancel(handle).await
    }

    async fn respond_approval(
        &self,
        handle: &TurnHandle,
        request_id: &str,
        decision: ApprovalDecision,
    ) -> Result<(), AdapterError> {
        self.recorded
            .lock()
            .expect("recording lock")
            .tool_decisions
            .push((request_id.to_owned(), decision.clone()));
        self.inner
            .respond_approval(handle, request_id, decision)
            .await
    }

    async fn respond_user_input(
        &self,
        handle: &TurnHandle,
        request_id: &str,
        answers: UserInputAnswers,
    ) -> Result<(), AdapterError> {
        self.recorded
            .lock()
            .expect("recording lock")
            .user_inputs
            .push((request_id.to_owned(), answers.clone()));
        // The scripted turn waits on the mock's generic approval wake-up. Release it without
        // recording a tool decision, so the two provider response paths stay distinguishable.
        self.inner
            .respond_approval(handle, request_id, decision(ApprovalOutcome::Approved))
            .await?;
        self.inner
            .respond_user_input(handle, request_id, answers)
            .await
    }

    async fn fork_session(&self, session_id: &str) -> Result<String, AdapterError> {
        self.inner.fork_session(session_id).await
    }

    async fn rewind(&self, session_id: &str, num_turns: u64) -> Result<(), AdapterError> {
        self.inner.rewind(session_id, num_turns).await
    }

    async fn close_session(&self, session_id: &str) -> Result<(), AdapterError> {
        self.inner.close_session(session_id).await
    }
}

struct RecordingRegistry {
    provider: Arc<RecordingProvider>,
}

impl ProviderRegistry for RecordingRegistry {
    fn get(&self, provider_id: &str) -> Option<Arc<dyn ProviderAdapter>> {
        (provider_id == self.provider.provider_id())
            .then(|| self.provider.clone() as Arc<dyn ProviderAdapter>)
    }

    fn summaries(&self) -> Vec<ProviderSummary> {
        Vec::new()
    }
}

struct QuestionRig {
    _dir: tempfile::TempDir,
    storage: Storage,
    handle: RuntimeHandle,
    provider: Arc<RecordingProvider>,
    tid: String,
}

impl QuestionRig {
    async fn new(script: MockTurnScript) -> Self {
        let dir = tempfile::tempdir().expect("temp dir");
        let provider = RecordingProvider::new(supervised_caps());
        provider.inner().queue_turn(script);
        let registry: Arc<dyn ProviderRegistry> = Arc::new(RecordingRegistry {
            provider: provider.clone(),
        });
        let storage = open_storage(dir.path()).await;
        let blobs = BlobStore::new(dir.path().join("blobs"));
        let handle = Runtime::spawn(storage.clone(), registry, blobs, RuntimeConfig::default())
            .await
            .expect("runtime should spawn");
        let pid = project(&storage).await;
        let tid = create_thread(
            &handle,
            "question-thread-create",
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
            tid,
        }
    }

    async fn submit(&self, id: &str, command: Command) -> CommandResponse {
        self.handle
            .submit(envelope(id, command))
            .await
            .expect("submit")
    }

    async fn send(&self, id: &str) -> CommandResponse {
        self.submit(
            id,
            message(
                &self.tid,
                "choose an option",
                DispatchMode::StartImmediately,
                DeliveryIntent::Auto,
                None,
                None,
                None,
            ),
        )
        .await
    }

    async fn wait_for_pending(&self) -> Approval {
        let storage = self.storage.clone();
        let tid = self.tid.clone();
        assert!(
            wait_until(move || {
                let storage = storage.clone();
                let tid = tid.clone();
                async move { pending_approvals(&storage, &tid).await.len() == 1 }
            })
            .await,
            "one approval should pend"
        );
        pending_approvals(&self.storage, &self.tid).await.remove(0)
    }

    async fn wait_for_completion(&self, turn_id: &str) {
        let storage = self.storage.clone();
        let turn_id = turn_id.to_owned();
        assert!(
            wait_until(move || {
                let storage = storage.clone();
                let turn_id = turn_id.clone();
                async move { turn_status(&storage, &turn_id).await == Some(TurnStatus::Completed) }
            })
            .await,
            "turn should complete after resolution"
        );
    }
}

fn question_script() -> MockTurnScript {
    MockTurnScript {
        events: vec![NormalizedAgentEvent::ApprovalRequested {
            request_id: "question-1".to_owned(),
            kind: ApprovalKind::UserInputQuestion,
            request: ApprovalRequest {
                tool_name: None,
                command: None,
                payload: json!({"questions": [{"id": "choose", "options": ["option-a", "option-b"]}]}),
            },
        }],
        await_approval: true,
        ..Default::default()
    }
}

fn request_part(approval_id: &str) -> String {
    approval_id
        .split_once(':')
        .map(|(_, request)| request.to_owned())
        .expect("approval id should carry a request part")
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
    assert!(
        rig.handle
            .subscribe_thread(&rig.tid, 0)
            .await
            .expect("subscribe")
            .approvals
            .is_empty()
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

// AC-006 / AC-002 terminal cleanup: a turn that buffered partial output and pended an approval
// must, on cancel, provider failure and auth abort, persist that output, cancel the approval, clear
// the in-memory waiter and hot buffer, and emit the full cleanup event set in one committed batch.
const PARTIAL_TEXT: &str = "partial answer preserved across terminal cleanup";
const TOOL_CALL_ID: &str = "call-cleanup";
const REQUEST_ID: &str = "req-cleanup";

fn buffered_cleanup_events() -> Vec<NormalizedAgentEvent> {
    vec![
        NormalizedAgentEvent::ToolStarted {
            tool_call_id: TOOL_CALL_ID.to_owned(),
            name: "Bash".to_owned(),
            input: json!({}),
        },
        NormalizedAgentEvent::ToolOutput {
            tool_call_id: TOOL_CALL_ID.to_owned(),
            chunk: "ls output".to_owned(),
        },
        NormalizedAgentEvent::TextDelta {
            text: PARTIAL_TEXT.to_owned(),
        },
        NormalizedAgentEvent::ApprovalRequested {
            request_id: REQUEST_ID.to_owned(),
            kind: ApprovalKind::ToolApproval,
            request: ApprovalRequest {
                tool_name: Some("Bash".to_owned()),
                command: Some("ls".to_owned()),
                payload: json!({}),
            },
        },
    ]
}

fn buffered_cleanup_script() -> MockTurnScript {
    MockTurnScript {
        events: buffered_cleanup_events(),
        await_approval: true,
        hold_until_cancel: true,
        ..Default::default()
    }
}

async fn committed_event_types(storage: &Storage, thread_id: &str) -> Vec<String> {
    storage
        .read_string_column(&format!(
            "SELECT event_type FROM events WHERE stream_id = 'thread:{thread_id}' ORDER BY seq"
        ))
        .await
        .expect("committed event types")
}

async fn committed_payloads(storage: &Storage, thread_id: &str, event_type: &str) -> Vec<Value> {
    storage
        .read_string_column(&format!(
            "SELECT payload_json FROM events WHERE stream_id = 'thread:{thread_id}' \
             AND event_type = '{event_type}' ORDER BY seq"
        ))
        .await
        .expect("committed event payloads")
        .iter()
        .map(|raw| serde_json::from_str::<Value>(raw).expect("committed event json"))
        .collect()
}

async fn wait_for_pending(storage: &Storage, thread_id: &str) -> Approval {
    let wait_storage = storage.clone();
    let wait_tid = thread_id.to_owned();
    assert!(
        wait_until(move || {
            let storage = wait_storage.clone();
            let tid = wait_tid.clone();
            async move { pending_approvals(&storage, &tid).await.len() == 1 }
        })
        .await,
        "one approval must pend before the terminal transition"
    );
    pending_approvals(storage, thread_id).await.remove(0)
}

// Test-local adapter double: keep the provider event sender so the test can inject a terminal
// event only after it has observed the approval row as pending. The queued script still streams the
// buffered tool and text events and pauses on the approval, exactly like the real provider path.
struct DrivingProvider {
    inner: Arc<MockProvider>,
    sender: Mutex<Option<mpsc::Sender<NormalizedAgentEvent>>>,
}

impl DrivingProvider {
    fn new(capabilities: ProviderCapabilities) -> Arc<Self> {
        Arc::new(Self {
            inner: Arc::new(MockProvider::new("codex", capabilities)),
            sender: Mutex::new(None),
        })
    }

    fn queue_turn(&self, script: MockTurnScript) {
        self.inner.queue_turn(script);
    }

    fn approval_decisions(&self) -> Vec<ApprovalDecision> {
        self.inner.approval_decisions()
    }

    async fn emit(&self, event: NormalizedAgentEvent) {
        let sender = self
            .sender
            .lock()
            .expect("sender lock")
            .clone()
            .expect("turn event sender captured by start_turn");
        sender.send(event).await.expect("provider event accepted");
    }
}

#[async_trait::async_trait]
impl ProviderAdapter for DrivingProvider {
    fn provider_id(&self) -> &'static str {
        self.inner.provider_id()
    }

    fn capabilities(&self) -> ProviderCapabilities {
        self.inner.capabilities()
    }

    async fn probe_health(&self) -> ProviderHealth {
        self.inner.probe_health().await
    }

    async fn list_models(&self) -> Result<Vec<ModelDescriptor>, AdapterError> {
        self.inner.list_models().await
    }

    async fn start_turn(
        &self,
        ctx: TurnContext,
        tx: mpsc::Sender<NormalizedAgentEvent>,
    ) -> Result<TurnHandle, AdapterError> {
        *self.sender.lock().expect("sender lock") = Some(tx.clone());
        self.inner.start_turn(ctx, tx).await
    }

    async fn steer_turn(
        &self,
        handle: &TurnHandle,
        input: SteerInput,
    ) -> Result<SteerAck, AdapterError> {
        self.inner.steer_turn(handle, input).await
    }

    async fn cancel(&self, handle: &TurnHandle) -> Result<(), AdapterError> {
        self.inner.cancel(handle).await
    }

    async fn respond_approval(
        &self,
        handle: &TurnHandle,
        request_id: &str,
        decision: ApprovalDecision,
    ) -> Result<(), AdapterError> {
        self.inner
            .respond_approval(handle, request_id, decision)
            .await
    }

    async fn respond_user_input(
        &self,
        handle: &TurnHandle,
        request_id: &str,
        answers: UserInputAnswers,
    ) -> Result<(), AdapterError> {
        self.inner
            .respond_user_input(handle, request_id, answers)
            .await
    }

    async fn fork_session(&self, session_id: &str) -> Result<String, AdapterError> {
        self.inner.fork_session(session_id).await
    }

    async fn rewind(&self, session_id: &str, num_turns: u64) -> Result<(), AdapterError> {
        self.inner.rewind(session_id, num_turns).await
    }

    async fn close_session(&self, session_id: &str) -> Result<(), AdapterError> {
        self.inner.close_session(session_id).await
    }
}

struct DrivingRegistry {
    provider: Arc<DrivingProvider>,
}

impl ProviderRegistry for DrivingRegistry {
    fn get(&self, provider_id: &str) -> Option<Arc<dyn ProviderAdapter>> {
        (provider_id == self.provider.provider_id())
            .then(|| self.provider.clone() as Arc<dyn ProviderAdapter>)
    }

    fn summaries(&self) -> Vec<ProviderSummary> {
        Vec::new()
    }
}

struct CleanupRig {
    _dir: tempfile::TempDir,
    storage: Storage,
    handle: RuntimeHandle,
    provider: Arc<DrivingProvider>,
    tid: String,
}

impl CleanupRig {
    async fn new(script: MockTurnScript) -> Self {
        let dir = tempfile::tempdir().expect("temp dir");
        let provider = DrivingProvider::new(supervised_caps());
        provider.queue_turn(script);
        let registry: Arc<dyn ProviderRegistry> = Arc::new(DrivingRegistry {
            provider: provider.clone(),
        });
        let storage = open_storage(dir.path()).await;
        let blobs = BlobStore::new(dir.path().join("blobs"));
        let handle = Runtime::spawn(storage.clone(), registry, blobs, RuntimeConfig::default())
            .await
            .expect("runtime should spawn");
        let pid = project(&storage).await;
        let tid = create_thread(
            &handle,
            "cleanup-thread-create",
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
            tid,
        }
    }

    async fn submit(&self, id: &str, command: Command) -> CommandResponse {
        self.handle
            .submit(envelope(id, command))
            .await
            .expect("submit")
    }

    async fn send(&self, id: &str) -> String {
        let response = self
            .submit(
                id,
                message(
                    &self.tid,
                    "run a command",
                    DispatchMode::StartImmediately,
                    DeliveryIntent::Auto,
                    None,
                    None,
                    None,
                ),
            )
            .await;
        assert_eq!(response.status, CommandStatus::Accepted);
        response.data["turn_id"]
            .as_str()
            .expect("turn id")
            .to_owned()
    }

    async fn approval(&self) -> Approval {
        wait_for_pending(&self.storage, &self.tid).await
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
            "turn must reach the terminal state"
        );
    }
}

async fn assert_terminal_cleanup(
    storage: &Storage,
    handle: &RuntimeHandle,
    thread_id: &str,
    turn_id: &str,
    approval_id: &str,
    expected: TurnStatus,
) {
    let turn = storage
        .get_turn(turn_id)
        .await
        .expect("turn lookup")
        .expect("turn exists");
    assert_eq!(
        turn.status, expected,
        "turn reached the wrong terminal status"
    );
    let persisted = turn
        .assistant_message
        .as_deref()
        .expect("buffered partial text must be persisted");
    assert!(!persisted.is_empty() && persisted.contains(PARTIAL_TEXT));
    assert!(
        turn.tool_calls
            .iter()
            .any(|call| call.tool_call_id == TOOL_CALL_ID && call.name == "Bash"),
        "the emitted tool must be persisted in the terminal turn"
    );
    assert!(
        turn.finished_at.is_some(),
        "terminal turn must record finished_at"
    );

    let types = committed_event_types(storage, thread_id).await;
    for required in [
        "turn_updated",
        "approval_resolved",
        "thread_updated",
        "queue_changed",
    ] {
        assert!(
            types.iter().any(|event_type| event_type == required),
            "committed stream must contain {required}"
        );
    }
    assert!(
        committed_payloads(storage, thread_id, "turn_updated")
            .await
            .iter()
            .any(|payload| {
                payload["turn"]["turn_id"].as_str() == Some(turn_id)
                    && payload["turn"]["assistant_message"].as_str() == Some(persisted)
                    && payload["turn"]["status"].as_str() == Some(expected.as_str())
            }),
        "turn_updated must carry the persisted buffered output"
    );
    assert!(
        committed_payloads(storage, thread_id, "approval_resolved")
            .await
            .iter()
            .any(|payload| {
                payload["approval"]["approval_id"].as_str() == Some(approval_id)
                    && payload["approval"]["status"].as_str() == Some("cancelled")
            }),
        "approval_resolved must carry the cancelled approval"
    );
    assert!(
        committed_payloads(storage, thread_id, "queue_changed")
            .await
            .iter()
            .any(|payload| payload["queue_held"].as_bool() == Some(true)),
        "queue_changed must report the held queue"
    );

    assert_eq!(
        storage
            .get_approval(approval_id)
            .await
            .expect("approval lookup")
            .expect("approval exists")
            .status,
        ApprovalStatus::Cancelled
    );
    assert!(pending_approvals(storage, thread_id).await.is_empty());
    let request_id = approval_id
        .split_once(':')
        .map(|(_, request)| request)
        .unwrap_or(approval_id);
    assert!(
        !handle.approval_router().is_pending(approval_id)
            && !handle.approval_router().is_pending(request_id),
        "no approval waiter may survive the terminal transition"
    );
    assert!(
        handle.bus().buffer_for(thread_id).is_none(),
        "the hot buffer must be released"
    );
    assert!(
        storage
            .get_thread(thread_id)
            .await
            .expect("thread lookup")
            .expect("thread exists")
            .queue_held,
        "the thread queue must be held"
    );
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

async fn gen_title_payloads(storage: &Storage) -> Vec<Value> {
    storage
        .read_string_column("SELECT payload_json FROM outbox_effects WHERE effect_type='gen_title'")
        .await
        .expect("gen_title payloads")
        .iter()
        .map(|raw| serde_json::from_str::<Value>(raw).expect("gen_title json"))
        .collect()
}

// AC-003: the first accepted message puts its gen_title effect in the committed state before the
// command returns; a rejected message and later messages on the same thread add nothing.
#[tokio::test]
async fn first_message_commits_exactly_one_gen_title_effect() {
    let rig = Rig::new_background(caps(true, true, true), Some(gated())).await;
    let rejected = rig.send("outbox-empty", "   ").await;
    assert_eq!(rejected.status, CommandStatus::Rejected);
    assert!(gen_title_payloads(&rig.storage).await.is_empty());

    let text = "Derive this title\nsecond line is not part of it";
    let accepted = rig.send("outbox-first", text).await;
    assert_eq!(accepted.status, CommandStatus::Accepted);
    let payloads = gen_title_payloads(&rig.storage).await;
    assert_eq!(
        payloads.len(),
        1,
        "the first message must leave exactly one gen_title effect without any manual outbox pass"
    );
    assert_eq!(payloads[0]["thread_id"].as_str(), Some(rig.tid.as_str()));
    assert_eq!(payloads[0]["text"].as_str(), Some(text));

    let second = rig.queue("outbox-second", "a later message").await;
    assert_eq!(second.status, CommandStatus::Accepted);
    assert_eq!(
        gen_title_payloads(&rig.storage).await.len(),
        1,
        "a second message on the same thread must not enqueue another gen_title"
    );
    rig.handle.shutdown().await;
}

// AC-003: the runtime polls outbox effects itself and publishes the derived title on the thread
// stream; no test code calls run_outbox_once.
#[tokio::test]
async fn background_outbox_derives_and_broadcasts_thread_title() {
    let rig = Rig::new_background(caps(true, true, true), Some(gated())).await;
    let first_line = "Automatic title from first message";
    let accepted = rig
        .send("bg-title-first", &format!("{first_line}\nsecond line"))
        .await;
    assert_eq!(accepted.status, CommandStatus::Accepted);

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
                    .is_some_and(|thread| thread.title == expected)
            }
        })
        .await,
        "the background outbox must update the persisted title without a manual outbox pass"
    );
    let events = rig
        .storage
        .events_after(&format!("thread:{}", rig.tid), 0, i64::MAX)
        .await
        .expect("events");
    assert_eq!(
        events
            .iter()
            .filter(|entry| matches!(
                &entry.event,
                ServerEvent::ThreadUpdated { thread } if thread.title.as_str() == first_line
            ))
            .count(),
        1,
        "the committed thread stream must carry one thread_updated with the derived title"
    );
    rig.handle.shutdown().await;
}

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
            },
            NormalizedAgentEvent::TextDelta {
                text: "assembled ".to_owned(),
            },
            NormalizedAgentEvent::TextDelta {
                text: "answer".to_owned(),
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
mod slice_b1 {
    use super::*;
    use async_trait::async_trait;
    use std::collections::HashSet;
    use std::path::PathBuf;

    use braid_core::ports::{
        CheckpointDeletion, CheckpointRequest, CheckpointRestoreOutcome, CheckpointRestoreRequest,
        GitWorkspacePort, PortError, QuickActionRunnerPort, QuickActionSpawnRequest,
        WorktreeCheckout, WorktreeMergeOutcome, WorktreeMergeRequest, WorktreeRequest,
        WorkspaceWatcherPort,
    };
    use braid_core::runtime::event_bus::thread_stream_id;
    use braid_core::runtime::RuntimePorts;
    use braid_core::storage::ActionApprovalRecord;
    use braid_protocol::domain::{
        ActionApprovalStatus, PromoteDispatchOutcome, PromoteToSteerResult, QueueReorderResult,
        RestoreMode, Turn, WorkspaceCleanResult, WorkspaceKind, WorkspaceMergeResult, WorkspaceStatus,
    };
    use braid_protocol::error::ErrorCode;
    use braid_protocol::rpc::EventEnvelope;
    use tokio::sync::broadcast;

    #[derive(Clone, Copy, Debug, Default, PartialEq)]
    enum MergeBehavior {
        #[default]
        Success,
        Dirty,
        Conflict,
        Validation,
        NotFound,
        InvalidState,
    }

    #[derive(Clone, Copy, Debug, Default, PartialEq)]
    enum RemoveBehavior {
        #[default]
        Success,
        Dirty,
    }

    #[derive(Clone, Default)]
    struct PortCalls {
        watched: Vec<(String, PathBuf)>,
        unwatched: Vec<String>,
        touched: Vec<String>,
        merged: Vec<WorktreeMergeRequest>,
        removed: Vec<(String, PathBuf, bool)>,
        spawned: Vec<QuickActionSpawnRequest>,
        closed: Vec<String>,
        purged: Vec<String>,
        running: HashSet<String>,
        exited: HashSet<String>,
    }

    #[derive(Default)]
    struct FakePorts {
        calls: Arc<Mutex<PortCalls>>,
        merge_behavior: Arc<Mutex<MergeBehavior>>,
        remove_behavior: Arc<Mutex<RemoveBehavior>>,
    }

    impl FakePorts {
        fn set_merge(&self, behavior: MergeBehavior) {
            *self.merge_behavior.lock().unwrap() = behavior;
        }
        fn set_remove(&self, behavior: RemoveBehavior) {
            *self.remove_behavior.lock().unwrap() = behavior;
        }
        fn set_running(&self, workspace_id: &str) {
            self.calls.lock().unwrap().running.insert(workspace_id.to_owned());
        }
        fn set_exited(&self, workspace_id: &str) {
            self.calls.lock().unwrap().exited.insert(workspace_id.to_owned());
        }
        fn calls(&self) -> PortCalls {
            self.calls.lock().unwrap().clone()
        }
    }

    #[async_trait]
    impl GitWorkspacePort for FakePorts {
        async fn create_worktree(
            &self,
            request: WorktreeRequest,
        ) -> Result<WorktreeCheckout, PortError> {
            Ok(WorktreeCheckout {
                branch_name: request.branch_prefix,
                worktree_path: request.repository_root.join("worktree"),
            })
        }

        async fn remove_worktree(
            &self,
            project_id: &str,
            worktree_path: &Path,
            force: bool,
        ) -> Result<(), PortError> {
            self.calls.lock().unwrap().removed.push((
                project_id.to_owned(),
                worktree_path.to_path_buf(),
                force,
            ));
            if *self.remove_behavior.lock().unwrap() == RemoveBehavior::Dirty {
                return Err(PortError::new(ErrorCode::DirtyWorktree, "dirty source"));
            }
            Ok(())
        }

        async fn merge_worktree(
            &self,
            request: WorktreeMergeRequest,
        ) -> Result<WorktreeMergeOutcome, PortError> {
            self.calls.lock().unwrap().merged.push(request);
            match *self.merge_behavior.lock().unwrap() {
                MergeBehavior::Success => Ok(WorktreeMergeOutcome {
                    merged_commit_sha: "merge-sha".to_owned(),
                }),
                MergeBehavior::Dirty => {
                    Err(PortError::new(ErrorCode::DirtyWorktree, "dirty source"))
                }
                MergeBehavior::Conflict => {
                    Err(PortError::new(ErrorCode::WorktreeConflict, "merge conflict"))
                }
                MergeBehavior::Validation => {
                    Err(PortError::validation_failed("invalid branch"))
                }
                MergeBehavior::NotFound => Err(PortError::not_found("missing branch")),
                MergeBehavior::InvalidState => {
                    Err(PortError::invalid_state("wrong main checkout"))
                }
            }
        }

        async fn create_checkpoint(
            &self,
            _request: CheckpointRequest,
        ) -> Result<braid_core::ports::CheckpointSnapshot, PortError> {
            Ok(braid_core::ports::CheckpointSnapshot {
                git_ref: "refs/braid/checkpoints/test".to_owned(),
                commit_sha: "checkpoint-sha".to_owned(),
                skipped_files: vec![],
            })
        }

        async fn restore_checkpoint(
            &self,
            _request: CheckpointRestoreRequest,
        ) -> Result<CheckpointRestoreOutcome, PortError> {
            Ok(CheckpointRestoreOutcome::default())
        }

        async fn delete_checkpoint(&self, _request: CheckpointDeletion) -> Result<(), PortError> {
            Ok(())
        }
    }

    #[async_trait]
    impl WorkspaceWatcherPort for FakePorts {
        async fn watch(&self, workspace_id: &str, path: &Path) -> Result<(), PortError> {
            self.calls
                .lock()
                .unwrap()
                .watched
                .push((workspace_id.to_owned(), path.to_path_buf()));
            Ok(())
        }

        async fn unwatch(&self, workspace_id: &str) -> Result<(), PortError> {
            self.calls.lock().unwrap().unwatched.push(workspace_id.to_owned());
            Ok(())
        }

        async fn touch(&self, workspace_id: &str) -> Result<(), PortError> {
            self.calls.lock().unwrap().touched.push(workspace_id.to_owned());
            Ok(())
        }
    }

    #[async_trait]
    impl QuickActionRunnerPort for FakePorts {
        async fn spawn_action(
            &self,
            request: QuickActionSpawnRequest,
        ) -> Result<String, PortError> {
            self.calls.lock().unwrap().spawned.push(request);
            Ok("pty-session-1".to_owned())
        }

        async fn close_session(&self, session_id: &str) -> Result<(), PortError> {
            self.calls.lock().unwrap().closed.push(session_id.to_owned());
            Ok(())
        }

        async fn has_running_pty(&self, workspace_id: &str) -> Result<bool, PortError> {
            Ok(self.calls.lock().unwrap().running.contains(workspace_id))
        }

        async fn purge_exited_for_workspace(&self, workspace_id: &str) -> Result<(), PortError> {
            self.calls.lock().unwrap().purged.push(workspace_id.to_owned());
            Ok(())
        }
    }

    struct PortsRig {
        _dir: tempfile::TempDir,
        storage: Storage,
        blobs: BlobStore,
        handle: RuntimeHandle,
        provider: Arc<MockProvider>,
        ports: Arc<FakePorts>,
        pid: String,
        main_ws: String,
        wt_ws: String,
        tid: String,
    }

    impl PortsRig {
        async fn new(capabilities: ProviderCapabilities, script: Option<MockTurnScript>) -> Self {
            let dir = tempfile::tempdir().expect("temp dir");
            let storage = open_storage(dir.path()).await;
            let blobs = BlobStore::new(dir.path().join("blobs"));
            let provider = Arc::new(MockProvider::new("codex", capabilities));
            if let Some(script) = script {
                provider.queue_turn(script);
            }
            let registry: Arc<dyn ProviderRegistry> =
                Arc::new(MockRegistry::new(vec![provider.clone()]));
            let ports = Arc::new(FakePorts::default());
            let handle = Runtime::spawn_with_ports(
                storage.clone(),
                registry,
                blobs.clone(),
                RuntimeConfig::default(),
                RuntimePorts {
                    git: ports.clone() as Arc<dyn GitWorkspacePort>,
                    watcher: ports.clone() as Arc<dyn WorkspaceWatcherPort>,
                    quick_action: ports.clone() as Arc<dyn QuickActionRunnerPort>,
                },
            )
            .await
            .expect("runtime should spawn with injected ports");
            let pid = project(&storage).await;
            let main_ws = storage
                .list_workspaces(&pid)
                .await
                .expect("workspaces")
                .into_iter()
                .find(|workspace| workspace.kind == WorkspaceKind::Main)
                .expect("main workspace")
                .workspace_id;
            let wt_ws = "ws-worktree".to_owned();
            storage
                .execute_write(&format!(
                    "INSERT INTO proj_workspaces \
                     (workspace_id, project_id, kind, status, branch_name, worktree_path, \
                      created_at, updated_at, base_branch) VALUES \
                     ('{wt_ws}', '{pid}', 'worktree', 'active', 'braid/demo-12345678', '{}', {}, {}, 'main')",
                    dir.path().join("worktree").to_string_lossy(),
                    now_ms(),
                    now_ms()
                ))
                .await
                .expect("insert worktree workspace");
            let tid = create_thread(
                &handle,
                "thread-create-main",
                &pid,
                "codex",
                PermissionMode::Supervised,
                InteractionMode::Normal,
            )
            .await;
            Self {
                _dir: dir,
                storage,
                blobs,
                handle,
                provider,
                ports,
                pid,
                main_ws,
                wt_ws,
                tid,
            }
        }

        async fn submit(&self, id: &str, command: Command) -> CommandResponse {
            self.handle
                .submit(envelope(id, command))
                .await
                .expect("submit")
        }

        fn merge(&self, branch: Option<&str>) -> Command {
            Command::WorkspaceMerge {
                project_id: self.pid.clone(),
                workspace_id: self.wt_ws.clone(),
                merge_target_branch: branch.map(str::to_owned),
            }
        }

        fn clean(&self, force: bool) -> Command {
            Command::WorkspaceClean {
                project_id: self.pid.clone(),
                workspace_id: self.wt_ws.clone(),
                force,
            }
        }

        async fn edit(
            &self,
            id: &str,
            turn_id: &str,
            text: &str,
            attachments: Vec<String>,
        ) -> CommandResponse {
            self.submit(
                id,
                Command::QueuedTurnEdit {
                    thread_id: self.tid.clone(),
                    turn_id: turn_id.to_owned(),
                    message: UserMessage {
                        text: text.to_owned(),
                        attachments,
                    },
                },
            )
            .await
        }

        async fn reorder(&self, id: &str, ids: Vec<String>) -> CommandResponse {
            self.submit(
                id,
                Command::QueuedTurnReorder {
                    thread_id: self.tid.clone(),
                    ordered_turn_ids: ids,
                },
            )
            .await
        }
    }

    fn gated_hold() -> MockTurnScript {
        MockTurnScript {
            gate_start: true,
            hold_until_cancel: true,
            ..Default::default()
        }
    }

    fn assert_code(response: &CommandResponse, expected: ErrorCode) {
        assert_eq!(
            response.status,
            CommandStatus::Rejected,
            "unexpected response: {response:?}"
        );
        assert_eq!(
            response.error.as_ref().expect("structured error").code,
            expected
        );
    }

    async fn add_thread(storage: &Storage, project_id: &str, workspace_id: &str, thread_id: &str) {
        sqlx::query(
            "INSERT INTO proj_threads \
             (thread_id, project_id, workspace_id, title, status, provider, model, \
              permission_mode, interaction_mode, queue_held, last_event_seq, updated_at) \
             VALUES (?, ?, ?, 'Thread', 'idle', 'codex', 'model-a', 'supervised', 'normal', 0, 0, ?)",
        )
        .bind(thread_id)
        .bind(project_id)
        .bind(workspace_id)
        .bind(now_ms())
        .execute(storage.write_pool())
        .await
        .expect("insert thread");
    }

    async fn set_workspace_status(storage: &Storage, workspace_id: &str, status: WorkspaceStatus) {
        sqlx::query("UPDATE proj_workspaces SET status = ? WHERE workspace_id = ?")
            .bind(status.as_str())
            .bind(workspace_id)
            .execute(storage.write_pool())
            .await
            .expect("set workspace status");
    }

    async fn insert_turn(
        storage: &Storage,
        thread_id: &str,
        turn_id: &str,
        ordinal: i64,
        status: TurnStatus,
        queue_position: Option<u32>,
        staged: Option<&str>,
        text: &str,
        attachments: &[String],
    ) {
        let message = serde_json::to_string(&UserMessage {
            text: text.to_owned(),
            attachments: attachments.to_vec(),
        })
        .expect("message json");
        sqlx::query(
            "INSERT INTO proj_turns \
             (turn_id, thread_id, ordinal, status, queue_position, steer_when_ready_turn_id, \
              provider, model, user_message_json, created_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(turn_id)
        .bind(thread_id)
        .bind(ordinal)
        .bind(status.as_str())
        .bind(queue_position.map(i64::from))
        .bind(staged)
        .bind("codex")
        .bind("model-a")
        .bind(message)
        .bind(now_ms())
        .execute(storage.write_pool())
        .await
        .expect("insert turn");
    }

    async fn set_turn_status(storage: &Storage, turn_id: &str, status: TurnStatus) {
        sqlx::query("UPDATE proj_turns SET status = ? WHERE turn_id = ?")
            .bind(status.as_str())
            .bind(turn_id)
            .execute(storage.write_pool())
            .await
            .expect("set turn status");
    }

    async fn set_queue_held(storage: &Storage, thread_id: &str, held: bool) {
        sqlx::query("UPDATE proj_threads SET queue_held = ? WHERE thread_id = ?")
            .bind(i64::from(held))
            .bind(thread_id)
            .execute(storage.write_pool())
            .await
            .expect("set queue_held");
    }

    async fn add_approval(storage: &Storage, id: &str, project_id: &str, workspace_id: &str) {
        let record = ActionApprovalRecord {
            approval_id: id.to_owned(),
            project_id: project_id.to_owned(),
            workspace_id: workspace_id.to_owned(),
            thread_id: None,
            action_id: "fmt".to_owned(),
            canonical_commands_json: "[]".to_owned(),
            command_sha256: format!("sha-{id}"),
            status: ActionApprovalStatus::Pending,
            outcome: None,
            created_at: now_ms(),
            resolved_at: None,
        };
        storage
            .insert_action_approval(&record)
            .await
            .expect("insert approval");
    }

    async fn add_attachment(rig: &PortsRig, thread_id: &str, id: &str) {
        let sha = rig.blobs.put(b"attachment bytes").await.expect("blob");
        rig.storage
            .insert_attachment(id, Some(thread_id), &sha, "note.txt", "text/plain", 15, now_ms())
            .await
            .expect("insert attachment");
    }

    async fn wait_status(storage: &Storage, turn_id: &str, expected: TurnStatus) -> bool {
        let storage = storage.clone();
        let turn_id = turn_id.to_owned();
        wait_until(move || {
            let storage = storage.clone();
            let id = turn_id.clone();
            async move { turn_status(&storage, &id).await == Some(expected) }
        })
        .await
    }

    async fn recv_event(
        rx: &mut broadcast::Receiver<EventEnvelope>,
        matches: impl Fn(&EventEnvelope) -> bool,
    ) -> EventEnvelope {
        for _ in 0..200 {
            if let Ok(Ok(envelope)) =
                tokio::time::timeout(Duration::from_millis(10), rx.recv()).await
                && matches(&envelope)
            {
                return envelope;
            }
        }
        panic!("expected event was not broadcast");
    }

    // REQ-001 / AC-002: merge rejects missing, foreign and non-active/non-worktree workspaces.
    #[tokio::test]
    async fn b1_merge_rejects_missing_foreign_and_inactive_workspaces() {
        let rig = PortsRig::new(caps(true, true, true), None).await;
        assert_code(
            &rig.submit(
                "merge-missing",
                Command::WorkspaceMerge {
                    project_id: rig.pid.clone(),
                    workspace_id: "ws-missing".to_owned(),
                    merge_target_branch: None,
                },
            )
            .await,
            ErrorCode::NotFound,
        );
        assert_code(
            &rig.submit(
                "merge-foreign",
                Command::WorkspaceMerge {
                    project_id: "foreign-project".to_owned(),
                    workspace_id: rig.wt_ws.clone(),
                    merge_target_branch: None,
                },
            )
            .await,
            ErrorCode::ValidationFailed,
        );
        assert_code(
            &rig.submit(
                "merge-main",
                Command::WorkspaceMerge {
                    project_id: rig.pid.clone(),
                    workspace_id: rig.main_ws.clone(),
                    merge_target_branch: None,
                },
            )
            .await,
            ErrorCode::InvalidState,
        );
        set_workspace_status(&rig.storage, &rig.wt_ws, WorkspaceStatus::Cleaned).await;
        assert_code(
            &rig.submit("merge-cleaned", rig.merge(None)).await,
            ErrorCode::InvalidState,
        );
        assert!(rig.ports.calls().merged.is_empty(), "no Git merge may run for rejected requests");
        rig.handle.shutdown().await;
    }

    // REQ-001 / AC-002: active or queued turns on either source worktree or main block a merge.
    #[tokio::test]
    async fn b1_merge_rejects_active_and_queued_turns_on_source_and_main() {
        let rig = PortsRig::new(caps(true, true, true), None).await;
        let wt_tid = "thread-worktree";
        add_thread(&rig.storage, &rig.pid, &rig.wt_ws, wt_tid).await;
        insert_turn(
            &rig.storage, wt_tid, "turn-source-active", 1, TurnStatus::Preparing,
            None, None, "source", &[],
        )
        .await;
        assert_code(&rig.submit("m-source-active", rig.merge(None)).await, ErrorCode::InvalidState);

        set_turn_status(&rig.storage, "turn-source-active", TurnStatus::Completed).await;
        insert_turn(
            &rig.storage, &rig.tid, "turn-main-active", 1, TurnStatus::Running,
            None, None, "main", &[],
        )
        .await;
        assert_code(&rig.submit("m-main-active", rig.merge(None)).await, ErrorCode::InvalidState);

        set_turn_status(&rig.storage, "turn-main-active", TurnStatus::Completed).await;
        insert_turn(
            &rig.storage, &rig.tid, "turn-main-queued", 2, TurnStatus::Queued,
            Some(1), None, "main queued", &[],
        )
        .await;
        assert_code(&rig.submit("m-main-queued", rig.merge(None)).await, ErrorCode::InvalidState);

        set_turn_status(&rig.storage, "turn-main-queued", TurnStatus::Completed).await;
        insert_turn(
            &rig.storage, wt_tid, "turn-source-queued", 2, TurnStatus::Queued,
            Some(1), None, "source queued", &[],
        )
        .await;
        assert_code(&rig.submit("m-source-queued", rig.merge(None)).await, ErrorCode::InvalidState);
        assert!(rig.ports.calls().merged.is_empty());
        rig.handle.shutdown().await;
    }

    // REQ-001 / AC-002: a dirty source and anti-injection target branch names are rejected.
    #[tokio::test]
    async fn b1_merge_rejects_dirty_source_and_invalid_target_branch_names() {
        let rig = PortsRig::new(caps(true, true, true), None).await;
        rig.ports.set_merge(MergeBehavior::Dirty);
        assert_code(&rig.submit("m-dirty", rig.merge(Some("main"))).await, ErrorCode::DirtyWorktree);
        let merge_calls_after_dirty = rig.ports.calls().merged.len();
        assert_eq!(merge_calls_after_dirty, 1, "dirty source must reach the Git merge port");
        rig.ports.set_merge(MergeBehavior::Success);

        for (index, branch) in ["", "-bad", "bad\nname", "a..b", "a\0b"].into_iter().enumerate() {
            let response = rig.submit(&format!("m-bad-{index}"), rig.merge(Some(branch))).await;
            assert_code(&response, ErrorCode::ValidationFailed);
        }
        assert_eq!(
            rig.ports.calls().merged.len(), merge_calls_after_dirty,
            "invalid branch names must never reach the Git merge port",
        );
        rig.handle.shutdown().await;
    }

    // REQ-001 / AC-002: Git-side target failures keep their wire error classification.
    #[tokio::test]
    async fn b1_merge_propagates_target_branch_and_conflict_failures() {
        let rig = PortsRig::new(caps(true, true, true), None).await;
        for (behavior, code) in [
            (MergeBehavior::NotFound, ErrorCode::NotFound),
            (MergeBehavior::InvalidState, ErrorCode::InvalidState),
            (MergeBehavior::Dirty, ErrorCode::DirtyWorktree),
            (MergeBehavior::Conflict, ErrorCode::WorktreeConflict),
        ] {
            rig.ports.set_merge(behavior);
            let response = rig
                .submit(&format!("m-{behavior:?}"), rig.merge(Some("release")))
                .await;
            assert_code(&response, code);
        }
        rig.handle.shutdown().await;
    }

    // REQ-001 / AC-002: a successful merge returns the DTO, broadcasts and keeps the source active.
    #[tokio::test]
    async fn b1_merge_success_returns_result_broadcasts_and_keeps_source_active() {
        let rig = PortsRig::new(caps(true, true, true), None).await;
        let mut events = rig.handle.events();
        let response = rig.submit("m-ok", rig.merge(Some("release"))).await;
        assert_eq!(response.status, CommandStatus::Accepted);
        let result: WorkspaceMergeResult =
            serde_json::from_value(response.data).expect("merge result DTO");
        assert_eq!(result.workspace.workspace_id, rig.wt_ws);
        assert_eq!(result.target_branch, "release");
        assert_eq!(result.merged_commit_sha, "merge-sha");
        assert_eq!(result.workspace.status, WorkspaceStatus::Active);
        assert!(
            rig.ports.calls().merged.iter().any(|request| request.merge_target_branch == "release")
        );
        let stored = rig.storage.list_workspaces(&rig.pid).await.expect("workspaces");
        assert_eq!(
            stored.iter().find(|ws| ws.workspace_id == rig.wt_ws).expect("source").status,
            WorkspaceStatus::Active
        );
        let envelope = recv_event(&mut events, |event| {
            matches!(event.event, ServerEvent::WorkspaceUpdated { .. })
        })
        .await;
        assert!(matches!(envelope.event, ServerEvent::WorkspaceUpdated { workspace } if workspace.workspace_id == rig.wt_ws));
        rig.handle.shutdown().await;
    }

    // REQ-001 / AC-002: clean rejects missing, foreign, main, inactive and busy workspaces.
    #[tokio::test]
    async fn b1_clean_rejects_missing_foreign_main_inactive_and_busy_workspaces() {
        let rig = PortsRig::new(caps(true, true, true), None).await;
        assert_code(
            &rig.submit(
                "c-missing",
                Command::WorkspaceClean {
                    project_id: rig.pid.clone(),
                    workspace_id: "ws-missing".to_owned(),
                    force: false,
                },
            )
            .await,
            ErrorCode::NotFound,
        );
        assert_code(
            &rig.submit(
                "c-foreign",
                Command::WorkspaceClean {
                    project_id: "foreign-project".to_owned(),
                    workspace_id: rig.wt_ws.clone(),
                    force: false,
                },
            )
            .await,
            ErrorCode::ValidationFailed,
        );
        assert_code(
            &rig.submit(
                "c-main",
                Command::WorkspaceClean {
                    project_id: rig.pid.clone(),
                    workspace_id: rig.main_ws.clone(),
                    force: false,
                },
            )
            .await,
            ErrorCode::InvalidState,
        );
        set_workspace_status(&rig.storage, &rig.wt_ws, WorkspaceStatus::Cleaned).await;
        assert_code(&rig.submit("c-cleaned", rig.clean(false)).await, ErrorCode::InvalidState);
        set_workspace_status(&rig.storage, &rig.wt_ws, WorkspaceStatus::Active).await;

        let wt_tid = "thread-worktree";
        add_thread(&rig.storage, &rig.pid, &rig.wt_ws, wt_tid).await;
        insert_turn(
            &rig.storage, wt_tid, "c-active", 1, TurnStatus::WaitingApproval,
            None, None, "active", &[],
        )
        .await;
        assert_code(&rig.submit("c-active-turn", rig.clean(false)).await, ErrorCode::InvalidState);
        set_turn_status(&rig.storage, "c-active", TurnStatus::Completed).await;
        insert_turn(
            &rig.storage, wt_tid, "c-queued", 2, TurnStatus::Queued,
            Some(1), None, "queued", &[],
        )
        .await;
        assert_code(&rig.submit("c-queued-turn", rig.clean(false)).await, ErrorCode::InvalidState);
        set_turn_status(&rig.storage, "c-queued", TurnStatus::Completed).await;

        rig.ports.set_running(&rig.wt_ws);
        assert_code(&rig.submit("c-running-pty", rig.clean(false)).await, ErrorCode::InvalidState);
        assert!(rig.ports.calls().removed.is_empty());
        rig.handle.shutdown().await;
    }

    // REQ-001 / AC-002: dirty trees need force, while an exited replay buffer never blocks clean.
    #[tokio::test]
    async fn b1_clean_requires_force_and_exited_pty_does_not_block() {
        let rig = PortsRig::new(caps(true, true, true), None).await;
        rig.ports.set_remove(RemoveBehavior::Dirty);
        assert_code(&rig.submit("c-dirty", rig.clean(false)).await, ErrorCode::DirtyWorktree);
        let stored = rig.storage.list_workspaces(&rig.pid).await.expect("workspaces");
        assert_eq!(
            stored.iter().find(|ws| ws.workspace_id == rig.wt_ws).expect("worktree").status,
            WorkspaceStatus::Active,
            "rejected dirty clean must leave the workspace active"
        );

        rig.ports.set_remove(RemoveBehavior::Success);
        rig.ports.set_exited(&rig.wt_ws);
        let response = rig.submit("c-force", rig.clean(true)).await;
        assert_eq!(response.status, CommandStatus::Accepted);
        let result: WorkspaceCleanResult =
            serde_json::from_value(response.data).expect("clean result DTO");
        assert_eq!(result.workspace.status, WorkspaceStatus::Cleaned);
        assert!(rig.ports.calls().removed.iter().any(|(_, _, force)| *force));
        rig.handle.shutdown().await;
    }

    // REQ-001 / AC-002: clean unwatches, purges, removes, cancels approvals and preserves history.
    #[tokio::test]
    async fn b1_clean_unwatches_purges_removes_cancels_and_preserves_threads() {
        let rig = PortsRig::new(caps(true, true, true), None).await;
        let mut events = rig.handle.events();
        let wt_tid = "thread-worktree";
        add_thread(&rig.storage, &rig.pid, &rig.wt_ws, wt_tid).await;
        insert_turn(
            &rig.storage, wt_tid, "c-history", 1, TurnStatus::Completed,
            None, None, "history", &[],
        )
        .await;
        add_approval(&rig.storage, "approval-a", &rig.pid, &rig.wt_ws).await;
        add_approval(&rig.storage, "approval-b", &rig.pid, &rig.wt_ws).await;
        add_approval(&rig.storage, "approval-other", &rig.pid, &rig.main_ws).await;
        rig.ports.set_exited(&rig.wt_ws);

        let response = rig.submit("c-success", rig.clean(false)).await;
        assert_eq!(response.status, CommandStatus::Accepted);
        let result: WorkspaceCleanResult =
            serde_json::from_value(response.data).expect("clean result DTO");
        assert_eq!(result.workspace.workspace_id, rig.wt_ws);
        assert_eq!(result.workspace.status, WorkspaceStatus::Cleaned);
        assert_eq!(result.cancelled_approval_ids.len(), 2);
        assert!(result.cancelled_approval_ids.contains(&"approval-a".to_owned()));
        assert!(result.cancelled_approval_ids.contains(&"approval-b".to_owned()));

        let calls = rig.ports.calls();
        assert!(calls.unwatched.contains(&rig.wt_ws));
        assert!(calls.purged.contains(&rig.wt_ws));
        assert!(calls.removed.iter().any(|(project, _, force)| project == &rig.pid && !force));
        assert!(calls.spawned.is_empty() && calls.closed.is_empty());
        assert!(
            rig.storage.get_action_approval("approval-a").await.expect("approval").expect("exists").status
                == ActionApprovalStatus::Cancelled
        );
        assert!(
            rig.storage.get_action_approval("approval-other").await.expect("approval").expect("exists").status
                == ActionApprovalStatus::Pending
        );
        assert!(rig.storage.get_thread(wt_tid).await.expect("thread").is_some());
        assert!(rig.storage.get_turn("c-history").await.expect("turn").is_some());

        let updated = recv_event(&mut events, |event| {
            matches!(event.event, ServerEvent::WorkspaceUpdated { .. })
        })
        .await;
        assert!(matches!(updated.event, ServerEvent::WorkspaceUpdated { workspace } if workspace.status == WorkspaceStatus::Cleaned));
        let mut cancelled = 0;
        while cancelled < 2 {
            let event = recv_event(&mut events, |event| {
                matches!(event.event, ServerEvent::ActionApprovalResolved { .. })
            })
            .await;
            let value = serde_json::to_value(&event.event).expect("event json");
            assert_eq!(value["approval"]["status"], "cancelled");
            assert_eq!(value["workspace_id"], rig.wt_ws);
            cancelled += 1;
        }
        rig.handle.shutdown().await;
    }

    // REQ-001 / AC-002: non-active workspaces reject mutations but keep reads and conversation-only restore.
    #[tokio::test]
    async fn b1_non_active_workspace_guardrails_keep_read_and_conversation_paths() {
        let rig = PortsRig::new(caps(true, true, true), None).await;
        let wt_tid = "thread-worktree";
        add_thread(&rig.storage, &rig.pid, &rig.wt_ws, wt_tid).await;
        insert_turn(
            &rig.storage, wt_tid, "g-queued", 1, TurnStatus::Queued,
            Some(1), None, "queued", &[],
        )
        .await;
        insert_turn(
            &rig.storage, wt_tid, "g-done", 2, TurnStatus::Completed,
            None, None, "done", &[],
        )
        .await;
        set_workspace_status(&rig.storage, &rig.wt_ws, WorkspaceStatus::Archived).await;

        let submit = |id: &'static str, command: Command| rig.submit(id, command);
        assert_code(
            &submit(
                "g-message",
                Command::MessageSubmit(MessageSubmitParams {
                    thread_id: wt_tid.to_owned(),
                    message: UserMessage { text: "blocked".to_owned(), attachments: vec![] },
                    dispatch_mode: DispatchMode::StartImmediately,
                    delivery_intent: DeliveryIntent::Explicit,
                    provider: None,
                    model: None,
                    reasoning_effort: None,
                    permission_mode: None,
                    interaction_mode: None,
                }),
            )
            .await,
            ErrorCode::InvalidState,
        );
        assert_code(
            &submit("g-resume", Command::QueueResume { thread_id: wt_tid.to_owned() }).await,
            ErrorCode::InvalidState,
        );
        assert_code(
            &submit(
                "g-edit",
                Command::QueuedTurnEdit {
                    thread_id: wt_tid.to_owned(),
                    turn_id: "g-queued".to_owned(),
                    message: UserMessage { text: "blocked".to_owned(), attachments: vec![] },
                },
            )
            .await,
            ErrorCode::InvalidState,
        );
        assert_code(
            &submit(
                "g-reorder",
                Command::QueuedTurnReorder {
                    thread_id: wt_tid.to_owned(),
                    ordered_turn_ids: vec!["g-queued".to_owned()],
                },
            )
            .await,
            ErrorCode::InvalidState,
        );
        assert_code(
            &submit(
                "g-promote",
                Command::QueuedTurnPromoteToSteer {
                    thread_id: wt_tid.to_owned(),
                    turn_id: "g-queued".to_owned(),
                },
            )
            .await,
            ErrorCode::InvalidState,
        );
        assert_code(
            &submit(
                "g-quick",
                Command::QuickActionRun {
                    project_id: rig.pid.clone(),
                    workspace_id: rig.wt_ws.clone(),
                    thread_id: Some(wt_tid.to_owned()),
                    action_id: "fmt".to_owned(),
                },
            )
            .await,
            ErrorCode::InvalidState,
        );
        assert!(rig.ports.calls().spawned.is_empty(), "guardrail must run before any PTY spawn");
        assert_code(
            &submit(
                "g-files",
                Command::CheckpointRestore {
                    thread_id: wt_tid.to_owned(),
                    target_turn_id: "g-done".to_owned(),
                    restore_mode: RestoreMode::FilesAndConversation,
                    checkpoint_id: None,
                    confirm_skipped_files: false,
                },
            )
            .await,
            ErrorCode::RestoreBlocked,
        );

        assert!(
            rig.handle.subscribe_thread(wt_tid, 0).await.is_ok(),
            "history subscription must stay available"
        );
        let conversation = submit(
            "g-conversation",
            Command::CheckpointRestore {
                thread_id: wt_tid.to_owned(),
                target_turn_id: "g-done".to_owned(),
                restore_mode: RestoreMode::ConversationOnly,
                checkpoint_id: None,
                confirm_skipped_files: false,
            },
        )
        .await;
        assert_eq!(conversation.status, CommandStatus::Accepted);
        rig.handle.shutdown().await;
    }

    // REQ-004 / AC-007: a workspace file change is transient, seq 0 and thread-scoped.
    #[tokio::test]
    async fn b1_workspace_files_changed_is_transient_and_thread_scoped() {
        let rig = PortsRig::new(caps(true, true, true), None).await;
        let thread_a = "thread-ws-a";
        let thread_b = "thread-ws-b";
        add_thread(&rig.storage, &rig.pid, &rig.wt_ws, thread_a).await;
        add_thread(&rig.storage, &rig.pid, &rig.main_ws, thread_b).await;
        let mut subscription_a = rig
            .handle
            .bus()
            .open_subscription(&rig.storage, thread_a, 0)
            .await
            .expect("subscribe a");
        let mut subscription_b = rig
            .handle
            .bus()
            .open_subscription(&rig.storage, thread_b, 0)
            .await
            .expect("subscribe b");
        let before = rig.storage.read_scalar_i64("SELECT COUNT(*) FROM events").await.expect("count");

        rig.handle
            .bus()
            .publish_workspace_files_changed(&rig.wt_ws, &[thread_a.to_owned()]);

        let envelope = recv_event(&mut subscription_a.rx, |event| {
            matches!(event.event, ServerEvent::WorkspaceFilesChanged { .. })
        })
        .await;
        assert_eq!(envelope.seq, 0);
        assert_eq!(envelope.stream_id, thread_stream_id(thread_a));
        assert!(matches!(&envelope.event, ServerEvent::WorkspaceFilesChanged { workspace_id } if workspace_id == &rig.wt_ws));
        assert!(subscription_a.should_deliver(&envelope));
        if let Ok(frame) = subscription_b.rx.try_recv() {
            assert!(!subscription_b.should_deliver(&frame), "unrelated thread must reject the shared frame");
            if matches!(&frame.event, ServerEvent::WorkspaceFilesChanged { .. }) {
                assert_eq!(frame.stream_id, thread_stream_id(thread_a), "shared frame belongs to A");
            }
        }
        let after = rig.storage.read_scalar_i64("SELECT COUNT(*) FROM events").await.expect("count");
        assert_eq!(after, before, "transient event must not be persisted");
        rig.handle.shutdown().await;
    }

    // REQ-009 / AC-015: queued edits update text and validated attachments with strict guards.
    #[tokio::test]
    async fn b1_queued_turn_edit_updates_text_and_attachments_and_rejects_invalid() {
        let rig = PortsRig::new(caps(true, true, true), None).await;
        let other_tid = "thread-other";
        add_thread(&rig.storage, &rig.pid, &rig.main_ws, other_tid).await;
        insert_turn(
            &rig.storage, &rig.tid, "e-queued", 1, TurnStatus::Queued,
            Some(1), None, "old", &[],
        )
        .await;
        insert_turn(
            &rig.storage, &rig.tid, "e-staged", 2, TurnStatus::Queued,
            Some(2), Some("e-queued"), "staged", &[],
        )
        .await;
        insert_turn(
            &rig.storage, &rig.tid, "e-done", 3, TurnStatus::Completed,
            None, None, "done", &[],
        )
        .await;
        add_attachment(&rig, &rig.tid, "att-own").await;
        add_attachment(&rig, other_tid, "att-foreign").await;

        let response = rig.edit("e-ok", "e-queued", "new text", vec!["att-own".to_owned()]).await;
        assert_eq!(response.status, CommandStatus::Accepted);
        let turn: Turn = serde_json::from_value(response.data).expect("turn DTO");
        assert_eq!(turn.user_message.text, "new text");
        assert_eq!(turn.user_message.attachments, vec!["att-own".to_owned()]);
        assert_eq!(turn.status, TurnStatus::Queued);
        assert_code(&rig.edit("e-empty", "e-queued", "   ", vec![]).await, ErrorCode::ValidationFailed);
        assert_eq!(
            rig.edit("e-non-queued", "e-done", "text", vec![]).await.status,
            CommandStatus::Rejected
        );
        assert_code(&rig.edit("e-staged", "e-staged", "text", vec![]).await, ErrorCode::InvalidState);
        assert_code(
            &rig.edit("e-foreign", "e-queued", "text", vec!["att-foreign".to_owned()]).await,
            ErrorCode::ValidationFailed,
        );
        rig.handle.shutdown().await;
    }

    // REQ-009 / AC-015: reorder accepts exact permutations, rewrites dense positions, rejects bad sets.
    #[tokio::test]
    async fn b1_queued_turn_reorder_permutes_and_rejects_bad_sets() {
        let rig = PortsRig::new(caps(true, true, true), None).await;
        for (index, name) in ["r-1", "r-2", "r-3"].iter().enumerate() {
            insert_turn(
                &rig.storage, &rig.tid, name, index as i64 + 1, TurnStatus::Queued,
                Some(index as u32 + 1), None, name, &[],
            )
            .await;
        }
        insert_turn(
            &rig.storage, &rig.tid, "r-staged", 4, TurnStatus::Queued,
            Some(4), Some("r-1"), "staged", &[],
        )
        .await;
        insert_turn(
            &rig.storage, &rig.tid, "r-done", 5, TurnStatus::Completed,
            None, None, "done", &[],
        )
        .await;
        let response = rig.reorder(
            "r-ok",
            vec!["r-3".to_owned(), "r-1".to_owned(), "r-2".to_owned()],
        )
        .await;
        assert_eq!(response.status, CommandStatus::Accepted);
        let result: QueueReorderResult =
            serde_json::from_value(response.data).expect("reorder result DTO");
        assert_eq!(result.thread_id, rig.tid);
        assert_eq!(
            result.queued_turns.iter().map(|turn| turn.turn_id.as_str()).collect::<Vec<_>>(),
            vec!["r-3", "r-1", "r-2"]
        );
        assert_eq!(
            result.queued_turns.iter().map(|turn| turn.queue_position).collect::<Vec<_>>(),
            vec![Some(1), Some(2), Some(3)]
        );
        for (index, ids) in [
            vec!["r-1", "r-1", "r-2"],
            vec!["r-1", "r-2"],
            vec!["r-1", "r-2", "missing"],
            vec!["r-1", "r-2", "r-staged"],
            vec!["r-1", "r-2", "r-done"],
        ]
        .into_iter()
        .enumerate()
        {
            let response = rig.reorder(
                &format!("r-bad-{index}"),
                ids.into_iter().map(str::to_owned).collect(),
            )
            .await;
            assert_eq!(response.status, CommandStatus::Rejected, "bad set: {response:?}");
        }
        rig.handle.shutdown().await;
    }

    // REQ-009 / AC-016: promotion rejects non-queued and staged turns before dispatch.
    #[tokio::test]
    async fn b1_promote_rejects_non_queued_and_staged_turns() {
        let rig = PortsRig::new(caps(true, true, true), None).await;
        insert_turn(
            &rig.storage, &rig.tid, "p-staged", 1, TurnStatus::Queued,
            Some(1), Some("anchor"), "staged", &[],
        )
        .await;
        insert_turn(
            &rig.storage, &rig.tid, "p-done", 2, TurnStatus::Completed,
            None, None, "done", &[],
        )
        .await;
        for (id, turn_id) in [("p-staged-id", "p-staged"), ("p-done-id", "p-done")] {
            let response = rig
                .submit(
                    id,
                    Command::QueuedTurnPromoteToSteer {
                        thread_id: rig.tid.clone(),
                        turn_id: turn_id.to_owned(),
                    },
                )
                .await;
            assert_code(&response, ErrorCode::InvalidState);
        }
        assert_eq!(rig.provider.start_calls(), 0);
        rig.handle.shutdown().await;
    }

    // REQ-009 / AC-016: steering a running turn forwards attachments, leaves the queue and compacts.
    #[tokio::test]
    async fn b1_promote_steer_active_forwards_attachments_and_compacts_queue() {
        let rig = PortsRig::new(caps(true, true, true), Some(gated_hold())).await;
        let first = rig
            .submit(
                "p-first",
                message(
                    &rig.tid,
                    "first",
                    DispatchMode::StartImmediately,
                    DeliveryIntent::Auto,
                    None,
                    None,
                    None,
                ),
            )
            .await;
        let first_id = first.data["turn_id"].as_str().expect("turn id").to_owned();
        rig.provider.release_start();
        assert!(wait_status(&rig.storage, &first_id, TurnStatus::Running).await);
        for (index, name) in ["p-q1", "p-q2", "p-q3"].iter().enumerate() {
            insert_turn(
                &rig.storage, &rig.tid, name, index as i64 + 2, TurnStatus::Queued,
                Some(index as u32 + 1), None, name, &[],
            )
            .await;
        }
        add_attachment(&rig, &rig.tid, "p-att").await;
        sqlx::query("UPDATE proj_turns SET user_message_json = ? WHERE turn_id = 'p-q2'")
            .bind(serde_json::to_string(&UserMessage {
                text: "p-q2".to_owned(),
                attachments: vec!["p-att".to_owned()],
            }).expect("json"))
            .execute(rig.storage.write_pool())
            .await
            .expect("attach to queued turn");
        set_queue_held(&rig.storage, &rig.tid, true).await;

        let response = rig
            .submit(
                "p-steer",
                Command::QueuedTurnPromoteToSteer {
                    thread_id: rig.tid.clone(),
                    turn_id: "p-q2".to_owned(),
                },
            )
            .await;
        assert_eq!(response.status, CommandStatus::Accepted);
        let result: PromoteToSteerResult =
            serde_json::from_value(response.data).expect("promote result DTO");
        assert_eq!(result.dispatch, PromoteDispatchOutcome::SteerActive);
        assert!(result.queue_held);
        assert_eq!(result.turn.status, TurnStatus::Completed);
        assert_eq!(result.turn.queue_position, None);
        let steer = rig.provider.steer_inputs().into_iter()
            .find(|input| input.text == "p-q2").expect("steered text");
        assert!(steer.attachments.contains(&"p-att".to_owned()));
        assert_eq!(rig.storage.get_turn("p-q1").await.expect("turn").expect("exists").queue_position, Some(1));
        assert_eq!(rig.storage.get_turn("p-q3").await.expect("turn").expect("exists").queue_position, Some(2));
        rig.handle.shutdown().await;
    }

    // REQ-009 / AC-016: preparing active turns stage the promoted turn until the turn is ready.
    #[tokio::test]
    async fn b1_promote_stage_for_ready_leaves_queue_and_compacts() {
        let rig = PortsRig::new(caps(true, true, true), Some(gated())).await;
        let first = rig
            .submit(
                "p-preparing",
                message(
                    &rig.tid, "first", DispatchMode::StartImmediately,
                    DeliveryIntent::Auto, None, None, None,
                ),
            )
            .await;
        let first_id = first.data["turn_id"].as_str().expect("turn id").to_owned();
        assert!(wait_status(&rig.storage, &first_id, TurnStatus::Preparing).await);
        insert_turn(
            &rig.storage, &rig.tid, "s-q1", 2, TurnStatus::Queued,
            Some(1), None, "s-q1", &[],
        )
        .await;
        insert_turn(
            &rig.storage, &rig.tid, "s-q2", 3, TurnStatus::Queued,
            Some(2), None, "s-q2", &[],
        )
        .await;
        set_queue_held(&rig.storage, &rig.tid, true).await;

        let response = rig
            .submit(
                "p-stage",
                Command::QueuedTurnPromoteToSteer {
                    thread_id: rig.tid.clone(),
                    turn_id: "s-q1".to_owned(),
                },
            )
            .await;
        assert_eq!(response.status, CommandStatus::Accepted);
        let result: PromoteToSteerResult =
            serde_json::from_value(response.data).expect("promote result DTO");
        assert_eq!(result.dispatch, PromoteDispatchOutcome::StageForReady);
        assert!(result.queue_held);
        let staged = rig.storage.get_turn("s-q1").await.expect("turn").expect("exists");
        assert_eq!(staged.queue_position, None);
        assert_eq!(staged.steer_when_ready_turn_id.as_deref(), Some(first_id.as_str()));
        assert_eq!(rig.storage.get_turn("s-q2").await.expect("turn").expect("exists").queue_position, Some(1));
        rig.handle.shutdown().await;
    }

    // REQ-009 / AC-016: restartable providers cancel the active turn and start the promoted one.
    #[tokio::test]
    async fn b1_promote_restart_active_preserves_queue_held() {
        let rig = PortsRig::new(caps(false, true, true), Some(gated_hold())).await;
        let first = rig
            .submit(
                "p-restart-first",
                message(
                    &rig.tid, "first", DispatchMode::StartImmediately,
                    DeliveryIntent::Auto, None, None, None,
                ),
            )
            .await;
        let first_id = first.data["turn_id"].as_str().expect("turn id").to_owned();
        rig.provider.release_start();
        assert!(wait_status(&rig.storage, &first_id, TurnStatus::Running).await);
        insert_turn(
            &rig.storage, &rig.tid, "r-q1", 2, TurnStatus::Queued,
            Some(1), None, "r-q1", &[],
        )
        .await;
        insert_turn(
            &rig.storage, &rig.tid, "r-q2", 3, TurnStatus::Queued,
            Some(2), None, "r-q2", &[],
        )
        .await;
        set_queue_held(&rig.storage, &rig.tid, true).await;

        let response = rig
            .submit(
                "p-restart",
                Command::QueuedTurnPromoteToSteer {
                    thread_id: rig.tid.clone(),
                    turn_id: "r-q1".to_owned(),
                },
            )
            .await;
        assert_eq!(response.status, CommandStatus::Accepted);
        let result: PromoteToSteerResult =
            serde_json::from_value(response.data).expect("promote result DTO");
        assert_eq!(result.dispatch, PromoteDispatchOutcome::RestartActive);
        assert!(result.queue_held);
        assert!(rig.provider.cancel_calls() >= 1);
        assert_eq!(rig.storage.get_turn("r-q1").await.expect("turn").expect("exists").status, TurnStatus::Preparing);
        assert_eq!(rig.storage.get_turn("r-q2").await.expect("turn").expect("exists").queue_position, Some(1));
        rig.handle.shutdown().await;
    }

    // REQ-009 / AC-016: idle promotion starts immediately and clears a held queue.
    #[tokio::test]
    async fn b1_promote_start_immediately_clears_queue_held() {
        let rig = PortsRig::new(caps(true, true, true), None).await;
        insert_turn(
            &rig.storage, &rig.tid, "i-q1", 1, TurnStatus::Queued,
            Some(1), None, "i-q1", &[],
        )
        .await;
        insert_turn(
            &rig.storage, &rig.tid, "i-q2", 2, TurnStatus::Queued,
            Some(2), None, "i-q2", &[],
        )
        .await;
        set_queue_held(&rig.storage, &rig.tid, true).await;

        let response = rig
            .submit(
                "p-idle",
                Command::QueuedTurnPromoteToSteer {
                    thread_id: rig.tid.clone(),
                    turn_id: "i-q1".to_owned(),
                },
            )
            .await;
        assert_eq!(response.status, CommandStatus::Accepted);
        let result: PromoteToSteerResult =
            serde_json::from_value(response.data).expect("promote result DTO");
        assert_eq!(result.dispatch, PromoteDispatchOutcome::StartImmediately);
        assert!(!result.queue_held);
        assert_eq!(result.turn.status, TurnStatus::Preparing);
        assert_eq!(result.turn.queue_position, None);
        assert!(!rig.storage.get_thread(&rig.tid).await.expect("thread").expect("exists").queue_held);
        assert_eq!(rig.storage.get_turn("i-q2").await.expect("turn").expect("exists").queue_position, Some(1));
        rig.handle.shutdown().await;
    }

    // REQ-009 / AC-016: an unsupported steer keeps the promoted turn queued at a dense position.
    #[tokio::test]
    async fn b1_promote_queue_after_active_stays_queued() {
        let rig = PortsRig::new(caps(false, false, false), Some(gated_hold())).await;
        let first = rig
            .submit(
                "p-queue-first",
                message(
                    &rig.tid, "first", DispatchMode::StartImmediately,
                    DeliveryIntent::Auto, None, None, None,
                ),
            )
            .await;
        let first_id = first.data["turn_id"].as_str().expect("turn id").to_owned();
        rig.provider.release_start();
        assert!(wait_status(&rig.storage, &first_id, TurnStatus::Running).await);
        insert_turn(
            &rig.storage, &rig.tid, "q-q1", 2, TurnStatus::Queued,
            Some(1), None, "q-q1", &[],
        )
        .await;
        insert_turn(
            &rig.storage, &rig.tid, "q-q2", 3, TurnStatus::Queued,
            Some(2), None, "q-q2", &[],
        )
        .await;
        set_queue_held(&rig.storage, &rig.tid, true).await;

        let response = rig
            .submit(
                "p-queue-after",
                Command::QueuedTurnPromoteToSteer {
                    thread_id: rig.tid.clone(),
                    turn_id: "q-q1".to_owned(),
                },
            )
            .await;
        assert_eq!(response.status, CommandStatus::Accepted);
        let result: PromoteToSteerResult =
            serde_json::from_value(response.data).expect("promote result DTO");
        assert_eq!(result.dispatch, PromoteDispatchOutcome::QueueAfterActive);
        assert!(result.queue_held);
        assert_eq!(result.turn.status, TurnStatus::Queued);
        assert_eq!(result.turn.queue_position, Some(1));
        assert_eq!(rig.storage.get_turn("q-q2").await.expect("turn").expect("exists").queue_position, Some(2));
        rig.handle.shutdown().await;
    }
}
