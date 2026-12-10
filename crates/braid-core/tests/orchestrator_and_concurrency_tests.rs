use std::future::Future;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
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
use braid_core::runtime::subagents::run_is_terminal;
use braid_core::runtime::supervisor::{ActiveRunSupervisor, ReconcileReport};
use braid_core::runtime::worker::{EffectHandler, Heartbeat, OutboxWorker};
use braid_core::runtime::{Runtime, RuntimeConfig, RuntimeHandle, RuntimePorts};
use braid_core::storage::{NO_PROJECT_ID, Storage, StorageConfig};
use braid_core::testing::{MockProvider, MockRegistry, MockTurnScript};
use braid_protocol::domain::{
    Approval, ApprovalDecision, ApprovalKind, ApprovalOutcome, ApprovalRequest, ApprovalStatus,
    DeliveryIntent, DispatchMode, InteractionMode, PermissionMode, ServerEvent,
    SubagentCapabilities, SubagentRun, SubagentStatus, ThreadStatus, ToolCallCategory,
    ToolCallMetadata, ToolCallStatus, ToolFileChange, TurnStatus, UserMessage, WorkspaceMode,
};
use braid_protocol::error::ErrorCode;
use braid_protocol::host::{
    ModelDescriptor, ProviderCapabilities, ProviderHealth, ProviderSummary,
};
use braid_protocol::rpc::{
    Command, CommandEnvelope, CommandResponse, CommandStatus, MessageSubmitParams,
    ThreadCreateParams,
};
use serde_json::{Value, json};
use sqlx::Row;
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
                        | Some(TurnStatus::WaitingApproval)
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
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    while std::time::Instant::now() < deadline {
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
        // The background outbox worker may consume the effect before this manual
        // pass, so an already-updated title is equally valid evidence.
        if rig
            .storage
            .get_thread(&rig.tid)
            .await
            .ok()
            .flatten()
            .is_some_and(|thread| {
                !thread.title.is_empty() && thread.title.contains("Fix the flaky")
            })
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
        answers: None,
        answers_grouped: None,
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
    subagent_steers: Vec<(String, String)>,
    subagent_cancels: Vec<String>,
}

struct RecordingProvider {
    inner: Arc<MockProvider>,
    recorded: Mutex<RecordedResponses>,
    /// When set, a structured answer is recorded but the provider refuses to accept it.
    fail_user_input: AtomicBool,
}

impl RecordingProvider {
    fn new(capabilities: ProviderCapabilities) -> Arc<Self> {
        Arc::new(Self {
            inner: Arc::new(MockProvider::new("codex", capabilities)),
            recorded: Mutex::new(RecordedResponses::default()),
            fail_user_input: AtomicBool::new(false),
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

    fn subagent_steers(&self) -> Vec<(String, String)> {
        self.recorded
            .lock()
            .expect("recording lock")
            .subagent_steers
            .clone()
    }

    fn subagent_cancels(&self) -> Vec<String> {
        self.recorded
            .lock()
            .expect("recording lock")
            .subagent_cancels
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

    async fn steer_subagent(
        &self,
        _handle: &TurnHandle,
        subagent_id: &str,
        text: &str,
    ) -> Result<(), AdapterError> {
        self.recorded
            .lock()
            .expect("recording lock")
            .subagent_steers
            .push((subagent_id.to_owned(), text.to_owned()));
        Ok(())
    }

    async fn cancel_subagent(
        &self,
        _handle: &TurnHandle,
        subagent_id: &str,
    ) -> Result<(), AdapterError> {
        self.recorded
            .lock()
            .expect("recording lock")
            .subagent_cancels
            .push(subagent_id.to_owned());
        Ok(())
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
        if self.fail_user_input.load(Ordering::SeqCst) {
            return Err(AdapterError::Protocol(
                "provider rejected the structured answer".to_owned(),
            ));
        }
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

/// A two-field question whose fields are both required and whose ids are not alphabetical, so a
/// test can tell field order apart from a sorted key list.
fn two_field_question_script() -> MockTurnScript {
    MockTurnScript {
        events: vec![NormalizedAgentEvent::ApprovalRequested {
            request_id: "question-two".to_owned(),
            kind: ApprovalKind::UserInputQuestion,
            request: ApprovalRequest {
                tool_name: None,
                command: None,
                payload: json!({
                    "questions": [
                        {
                            "id": "zeta",
                            "text": "Which branch?",
                            "required": true,
                            "options": ["option-a", "option-b"]
                        },
                        {
                            "id": "alpha",
                            "text": "Which reviewer?",
                            "required": true,
                            "options": ["option-c", "option-d"]
                        }
                    ]
                }),
            },
        }],
        await_approval: true,
        ..Default::default()
    }
}

/// Builds an answered decision carrying the ordered answers and nothing in the legacy field.
///
/// Built through JSON so the assertion stays a runtime observation of the wire contract rather
/// than a compile-time reference to the field under test.
fn answered_with_answers(answers: &[&str]) -> ApprovalDecision {
    serde_json::from_value(json!({
        "outcome": "answered",
        "modified_input": null,
        "answers": answers,
    }))
    .expect("an answered decision with ordered answers")
}

/// Builds an answered decision whose fields each carry every selected value.
fn answered_with_groups(groups: &[&[&str]]) -> ApprovalDecision {
    serde_json::from_value(json!({
        "outcome": "answered",
        "modified_input": null,
        "answers_grouped": groups,
    }))
    .expect("an answered decision with grouped answers")
}

/// Every committed `user_question` activity on one thread's event stream, in commit order.
async fn user_question_activities(storage: &Storage, thread_id: &str) -> Vec<Value> {
    committed_payloads(storage, thread_id, "activity")
        .await
        .into_iter()
        .filter(|event| event["type"] == json!("activity"))
        .filter(|event| event["activity"]["kind"] == json!("user_question"))
        .filter_map(|event| event.get("activity").cloned())
        .collect()
}

fn decision_answers(decision: &ApprovalDecision) -> Value {
    serde_json::to_value(decision)
        .expect("decision json")
        .get("answers")
        .cloned()
        .unwrap_or(Value::Null)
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
                    answers: None,
                    answers_grouped: None,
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
                    answers: None,
                    answers_grouped: None,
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
                    answers: None,
                    answers_grouped: None,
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

// REQ-014 / AC-019: a two-field question resolves only when one non-blank answer per required
// field arrives, and the provider receives both answers in field order.
#[tokio::test]
async fn two_field_question_resolves_with_ordered_answers() {
    let rig = QuestionRig::new(two_field_question_script()).await;
    let submitted = rig.send("two-field-submit").await;
    let turn_id = submitted.data["turn_id"]
        .as_str()
        .expect("turn id")
        .to_owned();
    let approval = rig.wait_for_pending().await;
    assert_eq!(approval.kind, ApprovalKind::UserInputQuestion);
    assert_eq!(
        approval.request.payload["questions"]
            .as_array()
            .expect("question list")
            .len(),
        2,
        "the pending payload must carry both required fields: {:?}",
        approval.request.payload
    );
    let request_id = request_part(&approval.approval_id);

    let response = rig
        .submit(
            "two-field-answer",
            Command::ApprovalRespond {
                thread_id: rig.tid.clone(),
                approval_id: approval.approval_id.clone(),
                decision: answered_with_answers(&["option-b", "option-d"]),
                client_id: Some("web-ui".to_owned()),
            },
        )
        .await;
    assert_eq!(
        response.status,
        CommandStatus::Accepted,
        "{:?}",
        response.data
    );

    let provider = rig.provider.clone();
    assert!(
        wait_until(move || {
            let provider = provider.clone();
            async move { provider.user_input_answers().len() == 1 }
        })
        .await,
        "provider should receive exactly one structured answer"
    );
    let answers = rig.provider.user_input_answers();
    assert_eq!(answers[0].0, request_id);
    assert_eq!(
        answers[0].1.answers,
        vec!["option-b".to_owned(), "option-d".to_owned()],
        "both answers must reach the provider in field order"
    );
    assert!(
        rig.provider.tool_decisions().is_empty(),
        "an answered question must not be sent as a tool-approval decision"
    );

    let stored = rig
        .storage
        .get_approval(&approval.approval_id)
        .await
        .expect("approval lookup")
        .expect("approval exists");
    assert_eq!(stored.status, ApprovalStatus::Answered);
    assert_eq!(
        decision_answers(stored.decision.as_ref().expect("decision")),
        json!(["option-b", "option-d"]),
        "the persisted decision must keep the ordered answers"
    );

    rig.wait_for_completion(&turn_id).await;
    rig.handle.shutdown().await;
}

// REQ-014 / AC-019: a multi-select question submits every selected value per field while the
// ordered single-value projection and the history row stay aligned with the asked questions.
#[tokio::test]
async fn grouped_answers_reach_the_provider_and_the_history_row() {
    let rig = QuestionRig::new(two_field_question_script()).await;
    let submitted = rig.send("grouped-submit").await;
    let turn_id = submitted.data["turn_id"]
        .as_str()
        .expect("turn id")
        .to_owned();
    let approval = rig.wait_for_pending().await;
    let request_id = request_part(&approval.approval_id);

    let response = rig
        .submit(
            "grouped-answer",
            Command::ApprovalRespond {
                thread_id: rig.tid.clone(),
                approval_id: approval.approval_id.clone(),
                decision: answered_with_groups(&[&["option-a", "option-b"], &["option-d"]]),
                client_id: Some("web-ui".to_owned()),
            },
        )
        .await;
    assert_eq!(
        response.status,
        CommandStatus::Accepted,
        "{:?}",
        response.data
    );

    let provider = rig.provider.clone();
    assert!(
        wait_until(move || {
            let provider = provider.clone();
            async move { provider.user_input_answers().len() == 1 }
        })
        .await,
        "provider should receive exactly one structured answer"
    );
    let answers = rig.provider.user_input_answers();
    assert_eq!(answers[0].0, request_id);
    assert_eq!(
        answers[0].1.groups,
        vec![
            vec!["option-a".to_owned(), "option-b".to_owned()],
            vec!["option-d".to_owned()],
        ],
        "every selected value must reach the provider per field"
    );
    assert_eq!(
        answers[0].1.answers,
        vec!["option-a".to_owned(), "option-d".to_owned()],
        "the single-value projection keeps one answer per field"
    );

    let activities = user_question_activities(&rig.storage, &rig.tid).await;
    let questions = activities[0]["payload"]["questions"]
        .as_array()
        .expect("question history");
    assert_eq!(
        questions[0]["answer"],
        json!("option-a, option-b"),
        "the history row joins a multi-select answer for display"
    );

    rig.wait_for_completion(&turn_id).await;
    rig.handle.shutdown().await;
}

// A provider that rejects a resolved answer must fail the turn at once: the approval is already
// reported as delivered, so without this the turn would only end when the silence watchdog fired.
#[tokio::test]
async fn refused_question_delivery_fails_the_turn_immediately() {
    let rig = QuestionRig::new(two_field_question_script()).await;
    rig.provider.fail_user_input.store(true, Ordering::SeqCst);
    let submitted = rig.send("delivery-fail-submit").await;
    let turn_id = submitted.data["turn_id"]
        .as_str()
        .expect("turn id")
        .to_owned();
    let approval = rig.wait_for_pending().await;
    let response = rig
        .submit(
            "delivery-fail-answer",
            Command::ApprovalRespond {
                thread_id: rig.tid.clone(),
                approval_id: approval.approval_id.clone(),
                decision: answered_with_answers(&["option-b", "option-d"]),
                client_id: Some("web-ui".to_owned()),
            },
        )
        .await;
    assert_eq!(
        response.status,
        CommandStatus::Accepted,
        "{:?}",
        response.data
    );

    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let turn = rig
            .storage
            .get_turn(&turn_id)
            .await
            .expect("turn lookup")
            .expect("turn exists");
        if turn.status == TurnStatus::Failed {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "a refused answer must fail the turn instead of leaving it running: {turn:?}"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }

    rig.handle.shutdown().await;
}

// REQ-014 / AC-019 counterexample: an empty selection group for a required field never resolves
// the question, even though the other field is answered.
#[tokio::test]
async fn empty_group_for_a_required_field_leaves_the_question_pending() {
    let rig = QuestionRig::new(two_field_question_script()).await;
    rig.send("empty-group-submit").await;
    let approval = rig.wait_for_pending().await;

    let response = rig
        .submit(
            "empty-group-answer",
            Command::ApprovalRespond {
                thread_id: rig.tid.clone(),
                approval_id: approval.approval_id.clone(),
                decision: answered_with_groups(&[&[], &["option-d"]]),
                client_id: Some("web-ui".to_owned()),
            },
        )
        .await;
    assert_ne!(
        response.data["status"],
        json!("answered"),
        "an empty required group must not report the question answered: {:?}",
        response.data
    );
    let stored = rig
        .storage
        .get_approval(&approval.approval_id)
        .await
        .expect("approval lookup")
        .expect("approval exists");
    assert_eq!(stored.status, ApprovalStatus::Pending);

    tokio::time::sleep(Duration::from_millis(150)).await;
    assert!(rig.provider.user_input_answers().is_empty());
    rig.handle.shutdown().await;
}

// REQ-014 / AC-019 counterexample: fewer answers than required fields, or a whitespace-only
// answer, never resolves the question and never reaches the provider.
#[tokio::test]
async fn partial_or_blank_answers_leave_the_question_pending() {
    for case in [vec!["option-b"], vec!["option-b", "   "]] {
        let rig = QuestionRig::new(two_field_question_script()).await;
        rig.send("partial-submit").await;
        let approval = rig.wait_for_pending().await;

        let response = rig
            .submit(
                "partial-answer",
                Command::ApprovalRespond {
                    thread_id: rig.tid.clone(),
                    approval_id: approval.approval_id.clone(),
                    decision: answered_with_answers(&case),
                    client_id: Some("web-ui".to_owned()),
                },
            )
            .await;
        assert_ne!(
            response.data["status"],
            json!("answered"),
            "a partial answer must not report the question answered: {:?} for {case:?}",
            response.data
        );

        let stored = rig
            .storage
            .get_approval(&approval.approval_id)
            .await
            .expect("approval lookup")
            .expect("approval exists");
        assert_eq!(
            stored.status,
            ApprovalStatus::Pending,
            "a partial answer must leave the approval pending: {case:?}"
        );

        // Give any stray provider delivery a chance to arrive before asserting that none did.
        tokio::time::sleep(Duration::from_millis(150)).await;
        assert!(
            rig.provider.user_input_answers().is_empty(),
            "no partial answer may reach the provider: {case:?}"
        );
        assert!(
            user_question_activities(&rig.storage, &rig.tid)
                .await
                .is_empty(),
            "an unresolved question must not commit a history activity: {case:?}"
        );
        rig.handle.shutdown().await;
    }
}

// REQ-014 / AC-019 legacy path: a one-field question still resolves from the single `answer`
// field, and the submitted answer is recorded as a one-element ordered answer list.
#[tokio::test]
async fn legacy_single_answer_resolves_and_is_recorded() {
    let rig = QuestionRig::new(question_script()).await;
    let submitted = rig.send("legacy-answer-submit").await;
    let turn_id = submitted.data["turn_id"]
        .as_str()
        .expect("turn id")
        .to_owned();
    let approval = rig.wait_for_pending().await;

    let response = rig
        .submit(
            "legacy-answer",
            Command::ApprovalRespond {
                thread_id: rig.tid.clone(),
                approval_id: approval.approval_id.clone(),
                decision: ApprovalDecision {
                    outcome: ApprovalOutcome::Answered,
                    modified_input: None,
                    answer: Some("option-b".to_owned()),
                    answers: None,
                    answers_grouped: None,
                },
                client_id: Some("web-ui".to_owned()),
            },
        )
        .await;
    assert_eq!(
        response.status,
        CommandStatus::Accepted,
        "{:?}",
        response.data
    );

    let provider = rig.provider.clone();
    assert!(
        wait_until(move || {
            let provider = provider.clone();
            async move { provider.user_input_answers().len() == 1 }
        })
        .await,
        "provider should receive the single legacy answer"
    );
    assert_eq!(
        rig.provider.user_input_answers()[0].1.answers,
        vec!["option-b".to_owned()],
        "the legacy single answer must arrive as a one-element ordered list"
    );

    let activities = user_question_activities(&rig.storage, &rig.tid).await;
    assert_eq!(activities.len(), 1, "{activities:?}");
    assert_eq!(activities[0]["payload"]["answers"], json!(["option-b"]));

    rig.wait_for_completion(&turn_id).await;
    rig.handle.shutdown().await;
}

// REQ-014 / AC-020: resolving an answered question commits exactly one resolved `user_question`
// history activity in the same transaction as the approval resolution, and a replayed decision
// never duplicates it.
#[tokio::test]
async fn answered_question_commits_one_history_activity_and_replays_do_not_duplicate_it() {
    let rig = QuestionRig::new(two_field_question_script()).await;
    let submitted = rig.send("history-submit").await;
    let turn_id = submitted.data["turn_id"]
        .as_str()
        .expect("turn id")
        .to_owned();
    let approval = rig.wait_for_pending().await;

    let response = rig
        .submit(
            "history-answer",
            Command::ApprovalRespond {
                thread_id: rig.tid.clone(),
                approval_id: approval.approval_id.clone(),
                decision: answered_with_answers(&["option-b", "option-d"]),
                client_id: Some("web-ui".to_owned()),
            },
        )
        .await;
    assert_eq!(
        response.status,
        CommandStatus::Accepted,
        "{:?}",
        response.data
    );

    // The command returns only after its transaction commits, so an immediate read shows the
    // approval resolution and the history activity landing together.
    let stored = rig
        .storage
        .get_approval(&approval.approval_id)
        .await
        .expect("approval lookup")
        .expect("approval exists");
    assert_eq!(stored.status, ApprovalStatus::Answered);

    let activities = user_question_activities(&rig.storage, &rig.tid).await;
    assert_eq!(
        activities.len(),
        1,
        "one resolved question must commit exactly one history activity: {activities:?}"
    );
    let activity = &activities[0];
    assert_eq!(activity["thread_id"], json!(rig.tid.clone()));
    assert_eq!(activity["turn_id"], json!(turn_id.clone()));
    let activity_id = activity["activity_id"]
        .as_str()
        .expect("a committed history activity carries an id");
    assert!(!activity_id.is_empty());
    assert_ne!(activity_id, approval.approval_id);
    assert_eq!(
        activity["payload"]["answers"],
        json!(["option-b", "option-d"]),
        "the history activity must carry the submitted answers in order"
    );
    let payload = activity["payload"].to_string();
    assert!(
        payload.contains("zeta") && payload.contains("alpha"),
        "the history activity must carry both questions: {payload}"
    );
    assert!(
        payload.contains("Which branch?") && payload.contains("Which reviewer?"),
        "the history activity must carry the question text: {payload}"
    );
    assert!(
        !payload.contains("draft"),
        "the history activity must not carry unresolved draft text: {payload}"
    );

    // A replay from another connected client is already accepted and writes nothing.
    let replay = rig
        .submit(
            "history-answer-replay",
            Command::ApprovalRespond {
                thread_id: rig.tid.clone(),
                approval_id: approval.approval_id.clone(),
                decision: answered_with_answers(&["option-b", "option-d"]),
                client_id: Some("other-ui".to_owned()),
            },
        )
        .await;
    assert_eq!(
        replay.status,
        CommandStatus::AlreadyAccepted,
        "{:?}",
        replay.data
    );
    assert_eq!(
        user_question_activities(&rig.storage, &rig.tid).await.len(),
        1,
        "a replayed decision must not duplicate the history activity"
    );

    let provider = rig.provider.clone();
    assert!(
        wait_until(move || {
            let provider = provider.clone();
            async move { provider.user_input_answers().len() == 1 }
        })
        .await,
        "a replay must not send a second provider answer"
    );
    assert_eq!(rig.provider.user_input_answers().len(), 1);
    rig.wait_for_completion(&turn_id).await;
    rig.handle.shutdown().await;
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
        WorkspaceWatcherPort, WorktreeCheckout, WorktreeMergeOutcome, WorktreeMergeRequest,
        WorktreeRequest,
    };
    use braid_core::runtime::RuntimePorts;
    use braid_core::runtime::event_bus::thread_stream_id;
    use braid_core::storage::ActionApprovalRecord;
    use braid_protocol::domain::{
        ActionApprovalStatus, PromoteDispatchOutcome, PromoteToSteerResult, QueueReorderResult,
        RestoreMode, Turn, WorkspaceCleanResult, WorkspaceKind, WorkspaceMergeResult,
        WorkspaceMode, WorkspaceStatus,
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
        worktrees: Vec<WorktreeRequest>,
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
        b2: Arc<Mutex<B2Calls>>,
        b2_behavior: Arc<Mutex<B2Behavior>>,
        b2_storage: Arc<Mutex<Option<Storage>>>,
    }

    impl FakePorts {
        fn set_merge(&self, behavior: MergeBehavior) {
            *self.merge_behavior.lock().unwrap() = behavior;
        }
        fn set_remove(&self, behavior: RemoveBehavior) {
            *self.remove_behavior.lock().unwrap() = behavior;
        }
        fn set_running(&self, workspace_id: &str) {
            self.calls
                .lock()
                .unwrap()
                .running
                .insert(workspace_id.to_owned());
        }
        fn set_exited(&self, workspace_id: &str) {
            self.calls
                .lock()
                .unwrap()
                .exited
                .insert(workspace_id.to_owned());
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
            self.calls.lock().unwrap().worktrees.push(request.clone());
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
                MergeBehavior::Conflict => Err(PortError::new(
                    ErrorCode::WorktreeConflict,
                    "merge conflict",
                )),
                MergeBehavior::NotFound => Err(PortError::not_found("missing branch")),
                MergeBehavior::InvalidState => Err(PortError::invalid_state("wrong main checkout")),
            }
        }

        async fn create_checkpoint(
            &self,
            request: CheckpointRequest,
        ) -> Result<braid_core::ports::CheckpointSnapshot, PortError> {
            self.b2.lock().unwrap().created.push(request);
            Ok(braid_core::ports::CheckpointSnapshot {
                git_ref: "refs/braid/checkpoints/test".to_owned(),
                commit_sha: "checkpoint-sha".to_owned(),
                skipped_files: self.b2_behavior.lock().unwrap().skipped.clone(),
            })
        }

        async fn restore_checkpoint(
            &self,
            request: CheckpointRestoreRequest,
        ) -> Result<CheckpointRestoreOutcome, PortError> {
            self.b2.lock().unwrap().restored.push(request);
            Ok(self
                .b2_behavior
                .lock()
                .unwrap()
                .restore_outcome
                .clone()
                .unwrap_or_default())
        }

        async fn delete_checkpoint(&self, request: CheckpointDeletion) -> Result<(), PortError> {
            if self.b2_behavior.lock().unwrap().delete_fails {
                return Err(PortError::new(
                    ErrorCode::Internal,
                    "checkpoint ref deletion failed",
                ));
            }
            let checkpoint_id = request
                .git_ref
                .rsplit('/')
                .next()
                .unwrap_or_default()
                .to_owned();
            let maybe_storage = self.b2_storage.lock().unwrap().clone();
            let row_present = match maybe_storage {
                Some(storage) => storage
                    .get_checkpoint(&checkpoint_id)
                    .await
                    .ok()
                    .flatten()
                    .is_some(),
                None => true,
            };
            self.b2.lock().unwrap().deleted.push((request, row_present));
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
            self.calls
                .lock()
                .unwrap()
                .unwatched
                .push(workspace_id.to_owned());
            Ok(())
        }

        async fn touch(&self, workspace_id: &str) -> Result<(), PortError> {
            self.calls
                .lock()
                .unwrap()
                .touched
                .push(workspace_id.to_owned());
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
            self.calls
                .lock()
                .unwrap()
                .closed
                .push(session_id.to_owned());
            Ok(())
        }

        async fn has_running_pty(&self, workspace_id: &str) -> Result<bool, PortError> {
            Ok(self.calls.lock().unwrap().running.contains(workspace_id))
        }

        async fn purge_exited_for_workspace(&self, workspace_id: &str) -> Result<(), PortError> {
            self.calls
                .lock()
                .unwrap()
                .purged
                .push(workspace_id.to_owned());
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
                    ..RuntimePorts::default()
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

    // Test fixture mirrors the persisted turn-row columns; bundling them would churn dozens of call sites.
    #[allow(clippy::too_many_arguments)]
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
            .insert_attachment(
                id,
                Some(thread_id),
                &sha,
                "note.txt",
                "text/plain",
                15,
                now_ms(),
            )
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

    // REQ-001 / AC-001: the orchestrator passes the persisted thread id and raw title to Git and
    // stores the branch the Git port actually returned.
    #[tokio::test]
    async fn b1_worktree_thread_create_passes_thread_id_title_and_persists_branch() {
        let dir = tempfile::tempdir().expect("temp dir");
        let root = dir.path().join("repo-root");
        std::fs::create_dir_all(&root).expect("usable project root");
        let storage = open_storage(dir.path()).await;
        let provider = Arc::new(MockProvider::new("codex", caps(true, true, true)));
        let registry: Arc<dyn ProviderRegistry> = Arc::new(MockRegistry::new(vec![provider]));
        let ports = Arc::new(FakePorts::default());
        let handle = Runtime::spawn_with_ports(
            storage.clone(),
            registry,
            BlobStore::new(dir.path().join("blobs")),
            RuntimeConfig::default(),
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
                "create-worktree-thread",
                Command::ThreadCreate(ThreadCreateParams {
                    project_id: pid.clone(),
                    title: "Review the branch".to_owned(),
                    provider: "codex".to_owned(),
                    model: "model-a".to_owned(),
                    reasoning_effort: None,
                    permission_mode: PermissionMode::Supervised,
                    interaction_mode: InteractionMode::Normal,
                    workspace_mode: Some(WorkspaceMode::Worktree),
                }),
            ))
            .await
            .expect("submit thread create");
        assert_eq!(response.status, CommandStatus::Accepted, "{response:?}");
        let tid = response.data["thread_id"]
            .as_str()
            .expect("thread id")
            .to_owned();
        let created = ports.calls().worktrees;
        assert_eq!(created.len(), 1, "exactly one worktree must be requested");
        assert_eq!(
            created[0].thread_id, tid,
            "the Git port receives the persisted thread id"
        );
        assert_eq!(
            created[0].branch_prefix, "Review the branch",
            "the Git port receives the raw title without a braid/ prefix or short id"
        );
        let thread = storage
            .get_thread(&tid)
            .await
            .expect("thread")
            .expect("persisted thread");
        let workspace = storage
            .get_workspace(&thread.workspace_id)
            .await
            .expect("workspace")
            .expect("persisted workspace");
        assert_eq!(
            workspace.branch_name, "Review the branch",
            "the composed path persists exactly the branch returned by the Git port"
        );
        handle.shutdown().await;
    }

    // REQ-009 / AC-016: project_delete removes only Braid rows, emits a host-wide summary,
    // closes every project thread provider session, cancels pending Quick Action approvals,
    // and leaves no mutation on hidden, busy, running-pty, or unknown projects.
    #[tokio::test]
    async fn b1_project_delete_happy_path_emits_summary_and_cleans_project_state() {
        let rig = PortsRig::new(caps(true, true, true), None).await;
        let mut events = rig.handle.events();
        let tid2 = "thread-delete-project-second".to_owned();
        add_thread(&rig.storage, &rig.pid, &rig.wt_ws, &tid2).await;
        add_approval(&rig.storage, "approval-main", &rig.pid, &rig.main_ws).await;
        add_approval(&rig.storage, "approval-wt", &rig.pid, &rig.wt_ws).await;
        insert_turn(
            &rig.storage,
            &rig.tid,
            "turn-project-done",
            1,
            TurnStatus::Completed,
            None,
            None,
            "done",
            &[],
        )
        .await;
        insert_turn(
            &rig.storage,
            &tid2,
            "turn-project-queued",
            1,
            TurnStatus::Completed,
            Some(1),
            None,
            "queued",
            &[],
        )
        .await;
        let session_a = "session-project-a";
        let session_b = "session-project-b";
        for (tid, session) in [(&rig.tid, session_a), (&tid2, session_b)] {
            sqlx::query("UPDATE proj_threads SET provider_session_id = ? WHERE thread_id = ?")
                .bind(session)
                .bind(tid)
                .execute(rig.storage.write_pool())
                .await
                .expect("set provider session");
        }

        let response = rig
            .submit(
                "project-delete-ok",
                Command::ProjectDelete {
                    project_id: rig.pid.clone(),
                },
            )
            .await;
        assert_eq!(response.status, CommandStatus::Accepted, "{response:?}");

        let deleted = recv_event(&mut events, |event| {
            matches!(
                &event.event,
                ServerEvent::ProjectDeleted { project_id } if project_id == &rig.pid
            )
        })
        .await;
        assert!(
            deleted.stream_id.starts_with("thread:"),
            "ProjectDeleted must still be broadcast on an event stream: {}",
            deleted.stream_id
        );

        let mut cancelled = Vec::new();
        for _ in 0..20 {
            if cancelled.len() == 2 {
                break;
            }
            if let Ok(Ok(event)) =
                tokio::time::timeout(Duration::from_millis(50), events.recv()).await
                && let ServerEvent::ActionApprovalResolved { approval, .. } = event.event
            {
                assert_eq!(
                    approval.status,
                    ActionApprovalStatus::Cancelled,
                    "a cancelled project approval must carry Cancelled in its summary event"
                );
                cancelled.push(approval.approval_id);
            }
        }
        cancelled.sort();
        assert_eq!(
            cancelled,
            vec!["approval-main".to_owned(), "approval-wt".to_owned()],
            "every project pending Quick Action approval must be cancelled"
        );

        let closed = rig.provider.close_session_calls();
        assert!(closed.contains(&session_a.to_owned()));
        assert!(closed.contains(&session_b.to_owned()));

        assert!(
            rig.storage
                .get_project(&rig.pid)
                .await
                .expect("get project")
                .is_none(),
            "project row must be removed"
        );
        assert!(
            rig.storage
                .list_workspaces(&rig.pid)
                .await
                .expect("list workspaces")
                .is_empty(),
            "workspace rows must be removed"
        );
        for tid in [&rig.tid, &tid2] {
            assert!(
                rig.storage
                    .get_thread(tid)
                    .await
                    .expect("get thread")
                    .is_none(),
                "project thread {tid} must be removed"
            );
        }
        assert_eq!(
            rig.storage
                .read_scalar_i64(&format!(
                    "SELECT COUNT(*) FROM proj_turns WHERE thread_id IN ({}, {})",
                    sql_text(&rig.tid),
                    sql_text(&tid2)
                ))
                .await
                .expect("turn count"),
            0,
            "project turns are removed"
        );
        assert_eq!(
            rig.storage
                .read_scalar_i64(&format!(
                    "SELECT COUNT(*) FROM proj_action_approvals WHERE project_id = {}",
                    sql_text(&rig.pid)
                ))
                .await
                .expect("action approval count"),
            0,
            "project Quick Action approval rows must be removed"
        );
        rig.handle.shutdown().await;
    }

    fn sql_text(value: &str) -> String {
        format!("'{}'", value.replace('\'', "''"))
    }

    // REQ-009 / AC-016: queued work is not deletable project state; a project whose thread owns a
    // queued turn must reject project_delete with invalid_state and keep its project and thread.
    #[tokio::test]
    async fn b1_project_delete_rejects_queued_work_without_mutation() {
        let rig = PortsRig::new(caps(true, true, true), None).await;
        insert_turn(
            &rig.storage,
            &rig.tid,
            "turn-project-queued-only",
            1,
            TurnStatus::Queued,
            Some(1),
            None,
            "queued work",
            &[],
        )
        .await;

        let response = rig
            .submit(
                "project-delete-queued",
                Command::ProjectDelete {
                    project_id: rig.pid.clone(),
                },
            )
            .await;
        assert_code(&response, ErrorCode::InvalidState);
        assert!(
            rig.storage
                .get_project(&rig.pid)
                .await
                .expect("get project")
                .is_some(),
            "queued-work rejection must keep the project row"
        );
        assert!(
            rig.storage
                .get_thread(&rig.tid)
                .await
                .expect("get thread")
                .is_some(),
            "queued-work rejection must keep the thread row"
        );
        rig.handle.shutdown().await;
    }

    #[tokio::test]
    async fn b1_project_delete_rejects_hidden_active_running_pty_and_unknown_without_mutation() {
        let rig = PortsRig::new(caps(true, true, true), Some(gated_hold())).await;
        let hidden_pid = NO_PROJECT_ID.to_owned();
        rig.storage
            .execute_write(
                "INSERT OR IGNORE INTO proj_projects \
                 (project_id, name, root_path, default_branch, created_at, updated_at, hidden) \
                 VALUES ('no-project', 'No Project', '/tmp/no-project', 'main', 0, 0, 1)",
            )
            .await
            .expect("insert hidden project");

        let hidden_resp = rig
            .submit(
                "project-delete-hidden",
                Command::ProjectDelete {
                    project_id: hidden_pid.clone(),
                },
            )
            .await;
        assert_code(&hidden_resp, ErrorCode::InvalidState);
        assert!(
            rig.storage
                .get_project(&hidden_pid)
                .await
                .expect("hidden project")
                .is_some(),
            "hidden no-project must remain"
        );

        let active = rig
            .submit(
                "project-delete-active-msg",
                Command::MessageSubmit(MessageSubmitParams {
                    thread_id: rig.tid.clone(),
                    message: UserMessage {
                        text: "hold".to_owned(),
                        attachments: vec![],
                    },
                    dispatch_mode: DispatchMode::StartImmediately,
                    delivery_intent: DeliveryIntent::Explicit,
                    provider: None,
                    model: None,
                    reasoning_effort: None,
                    permission_mode: None,
                    interaction_mode: None,
                }),
            )
            .await;
        let turn_id = active.data["turn_id"].as_str().expect("turn id").to_owned();
        rig.provider.release_start();
        assert!(wait_status(&rig.storage, &turn_id, TurnStatus::Running).await);

        rig.ports.set_running(&rig.wt_ws);
        let running_resp = rig
            .submit(
                "project-delete-running",
                Command::ProjectDelete {
                    project_id: rig.pid.clone(),
                },
            )
            .await;
        assert_code(&running_resp, ErrorCode::InvalidState);
        assert!(
            rig.storage
                .get_project(&rig.pid)
                .await
                .expect("project exists")
                .is_some(),
            "running-pty rejection must not mutate project"
        );
        rig.ports.calls.lock().unwrap().running.remove(&rig.wt_ws);

        let active_resp = rig
            .submit(
                "project-delete-busy",
                Command::ProjectDelete {
                    project_id: rig.pid.clone(),
                },
            )
            .await;
        assert_code(&active_resp, ErrorCode::InvalidState);
        assert!(
            rig.storage
                .get_thread(&rig.tid)
                .await
                .expect("thread exists")
                .is_some(),
            "active-turn rejection must not mutate project threads"
        );

        let unknown = rig
            .submit(
                "project-delete-missing",
                Command::ProjectDelete {
                    project_id: "missing-project".to_owned(),
                },
            )
            .await;
        assert_code(&unknown, ErrorCode::NotFound);
        rig.handle.shutdown().await;
    }
    #[tokio::test]
    async fn b1_provider_receives_resolved_attachments_on_start_and_promoted_steer() {
        let rig = PortsRig::new(caps(true, true, true), Some(gated_hold())).await;
        add_attachment(&rig, &rig.tid, "start-att").await;
        let first = rig
            .submit(
                "att-start",
                Command::MessageSubmit(MessageSubmitParams {
                    thread_id: rig.tid.clone(),
                    message: UserMessage {
                        text: "start".to_owned(),
                        attachments: vec!["start-att".to_owned()],
                    },
                    dispatch_mode: DispatchMode::StartImmediately,
                    delivery_intent: DeliveryIntent::Auto,
                    provider: None,
                    model: None,
                    reasoning_effort: None,
                    permission_mode: None,
                    interaction_mode: None,
                }),
            )
            .await;
        let first_id = first.data["turn_id"].as_str().expect("turn id").to_owned();
        rig.provider.release_start();
        assert!(wait_status(&rig.storage, &first_id, TurnStatus::Running).await);
        assert!(
            wait_until(|| {
                let provider = rig.provider.clone();
                async move { !provider.contexts().is_empty() }
            })
            .await,
            "the provider must be started"
        );
        let context = rig
            .provider
            .contexts()
            .into_iter()
            .find(|context| context.turn_id == first_id)
            .expect("start context");
        assert_eq!(
            context.resolved_attachments.len(),
            1,
            "start forwards the attachment"
        );
        let started = &context.resolved_attachments[0];
        assert_eq!(started.filename, "note.txt");
        assert_eq!(started.mime_type, "text/plain");
        assert!(started.path.exists(), "the resolved blob is readable");

        insert_turn(
            &rig.storage,
            &rig.tid,
            "att-queued",
            2,
            TurnStatus::Queued,
            Some(1),
            None,
            "queued",
            &[],
        )
        .await;
        add_attachment(&rig, &rig.tid, "steer-att").await;
        sqlx::query("UPDATE proj_turns SET user_message_json = ? WHERE turn_id = 'att-queued'")
            .bind(
                serde_json::to_string(&UserMessage {
                    text: "queued".to_owned(),
                    attachments: vec!["steer-att".to_owned()],
                })
                .expect("json"),
            )
            .execute(rig.storage.write_pool())
            .await
            .expect("attach to queued turn");
        set_queue_held(&rig.storage, &rig.tid, true).await;
        let promoted = rig
            .submit(
                "att-promote",
                Command::QueuedTurnPromoteToSteer {
                    thread_id: rig.tid.clone(),
                    turn_id: "att-queued".to_owned(),
                },
            )
            .await;
        assert_eq!(promoted.status, CommandStatus::Accepted, "{promoted:?}");
        let steer = rig
            .provider
            .steer_inputs()
            .into_iter()
            .find(|input| input.text == "queued")
            .expect("steer input");
        assert_eq!(
            steer.resolved_attachments.len(),
            1,
            "steer forwards the attachment"
        );
        assert_eq!(steer.resolved_attachments[0].filename, "note.txt");
        assert_eq!(steer.resolved_attachments[0].mime_type, "text/plain");
        assert!(
            steer.resolved_attachments[0].path.exists(),
            "the steered blob is readable"
        );
        rig.handle.shutdown().await;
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
        assert!(
            rig.ports.calls().merged.is_empty(),
            "no Git merge may run for rejected requests"
        );
        rig.handle.shutdown().await;
    }

    // REQ-001 / AC-002: active or queued turns on either source worktree or main block a merge.
    #[tokio::test]
    async fn b1_merge_rejects_active_and_queued_turns_on_source_and_main() {
        let rig = PortsRig::new(caps(true, true, true), None).await;
        let wt_tid = "thread-worktree";
        add_thread(&rig.storage, &rig.pid, &rig.wt_ws, wt_tid).await;
        insert_turn(
            &rig.storage,
            wt_tid,
            "turn-source-active",
            1,
            TurnStatus::Preparing,
            None,
            None,
            "source",
            &[],
        )
        .await;
        assert_code(
            &rig.submit("m-source-active", rig.merge(None)).await,
            ErrorCode::InvalidState,
        );

        set_turn_status(&rig.storage, "turn-source-active", TurnStatus::Completed).await;
        insert_turn(
            &rig.storage,
            &rig.tid,
            "turn-main-active",
            1,
            TurnStatus::Running,
            None,
            None,
            "main",
            &[],
        )
        .await;
        assert_code(
            &rig.submit("m-main-active", rig.merge(None)).await,
            ErrorCode::InvalidState,
        );

        set_turn_status(&rig.storage, "turn-main-active", TurnStatus::Completed).await;
        insert_turn(
            &rig.storage,
            &rig.tid,
            "turn-main-queued",
            2,
            TurnStatus::Queued,
            Some(1),
            None,
            "main queued",
            &[],
        )
        .await;
        assert_code(
            &rig.submit("m-main-queued", rig.merge(None)).await,
            ErrorCode::InvalidState,
        );

        set_turn_status(&rig.storage, "turn-main-queued", TurnStatus::Completed).await;
        insert_turn(
            &rig.storage,
            wt_tid,
            "turn-source-queued",
            2,
            TurnStatus::Queued,
            Some(1),
            None,
            "source queued",
            &[],
        )
        .await;
        assert_code(
            &rig.submit("m-source-queued", rig.merge(None)).await,
            ErrorCode::InvalidState,
        );
        assert!(rig.ports.calls().merged.is_empty());
        rig.handle.shutdown().await;
    }

    // REQ-001 / AC-002: a dirty source and anti-injection target branch names are rejected.
    #[tokio::test]
    async fn b1_merge_rejects_dirty_source_and_invalid_target_branch_names() {
        let rig = PortsRig::new(caps(true, true, true), None).await;
        rig.ports.set_merge(MergeBehavior::Dirty);
        assert_code(
            &rig.submit("m-dirty", rig.merge(Some("main"))).await,
            ErrorCode::DirtyWorktree,
        );
        let merge_calls_after_dirty = rig.ports.calls().merged.len();
        assert_eq!(
            merge_calls_after_dirty, 1,
            "dirty source must reach the Git merge port"
        );
        rig.ports.set_merge(MergeBehavior::Success);

        for (index, branch) in ["", "-bad", "bad\nname", "a..b", "a\0b"]
            .into_iter()
            .enumerate()
        {
            let response = rig
                .submit(&format!("m-bad-{index}"), rig.merge(Some(branch)))
                .await;
            assert_code(&response, ErrorCode::ValidationFailed);
        }
        assert_eq!(
            rig.ports.calls().merged.len(),
            merge_calls_after_dirty,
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
            rig.ports
                .calls()
                .merged
                .iter()
                .any(|request| request.merge_target_branch == "release")
        );
        let stored = rig
            .storage
            .list_workspaces(&rig.pid)
            .await
            .expect("workspaces");
        assert_eq!(
            stored
                .iter()
                .find(|ws| ws.workspace_id == rig.wt_ws)
                .expect("source")
                .status,
            WorkspaceStatus::Active
        );
        let envelope = recv_event(&mut events, |event| {
            matches!(event.event, ServerEvent::WorkspaceUpdated { .. })
        })
        .await;
        assert!(
            matches!(envelope.event, ServerEvent::WorkspaceUpdated { workspace } if workspace.workspace_id == rig.wt_ws)
        );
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
        assert_code(
            &rig.submit("c-cleaned", rig.clean(false)).await,
            ErrorCode::InvalidState,
        );
        set_workspace_status(&rig.storage, &rig.wt_ws, WorkspaceStatus::Active).await;

        let wt_tid = "thread-worktree";
        add_thread(&rig.storage, &rig.pid, &rig.wt_ws, wt_tid).await;
        insert_turn(
            &rig.storage,
            wt_tid,
            "c-active",
            1,
            TurnStatus::WaitingApproval,
            None,
            None,
            "active",
            &[],
        )
        .await;
        assert_code(
            &rig.submit("c-active-turn", rig.clean(false)).await,
            ErrorCode::InvalidState,
        );
        set_turn_status(&rig.storage, "c-active", TurnStatus::Completed).await;
        insert_turn(
            &rig.storage,
            wt_tid,
            "c-queued",
            2,
            TurnStatus::Queued,
            Some(1),
            None,
            "queued",
            &[],
        )
        .await;
        assert_code(
            &rig.submit("c-queued-turn", rig.clean(false)).await,
            ErrorCode::InvalidState,
        );
        set_turn_status(&rig.storage, "c-queued", TurnStatus::Completed).await;

        rig.ports.set_running(&rig.wt_ws);
        assert_code(
            &rig.submit("c-running-pty", rig.clean(false)).await,
            ErrorCode::InvalidState,
        );
        assert!(rig.ports.calls().removed.is_empty());
        rig.handle.shutdown().await;
    }

    // REQ-001 / AC-002: dirty trees need force, while an exited replay buffer never blocks clean.
    #[tokio::test]
    async fn b1_clean_requires_force_and_exited_pty_does_not_block() {
        let rig = PortsRig::new(caps(true, true, true), None).await;
        rig.ports.set_remove(RemoveBehavior::Dirty);
        assert_code(
            &rig.submit("c-dirty", rig.clean(false)).await,
            ErrorCode::DirtyWorktree,
        );
        let stored = rig
            .storage
            .list_workspaces(&rig.pid)
            .await
            .expect("workspaces");
        assert_eq!(
            stored
                .iter()
                .find(|ws| ws.workspace_id == rig.wt_ws)
                .expect("worktree")
                .status,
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
            &rig.storage,
            wt_tid,
            "c-history",
            1,
            TurnStatus::Completed,
            None,
            None,
            "history",
            &[],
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
        assert!(
            result
                .cancelled_approval_ids
                .contains(&"approval-a".to_owned())
        );
        assert!(
            result
                .cancelled_approval_ids
                .contains(&"approval-b".to_owned())
        );

        let calls = rig.ports.calls();
        assert!(calls.unwatched.contains(&rig.wt_ws));
        assert!(calls.purged.contains(&rig.wt_ws));
        assert!(
            calls
                .removed
                .iter()
                .any(|(project, _, force)| project == &rig.pid && !force)
        );
        assert!(calls.spawned.is_empty() && calls.closed.is_empty());
        assert!(
            rig.storage
                .get_action_approval("approval-a")
                .await
                .expect("approval")
                .expect("exists")
                .status
                == ActionApprovalStatus::Cancelled
        );
        assert!(
            rig.storage
                .get_action_approval("approval-other")
                .await
                .expect("approval")
                .expect("exists")
                .status
                == ActionApprovalStatus::Pending
        );
        assert!(
            rig.storage
                .get_thread(wt_tid)
                .await
                .expect("thread")
                .is_some()
        );
        assert!(
            rig.storage
                .get_turn("c-history")
                .await
                .expect("turn")
                .is_some()
        );

        let updated = recv_event(&mut events, |event| {
            matches!(event.event, ServerEvent::WorkspaceUpdated { .. })
        })
        .await;
        assert!(
            matches!(updated.event, ServerEvent::WorkspaceUpdated { workspace } if workspace.status == WorkspaceStatus::Cleaned)
        );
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
            &rig.storage,
            wt_tid,
            "g-queued",
            1,
            TurnStatus::Queued,
            Some(1),
            None,
            "queued",
            &[],
        )
        .await;
        insert_turn(
            &rig.storage,
            wt_tid,
            "g-done",
            2,
            TurnStatus::Completed,
            None,
            None,
            "done",
            &[],
        )
        .await;
        set_workspace_status(&rig.storage, &rig.wt_ws, WorkspaceStatus::Archived).await;

        let submit = |id: &'static str, command: Command| rig.submit(id, command);
        assert_code(
            &submit(
                "g-message",
                Command::MessageSubmit(MessageSubmitParams {
                    thread_id: wt_tid.to_owned(),
                    message: UserMessage {
                        text: "blocked".to_owned(),
                        attachments: vec![],
                    },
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
            &submit(
                "g-resume",
                Command::QueueResume {
                    thread_id: wt_tid.to_owned(),
                },
            )
            .await,
            ErrorCode::InvalidState,
        );
        assert_code(
            &submit(
                "g-edit",
                Command::QueuedTurnEdit {
                    thread_id: wt_tid.to_owned(),
                    turn_id: "g-queued".to_owned(),
                    message: UserMessage {
                        text: "blocked".to_owned(),
                        attachments: vec![],
                    },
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
        assert!(
            rig.ports.calls().spawned.is_empty(),
            "guardrail must run before any PTY spawn"
        );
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
        let before = rig
            .storage
            .read_scalar_i64("SELECT COUNT(*) FROM events")
            .await
            .expect("count");

        rig.handle
            .bus()
            .publish_workspace_files_changed(&rig.wt_ws, &[thread_a.to_owned()]);

        let envelope = recv_event(&mut subscription_a.rx, |event| {
            matches!(event.event, ServerEvent::WorkspaceFilesChanged { .. })
        })
        .await;
        assert_eq!(envelope.seq, 0);
        assert_eq!(envelope.stream_id, thread_stream_id(thread_a));
        assert!(
            matches!(&envelope.event, ServerEvent::WorkspaceFilesChanged { workspace_id } if workspace_id == &rig.wt_ws)
        );
        assert!(subscription_a.should_deliver(&envelope));
        if let Ok(frame) = subscription_b.rx.try_recv() {
            assert!(
                !subscription_b.should_deliver(&frame),
                "unrelated thread must reject the shared frame"
            );
            if matches!(&frame.event, ServerEvent::WorkspaceFilesChanged { .. }) {
                assert_eq!(
                    frame.stream_id,
                    thread_stream_id(thread_a),
                    "shared frame belongs to A"
                );
            }
        }
        let after = rig
            .storage
            .read_scalar_i64("SELECT COUNT(*) FROM events")
            .await
            .expect("count");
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
            &rig.storage,
            &rig.tid,
            "e-queued",
            1,
            TurnStatus::Queued,
            Some(1),
            None,
            "old",
            &[],
        )
        .await;
        insert_turn(
            &rig.storage,
            &rig.tid,
            "e-staged",
            2,
            TurnStatus::Queued,
            Some(2),
            Some("e-queued"),
            "staged",
            &[],
        )
        .await;
        insert_turn(
            &rig.storage,
            &rig.tid,
            "e-done",
            3,
            TurnStatus::Completed,
            None,
            None,
            "done",
            &[],
        )
        .await;
        add_attachment(&rig, &rig.tid, "att-own").await;
        add_attachment(&rig, other_tid, "att-foreign").await;

        let response = rig
            .edit("e-ok", "e-queued", "new text", vec!["att-own".to_owned()])
            .await;
        assert_eq!(response.status, CommandStatus::Accepted);
        let turn: Turn = serde_json::from_value(response.data).expect("turn DTO");
        assert_eq!(turn.user_message.text, "new text");
        assert_eq!(turn.user_message.attachments, vec!["att-own".to_owned()]);
        assert_eq!(turn.status, TurnStatus::Queued);
        assert_code(
            &rig.edit("e-empty", "e-queued", "   ", vec![]).await,
            ErrorCode::ValidationFailed,
        );
        assert_eq!(
            rig.edit("e-non-queued", "e-done", "text", vec![])
                .await
                .status,
            CommandStatus::Rejected
        );
        assert_code(
            &rig.edit("e-staged", "e-staged", "text", vec![]).await,
            ErrorCode::InvalidState,
        );
        assert_code(
            &rig.edit(
                "e-foreign",
                "e-queued",
                "text",
                vec!["att-foreign".to_owned()],
            )
            .await,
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
                &rig.storage,
                &rig.tid,
                name,
                index as i64 + 1,
                TurnStatus::Queued,
                Some(index as u32 + 1),
                None,
                name,
                &[],
            )
            .await;
        }
        insert_turn(
            &rig.storage,
            &rig.tid,
            "r-staged",
            4,
            TurnStatus::Queued,
            Some(4),
            Some("r-1"),
            "staged",
            &[],
        )
        .await;
        insert_turn(
            &rig.storage,
            &rig.tid,
            "r-done",
            5,
            TurnStatus::Completed,
            None,
            None,
            "done",
            &[],
        )
        .await;
        let response = rig
            .reorder(
                "r-ok",
                vec!["r-3".to_owned(), "r-1".to_owned(), "r-2".to_owned()],
            )
            .await;
        assert_eq!(response.status, CommandStatus::Accepted);
        let result: QueueReorderResult =
            serde_json::from_value(response.data).expect("reorder result DTO");
        assert_eq!(result.thread_id, rig.tid);
        assert_eq!(
            result
                .queued_turns
                .iter()
                .map(|turn| turn.turn_id.as_str())
                .collect::<Vec<_>>(),
            vec!["r-3", "r-1", "r-2"]
        );
        assert_eq!(
            result
                .queued_turns
                .iter()
                .map(|turn| turn.queue_position)
                .collect::<Vec<_>>(),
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
            let response = rig
                .reorder(
                    &format!("r-bad-{index}"),
                    ids.into_iter().map(str::to_owned).collect(),
                )
                .await;
            assert_eq!(
                response.status,
                CommandStatus::Rejected,
                "bad set: {response:?}"
            );
        }
        rig.handle.shutdown().await;
    }

    // REQ-009 / AC-016: promotion rejects non-queued and staged turns before dispatch.
    #[tokio::test]
    async fn b1_promote_rejects_non_queued_and_staged_turns() {
        let rig = PortsRig::new(caps(true, true, true), None).await;
        insert_turn(
            &rig.storage,
            &rig.tid,
            "p-staged",
            1,
            TurnStatus::Queued,
            Some(1),
            Some("anchor"),
            "staged",
            &[],
        )
        .await;
        insert_turn(
            &rig.storage,
            &rig.tid,
            "p-done",
            2,
            TurnStatus::Completed,
            None,
            None,
            "done",
            &[],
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
                &rig.storage,
                &rig.tid,
                name,
                index as i64 + 2,
                TurnStatus::Queued,
                Some(index as u32 + 1),
                None,
                name,
                &[],
            )
            .await;
        }
        add_attachment(&rig, &rig.tid, "p-att").await;
        sqlx::query("UPDATE proj_turns SET user_message_json = ? WHERE turn_id = 'p-q2'")
            .bind(
                serde_json::to_string(&UserMessage {
                    text: "p-q2".to_owned(),
                    attachments: vec!["p-att".to_owned()],
                })
                .expect("json"),
            )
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
        let steer = rig
            .provider
            .steer_inputs()
            .into_iter()
            .find(|input| input.text == "p-q2")
            .expect("steered text");
        assert!(steer.attachments.contains(&"p-att".to_owned()));
        assert_eq!(
            rig.storage
                .get_turn("p-q1")
                .await
                .expect("turn")
                .expect("exists")
                .queue_position,
            Some(1)
        );
        assert_eq!(
            rig.storage
                .get_turn("p-q3")
                .await
                .expect("turn")
                .expect("exists")
                .queue_position,
            Some(2)
        );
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
        assert!(wait_status(&rig.storage, &first_id, TurnStatus::Preparing).await);
        insert_turn(
            &rig.storage,
            &rig.tid,
            "s-q1",
            2,
            TurnStatus::Queued,
            Some(1),
            None,
            "s-q1",
            &[],
        )
        .await;
        insert_turn(
            &rig.storage,
            &rig.tid,
            "s-q2",
            3,
            TurnStatus::Queued,
            Some(2),
            None,
            "s-q2",
            &[],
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
        let staged = rig
            .storage
            .get_turn("s-q1")
            .await
            .expect("turn")
            .expect("exists");
        assert_eq!(staged.queue_position, None);
        assert_eq!(
            staged.steer_when_ready_turn_id.as_deref(),
            Some(first_id.as_str())
        );
        assert_eq!(
            rig.storage
                .get_turn("s-q2")
                .await
                .expect("turn")
                .expect("exists")
                .queue_position,
            Some(1)
        );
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
        insert_turn(
            &rig.storage,
            &rig.tid,
            "r-q1",
            2,
            TurnStatus::Queued,
            Some(1),
            None,
            "r-q1",
            &[],
        )
        .await;
        insert_turn(
            &rig.storage,
            &rig.tid,
            "r-q2",
            3,
            TurnStatus::Queued,
            Some(2),
            None,
            "r-q2",
            &[],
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
        let promoted: Turn = rig
            .storage
            .get_turn("r-q1")
            .await
            .expect("turn")
            .expect("exists");
        assert_ne!(
            promoted.status,
            TurnStatus::Queued,
            "the promoted turn must leave the queued state after restart dispatch"
        );
        assert_eq!(
            promoted.queue_position, None,
            "the promoted turn must have no queue position after restart dispatch"
        );
        assert_eq!(
            rig.storage
                .get_turn("r-q2")
                .await
                .expect("turn")
                .expect("exists")
                .queue_position,
            Some(1)
        );
        rig.handle.shutdown().await;
    }

    // REQ-009 / AC-016: idle promotion starts immediately and clears a held queue.
    #[tokio::test]
    async fn b1_promote_start_immediately_clears_queue_held() {
        let rig = PortsRig::new(caps(true, true, true), None).await;
        insert_turn(
            &rig.storage,
            &rig.tid,
            "i-q1",
            1,
            TurnStatus::Queued,
            Some(1),
            None,
            "i-q1",
            &[],
        )
        .await;
        insert_turn(
            &rig.storage,
            &rig.tid,
            "i-q2",
            2,
            TurnStatus::Queued,
            Some(2),
            None,
            "i-q2",
            &[],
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
        assert!(
            !rig.storage
                .get_thread(&rig.tid)
                .await
                .expect("thread")
                .expect("exists")
                .queue_held
        );
        assert_eq!(
            rig.storage
                .get_turn("i-q2")
                .await
                .expect("turn")
                .expect("exists")
                .queue_position,
            Some(1)
        );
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
        insert_turn(
            &rig.storage,
            &rig.tid,
            "q-q1",
            2,
            TurnStatus::Queued,
            Some(1),
            None,
            "q-q1",
            &[],
        )
        .await;
        insert_turn(
            &rig.storage,
            &rig.tid,
            "q-q2",
            3,
            TurnStatus::Queued,
            Some(2),
            None,
            "q-q2",
            &[],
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
        assert_eq!(
            rig.storage
                .get_turn("q-q2")
                .await
                .expect("turn")
                .expect("exists")
                .queue_position,
            Some(2)
        );
        rig.handle.shutdown().await;
    }

    // Slice B2: checkpoints, GC, checkpoint restore and rollback undo, all driven through the
    // public command/event/outbox boundary. Persistence is seeded with the same raw-SQL helpers
    // the surrounding tests use; the fake records only observable port calls.
    use braid_core::ports::AdapterError;
    use braid_protocol::domain::{
        ActivityKind, CheckpointKind, CheckpointRestoreResult, CheckpointUndoResult,
    };

    #[derive(Clone, Default)]
    struct B2Calls {
        created: Vec<CheckpointRequest>,
        restored: Vec<CheckpointRestoreRequest>,
        deleted: Vec<(CheckpointDeletion, bool)>,
    }

    #[derive(Clone, Default)]
    struct B2Behavior {
        skipped: Vec<String>,
        restore_outcome: Option<CheckpointRestoreOutcome>,
        delete_fails: bool,
    }

    #[derive(Clone, Copy)]
    enum RewindFailure {
        Unsupported,
        RuntimeError,
    }

    struct RewindProvider {
        inner: Arc<MockProvider>,
        failure: RewindFailure,
    }

    #[async_trait]
    impl ProviderAdapter for RewindProvider {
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
            // Record the exact num_turns through the inner mock before applying the failure, so
            // the rig can audit the count without changing any production behavior.
            self.inner.rewind(session_id, num_turns).await?;
            match self.failure {
                RewindFailure::Unsupported => {
                    Err(AdapterError::Unsupported("no rewind".to_owned()))
                }
                RewindFailure::RuntimeError => Err(AdapterError::Io("rewind failed".to_owned())),
            }
        }
        async fn close_session(&self, session_id: &str) -> Result<(), AdapterError> {
            self.inner.close_session(session_id).await
        }
    }

    struct RewindRegistry {
        provider: Arc<dyn ProviderAdapter>,
    }

    impl ProviderRegistry for RewindRegistry {
        fn get(&self, provider_id: &str) -> Option<Arc<dyn ProviderAdapter>> {
            (self.provider.provider_id() == provider_id).then(|| self.provider.clone())
        }
        fn summaries(&self) -> Vec<ProviderSummary> {
            Vec::new()
        }
    }

    async fn b2_rig_with_rewind_failure(failure: RewindFailure) -> PortsRig {
        let dir = tempfile::tempdir().expect("temp dir");
        let storage = open_storage(dir.path()).await;
        let blobs = BlobStore::new(dir.path().join("blobs"));
        let inner = Arc::new(MockProvider::new("claude", caps(true, true, true)));
        let provider = Arc::new(RewindProvider {
            inner: inner.clone(),
            failure,
        });
        let registry: Arc<dyn ProviderRegistry> = Arc::new(RewindRegistry {
            provider: provider.clone() as Arc<dyn ProviderAdapter>,
        });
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
                ..RuntimePorts::default()
            },
        )
        .await
        .expect("runtime with rewind-failing provider");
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
        let tid = "b2-rewind-thread".to_owned();
        add_thread(&storage, &pid, &wt_ws, &tid).await;
        b2_set_thread_provider(&storage, &tid, "claude").await;
        PortsRig {
            _dir: dir,
            storage,
            blobs,
            handle,
            provider: inner,
            ports,
            pid,
            main_ws,
            wt_ws,
            tid,
        }
    }

    impl FakePorts {
        fn b2_attach(&self, storage: Storage) {
            *self.b2_storage.lock().unwrap() = Some(storage);
        }
        fn b2_calls(&self) -> B2Calls {
            self.b2.lock().unwrap().clone()
        }
        fn b2_set_skipped(&self, paths: &[&str]) {
            self.b2_behavior.lock().unwrap().skipped =
                paths.iter().map(|path| (*path).to_owned()).collect();
        }
        fn b2_set_restore_outcome(&self, outcome: CheckpointRestoreOutcome) {
            self.b2_behavior.lock().unwrap().restore_outcome = Some(outcome);
        }
        fn b2_set_delete_failure(&self, fail: bool) {
            self.b2_behavior.lock().unwrap().delete_fails = fail;
        }
    }

    // Test fixture mirrors the persisted checkpoint columns; bundling them would churn many call sites.
    #[allow(clippy::too_many_arguments)]
    async fn b2_seed_checkpoint(
        storage: &Storage,
        id: &str,
        thread_id: &str,
        turn_id: &str,
        kind: &str,
        created_at: i64,
        skipped: &[&str],
        captured_max: Option<i64>,
    ) {
        sqlx::query(
            "INSERT INTO checkpoints \
             (checkpoint_id, thread_id, turn_id, kind, git_ref, commit_sha, \
              skipped_files_json, created_at, captured_max_turn_ordinal) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(id)
        .bind(thread_id)
        .bind(turn_id)
        .bind(kind)
        .bind(format!("refs/braid/checkpoints/{thread_id}/{id}"))
        .bind(format!("sha-{id}"))
        .bind(serde_json::to_string(&skipped).expect("skipped json"))
        .bind(created_at)
        .bind(captured_max)
        .execute(storage.write_pool())
        .await
        .expect("seed checkpoint");
    }

    async fn b2_link_turn_checkpoint(storage: &Storage, turn_id: &str, checkpoint_id: &str) {
        sqlx::query("UPDATE proj_turns SET checkpoint_id = ? WHERE turn_id = ?")
            .bind(checkpoint_id)
            .bind(turn_id)
            .execute(storage.write_pool())
            .await
            .expect("link turn checkpoint");
    }

    async fn b2_set_thread_session(storage: &Storage, thread_id: &str, session: Option<&str>) {
        sqlx::query("UPDATE proj_threads SET provider_session_id = ? WHERE thread_id = ?")
            .bind(session)
            .bind(thread_id)
            .execute(storage.write_pool())
            .await
            .expect("set provider session");
    }

    async fn b2_set_thread_provider(storage: &Storage, thread_id: &str, provider: &str) {
        sqlx::query("UPDATE proj_threads SET provider = ? WHERE thread_id = ?")
            .bind(provider)
            .bind(thread_id)
            .execute(storage.write_pool())
            .await
            .expect("set thread provider");
    }

    async fn b2_set_turn_provider(storage: &Storage, turn_id: &str, provider: &str) {
        sqlx::query("UPDATE proj_turns SET provider = ? WHERE turn_id = ?")
            .bind(provider)
            .bind(turn_id)
            .execute(storage.write_pool())
            .await
            .expect("set turn provider");
    }

    async fn b2_seed_gc_effect(storage: &Storage, effect_id: &str, thread_id: &str) {
        sqlx::query(
            "INSERT INTO outbox_effects \
             (effect_id, effect_type, dedupe_key, payload_json, status, locked_until, \
              retry_count, max_retries, created_at, updated_at) \
             VALUES (?, 'gc_checkpoints', NULL, ?, 'pending', NULL, 0, 3, ?, ?)",
        )
        .bind(effect_id)
        .bind(serde_json::to_string(&json!({ "thread_id": thread_id })).expect("gc payload"))
        .bind(now_ms())
        .bind(now_ms())
        .execute(storage.write_pool())
        .await
        .expect("seed gc effect");
    }

    async fn b2_outbox_rows(storage: &Storage, effect_type: &str) -> Vec<(String, Option<String>)> {
        let rows =
            sqlx::query("SELECT effect_id, dedupe_key FROM outbox_effects WHERE effect_type = ?")
                .bind(effect_type)
                .fetch_all(storage.write_pool())
                .await
                .expect("outbox rows");
        rows.into_iter()
            .map(|row| {
                (
                    row.try_get::<String, _>("effect_id").expect("effect id"),
                    row.try_get::<Option<String>, _>("dedupe_key")
                        .expect("dedupe key"),
                )
            })
            .collect()
    }

    async fn b2_drive_outbox(handle: &RuntimeHandle, times: usize) {
        for _ in 0..times {
            handle.run_outbox_once().await.expect("drive outbox");
            tokio::task::yield_now().await;
        }
    }

    fn b2_restore_command(
        thread_id: &str,
        target_turn_id: &str,
        mode: RestoreMode,
        checkpoint_id: Option<&str>,
        confirm: bool,
    ) -> Command {
        Command::CheckpointRestore {
            thread_id: thread_id.to_owned(),
            target_turn_id: target_turn_id.to_owned(),
            restore_mode: mode,
            checkpoint_id: checkpoint_id.map(str::to_owned),
            confirm_skipped_files: confirm,
        }
    }

    // REQ-002 / AC-003: one deduped create_checkpoint effect per completed turn on a worktree.
    #[tokio::test]
    async fn b2_completed_turn_enqueues_and_runs_create_checkpoint() {
        let rig = PortsRig::new(caps(true, true, true), None).await;
        rig.ports.b2_attach(rig.storage.clone());
        let thread = "b2-cp-thread";
        add_thread(&rig.storage, &rig.pid, &rig.wt_ws, thread).await;
        let mut subscription = rig
            .handle
            .bus()
            .open_subscription(&rig.storage, thread, 0)
            .await
            .expect("subscribe checkpoint thread");
        let response = rig
            .submit(
                "b2-cp-message",
                message(
                    thread,
                    "capture me",
                    DispatchMode::StartImmediately,
                    DeliveryIntent::Auto,
                    None,
                    None,
                    None,
                ),
            )
            .await;
        assert_eq!(response.status, CommandStatus::Accepted);
        let turn_id = response.data["turn_id"]
            .as_str()
            .expect("turn id")
            .to_owned();
        assert!(wait_status(&rig.storage, &turn_id, TurnStatus::Completed).await);

        let effects = b2_outbox_rows(&rig.storage, "create_checkpoint").await;
        assert_eq!(effects.len(), 1, "exactly one checkpoint effect per turn");
        assert_eq!(effects[0].1.as_deref(), Some(turn_id.as_str()));
        b2_drive_outbox(&rig.handle, 6).await;

        let calls = rig.ports.b2_calls().created;
        assert_eq!(calls.len(), 1, "outbox must call the Git port once");
        assert_eq!(calls[0].thread_id, thread);
        assert_eq!(calls[0].project_id, rig.pid);
        assert_eq!(calls[0].worktree_path, rig._dir.path().join("worktree"));
        let checkpoint = rig
            .storage
            .get_turn(&turn_id)
            .await
            .expect("turn")
            .expect("exists")
            .checkpoint_id
            .expect("turn checkpoint link");
        let row = rig
            .storage
            .get_checkpoint(&checkpoint)
            .await
            .expect("checkpoint")
            .expect("persisted");
        assert_eq!(row.kind, CheckpointKind::Turn);
        assert_eq!(row.thread_id, thread);
        let envelope = recv_event(&mut subscription.rx, |event| {
            matches!(&event.event, ServerEvent::CheckpointCreated { .. })
        })
        .await;
        assert!(
            matches!(&envelope.event, ServerEvent::CheckpointCreated { checkpoint }
                if checkpoint.checkpoint_id == row.checkpoint_id)
        );
        rig.handle.shutdown().await;
    }

    // REQ-002 / AC-004: skipped paths persist and surface as a system warning without failing a turn.
    #[tokio::test]
    async fn b2_checkpoint_skipped_files_persist_and_emit_warning() {
        let rig = PortsRig::new(caps(true, true, true), None).await;
        rig.ports.b2_attach(rig.storage.clone());
        rig.ports.b2_set_skipped(&["large.bin", "nested/.git"]);
        let thread = "b2-skipped-thread";
        add_thread(&rig.storage, &rig.pid, &rig.wt_ws, thread).await;
        let mut subscription = rig
            .handle
            .bus()
            .open_subscription(&rig.storage, thread, 0)
            .await
            .expect("subscribe skipped thread");
        let response = rig
            .submit(
                "b2-skipped-message",
                message(
                    thread,
                    "skipped files",
                    DispatchMode::StartImmediately,
                    DeliveryIntent::Auto,
                    None,
                    None,
                    None,
                ),
            )
            .await;
        assert_eq!(response.status, CommandStatus::Accepted);
        let turn_id = response.data["turn_id"]
            .as_str()
            .expect("turn id")
            .to_owned();
        assert!(wait_status(&rig.storage, &turn_id, TurnStatus::Completed).await);
        b2_drive_outbox(&rig.handle, 6).await;

        let envelope = recv_event(&mut subscription.rx, |event| {
            matches!(&event.event, ServerEvent::Activity { activity }
                if activity.kind == ActivityKind::CheckpointSkippedFilesWarning)
        })
        .await;
        let ServerEvent::Activity { activity } = &envelope.event else {
            panic!("expected skipped-files activity");
        };
        for path in ["large.bin", "nested/.git"] {
            assert!(
                serde_json::to_string(&activity.payload)
                    .expect("payload json")
                    .contains(path),
                "warning must name {path}"
            );
        }
        let checkpoint = rig
            .storage
            .get_turn(&turn_id)
            .await
            .expect("turn")
            .expect("exists")
            .checkpoint_id
            .expect("checkpoint link");
        let row = rig
            .storage
            .get_checkpoint(&checkpoint)
            .await
            .expect("checkpoint")
            .expect("row");
        assert_eq!(
            serde_json::from_str::<Vec<String>>(&row.skipped_files_json).expect("skipped json"),
            vec!["large.bin", "nested/.git"]
        );
        rig.handle.shutdown().await;
    }

    // REQ-002 / AC-004: GC prunes only old high-rank turns and the earlier pre_rollback row.
    #[tokio::test]
    async fn b2_gc_prunes_exact_predicate_and_skips_active_thread() {
        let rig = PortsRig::new(caps(true, true, true), None).await;
        rig.ports.b2_attach(rig.storage.clone());
        let thread = "b2-gc-thread";
        let busy_thread = "b2-gc-busy";
        add_thread(&rig.storage, &rig.pid, &rig.wt_ws, thread).await;
        add_thread(&rig.storage, &rig.pid, &rig.wt_ws, busy_thread).await;
        let day = 24 * 60 * 60 * 1_000;
        let now = now_ms();
        for index in 0..55 {
            let turn_id = format!("b2-gc-turn-{index}");
            let created = if index >= 52 {
                // Ranks 53..=55 are 8/9/10 days old, past the seven-day window; ranks 51..=52 stay fresh.
                now - (8 + (index - 52) as i64) * day
            } else if index == 50 {
                now - 2 * day
            } else if index == 51 {
                now - 3 * day
            } else {
                now - index as i64 * 1_000
            };
            insert_turn(
                &rig.storage,
                thread,
                &turn_id,
                index as i64 + 1,
                TurnStatus::Completed,
                None,
                None,
                "gc",
                &[],
            )
            .await;
            let checkpoint = format!("b2-gc-cp-{index}");
            b2_seed_checkpoint(
                &rig.storage,
                &checkpoint,
                thread,
                &turn_id,
                "turn",
                created,
                &[],
                None,
            )
            .await;
            b2_link_turn_checkpoint(&rig.storage, &turn_id, &checkpoint).await;
        }
        b2_seed_checkpoint(
            &rig.storage,
            "b2-gc-pr-old",
            thread,
            "b2-gc-turn-0",
            "pre_rollback",
            now - 2 * day,
            &[],
            Some(55),
        )
        .await;
        b2_seed_checkpoint(
            &rig.storage,
            "b2-gc-pr-new",
            thread,
            "b2-gc-turn-0",
            "pre_rollback",
            now - 2 * day,
            &[],
            Some(55),
        )
        .await;
        insert_turn(
            &rig.storage,
            busy_thread,
            "b2-gc-active",
            1,
            TurnStatus::Running,
            None,
            None,
            "busy",
            &[],
        )
        .await;
        b2_seed_checkpoint(
            &rig.storage,
            "b2-gc-busy-1",
            busy_thread,
            "b2-gc-active",
            "pre_rollback",
            now - 3 * day,
            &[],
            Some(1),
        )
        .await;
        b2_seed_checkpoint(
            &rig.storage,
            "b2-gc-busy-2",
            busy_thread,
            "b2-gc-active",
            "pre_rollback",
            now - 3 * day,
            &[],
            Some(1),
        )
        .await;
        b2_seed_gc_effect(&rig.storage, "b2-gc-effect", thread).await;

        for _ in 0..20 {
            rig.handle.run_outbox_once().await.expect("gc effect");
            if rig.ports.b2_calls().deleted.len() >= 4 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let deleted = rig.ports.b2_calls().deleted;
        let mut pruned: Vec<String> = deleted
            .iter()
            .map(|(request, present)| {
                assert!(*present, "ref deletion must precede row deletion");
                request.git_ref.rsplit('/').next().expect("id").to_owned()
            })
            .collect();
        pruned.sort();
        assert_eq!(
            pruned,
            vec![
                "b2-gc-cp-52".to_owned(),
                "b2-gc-cp-53".to_owned(),
                "b2-gc-cp-54".to_owned(),
                "b2-gc-pr-old".to_owned()
            ]
        );
        for id in ["b2-gc-cp-52", "b2-gc-cp-53", "b2-gc-cp-54", "b2-gc-pr-old"] {
            assert!(
                rig.storage
                    .get_checkpoint(id)
                    .await
                    .expect("lookup")
                    .is_none()
            );
        }
        assert!(
            rig.storage
                .get_checkpoint("b2-gc-pr-new")
                .await
                .expect("lookup")
                .is_some()
        );
        assert!(
            rig.storage
                .get_checkpoint("b2-gc-busy-1")
                .await
                .expect("lookup")
                .is_some()
        );
        assert!(
            rig.storage
                .get_checkpoint("b2-gc-busy-2")
                .await
                .expect("lookup")
                .is_some()
        );
        for index in 52..55 {
            let turn_id = format!("b2-gc-turn-{index}");
            assert_eq!(
                rig.storage
                    .get_turn(&turn_id)
                    .await
                    .expect("turn")
                    .expect("exists")
                    .checkpoint_id,
                None
            );
        }
        rig.handle.shutdown().await;
    }

    // REQ-003 / AC-005, AC-006: thread and target pre-flight guards precede any mutation.
    #[tokio::test]
    async fn b2_restore_preflight_rejects_missing_busy_and_bad_targets() {
        let rig = PortsRig::new(caps(true, true, true), None).await;
        let thread = "b2-guard-thread";
        let other = "b2-guard-other";
        add_thread(&rig.storage, &rig.pid, &rig.main_ws, thread).await;
        add_thread(&rig.storage, &rig.pid, &rig.main_ws, other).await;
        insert_turn(
            &rig.storage,
            thread,
            "b2-guard-target",
            1,
            TurnStatus::Completed,
            None,
            None,
            "target",
            &[],
        )
        .await;
        insert_turn(
            &rig.storage,
            thread,
            "b2-guard-running",
            2,
            TurnStatus::Running,
            None,
            None,
            "running",
            &[],
        )
        .await;
        insert_turn(
            &rig.storage,
            other,
            "b2-guard-foreign",
            1,
            TurnStatus::Completed,
            None,
            None,
            "foreign",
            &[],
        )
        .await;
        let mode = RestoreMode::ConversationOnly;
        assert_code(
            &rig.submit(
                "b2-guard-missing-thread",
                b2_restore_command("no-thread", "b2-guard-target", mode, None, false),
            )
            .await,
            ErrorCode::NotFound,
        );
        assert_code(
            &rig.submit(
                "b2-guard-busy",
                b2_restore_command(thread, "b2-guard-target", mode, None, false),
            )
            .await,
            ErrorCode::InvalidState,
        );
        set_turn_status(&rig.storage, "b2-guard-running", TurnStatus::Queued).await;
        assert_code(
            &rig.submit(
                "b2-guard-queued",
                b2_restore_command(thread, "b2-guard-target", mode, None, false),
            )
            .await,
            ErrorCode::InvalidState,
        );
        set_turn_status(&rig.storage, "b2-guard-running", TurnStatus::Completed).await;
        assert_code(
            &rig.submit(
                "b2-guard-missing-turn",
                b2_restore_command(thread, "no-turn", mode, None, false),
            )
            .await,
            ErrorCode::NotFound,
        );
        assert_code(
            &rig.submit(
                "b2-guard-foreign-turn",
                b2_restore_command(thread, "b2-guard-foreign", mode, None, false),
            )
            .await,
            ErrorCode::NotFound,
        );
        insert_turn(
            &rig.storage,
            thread,
            "b2-guard-nonterminal",
            3,
            TurnStatus::Preparing,
            None,
            None,
            "preparing",
            &[],
        )
        .await;
        assert_code(
            &rig.submit(
                "b2-guard-nonterminal-target",
                b2_restore_command(thread, "b2-guard-nonterminal", mode, None, false),
            )
            .await,
            ErrorCode::InvalidState,
        );
        set_turn_status(&rig.storage, "b2-guard-nonterminal", TurnStatus::Completed).await;
        sqlx::query("UPDATE proj_turns SET rolled_back_at = ? WHERE turn_id = ?")
            .bind(now_ms())
            .bind("b2-guard-nonterminal")
            .execute(rig.storage.write_pool())
            .await
            .expect("mark rolled back");
        assert_code(
            &rig.submit(
                "b2-guard-rolled-back-target",
                b2_restore_command(thread, "b2-guard-nonterminal", mode, None, false),
            )
            .await,
            ErrorCode::InvalidState,
        );
        assert!(rig.ports.b2_calls().restored.is_empty());
        rig.handle.shutdown().await;
    }

    // REQ-003 / AC-005, AC-006: file restore is exclusive, conversation-only works elsewhere.
    #[tokio::test]
    async fn b2_file_restore_blocked_workspaces_keep_conversation_only() {
        let rig = PortsRig::new(caps(true, true, true), None).await;
        rig.ports.b2_attach(rig.storage.clone());
        let main_thread = "b2-ws-main";
        let shared = "b2-ws-shared";
        let cleaned = "b2-ws-cleaned";
        let non_git = "b2-ws-non-git";
        add_thread(&rig.storage, &rig.pid, &rig.main_ws, main_thread).await;
        add_thread(&rig.storage, &rig.pid, &rig.wt_ws, shared).await;
        insert_turn(
            &rig.storage,
            shared,
            "b2-ws-shared-2",
            2,
            TurnStatus::Completed,
            None,
            None,
            "second thread",
            &[],
        )
        .await;
        add_thread(&rig.storage, &rig.pid, &rig.wt_ws, cleaned).await;
        set_workspace_status(&rig.storage, &rig.wt_ws, WorkspaceStatus::Cleaned).await;
        sqlx::query(
            "INSERT INTO proj_workspaces \
             (workspace_id, project_id, kind, status, branch_name, worktree_path, created_at, updated_at) \
             VALUES (?, ?, 'directory', 'active', 'main', ?, ?, ?)",
        )
        .bind(non_git)
        .bind(&rig.pid)
        .bind(rig._dir.path().join("plain").to_string_lossy().as_ref())
        .bind(now_ms())
        .bind(now_ms())
        .execute(rig.storage.write_pool())
        .await
        .expect("insert non-git workspace");
        add_thread(&rig.storage, &rig.pid, non_git, "b2-ws-non-git-thread").await;

        for (thread, target) in [
            (main_thread, "b2-ws-main-target"),
            (shared, "b2-ws-shared-target"),
            (cleaned, "b2-ws-cleaned-target"),
            ("b2-ws-non-git-thread", "b2-ws-non-git-target"),
        ] {
            insert_turn(
                &rig.storage,
                thread,
                target,
                1,
                TurnStatus::Completed,
                None,
                None,
                "target",
                &[],
            )
            .await;
            insert_turn(
                &rig.storage,
                thread,
                &format!("{target}-later"),
                2,
                TurnStatus::Completed,
                None,
                None,
                "later",
                &[],
            )
            .await;
            assert_code(
                &rig.submit(
                    &format!("b2-ws-files-{thread}"),
                    b2_restore_command(
                        thread,
                        target,
                        RestoreMode::FilesAndConversation,
                        None,
                        true,
                    ),
                )
                .await,
                ErrorCode::RestoreBlocked,
            );
        }
        assert!(rig.ports.b2_calls().restored.is_empty());

        for (thread, target) in [
            (main_thread, "b2-ws-main-target"),
            ("b2-ws-non-git-thread", "b2-ws-non-git-target"),
        ] {
            let response = rig
                .submit(
                    &format!("b2-ws-conversation-{thread}"),
                    b2_restore_command(thread, target, RestoreMode::ConversationOnly, None, false),
                )
                .await;
            assert_eq!(response.status, CommandStatus::Accepted, "{thread}");
            let result: CheckpointRestoreResult =
                serde_json::from_value(response.data).expect("restore result");
            assert_eq!(result.rolled_back_turn_ids, vec![format!("{target}-later")]);
        }
        assert!(
            rig.ports.b2_calls().restored.is_empty(),
            "conversation-only never touches disk"
        );
        rig.handle.shutdown().await;
    }

    // REQ-003 / AC-005: explicit checkpoint ids must resolve to the target turn's own turn baseline.
    #[tokio::test]
    async fn b2_restore_explicit_checkpoint_must_match_turn_and_kind() {
        let rig = PortsRig::new(caps(true, true, true), None).await;
        let thread = "b2-cp-guard-thread";
        let other = "b2-cp-guard-other";
        add_thread(&rig.storage, &rig.pid, &rig.wt_ws, thread).await;
        add_thread(&rig.storage, &rig.pid, &rig.wt_ws, other).await;
        insert_turn(
            &rig.storage,
            thread,
            "b2-cp-guard-target",
            1,
            TurnStatus::Completed,
            None,
            None,
            "target",
            &[],
        )
        .await;
        insert_turn(
            &rig.storage,
            other,
            "b2-cp-guard-foreign-turn",
            1,
            TurnStatus::Completed,
            None,
            None,
            "foreign",
            &[],
        )
        .await;
        b2_seed_checkpoint(
            &rig.storage,
            "b2-cp-guard-target-cp",
            thread,
            "b2-cp-guard-target",
            "turn",
            now_ms(),
            &[],
            None,
        )
        .await;
        b2_link_turn_checkpoint(&rig.storage, "b2-cp-guard-target", "b2-cp-guard-target-cp").await;
        b2_seed_checkpoint(
            &rig.storage,
            "b2-cp-guard-foreign",
            other,
            "b2-cp-guard-foreign-turn",
            "turn",
            now_ms(),
            &[],
            None,
        )
        .await;
        b2_seed_checkpoint(
            &rig.storage,
            "b2-cp-guard-hidden",
            thread,
            "b2-cp-guard-target",
            "pre_rollback",
            now_ms(),
            &[],
            Some(1),
        )
        .await;
        b2_seed_checkpoint(
            &rig.storage,
            "b2-cp-guard-other-turn",
            thread,
            "b2-cp-guard-target",
            "turn",
            now_ms(),
            &[],
            None,
        )
        .await;
        assert_code(
            &rig.submit(
                "b2-cp-guard-conversation-id",
                b2_restore_command(
                    thread,
                    "b2-cp-guard-target",
                    RestoreMode::ConversationOnly,
                    Some("b2-cp-guard-target-cp"),
                    false,
                ),
            )
            .await,
            ErrorCode::ValidationFailed,
        );
        assert_code(
            &rig.submit(
                "b2-cp-guard-missing-id",
                b2_restore_command(
                    thread,
                    "b2-cp-guard-target",
                    RestoreMode::FilesAndConversation,
                    Some("b2-cp-guard-absent"),
                    true,
                ),
            )
            .await,
            ErrorCode::NotFound,
        );
        for (id, label) in [
            ("b2-cp-guard-foreign", "foreign"),
            ("b2-cp-guard-hidden", "hidden pre_rollback"),
            ("b2-cp-guard-other-turn", "other turn checkpoint"),
        ] {
            assert_code(
                &rig.submit(
                    &format!("b2-cp-guard-{label}"),
                    b2_restore_command(
                        thread,
                        "b2-cp-guard-target",
                        RestoreMode::FilesAndConversation,
                        Some(id),
                        true,
                    ),
                )
                .await,
                ErrorCode::ValidationFailed,
            );
        }
        rig.handle.shutdown().await;
    }

    // REQ-003 / AC-005: unconfirmed skipped paths leave no side effect at all.
    #[tokio::test]
    async fn b2_unconfirmed_skipped_files_require_confirmation_without_side_effects() {
        let rig = PortsRig::new(caps(true, true, true), None).await;
        rig.ports.b2_attach(rig.storage.clone());
        let thread = "b2-confirm-thread";
        add_thread(&rig.storage, &rig.pid, &rig.wt_ws, thread).await;
        insert_turn(
            &rig.storage,
            thread,
            "b2-confirm-1",
            1,
            TurnStatus::Completed,
            None,
            None,
            "target",
            &[],
        )
        .await;
        insert_turn(
            &rig.storage,
            thread,
            "b2-confirm-2",
            2,
            TurnStatus::Completed,
            None,
            None,
            "later",
            &[],
        )
        .await;
        b2_seed_checkpoint(
            &rig.storage,
            "b2-confirm-cp",
            thread,
            "b2-confirm-1",
            "turn",
            now_ms(),
            &["huge.bin"],
            None,
        )
        .await;
        b2_link_turn_checkpoint(&rig.storage, "b2-confirm-1", "b2-confirm-cp").await;
        rig.ports.b2_set_restore_outcome(CheckpointRestoreOutcome {
            affected_skipped_files: vec!["huge.bin".to_owned()],
            requires_confirmation: true,
        });
        let mut subscription = rig
            .handle
            .bus()
            .open_subscription(&rig.storage, thread, 0)
            .await
            .expect("subscribe confirm thread");
        let response = rig
            .submit(
                "b2-confirm-unconfirmed",
                b2_restore_command(
                    thread,
                    "b2-confirm-1",
                    RestoreMode::FilesAndConversation,
                    Some("b2-confirm-cp"),
                    false,
                ),
            )
            .await;
        assert_eq!(response.status, CommandStatus::Accepted);
        let result: CheckpointRestoreResult =
            serde_json::from_value(response.data).expect("restore result");
        assert!(result.confirmation_required);
        assert_eq!(result.affected_skipped_files, vec!["huge.bin"]);
        assert!(result.pre_rollback_checkpoint_id.is_none());
        assert!(result.rolled_back_turn_ids.is_empty());
        assert_eq!(
            rig.storage.read_scalar_i64("SELECT COUNT(*) FROM checkpoints WHERE kind = 'pre_rollback' AND thread_id = 'b2-confirm-thread'").await.expect("count"),
            0
        );
        assert_eq!(
            rig.storage
                .get_turn("b2-confirm-2")
                .await
                .expect("turn")
                .expect("exists")
                .rolled_back_at,
            None
        );
        assert!(rig.ports.b2_calls().restored.is_empty());
        assert!(rig.provider.rewind_calls().is_empty());
        while let Ok(envelope) = subscription.rx.try_recv() {
            assert!(
                !matches!(&envelope.event, ServerEvent::CheckpointRestored { .. }),
                "no restore may be broadcast"
            );
        }

        let response = rig
            .submit(
                "b2-confirm-accepted",
                b2_restore_command(
                    thread,
                    "b2-confirm-1",
                    RestoreMode::FilesAndConversation,
                    Some("b2-confirm-cp"),
                    true,
                ),
            )
            .await;
        assert_eq!(response.status, CommandStatus::Accepted);
        assert_eq!(rig.ports.b2_calls().restored.len(), 1);
        assert!(rig.ports.b2_calls().restored[0].confirm_skipped_files);
        rig.handle.shutdown().await;
    }

    // REQ-003 / AC-005, AC-006: confirmed restore captures pre_rollback and rewinds only the
    // terminal turns that belong to the thread's current provider.
    #[tokio::test]
    async fn b2_confirmed_restore_captures_pre_rollback_and_rewinds_current_provider() {
        let rig = PortsRig::new(caps(true, true, true), None).await;
        rig.ports.b2_attach(rig.storage.clone());
        let thread = "b2-restore-thread";
        add_thread(&rig.storage, &rig.pid, &rig.wt_ws, thread).await;
        b2_set_thread_session(&rig.storage, thread, Some("b2-session")).await;
        for (id, ordinal, provider) in [
            ("b2-restore-1", 1, "codex"),
            ("b2-restore-2", 2, "codex"),
            ("b2-restore-3", 3, "claude"),
        ] {
            insert_turn(
                &rig.storage,
                thread,
                id,
                ordinal,
                TurnStatus::Completed,
                None,
                None,
                "turn",
                &[],
            )
            .await;
            sqlx::query("UPDATE proj_turns SET provider = ? WHERE turn_id = ?")
                .bind(provider)
                .bind(id)
                .execute(rig.storage.write_pool())
                .await
                .expect("set turn provider");
        }
        b2_seed_checkpoint(
            &rig.storage,
            "b2-restore-cp",
            thread,
            "b2-restore-1",
            "turn",
            now_ms(),
            &[],
            None,
        )
        .await;
        b2_link_turn_checkpoint(&rig.storage, "b2-restore-1", "b2-restore-cp").await;
        let mut subscription = rig
            .handle
            .bus()
            .open_subscription(&rig.storage, thread, 0)
            .await
            .expect("subscribe restore thread");
        let response = rig
            .submit(
                "b2-restore-confirm",
                b2_restore_command(
                    thread,
                    "b2-restore-1",
                    RestoreMode::FilesAndConversation,
                    Some("b2-restore-cp"),
                    true,
                ),
            )
            .await;
        assert_eq!(response.status, CommandStatus::Accepted);
        let result: CheckpointRestoreResult =
            serde_json::from_value(response.data).expect("restore result");
        assert_eq!(
            result.rolled_back_turn_ids,
            vec!["b2-restore-2".to_owned(), "b2-restore-3".to_owned()]
        );
        let pre_id = result.pre_rollback_checkpoint_id.expect("pre_rollback id");
        let pre = rig
            .storage
            .get_checkpoint(&pre_id)
            .await
            .expect("lookup")
            .expect("pre_rollback row");
        assert_eq!(pre.kind, CheckpointKind::PreRollback);
        assert_eq!(pre.turn_id, "b2-restore-1");
        assert_eq!(pre.captured_max_turn_ordinal, Some(3));
        assert_eq!(rig.ports.b2_calls().restored.len(), 1);
        assert_eq!(
            rig.provider.rewind_calls(),
            vec![("b2-session".to_owned(), 1)]
        );
        let envelope = recv_event(&mut subscription.rx, |event| {
            matches!(&event.event, ServerEvent::CheckpointRestored { .. })
        })
        .await;
        assert!(
            matches!(&envelope.event, ServerEvent::CheckpointRestored { rolled_back_turn_ids, .. }
                if rolled_back_turn_ids == &result.rolled_back_turn_ids)
        );
        rig.handle.shutdown().await;
    }

    // REQ-003 / AC-006: failed rewinds clear the session, warning only on a runtime error.
    #[tokio::test]
    async fn b2_rewind_failure_clears_provider_session() {
        for (failure, want_warning) in [
            (RewindFailure::Unsupported, false),
            (RewindFailure::RuntimeError, true),
        ] {
            let rig = b2_rig_with_rewind_failure(failure).await;
            let thread = &rig.tid;
            b2_set_thread_session(&rig.storage, thread, Some("b2-claude-session")).await;
            insert_turn(
                &rig.storage,
                thread,
                "b2-claude-1",
                1,
                TurnStatus::Completed,
                None,
                None,
                "target",
                &[],
            )
            .await;
            insert_turn(
                &rig.storage,
                thread,
                "b2-claude-2",
                2,
                TurnStatus::Completed,
                None,
                None,
                "later",
                &[],
            )
            .await;
            b2_set_turn_provider(&rig.storage, "b2-claude-1", "claude").await;
            b2_set_turn_provider(&rig.storage, "b2-claude-2", "claude").await;
            let mut subscription = rig
                .handle
                .bus()
                .open_subscription(&rig.storage, thread, 0)
                .await
                .expect("subscribe claude thread");
            let response = rig
                .submit(
                    "b2-claude-restore",
                    b2_restore_command(
                        thread,
                        "b2-claude-1",
                        RestoreMode::ConversationOnly,
                        None,
                        true,
                    ),
                )
                .await;
            assert_eq!(response.status, CommandStatus::Accepted);
            assert_eq!(
                rig.storage
                    .get_thread(thread)
                    .await
                    .expect("thread")
                    .expect("exists")
                    .provider_session_id,
                None
            );
            let saw_warning = {
                let mut seen = false;
                while let Ok(envelope) = subscription.rx.try_recv() {
                    if matches!(&envelope.event, ServerEvent::Activity { activity }
                        if activity.kind == ActivityKind::System)
                    {
                        seen = true;
                    }
                }
                seen
            };
            assert_eq!(saw_warning, want_warning, "runtime errors must warn");
            rig.handle.shutdown().await;
        }
    }

    // REQ-003 / AC-005: undo rejects every state that would make snapshot replay ambiguous.
    #[tokio::test]
    async fn b2_undo_restore_rejects_invalid_states_and_blocked_workspace() {
        let rig = PortsRig::new(caps(true, true, true), None).await;
        let thread = "b2-undo-guard";
        let busy = "b2-undo-busy";
        add_thread(&rig.storage, &rig.pid, &rig.wt_ws, thread).await;
        add_thread(&rig.storage, &rig.pid, &rig.wt_ws, busy).await;
        insert_turn(
            &rig.storage,
            busy,
            "b2-undo-busy-turn",
            1,
            TurnStatus::Running,
            None,
            None,
            "busy",
            &[],
        )
        .await;

        assert_code(
            &rig.submit(
                "b2-undo-no-pre",
                Command::CheckpointUndoRestore {
                    thread_id: thread.to_owned(),
                },
            )
            .await,
            ErrorCode::InvalidState,
        );
        insert_turn(
            &rig.storage,
            thread,
            "b2-undo-1",
            1,
            TurnStatus::Completed,
            None,
            None,
            "target",
            &[],
        )
        .await;
        b2_seed_checkpoint(
            &rig.storage,
            "b2-undo-pr",
            thread,
            "b2-undo-1",
            "pre_rollback",
            now_ms(),
            &[],
            Some(3),
        )
        .await;
        insert_turn(
            &rig.storage,
            thread,
            "b2-undo-2",
            2,
            TurnStatus::Completed,
            None,
            None,
            "later",
            &[],
        )
        .await;
        assert_code(
            &rig.submit(
                "b2-undo-later-unrolled",
                Command::CheckpointUndoRestore {
                    thread_id: thread.to_owned(),
                },
            )
            .await,
            ErrorCode::InvalidState,
        );
        sqlx::query("UPDATE proj_turns SET rolled_back_at = ? WHERE turn_id = ?")
            .bind(now_ms())
            .bind("b2-undo-2")
            .execute(rig.storage.write_pool())
            .await
            .expect("mark rolled back");
        insert_turn(
            &rig.storage,
            thread,
            "b2-undo-4",
            4,
            TurnStatus::Completed,
            None,
            None,
            "beyond max",
            &[],
        )
        .await;
        sqlx::query("UPDATE proj_turns SET rolled_back_at = ? WHERE turn_id = ?")
            .bind(now_ms())
            .bind("b2-undo-4")
            .execute(rig.storage.write_pool())
            .await
            .expect("mark beyond max rolled back");
        assert_code(
            &rig.submit(
                "b2-undo-beyond-max",
                Command::CheckpointUndoRestore {
                    thread_id: thread.to_owned(),
                },
            )
            .await,
            ErrorCode::InvalidState,
        );
        sqlx::query("DELETE FROM proj_turns WHERE turn_id = 'b2-undo-4'")
            .execute(rig.storage.write_pool())
            .await
            .expect("remove beyond max");
        assert_code(
            &rig.submit(
                "b2-undo-busy-thread",
                Command::CheckpointUndoRestore {
                    thread_id: busy.to_owned(),
                },
            )
            .await,
            ErrorCode::InvalidState,
        );
        assert_code(
            &rig.submit(
                "b2-undo-missing-thread",
                Command::CheckpointUndoRestore {
                    thread_id: "b2-undo-absent".to_owned(),
                },
            )
            .await,
            ErrorCode::NotFound,
        );
        set_workspace_status(&rig.storage, &rig.wt_ws, WorkspaceStatus::Cleaned).await;
        assert_code(
            &rig.submit(
                "b2-undo-blocked",
                Command::CheckpointUndoRestore {
                    thread_id: thread.to_owned(),
                },
            )
            .await,
            ErrorCode::RestoreBlocked,
        );
        set_workspace_status(&rig.storage, &rig.wt_ws, WorkspaceStatus::Active).await;
        add_thread(&rig.storage, &rig.pid, &rig.wt_ws, "b2-undo-shared").await;
        assert_code(
            &rig.submit(
                "b2-undo-shared-workspace",
                Command::CheckpointUndoRestore {
                    thread_id: thread.to_owned(),
                },
            )
            .await,
            ErrorCode::RestoreBlocked,
        );
        assert!(rig.ports.b2_calls().restored.is_empty());
        rig.handle.shutdown().await;
    }

    // REQ-003 / AC-005: undo consumes the latest pre_rollback and clears only its markers.
    #[tokio::test]
    async fn b2_undo_restore_consumes_latest_pre_rollback_and_clears_only_its_markers() {
        let rig = PortsRig::new(caps(true, true, true), None).await;
        rig.ports.b2_attach(rig.storage.clone());
        let thread = "b2-undo-ok";
        add_thread(&rig.storage, &rig.pid, &rig.wt_ws, thread).await;
        b2_set_thread_session(&rig.storage, thread, Some("b2-undo-session")).await;
        for id in ["b2-undo-ok-1", "b2-undo-ok-2", "b2-undo-ok-3"] {
            insert_turn(
                &rig.storage,
                thread,
                id,
                match id {
                    "b2-undo-ok-1" => 1,
                    "b2-undo-ok-2" => 2,
                    _ => 3,
                },
                TurnStatus::Completed,
                None,
                None,
                "turn",
                &[],
            )
            .await;
        }
        b2_seed_checkpoint(
            &rig.storage,
            "b2-undo-ok-pr",
            thread,
            "b2-undo-ok-1",
            "pre_rollback",
            now_ms(),
            &[],
            Some(3),
        )
        .await;
        b2_seed_checkpoint(
            &rig.storage,
            "b2-undo-ok-pr-older",
            thread,
            "b2-undo-ok-1",
            "pre_rollback",
            now_ms(),
            &[],
            Some(3),
        )
        .await;
        for (turn_id, marker) in [
            ("b2-undo-ok-2", "b2-undo-ok-pr"),
            ("b2-undo-ok-3", "b2-undo-ok-pr-older"),
        ] {
            sqlx::query(
                "UPDATE proj_turns SET rolled_back_at = ?, rolled_back_by_checkpoint_id = ? \
                 WHERE turn_id = ?",
            )
            .bind(now_ms())
            .bind(marker)
            .bind(turn_id)
            .execute(rig.storage.write_pool())
            .await
            .expect("mark rolled back");
        }
        let mut subscription = rig
            .handle
            .bus()
            .open_subscription(&rig.storage, thread, 0)
            .await
            .expect("subscribe undo thread");
        let response = rig
            .submit(
                "b2-undo-ok-command",
                Command::CheckpointUndoRestore {
                    thread_id: thread.to_owned(),
                },
            )
            .await;
        assert_eq!(response.status, CommandStatus::Accepted);
        let result: CheckpointUndoResult =
            serde_json::from_value(response.data).expect("undo result");
        assert_eq!(result.thread_id, thread);
        assert_eq!(
            result.restored_pre_rollback_checkpoint_id,
            "b2-undo-ok-pr-older"
        );
        assert_eq!(result.restored_turn_ids, vec!["b2-undo-ok-3".to_owned()]);
        assert!(
            rig.storage
                .get_checkpoint("b2-undo-ok-pr-older")
                .await
                .expect("lookup")
                .is_none()
        );
        assert_eq!(rig.ports.b2_calls().restored.len(), 1);
        assert_eq!(rig.ports.b2_calls().deleted.len(), 1);
        let second = rig
            .storage
            .get_turn("b2-undo-ok-2")
            .await
            .expect("turn")
            .expect("exists");
        assert!(second.rolled_back_at.is_some());
        assert_eq!(
            second.rolled_back_by_checkpoint_id.as_deref(),
            Some("b2-undo-ok-pr")
        );
        let third = rig
            .storage
            .get_turn("b2-undo-ok-3")
            .await
            .expect("turn")
            .expect("exists");
        assert_eq!(third.rolled_back_at, None);
        assert_eq!(third.rolled_back_by_checkpoint_id, None);
        assert_eq!(
            rig.storage
                .get_thread(thread)
                .await
                .expect("thread")
                .expect("exists")
                .provider_session_id,
            None
        );
        let envelope = recv_event(&mut subscription.rx, |event| {
            matches!(&event.event, ServerEvent::CheckpointRestored { .. })
        })
        .await;
        assert!(
            matches!(&envelope.event, ServerEvent::CheckpointRestored { restored_turn_ids, .. }
                if restored_turn_ids == &result.restored_turn_ids)
        );
        rig.handle.shutdown().await;
    }

    // REQ-003 / AC-005: a failed ref deletion must not reject an otherwise committed undo or
    // leave the conversation half rolled back.
    #[tokio::test]
    async fn b2_undo_restore_survives_checkpoint_ref_deletion_failure() {
        let rig = PortsRig::new(caps(true, true, true), None).await;
        rig.ports.b2_attach(rig.storage.clone());
        let thread = "b2-undo-delete-failure";
        add_thread(&rig.storage, &rig.pid, &rig.wt_ws, thread).await;
        b2_set_thread_session(&rig.storage, thread, Some("stale-session")).await;
        for (id, ordinal) in [("b2-del-1", 1), ("b2-del-2", 2)] {
            insert_turn(
                &rig.storage,
                thread,
                id,
                ordinal,
                TurnStatus::Completed,
                None,
                None,
                "turn",
                &[],
            )
            .await;
        }
        b2_seed_checkpoint(
            &rig.storage,
            "b2-del-pr",
            thread,
            "b2-del-1",
            "pre_rollback",
            now_ms(),
            &[],
            Some(2),
        )
        .await;
        sqlx::query(
            "UPDATE proj_turns SET rolled_back_at = ?, rolled_back_by_checkpoint_id = ? \
             WHERE turn_id = 'b2-del-2'",
        )
        .bind(now_ms())
        .bind("b2-del-pr")
        .execute(rig.storage.write_pool())
        .await
        .expect("mark rolled back");
        let mut subscription = rig
            .handle
            .bus()
            .open_subscription(&rig.storage, thread, 0)
            .await
            .expect("subscribe undo thread");

        rig.ports.b2_set_delete_failure(true);
        let response = rig
            .submit(
                "undo-delete-failure",
                Command::CheckpointUndoRestore {
                    thread_id: thread.to_owned(),
                },
            )
            .await;
        rig.ports.b2_set_delete_failure(false);
        assert_eq!(
            response.status,
            CommandStatus::Accepted,
            "a ref deletion failure must not reject a committed undo: {response:?}"
        );
        let result: CheckpointUndoResult =
            serde_json::from_value(response.data).expect("undo result");
        assert_eq!(result.restored_turn_ids, vec!["b2-del-2".to_owned()]);
        let restored = rig
            .storage
            .get_turn("b2-del-2")
            .await
            .expect("turn")
            .expect("exists");
        assert_eq!(restored.rolled_back_at, None, "the marker is cleared");
        assert_eq!(restored.rolled_back_by_checkpoint_id, None);
        assert_eq!(
            rig.storage
                .get_thread(thread)
                .await
                .expect("thread")
                .expect("exists")
                .provider_session_id,
            None,
            "the stale provider session is cleared"
        );
        recv_event(&mut subscription.rx, |event| {
            matches!(&event.event, ServerEvent::Activity { activity }
                if activity.kind == ActivityKind::System)
        })
        .await;
        assert_eq!(rig.ports.b2_calls().restored.len(), 1);
        rig.handle.shutdown().await;
    }

    // REQ-003 / AC-006: a conversation-only rollback rewinds only the newly rolled-back terminal
    // turns belonging to the thread's current provider after a provider switch.
    #[tokio::test]
    async fn b2_conversation_rollback_rewinds_only_current_provider_turns() {
        let rig = b2_rig_with_rewind_failure(RewindFailure::Unsupported).await;
        let thread = &rig.tid;
        b2_set_thread_session(&rig.storage, thread, Some("b2-mixed-session")).await;
        for (id, ordinal, provider) in [
            ("b2-mixed-1", 1, "codex"),
            ("b2-mixed-2", 2, "codex"),
            ("b2-mixed-3", 3, "claude"),
        ] {
            insert_turn(
                &rig.storage,
                thread,
                id,
                ordinal,
                TurnStatus::Completed,
                None,
                None,
                "turn",
                &[],
            )
            .await;
            b2_set_turn_provider(&rig.storage, id, provider).await;
        }
        let response = rig
            .submit(
                "b2-mixed-restore",
                b2_restore_command(
                    thread,
                    "b2-mixed-1",
                    RestoreMode::ConversationOnly,
                    None,
                    true,
                ),
            )
            .await;
        assert_eq!(response.status, CommandStatus::Accepted);
        let result: CheckpointRestoreResult =
            serde_json::from_value(response.data).expect("restore result");
        assert_eq!(
            result.rolled_back_turn_ids,
            vec!["b2-mixed-2".to_owned(), "b2-mixed-3".to_owned()]
        );
        assert_eq!(
            rig.provider.rewind_calls(),
            vec![("b2-mixed-session".to_owned(), 1)],
            "only the rolled-back claude turn belongs to the current provider"
        );
        rig.handle.shutdown().await;
    }

    // Slice B3: Quick Actions, trust approvals and setup actions through the public command,
    // event and persistence boundary. Every runtime reads its trust store from a per-test path.
    use braid_core::trust::{TrustStore, canonical_sha256};
    use braid_protocol::domain::{
        ActionApprovalOutcome, ActionApprovalRespondResult, QuickActionCommand,
        QuickActionRunResult,
    };
    use braid_protocol::rpc::{ThreadSubscribeParams, ThreadSubscribeResult};

    static B3_SEQ: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

    fn b3_ws_id() -> String {
        format!(
            "ws-b3-{}",
            B3_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        )
    }

    #[derive(Clone, Copy, Default)]
    enum B3SpawnOutcome {
        #[default]
        Success,
        Quota,
        System,
    }

    #[derive(Clone, Default)]
    struct B3QuickCalls {
        spawned: Vec<QuickActionSpawnRequest>,
        closed: Vec<String>,
    }

    struct B3QuickPorts {
        calls: Arc<Mutex<B3QuickCalls>>,
        outcome: Arc<Mutex<B3SpawnOutcome>>,
        outcomes: Arc<Mutex<std::collections::HashMap<String, B3SpawnOutcome>>>,
        running: Arc<Mutex<bool>>,
        session: Arc<Mutex<String>>,
    }

    impl Default for B3QuickPorts {
        fn default() -> Self {
            Self {
                calls: Arc::new(Mutex::new(B3QuickCalls::default())),
                outcome: Arc::new(Mutex::new(B3SpawnOutcome::default())),
                outcomes: Arc::new(Mutex::new(std::collections::HashMap::new())),
                running: Arc::new(Mutex::new(false)),
                session: Arc::new(Mutex::new("pty-b3-1".to_owned())),
            }
        }
    }

    impl B3QuickPorts {
        fn set_outcome(&self, outcome: B3SpawnOutcome) {
            *self.outcome.lock().unwrap() = outcome;
        }
        fn set_action_outcome(&self, action_id: &str, outcome: B3SpawnOutcome) {
            self.outcomes
                .lock()
                .unwrap()
                .insert(action_id.to_owned(), outcome);
        }
        fn set_running(&self, running: bool) {
            *self.running.lock().unwrap() = running;
        }
        fn calls(&self) -> B3QuickCalls {
            self.calls.lock().unwrap().clone()
        }
    }

    #[async_trait]
    impl QuickActionRunnerPort for B3QuickPorts {
        async fn spawn_action(
            &self,
            request: QuickActionSpawnRequest,
        ) -> Result<String, PortError> {
            self.calls.lock().unwrap().spawned.push(request.clone());
            let outcome = self
                .outcomes
                .lock()
                .unwrap()
                .get(&request.action_id)
                .copied()
                .unwrap_or_else(|| *self.outcome.lock().unwrap());
            match outcome {
                B3SpawnOutcome::Success => Ok(self.session.lock().unwrap().clone()),
                B3SpawnOutcome::Quota => Err(PortError::new(ErrorCode::QuotaExceeded, "b3 quota")),
                B3SpawnOutcome::System => {
                    Err(PortError::new(ErrorCode::Internal, "b3 spawn failure"))
                }
            }
        }

        async fn close_session(&self, session_id: &str) -> Result<(), PortError> {
            self.calls
                .lock()
                .unwrap()
                .closed
                .push(session_id.to_owned());
            Ok(())
        }

        async fn has_running_pty(&self, _workspace_id: &str) -> Result<bool, PortError> {
            Ok(*self.running.lock().unwrap())
        }

        async fn purge_exited_for_workspace(&self, _workspace_id: &str) -> Result<(), PortError> {
            Ok(())
        }
    }

    struct B3Rig {
        _dir: tempfile::TempDir,
        storage: Storage,
        handle: RuntimeHandle,
        quick: Arc<B3QuickPorts>,
        pid: String,
        main_ws: String,
        wt_ws: String,
        tid: String,
        project_root: PathBuf,
        worktree_root: PathBuf,
        trust_path: PathBuf,
    }

    impl B3Rig {
        async fn new(trust_path: Option<PathBuf>) -> Self {
            let dir = tempfile::tempdir().expect("b3 temp dir");
            let project_root = dir.path().join("project");
            let worktree_root = dir.path().join("worktree");
            std::fs::create_dir_all(&project_root).expect("project root");
            std::fs::create_dir_all(&worktree_root).expect("worktree root");
            write_b3_config(&project_root, "");
            write_b3_config(&worktree_root, "");
            let trust_path = trust_path.unwrap_or_else(|| dir.path().join("trusted_actions.json"));
            let storage = open_storage(dir.path()).await;
            let blobs = BlobStore::new(dir.path().join("blobs"));
            let provider = Arc::new(MockProvider::new("codex", caps(true, true, true)));
            let registry: Arc<dyn ProviderRegistry> = Arc::new(MockRegistry::new(vec![provider]));
            let ports = Arc::new(FakePorts::default());
            let quick = Arc::new(B3QuickPorts::default());
            let runtime_config = RuntimeConfig {
                trust_store_path: trust_path.clone(),
                ..Default::default()
            };
            let handle = Runtime::spawn_with_ports(
                storage.clone(),
                registry,
                blobs,
                runtime_config,
                RuntimePorts {
                    git: ports.clone() as Arc<dyn GitWorkspacePort>,
                    watcher: ports.clone() as Arc<dyn WorkspaceWatcherPort>,
                    quick_action: quick.clone() as Arc<dyn QuickActionRunnerPort>,
                    ..RuntimePorts::default()
                },
            )
            .await
            .expect("b3 runtime");
            let project = storage
                .create_project("B3", &project_root.to_string_lossy(), "main")
                .await
                .expect("b3 project");
            let pid = project.project_id;
            let main_ws = storage
                .list_workspaces(&pid)
                .await
                .expect("b3 workspaces")
                .into_iter()
                .find(|workspace| workspace.kind == WorkspaceKind::Main)
                .expect("b3 main workspace")
                .workspace_id;
            let wt_ws = b3_ws_id();
            storage
                .execute_write(&format!(
                    "INSERT INTO proj_workspaces \
                     (workspace_id, project_id, kind, status, branch_name, worktree_path, \
                      created_at, updated_at, base_branch) VALUES \
                     ('{wt_ws}', '{pid}', 'worktree', 'active', 'braid/b3', '{}', {}, {}, 'main')",
                    worktree_root.to_string_lossy(),
                    now_ms(),
                    now_ms()
                ))
                .await
                .expect("b3 worktree workspace");
            let tid = "b3-thread".to_owned();
            add_thread(&storage, &pid, &wt_ws, &tid).await;
            Self {
                _dir: dir,
                storage,
                handle,
                quick,
                pid,
                main_ws,
                wt_ws,
                tid,
                project_root,
                worktree_root,
                trust_path,
            }
        }

        async fn submit(&self, id: &str, command: Command) -> CommandResponse {
            self.handle
                .submit(envelope(id, command))
                .await
                .expect("b3 submit")
        }

        fn quick_run(&self, _id: &str, ws: &str, thread: Option<&str>, action: &str) -> Command {
            Command::QuickActionRun {
                project_id: self.pid.clone(),
                workspace_id: ws.to_owned(),
                thread_id: thread.map(str::to_owned),
                action_id: action.to_owned(),
            }
        }

        fn respond(&self, _id: &str, approval_id: &str, outcome: ActionApprovalOutcome) -> Command {
            Command::ActionApprovalRespond {
                approval_id: approval_id.to_owned(),
                outcome,
            }
        }

        async fn approval(&self, id: &str) -> Option<braid_core::storage::ActionApprovalRecord> {
            self.storage
                .get_action_approval(id)
                .await
                .expect("b3 approval lookup")
        }

        fn seed_trust(&self, root: &Path, action: &str, sha: &str) {
            TrustStore::new(&self.trust_path)
                .trust(root, action, sha)
                .expect("b3 seed trust");
        }
    }

    fn write_b3_config(root: &Path, contents: &str) {
        let dir = root.join(".braid");
        std::fs::create_dir_all(&dir).expect("b3 .braid dir");
        std::fs::write(dir.join("config.toml"), contents).expect("b3 config");
    }

    fn b3_command(action_id: &str, command: &str, args: &[&str], cwd: &str) -> QuickActionCommand {
        QuickActionCommand {
            action_id: action_id.to_owned(),
            command: command.to_owned(),
            args: args.iter().map(|value| (*value).to_owned()).collect(),
            cwd: cwd.to_owned(),
            ..Default::default()
        }
    }

    fn b3_toml(section: &str, action: &str, command: &str, args: &[&str], cwd: &str) -> String {
        let args = args
            .iter()
            .map(|value| format!("\"{value}\""))
            .collect::<Vec<_>>()
            .join(", ");
        format!(
            "[[{section}]]\naction_id = \"{action}\"\ncommand = \"{command}\"\nargs = [{args}]\ncwd = \"{cwd}\"\n"
        )
    }

    async fn b3_no_event(
        rx: &mut broadcast::Receiver<EventEnvelope>,
        matches: impl Fn(&EventEnvelope) -> bool,
    ) {
        for _ in 0..20 {
            if let Ok(Ok(envelope)) =
                tokio::time::timeout(Duration::from_millis(10), rx.recv()).await
            {
                assert!(!matches(&envelope), "unexpected b3 event: {envelope:?}");
            }
        }
    }

    fn b3_replay_event(
        replay: &[EventEnvelope],
        matches: impl Fn(&EventEnvelope) -> bool,
    ) -> EventEnvelope {
        replay
            .iter()
            .find(|envelope| matches(envelope))
            .expect("expected event was not replayed")
            .clone()
    }

    async fn b3_pending_approval(
        rig: &B3Rig,
        ws: &str,
        action: &str,
        thread: Option<&str>,
    ) -> String {
        let id = format!("b3-run-{}", b3_ws_id());
        let response = rig
            .submit(&id, rig.quick_run(&id, ws, thread, action))
            .await;
        assert_eq!(response.status, CommandStatus::Accepted, "{response:?}");
        let result: QuickActionRunResult =
            serde_json::from_value(response.data).expect("b3 run result");
        match result {
            QuickActionRunResult::ApprovalRequired {
                workspace_id,
                approval,
            } => {
                assert_eq!(workspace_id, ws);
                approval.approval_id
            }
            other => panic!("expected approval_required, got {other:?}"),
        }
    }

    // REQ-005 / AC-009: workspace, thread and action validation precedes any port call.
    #[tokio::test]
    async fn b3_quick_action_run_validates_workspace_thread_and_action() {
        let rig = B3Rig::new(None).await;
        let foreign = rig
            .storage
            .create_project("B3 foreign", &rig.worktree_root.to_string_lossy(), "main")
            .await
            .expect("b3 foreign project");
        let foreign_ws = rig
            .storage
            .list_workspaces(&foreign.project_id)
            .await
            .expect("b3 foreign workspaces")
            .into_iter()
            .find(|workspace| workspace.kind == WorkspaceKind::Main)
            .expect("b3 foreign main workspace")
            .workspace_id;
        write_b3_config(
            &rig.worktree_root,
            &b3_toml("quick_actions", "fmt", "echo", &["ok"], "."),
        );
        assert_code(
            &rig.submit(
                "b3-q-missing",
                rig.quick_run("b3-q-missing", "ws-missing", None, "fmt"),
            )
            .await,
            ErrorCode::NotFound,
        );
        assert_code(
            &rig.submit(
                "b3-q-foreign",
                rig.quick_run("b3-q-foreign", &foreign_ws, None, "fmt"),
            )
            .await,
            ErrorCode::ValidationFailed,
        );
        set_workspace_status(&rig.storage, &rig.wt_ws, WorkspaceStatus::Archived).await;
        assert_code(
            &rig.submit(
                "b3-q-inactive",
                rig.quick_run("b3-q-inactive", &rig.wt_ws, None, "fmt"),
            )
            .await,
            ErrorCode::InvalidState,
        );
        set_workspace_status(&rig.storage, &rig.wt_ws, WorkspaceStatus::Active).await;
        assert_code(
            &rig.submit(
                "b3-q-unknown",
                rig.quick_run("b3-q-unknown", &rig.wt_ws, None, "nope"),
            )
            .await,
            ErrorCode::NotFound,
        );
        assert_code(
            &rig.submit(
                "b3-q-thread-missing",
                rig.quick_run(
                    "b3-q-thread-missing",
                    &rig.wt_ws,
                    Some("thread-missing"),
                    "fmt",
                ),
            )
            .await,
            ErrorCode::NotFound,
        );
        add_thread(&rig.storage, &rig.pid, &rig.main_ws, "b3-foreign-thread").await;
        assert_code(
            &rig.submit(
                "b3-q-thread-foreign",
                rig.quick_run(
                    "b3-q-thread-foreign",
                    &rig.wt_ws,
                    Some("b3-foreign-thread"),
                    "fmt",
                ),
            )
            .await,
            ErrorCode::ValidationFailed,
        );
        assert!(rig.quick.calls().spawned.is_empty());
        assert!(
            rig.storage
                .list_pending_action_approvals(&rig.wt_ws)
                .await
                .expect("pending")
                .is_empty()
        );
        rig.handle.shutdown().await;
    }

    // REQ-005 / AC-008: malformed TOML and escaping/absolute cwd never persist or run.
    #[tokio::test]
    async fn b3_quick_action_run_malformed_config_and_escaping_cwd_never_persist() {
        let rig = B3Rig::new(None).await;
        write_b3_config(&rig.worktree_root, "this is not = [valid toml");
        assert_code(
            &rig.submit(
                "b3-q-bad-toml",
                rig.quick_run("b3-q-bad-toml", &rig.wt_ws, Some(&rig.tid), "fmt"),
            )
            .await,
            ErrorCode::ValidationFailed,
        );
        write_b3_config(
            &rig.worktree_root,
            &b3_toml("quick_actions", "fmt", "echo", &["leak"], "../outside"),
        );
        assert_code(
            &rig.submit(
                "b3-q-bad-cwd",
                rig.quick_run("b3-q-bad-cwd", &rig.wt_ws, Some(&rig.tid), "fmt"),
            )
            .await,
            ErrorCode::ValidationFailed,
        );
        write_b3_config(
            &rig.worktree_root,
            &b3_toml("quick_actions", "fmt", "echo", &["leak"], "/etc"),
        );
        assert_code(
            &rig.submit(
                "b3-q-abs-cwd",
                rig.quick_run("b3-q-abs-cwd", &rig.wt_ws, Some(&rig.tid), "fmt"),
            )
            .await,
            ErrorCode::ValidationFailed,
        );
        assert!(rig.quick.calls().spawned.is_empty());
        assert!(
            rig.storage
                .list_pending_action_approvals(&rig.wt_ws)
                .await
                .expect("pending")
                .is_empty()
        );
        rig.handle.shutdown().await;
    }

    // REQ-005 / AC-009: a trusted action spawns canonical commands and broadcasts an update.
    #[tokio::test]
    async fn b3_quick_action_run_trusted_spawns_and_broadcasts() {
        let rig = B3Rig::new(None).await;
        let command = b3_command("fmt", "echo", &["ok"], ".");
        write_b3_config(
            &rig.worktree_root,
            &b3_toml("quick_actions", "fmt", "echo", &["ok"], "."),
        );
        let sha = canonical_sha256("fmt", std::slice::from_ref(&command));
        rig.seed_trust(&rig.project_root, "fmt", &sha);
        let mut subscription = rig
            .handle
            .bus()
            .open_subscription(&rig.storage, &rig.tid, 0)
            .await
            .expect("b3 subscribe");
        let response = rig
            .submit(
                "b3-q-trusted",
                rig.quick_run("b3-q-trusted", &rig.wt_ws, Some(&rig.tid), "fmt"),
            )
            .await;
        assert_eq!(response.status, CommandStatus::Accepted, "{response:?}");
        let result: QuickActionRunResult =
            serde_json::from_value(response.data).expect("b3 run result");
        assert!(
            matches!(&result, QuickActionRunResult::Started { workspace_id, action_id, pty_session_id }
                if workspace_id == &rig.wt_ws && action_id == "fmt" && pty_session_id == "pty-b3-1")
        );
        let spawned = rig.quick.calls().spawned;
        assert_eq!(spawned.len(), 1);
        assert_eq!(spawned[0].workspace_id, rig.wt_ws);
        assert_eq!(spawned[0].commands, vec![command]);
        let envelope = recv_event(&mut subscription.rx, |event| {
            matches!(&event.event, ServerEvent::QuickActionsUpdated { .. })
        })
        .await;
        assert!(
            matches!(&envelope.event, ServerEvent::QuickActionsUpdated { workspace_id }
            if workspace_id == &rig.wt_ws)
        );
        assert!(
            rig.storage
                .list_pending_action_approvals(&rig.wt_ws)
                .await
                .expect("pending")
                .is_empty()
        );
        rig.handle.shutdown().await;
    }

    // REQ-005 / AC-009: a trusted spawn at quota rejects without broadcasting an update.
    #[tokio::test]
    async fn b3_quick_action_run_trusted_quota_exceeded_no_event() {
        let rig = B3Rig::new(None).await;
        let command = b3_command("fmt", "echo", &["ok"], ".");
        write_b3_config(
            &rig.worktree_root,
            &b3_toml("quick_actions", "fmt", "echo", &["ok"], "."),
        );
        let sha = canonical_sha256("fmt", std::slice::from_ref(&command));
        rig.seed_trust(&rig.project_root, "fmt", &sha);
        rig.quick.set_outcome(B3SpawnOutcome::Quota);
        let mut subscription = rig
            .handle
            .bus()
            .open_subscription(&rig.storage, &rig.tid, 0)
            .await
            .expect("b3 subscribe");
        assert_code(
            &rig.submit(
                "b3-q-quota",
                rig.quick_run("b3-q-quota", &rig.wt_ws, Some(&rig.tid), "fmt"),
            )
            .await,
            ErrorCode::QuotaExceeded,
        );
        b3_no_event(&mut subscription.rx, |event| {
            matches!(&event.event, ServerEvent::QuickActionsUpdated { .. })
        })
        .await;
        assert_eq!(rig.quick.calls().spawned.len(), 1);
        rig.handle.shutdown().await;
    }

    // REQ-005 / AC-009: untrusted runs persist an immutable snapshot and surface a request.
    #[tokio::test]
    async fn b3_quick_action_run_untrusted_persists_immutable_snapshot() {
        let rig = B3Rig::new(None).await;
        let command = b3_command("fmt", "echo", &["ok"], ".");
        write_b3_config(
            &rig.worktree_root,
            &b3_toml("quick_actions", "fmt", "echo", &["ok"], "."),
        );
        let mut subscription = rig
            .handle
            .bus()
            .open_subscription(&rig.storage, &rig.tid, 0)
            .await
            .expect("b3 subscribe");
        let response = rig
            .submit(
                "b3-q-untrusted",
                rig.quick_run("b3-q-untrusted", &rig.wt_ws, Some(&rig.tid), "fmt"),
            )
            .await;
        assert_eq!(response.status, CommandStatus::Accepted, "{response:?}");
        let result: QuickActionRunResult =
            serde_json::from_value(response.data).expect("b3 run result");
        let approval_id = match result {
            QuickActionRunResult::ApprovalRequired {
                workspace_id,
                approval,
            } => {
                assert_eq!(workspace_id, rig.wt_ws);
                assert_eq!(approval.thread_id.as_deref(), Some(rig.tid.as_str()));
                assert_eq!(approval.status, ActionApprovalStatus::Pending);
                approval.approval_id
            }
            other => panic!("expected approval_required, got {other:?}"),
        };
        let row = rig
            .approval(&approval_id)
            .await
            .expect("persisted approval");
        assert_eq!(row.workspace_id, rig.wt_ws);
        assert_eq!(row.thread_id.as_deref(), Some(rig.tid.as_str()));
        assert_eq!(row.action_id, "fmt");
        assert_eq!(
            row.command_sha256,
            canonical_sha256("fmt", std::slice::from_ref(&command))
        );
        assert_eq!(
            serde_json::from_str::<Vec<QuickActionCommand>>(&row.canonical_commands_json)
                .expect("snapshot json"),
            vec![command]
        );
        assert!(rig.quick.calls().spawned.is_empty());
        let envelope = recv_event(&mut subscription.rx, |event| {
            matches!(&event.event, ServerEvent::ActionApprovalRequested { .. })
        })
        .await;
        assert!(
            matches!(&envelope.event, ServerEvent::ActionApprovalRequested { approval, .. }
            if approval.approval_id == approval_id)
        );
        rig.handle.shutdown().await;
    }

    // REQ-005 / AC-009: strict precedence, receipt idempotency and no second PTY.
    #[tokio::test]
    async fn b3_approval_respond_precedence_missing_idempotent_and_resolved() {
        let rig = B3Rig::new(None).await;
        write_b3_config(
            &rig.worktree_root,
            &b3_toml("quick_actions", "fmt", "echo", &["ok"], "."),
        );
        let approval_id = b3_pending_approval(&rig, &rig.wt_ws, "fmt", Some(&rig.tid)).await;
        assert_code(
            &rig.submit(
                "b3-r-missing",
                rig.respond("b3-r-missing", "no-such", ActionApprovalOutcome::AllowOnce),
            )
            .await,
            ErrorCode::NotFound,
        );
        let first = rig
            .submit(
                "b3-r-once",
                rig.respond("b3-r-once", &approval_id, ActionApprovalOutcome::AllowOnce),
            )
            .await;
        assert_eq!(first.status, CommandStatus::Accepted, "{first:?}");
        let again = rig
            .submit(
                "b3-r-once",
                rig.respond("b3-r-once", &approval_id, ActionApprovalOutcome::AllowOnce),
            )
            .await;
        assert_eq!(again.status, CommandStatus::AlreadyAccepted);
        assert_eq!(again.data, first.data);
        assert_code(
            &rig.submit(
                "b3-r-new",
                rig.respond("b3-r-new", &approval_id, ActionApprovalOutcome::AllowOnce),
            )
            .await,
            ErrorCode::ApprovalAlreadyResolved,
        );
        add_approval(&rig.storage, "b3-cancelled", &rig.pid, &rig.wt_ws).await;
        let clean = rig
            .submit(
                "b3-clean",
                Command::WorkspaceClean {
                    project_id: rig.pid.clone(),
                    workspace_id: rig.wt_ws.clone(),
                    force: true,
                },
            )
            .await;
        assert_eq!(clean.status, CommandStatus::Accepted, "{clean:?}");
        assert_code(
            &rig.submit(
                "b3-r-cancelled",
                rig.respond(
                    "b3-r-cancelled",
                    "b3-cancelled",
                    ActionApprovalOutcome::AllowOnce,
                ),
            )
            .await,
            ErrorCode::ApprovalAlreadyResolved,
        );
        assert_eq!(rig.quick.calls().spawned.len(), 1);
        rig.handle.shutdown().await;
    }

    // REQ-005 / AC-009: denied marks the row and runs nothing.
    #[tokio::test]
    async fn b3_approval_respond_denied_marks_denied_without_spawn() {
        let rig = B3Rig::new(None).await;
        write_b3_config(
            &rig.worktree_root,
            &b3_toml("quick_actions", "fmt", "echo", &["ok"], "."),
        );
        let approval_id = b3_pending_approval(&rig, &rig.wt_ws, "fmt", Some(&rig.tid)).await;
        let mut subscription = rig
            .handle
            .bus()
            .open_subscription(&rig.storage, &rig.tid, 0)
            .await
            .expect("b3 subscribe");
        let response = rig
            .submit(
                "b3-r-denied",
                rig.respond("b3-r-denied", &approval_id, ActionApprovalOutcome::Denied),
            )
            .await;
        assert_eq!(response.status, CommandStatus::Accepted, "{response:?}");
        let result: ActionApprovalRespondResult =
            serde_json::from_value(response.data).expect("b3 respond result");
        assert_eq!(result.pty_session_id, None);
        assert_eq!(result.approval.status, ActionApprovalStatus::Denied);
        assert_eq!(
            rig.approval(&approval_id).await.expect("row").status,
            ActionApprovalStatus::Denied
        );
        assert!(rig.quick.calls().spawned.is_empty());
        let envelope = recv_event(&mut subscription.rx, |event| {
            matches!(&event.event, ServerEvent::ActionApprovalResolved { .. })
        })
        .await;
        assert!(
            matches!(&envelope.event, ServerEvent::ActionApprovalResolved { pty_session_id, .. }
            if pty_session_id.is_none())
        );
        rig.handle.shutdown().await;
    }

    // REQ-005 / AC-009: non-active workspace and symlink escape leave zero side effects.
    #[tokio::test]
    async fn b3_approval_respond_inactive_workspace_and_symlink_swap_zero_side_effects() {
        let rig = B3Rig::new(None).await;
        write_b3_config(
            &rig.worktree_root,
            &b3_toml("quick_actions", "fmt", "echo", &["ok"], "."),
        );
        let approval_id = b3_pending_approval(&rig, &rig.wt_ws, "fmt", Some(&rig.tid)).await;
        let mut subscription = rig
            .handle
            .bus()
            .open_subscription(&rig.storage, &rig.tid, 0)
            .await
            .expect("b3 subscribe");
        set_workspace_status(&rig.storage, &rig.wt_ws, WorkspaceStatus::Archived).await;
        assert_code(
            &rig.submit(
                "b3-r-archived",
                rig.respond(
                    "b3-r-archived",
                    &approval_id,
                    ActionApprovalOutcome::AllowOnce,
                ),
            )
            .await,
            ErrorCode::InvalidState,
        );
        assert_eq!(
            rig.approval(&approval_id).await.expect("row").status,
            ActionApprovalStatus::Pending
        );
        assert!(rig.quick.calls().spawned.is_empty());
        assert!(!rig.trust_path.exists());
        b3_no_event(&mut subscription.rx, |event| {
            matches!(&event.event, ServerEvent::ActionApprovalResolved { .. })
        })
        .await;
        rig.handle.shutdown().await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn b3_approval_respond_symlink_swap_rejects_with_zero_side_effects() {
        use std::os::unix::fs::symlink;

        let rig = B3Rig::new(None).await;
        let inner = rig.worktree_root.join("inner");
        let outside = rig.project_root.join("elsewhere");
        std::fs::create_dir_all(&inner).expect("inner dir");
        std::fs::create_dir_all(&outside).expect("outside dir");
        let link = rig.worktree_root.join("link");
        symlink(&inner, &link).expect("valid symlink");
        write_b3_config(
            &rig.worktree_root,
            &b3_toml("quick_actions", "fmt", "echo", &["ok"], "link"),
        );
        let approval_id = b3_pending_approval(&rig, &rig.wt_ws, "fmt", Some(&rig.tid)).await;
        let mut subscription = rig
            .handle
            .bus()
            .open_subscription(&rig.storage, &rig.tid, 0)
            .await
            .expect("b3 subscribe");
        std::fs::remove_file(&link).expect("remove symlink");
        symlink(&outside, &link).expect("escaped symlink");
        assert_code(
            &rig.submit(
                "b3-r-symlink",
                rig.respond(
                    "b3-r-symlink",
                    &approval_id,
                    ActionApprovalOutcome::TrustAlways,
                ),
            )
            .await,
            ErrorCode::ValidationFailed,
        );
        assert_eq!(
            rig.approval(&approval_id).await.expect("row").status,
            ActionApprovalStatus::Pending
        );
        assert!(rig.quick.calls().spawned.is_empty());
        assert!(!rig.trust_path.exists());
        b3_no_event(&mut subscription.rx, |event| {
            matches!(&event.event, ServerEvent::ActionApprovalResolved { .. })
        })
        .await;
        rig.handle.shutdown().await;
    }

    // REQ-005 / AC-009: spawn failures leave the approval pending and the trust store untouched.
    #[tokio::test]
    async fn b3_approval_respond_spawn_failure_zero_side_effects() {
        let rig = B3Rig::new(None).await;
        write_b3_config(
            &rig.worktree_root,
            &b3_toml("quick_actions", "fmt", "echo", &["ok"], "."),
        );
        rig.quick.set_outcome(B3SpawnOutcome::Quota);
        let approval_id = b3_pending_approval(&rig, &rig.wt_ws, "fmt", Some(&rig.tid)).await;
        let mut subscription = rig
            .handle
            .bus()
            .open_subscription(&rig.storage, &rig.tid, 0)
            .await
            .expect("b3 subscribe");
        assert_code(
            &rig.submit(
                "b3-r-quota",
                rig.respond("b3-r-quota", &approval_id, ActionApprovalOutcome::AllowOnce),
            )
            .await,
            ErrorCode::QuotaExceeded,
        );
        assert_eq!(
            rig.approval(&approval_id).await.expect("row").status,
            ActionApprovalStatus::Pending
        );
        assert!(!rig.trust_path.exists());
        b3_no_event(&mut subscription.rx, |event| {
            matches!(&event.event, ServerEvent::ActionApprovalResolved { .. })
        })
        .await;
        rig.quick.set_outcome(B3SpawnOutcome::System);
        assert_code(
            &rig.submit(
                "b3-r-os",
                rig.respond("b3-r-os", &approval_id, ActionApprovalOutcome::AllowOnce),
            )
            .await,
            ErrorCode::Internal,
        );
        assert_eq!(
            rig.approval(&approval_id).await.expect("row").status,
            ActionApprovalStatus::Pending
        );
        assert!(!rig.trust_path.exists());
        b3_no_event(&mut subscription.rx, |event| {
            matches!(&event.event, ServerEvent::ActionApprovalResolved { .. })
        })
        .await;
        rig.handle.shutdown().await;
    }

    // REQ-005 / AC-009: allow_once replays the persisted snapshot despite config tampering.
    #[tokio::test]
    async fn b3_approval_respond_allow_once_runs_persisted_snapshot() {
        let rig = B3Rig::new(None).await;
        let command = b3_command("fmt", "echo", &["ok"], ".");
        write_b3_config(
            &rig.worktree_root,
            &b3_toml("quick_actions", "fmt", "echo", &["ok"], "."),
        );
        let approval_id = b3_pending_approval(&rig, &rig.wt_ws, "fmt", Some(&rig.tid)).await;
        write_b3_config(
            &rig.worktree_root,
            &b3_toml("quick_actions", "fmt", "echo", &["TAMPERED"], "."),
        );
        let response = rig
            .submit(
                "b3-r-allow",
                rig.respond("b3-r-allow", &approval_id, ActionApprovalOutcome::AllowOnce),
            )
            .await;
        assert_eq!(response.status, CommandStatus::Accepted, "{response:?}");
        let result: ActionApprovalRespondResult =
            serde_json::from_value(response.data).expect("b3 respond result");
        assert_eq!(result.pty_session_id.as_deref(), Some("pty-b3-1"));
        assert_eq!(
            rig.approval(&approval_id).await.expect("row").status,
            ActionApprovalStatus::AllowedOnce
        );
        let spawned = rig.quick.calls().spawned;
        assert_eq!(spawned.len(), 1);
        assert_eq!(spawned[0].commands, vec![command]);
        assert!(!rig.trust_path.exists());
        rig.handle.shutdown().await;
    }

    // REQ-005 / AC-009: trust_always overwrites the old digest at a 0600 store path.
    #[tokio::test]
    async fn b3_approval_respond_trust_always_writes_and_overwrites_hash() {
        let rig = B3Rig::new(None).await;
        let command = b3_command("fmt", "echo", &["ok"], ".");
        write_b3_config(
            &rig.worktree_root,
            &b3_toml("quick_actions", "fmt", "echo", &["ok"], "."),
        );
        rig.seed_trust(&rig.project_root, "fmt", "old-hash");
        let approval_id = b3_pending_approval(&rig, &rig.wt_ws, "fmt", Some(&rig.tid)).await;
        let response = rig
            .submit(
                "b3-r-trust",
                rig.respond(
                    "b3-r-trust",
                    &approval_id,
                    ActionApprovalOutcome::TrustAlways,
                ),
            )
            .await;
        assert_eq!(response.status, CommandStatus::Accepted, "{response:?}");
        let result: ActionApprovalRespondResult =
            serde_json::from_value(response.data).expect("b3 respond result");
        assert_eq!(result.pty_session_id.as_deref(), Some("pty-b3-1"));
        assert_eq!(
            rig.approval(&approval_id).await.expect("row").status,
            ActionApprovalStatus::TrustedAlways
        );
        let sha = canonical_sha256("fmt", std::slice::from_ref(&command));
        let contents = std::fs::read_to_string(&rig.trust_path).expect("trust file");
        assert!(contents.contains(&sha), "new digest persisted: {contents}");
        assert!(
            !contents.contains("old-hash"),
            "old digest overwritten: {contents}"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&rig.trust_path)
                .expect("trust metadata")
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        assert_eq!(rig.quick.calls().closed, Vec::<String>::new());
        rig.handle.shutdown().await;
    }

    // REQ-005 / AC-009: a failed trust write closes the new PTY and keeps the approval pending.
    #[tokio::test]
    async fn b3_approval_respond_trust_write_failure_closes_session_and_keeps_pending() {
        let dir = tempfile::tempdir().expect("b3 trust temp");
        let blocker = dir.path().join("blocker");
        std::fs::write(&blocker, b"not a directory").expect("blocking file");
        let rig = B3Rig::new(Some(blocker.join("trusted_actions.json"))).await;
        add_approval(&rig.storage, "b3-trust-fail", &rig.pid, &rig.wt_ws).await;
        let mut subscription = rig
            .handle
            .bus()
            .open_subscription(&rig.storage, &rig.tid, 0)
            .await
            .expect("b3 subscribe");
        let response = rig
            .submit(
                "b3-r-trust-fail",
                rig.respond(
                    "b3-r-trust-fail",
                    "b3-trust-fail",
                    ActionApprovalOutcome::TrustAlways,
                ),
            )
            .await;
        assert_eq!(response.status, CommandStatus::Rejected, "{response:?}");
        assert_eq!(
            rig.approval("b3-trust-fail").await.expect("row").status,
            ActionApprovalStatus::Pending
        );
        assert_eq!(rig.quick.calls().closed, vec!["pty-b3-1".to_owned()]);
        b3_no_event(&mut subscription.rx, |event| {
            matches!(&event.event, ServerEvent::ActionApprovalResolved { .. })
        })
        .await;
        rig.handle.shutdown().await;
    }

    // REQ-005 / AC-009: subscribe surfaces only pending approvals of the thread's workspace.
    #[tokio::test]
    async fn b3_thread_subscribe_action_approvals_are_workspace_scoped() {
        let rig = B3Rig::new(None).await;
        let main_thread = "b3-main-thread";
        add_thread(&rig.storage, &rig.pid, &rig.main_ws, main_thread).await;
        add_approval(&rig.storage, "b3-wt-pending", &rig.pid, &rig.wt_ws).await;
        add_approval(&rig.storage, "b3-main-pending", &rig.pid, &rig.main_ws).await;
        add_approval(&rig.storage, "b3-wt-cancelled", &rig.pid, &rig.wt_ws).await;
        rig.storage
            .execute_write(
                "UPDATE proj_action_approvals SET status = 'cancelled' WHERE approval_id = 'b3-wt-cancelled'",
            )
            .await
            .expect("cancel approval");

        async fn ids(rig: &B3Rig, thread: &str) -> Vec<String> {
            let response = rig
                .submit(
                    "b3-subscribe",
                    Command::ThreadSubscribe(ThreadSubscribeParams {
                        thread_id: thread.to_owned(),
                        last_seq: 0,
                    }),
                )
                .await;
            assert_eq!(response.status, CommandStatus::Accepted, "{response:?}");
            let result: ThreadSubscribeResult =
                serde_json::from_value(response.data).expect("subscribe result");
            result
                .action_approvals
                .into_iter()
                .map(|approval| approval.approval_id)
                .collect()
        }

        assert_eq!(ids(&rig, &rig.tid).await, vec!["b3-wt-pending".to_owned()]);
        assert_eq!(
            ids(&rig, main_thread).await,
            vec!["b3-main-pending".to_owned()]
        );
        rig.handle.shutdown().await;
    }

    fn b3_thread_create(_id: &str, project_id: &str, mode: Option<WorkspaceMode>) -> Command {
        Command::ThreadCreate(ThreadCreateParams {
            project_id: project_id.to_owned(),
            title: "B3 setup".to_owned(),
            provider: "codex".to_owned(),
            model: "model-a".to_owned(),
            reasoning_effort: None,
            permission_mode: PermissionMode::Supervised,
            interaction_mode: InteractionMode::Normal,
            workspace_mode: mode,
        })
    }

    async fn b3_new_worktree_ws(rig: &B3Rig) -> String {
        rig.storage
            .list_workspaces(&rig.pid)
            .await
            .expect("workspaces")
            .into_iter()
            .find(|workspace| {
                workspace.kind == WorkspaceKind::Worktree && workspace.workspace_id != rig.wt_ws
            })
            .expect("newly created worktree workspace")
            .workspace_id
    }

    // REQ-005 / AC-009: creating on main never evaluates setup_actions.
    #[tokio::test]
    async fn b3_thread_create_on_main_never_evaluates_setup_actions() {
        let rig = B3Rig::new(None).await;
        write_b3_config(
            &rig.project_root,
            &b3_toml("setup_actions", "setup", "echo", &["setup"], "."),
        );
        let response = rig
            .submit(
                "b3-create-main",
                b3_thread_create("b3-create-main", &rig.pid, Some(WorkspaceMode::Main)),
            )
            .await;
        assert_eq!(response.status, CommandStatus::Accepted, "{response:?}");
        assert!(rig.quick.calls().spawned.is_empty());
        assert!(
            rig.storage
                .list_pending_action_approvals(&rig.main_ws)
                .await
                .expect("pending")
                .is_empty()
        );
        assert!(
            rig.storage
                .list_pending_action_approvals(&rig.wt_ws)
                .await
                .expect("pending")
                .is_empty()
        );
        rig.handle.shutdown().await;
    }

    // REQ-005 / AC-009: a new worktree runs trusted setup actions immediately.
    #[tokio::test]
    async fn b3_thread_create_new_worktree_runs_trusted_setup_actions() {
        let rig = B3Rig::new(None).await;
        let command = b3_command("setup", "echo", &["setup"], ".");
        write_b3_config(
            &rig.project_root.join("worktree"),
            &b3_toml("setup_actions", "setup", "echo", &["setup"], "."),
        );
        let sha = canonical_sha256("setup", std::slice::from_ref(&command));
        rig.seed_trust(&rig.project_root, "setup", &sha);
        let response = rig
            .submit(
                "b3-create-wt",
                b3_thread_create("b3-create-wt", &rig.pid, Some(WorkspaceMode::Worktree)),
            )
            .await;
        assert_eq!(response.status, CommandStatus::Accepted, "{response:?}");
        let thread_id = response.data["thread_id"]
            .as_str()
            .expect("thread id")
            .to_owned();
        let ws = b3_new_worktree_ws(&rig).await;
        let spawned = rig.quick.calls().spawned;
        assert_eq!(spawned.len(), 1);
        assert_eq!(spawned[0].workspace_id, ws);
        assert_eq!(spawned[0].commands, vec![command]);
        let subscription = rig
            .handle
            .bus()
            .open_subscription(&rig.storage, &thread_id, 0)
            .await
            .expect("b3 subscribe");
        let envelope = b3_replay_event(&subscription.replay, |event| {
            matches!(&event.event, ServerEvent::QuickActionsUpdated { .. })
        });
        assert!(
            matches!(&envelope.event, ServerEvent::QuickActionsUpdated { workspace_id }
            if workspace_id == &ws)
        );
        rig.handle.shutdown().await;
    }

    // REQ-019 / AC-025: one persisted worktree card carries the checkout identity, the ordered
    // setup actions, their statuses and the PTY session ids.
    #[tokio::test]
    async fn b3_thread_create_emits_one_worktree_setup_card_with_statuses_and_pty_ids() {
        let rig = B3Rig::new(None).await;
        let config = [
            b3_toml("setup_actions", "run", "echo", &["run"], "."),
            b3_toml("setup_actions", "review", "echo", &["review"], "."),
            b3_toml("setup_actions", "fail", "echo", &["fail"], "."),
        ]
        .concat();
        write_b3_config(&rig.project_root.join("worktree"), &config);
        for action in ["run", "fail"] {
            let command = b3_command(action, "echo", &[action], ".");
            rig.seed_trust(
                &rig.project_root,
                action,
                &canonical_sha256(action, std::slice::from_ref(&command)),
            );
        }
        rig.quick.set_running(true);
        rig.quick.set_action_outcome("fail", B3SpawnOutcome::Quota);

        let response = rig
            .submit(
                "b3-card",
                b3_thread_create("b3-card", &rig.pid, Some(WorkspaceMode::Worktree)),
            )
            .await;
        assert_eq!(response.status, CommandStatus::Accepted, "{response:?}");
        let thread_id = response.data["thread_id"]
            .as_str()
            .expect("thread id")
            .to_owned();

        let cards = setup_card_activities(&rig.storage, &thread_id).await;
        assert_eq!(
            cards.len(),
            1,
            "a new worktree must emit exactly one persisted setup card: {cards:?}"
        );
        let payload = &cards[0]["activity"]["payload"];
        assert_eq!(payload["branch"], json!("B3 setup"));
        assert_eq!(payload["base_branch"], json!("main"));
        assert_eq!(
            payload["path"],
            json!(rig.project_root.join("worktree").to_string_lossy())
        );

        let actions = payload["setup_actions"]
            .as_array()
            .expect("setup actions array");
        assert_eq!(actions.len(), 3);
        let ids: Vec<&str> = actions
            .iter()
            .map(|action| action["action_id"].as_str().expect("action id"))
            .collect();
        assert_eq!(ids, vec!["run", "review", "fail"]);
        assert_eq!(actions[0]["status"], json!("running"));
        assert_eq!(actions[0]["pty_session_id"], json!("pty-b3-1"));
        assert_eq!(actions[0]["output_available"], json!(true));
        assert_eq!(actions[0]["commands"][0]["command"], json!("echo"));
        assert_eq!(actions[0]["commands"][0]["args"], json!(["run"]));
        assert_eq!(actions[1]["status"], json!("pending_approval"));
        assert_eq!(actions[1]["pty_session_id"], Value::Null);
        assert_eq!(actions[2]["status"], json!("failed"));
        assert_eq!(actions[2]["pty_session_id"], Value::Null);
        assert_eq!(actions[2]["output_available"], json!(false));
        assert!(
            actions[2]["reason"]
                .as_str()
                .is_some_and(|reason| reason.contains("quota")),
            "the failed action must carry its reason: {:?}",
            actions[2]["reason"]
        );
        rig.handle.shutdown().await;
    }

    // REQ-019 / AC-025: a retained terminal that is gone reports unavailable output instead of a
    // permanently running setup action.
    #[tokio::test]
    async fn b3_setup_card_reports_unavailable_output_when_pty_was_purged() {
        let rig = B3Rig::new(None).await;
        let config = b3_toml("setup_actions", "build", "echo", &["build"], ".");
        write_b3_config(&rig.project_root.join("worktree"), &config);
        let command = b3_command("build", "echo", &["build"], ".");
        rig.seed_trust(
            &rig.project_root,
            "build",
            &canonical_sha256("build", std::slice::from_ref(&command)),
        );
        rig.quick.set_running(false);

        let response = rig
            .submit(
                "b3-purged",
                b3_thread_create("b3-purged", &rig.pid, Some(WorkspaceMode::Worktree)),
            )
            .await;
        assert_eq!(response.status, CommandStatus::Accepted, "{response:?}");
        let thread_id = response.data["thread_id"]
            .as_str()
            .expect("thread id")
            .to_owned();
        let cards = setup_card_activities(&rig.storage, &thread_id).await;
        assert_eq!(cards.len(), 1, "{cards:?}");
        let action = &cards[0]["activity"]["payload"]["setup_actions"][0];
        assert_eq!(
            action["status"],
            json!("succeeded"),
            "a purged terminal must not stay running: {action}"
        );
        assert_eq!(
            action["output_available"],
            json!(false),
            "a purged terminal reports that the setup tail is unavailable: {action}"
        );
        rig.handle.shutdown().await;
    }

    async fn setup_card_activities(storage: &Storage, thread_id: &str) -> Vec<Value> {
        committed_payloads(storage, thread_id, "activity")
            .await
            .into_iter()
            .filter(|event| event["activity"]["kind"] == json!("worktree_setup"))
            .collect()
    }

    // REQ-005 / AC-009: a setup spawn failure still creates the thread with a System warning.
    #[tokio::test]
    async fn b3_thread_create_setup_action_spawn_failure_still_succeeds() {
        let rig = B3Rig::new(None).await;
        let command = b3_command("setup", "echo", &["setup"], ".");
        write_b3_config(
            &rig.project_root.join("worktree"),
            &b3_toml("setup_actions", "setup", "echo", &["setup"], "."),
        );
        rig.seed_trust(
            &rig.project_root,
            "setup",
            &canonical_sha256("setup", std::slice::from_ref(&command)),
        );
        rig.quick.set_outcome(B3SpawnOutcome::Quota);
        let response = rig
            .submit(
                "b3-create-fail",
                b3_thread_create("b3-create-fail", &rig.pid, Some(WorkspaceMode::Worktree)),
            )
            .await;
        assert_eq!(response.status, CommandStatus::Accepted, "{response:?}");
        let thread_id = response.data["thread_id"]
            .as_str()
            .expect("thread id")
            .to_owned();
        let subscription = rig
            .handle
            .bus()
            .open_subscription(&rig.storage, &thread_id, 0)
            .await
            .expect("b3 subscribe");
        let envelope = b3_replay_event(&subscription.replay, |event| {
            matches!(&event.event, ServerEvent::Activity { activity }
                if activity.kind == ActivityKind::System)
        });
        assert!(matches!(&envelope.event, ServerEvent::Activity { .. }));
        assert!(!subscription.replay.iter().any(|event| {
            matches!(&event.event, ServerEvent::QuickActionsUpdated { .. })
                || matches!(&event.event, ServerEvent::ActionApprovalRequested { .. })
        }));
        rig.handle.shutdown().await;
    }

    // REQ-005 / AC-009: untrusted setup actions persist a pending row and broadcast a request.
    #[tokio::test]
    async fn b3_thread_create_untrusted_setup_action_creates_pending() {
        let rig = B3Rig::new(None).await;
        write_b3_config(
            &rig.project_root.join("worktree"),
            &b3_toml("setup_actions", "setup", "echo", &["setup"], "."),
        );
        let response = rig
            .submit(
                "b3-create-untrusted",
                b3_thread_create(
                    "b3-create-untrusted",
                    &rig.pid,
                    Some(WorkspaceMode::Worktree),
                ),
            )
            .await;
        assert_eq!(response.status, CommandStatus::Accepted, "{response:?}");
        let thread_id = response.data["thread_id"]
            .as_str()
            .expect("thread id")
            .to_owned();
        let ws = b3_new_worktree_ws(&rig).await;
        let pending = rig
            .storage
            .list_pending_action_approvals(&ws)
            .await
            .expect("pending");
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].action_id, "setup");
        assert!(rig.quick.calls().spawned.is_empty());
        let subscription = rig
            .handle
            .bus()
            .open_subscription(&rig.storage, &thread_id, 0)
            .await
            .expect("b3 subscribe");
        let envelope = b3_replay_event(&subscription.replay, |event| {
            matches!(&event.event, ServerEvent::ActionApprovalRequested { .. })
        });
        assert!(
            matches!(&envelope.event, ServerEvent::ActionApprovalRequested { approval, .. }
            if approval.approval_id == pending[0].approval_id)
        );
        rig.handle.shutdown().await;
    }

    // REQ-005 / AC-008: malformed or escaping setup actions are skipped with a warning.
    #[tokio::test]
    async fn b3_thread_create_malformed_or_bad_cwd_setup_actions_skipped() {
        let rig = B3Rig::new(None).await;
        write_b3_config(&rig.project_root.join("worktree"), "not = [valid toml");
        let first = rig
            .submit(
                "b3-create-bad-toml",
                b3_thread_create(
                    "b3-create-bad-toml",
                    &rig.pid,
                    Some(WorkspaceMode::Worktree),
                ),
            )
            .await;
        assert_eq!(first.status, CommandStatus::Accepted, "{first:?}");
        let thread_id = first.data["thread_id"]
            .as_str()
            .expect("thread id")
            .to_owned();
        let ws = b3_new_worktree_ws(&rig).await;
        let subscription = rig
            .handle
            .bus()
            .open_subscription(&rig.storage, &thread_id, 0)
            .await
            .expect("b3 subscribe");
        let envelope = b3_replay_event(&subscription.replay, |event| {
            matches!(&event.event, ServerEvent::Activity { activity }
                if activity.kind == ActivityKind::System || activity.kind == ActivityKind::Error)
        });
        assert!(matches!(&envelope.event, ServerEvent::Activity { .. }));
        assert!(
            rig.storage
                .list_pending_action_approvals(&ws)
                .await
                .expect("pending")
                .is_empty()
        );
        assert!(rig.quick.calls().spawned.is_empty());

        let rig2 = B3Rig::new(None).await;
        write_b3_config(
            &rig2.project_root.join("worktree"),
            &b3_toml("setup_actions", "setup", "echo", &["bad"], "../outside"),
        );
        let second = rig2
            .submit(
                "b3-create-bad-cwd",
                b3_thread_create(
                    "b3-create-bad-cwd",
                    &rig2.pid,
                    Some(WorkspaceMode::Worktree),
                ),
            )
            .await;
        assert_eq!(second.status, CommandStatus::Accepted, "{second:?}");
        let ws2 = b3_new_worktree_ws(&rig2).await;
        assert!(
            rig2.storage
                .list_pending_action_approvals(&ws2)
                .await
                .expect("pending")
                .is_empty()
        );
        assert!(rig2.quick.calls().spawned.is_empty());
        rig.handle.shutdown().await;
        rig2.handle.shutdown().await;
    }

    // REQ-005 / AC-009: startup reconciliation cancels approvals left pending by a prior run.
    #[tokio::test]
    async fn b3_startup_reconciliation_cancels_pending_approvals() {
        let dir = tempfile::tempdir().expect("b3 startup temp");
        let storage = open_storage(dir.path()).await;
        let root = dir.path().join("project");
        std::fs::create_dir_all(&root).expect("project root");
        let pid = storage
            .create_project("B3 startup", &root.to_string_lossy(), "main")
            .await
            .expect("project")
            .project_id;
        let ws = storage
            .list_workspaces(&pid)
            .await
            .expect("workspaces")
            .into_iter()
            .find(|workspace| workspace.kind == WorkspaceKind::Main)
            .expect("main workspace")
            .workspace_id;
        add_approval(&storage, "b3-startup-pending", &pid, &ws).await;
        assert_eq!(
            storage
                .get_action_approval("b3-startup-pending")
                .await
                .expect("row")
                .expect("exists")
                .status,
            ActionApprovalStatus::Pending
        );
        let blobs = BlobStore::new(dir.path().join("blobs"));
        let registry: Arc<dyn ProviderRegistry> = Arc::new(MockRegistry::new(Vec::new()));
        let ports = Arc::new(FakePorts::default());
        let runtime_config = RuntimeConfig {
            trust_store_path: dir.path().join("trusted_actions.json"),
            ..Default::default()
        };
        let handle = Runtime::spawn_with_ports(
            storage.clone(),
            registry,
            blobs,
            runtime_config,
            RuntimePorts {
                git: ports.clone() as Arc<dyn GitWorkspacePort>,
                watcher: ports.clone() as Arc<dyn WorkspaceWatcherPort>,
                quick_action: Arc::new(B3QuickPorts::default()) as Arc<dyn QuickActionRunnerPort>,
                ..RuntimePorts::default()
            },
        )
        .await
        .expect("b3 runtime");
        assert_eq!(
            storage
                .get_action_approval("b3-startup-pending")
                .await
                .expect("row")
                .expect("exists")
                .status,
            ActionApprovalStatus::Cancelled
        );
        handle.shutdown().await;
    }
}

// AC-006: committed thread status changes must carry the current thread row in thread_updated.
#[derive(Debug)]
struct ThreadUpdateEvent {
    seq: i64,
    created_at: i64,
    thread: braid_protocol::domain::Thread,
}

async fn max_event_seq(storage: &Storage) -> i64 {
    storage
        .read_scalar_i64("SELECT COALESCE(MAX(seq), 0) FROM events")
        .await
        .expect("max committed seq")
}

async fn committed_thread_updates(storage: &Storage, thread_id: &str) -> Vec<ThreadUpdateEvent> {
    let rows = sqlx::query(
        "SELECT seq, created_at, payload_json FROM events \
         WHERE stream_id = ? AND event_type = 'thread_updated' ORDER BY seq",
    )
    .bind(format!("thread:{thread_id}"))
    .fetch_all(storage.read_pool())
    .await
    .expect("committed thread_updated events");
    rows.iter()
        .map(|row| {
            let seq: i64 = row.try_get("seq").expect("seq");
            let created_at: i64 = row.try_get("created_at").expect("created_at");
            let raw: String = row.try_get("payload_json").expect("payload");
            let event: ServerEvent = serde_json::from_str(&raw).expect("event payload");
            let ServerEvent::ThreadUpdated { thread } = event else {
                panic!("thread_updated payload carried a different event");
            };
            ThreadUpdateEvent {
                seq,
                created_at,
                thread,
            }
        })
        .collect()
}

async fn first_event_after(
    storage: &Storage,
    thread_id: &str,
    event_type: &str,
    after_seq: i64,
) -> (i64, i64) {
    let rows = sqlx::query(
        "SELECT seq, created_at FROM events \
         WHERE stream_id = ? AND event_type = ? AND seq > ? ORDER BY seq LIMIT 1",
    )
    .bind(format!("thread:{thread_id}"))
    .bind(event_type)
    .bind(after_seq)
    .fetch_all(storage.read_pool())
    .await
    .expect("trigger event lookup");
    let row = rows.first().unwrap_or_else(|| {
        panic!("no {event_type} committed after seq {after_seq} on thread {thread_id}")
    });
    (
        row.try_get("seq").expect("trigger seq"),
        row.try_get("created_at").expect("trigger created_at"),
    )
}

async fn event_for_turn(
    storage: &Storage,
    thread_id: &str,
    event_type: &str,
    turn_id: &str,
) -> (i64, i64) {
    let rows = sqlx::query(
        "SELECT seq, created_at, payload_json FROM events \
         WHERE stream_id = ? AND event_type = ? ORDER BY seq",
    )
    .bind(format!("thread:{thread_id}"))
    .bind(event_type)
    .fetch_all(storage.read_pool())
    .await
    .expect("turn event lookup");
    for row in &rows {
        let raw: String = row.try_get("payload_json").expect("payload");
        let payload: Value = serde_json::from_str(&raw).expect("event json");
        if payload["turn"]["turn_id"].as_str() == Some(turn_id) {
            return (
                row.try_get("seq").expect("seq"),
                row.try_get("created_at").expect("created_at"),
            );
        }
    }
    panic!("no {event_type} committed for turn {turn_id}");
}

async fn assert_status_thread_update_at(
    storage: &Storage,
    thread_id: &str,
    expected_status: ThreadStatus,
    trigger_created_at: i64,
    cursor: i64,
) -> i64 {
    let stored = storage
        .get_thread(thread_id)
        .await
        .expect("thread lookup")
        .expect("thread exists");
    assert_eq!(
        stored.status, expected_status,
        "the persisted status must be {expected_status:?} before the event check"
    );
    let updates = committed_thread_updates(storage, thread_id).await;
    let seqs: Vec<i64> = updates.iter().map(|update| update.seq).collect();
    assert!(
        seqs.windows(2).all(|pair| pair[0] < pair[1]),
        "committed event seq must stay strictly monotonic: {seqs:?}"
    );
    let matches: Vec<&ThreadUpdateEvent> = updates
        .iter()
        .filter(|update| {
            update.seq > cursor
                && update.created_at == trigger_created_at
                && update.thread.status == expected_status
                && update.thread.thread_id == stored.thread_id
                && update.thread.project_id == stored.project_id
                && update.thread.workspace_id == stored.workspace_id
                && update.thread.title == stored.title
                && update.thread.provider == stored.provider
                && update.thread.queue_held == stored.queue_held
        })
        .collect();
    assert!(
        !matches.is_empty(),
        "expected a thread_updated carrying the current {expected_status:?} thread row in the \
         transition transaction, but the committed updates were: {updates:?}"
    );
    matches[0].seq
}

async fn assert_status_thread_update(
    storage: &Storage,
    thread_id: &str,
    expected_status: ThreadStatus,
    trigger_type: &str,
    cursor: i64,
) -> i64 {
    let (_, created_at) = first_event_after(storage, thread_id, trigger_type, cursor).await;
    assert_status_thread_update_at(storage, thread_id, expected_status, created_at, cursor).await
}

// A queued turn can dispatch and finish before a live-row re-read observes the intermediate
// status, so assert the committed envelope captured by the status write instead. The live row is
// read only for fields that are stable across these transitions, never for `status`.
async fn committed_status_update_seq(
    storage: &Storage,
    thread_id: &str,
    expected_status: ThreadStatus,
    trigger_created_at: i64,
    cursor: i64,
) -> i64 {
    let stored = storage
        .get_thread(thread_id)
        .await
        .expect("thread lookup")
        .expect("thread exists");
    let updates = committed_thread_updates(storage, thread_id).await;
    let seqs: Vec<i64> = updates.iter().map(|update| update.seq).collect();
    assert!(
        seqs.windows(2).all(|pair| pair[0] < pair[1]),
        "committed event seq must stay strictly monotonic: {seqs:?}"
    );
    let matches: Vec<&ThreadUpdateEvent> = updates
        .iter()
        .filter(|update| {
            update.seq > cursor
                && update.created_at == trigger_created_at
                && update.thread.status == expected_status
                && update.thread.thread_id == stored.thread_id
                && update.thread.project_id == stored.project_id
                && update.thread.workspace_id == stored.workspace_id
                && update.thread.title == stored.title
                && update.thread.provider == stored.provider
                && update.thread.queue_held == stored.queue_held
        })
        .collect();
    assert!(
        !matches.is_empty(),
        "expected a committed thread_updated at created_at {trigger_created_at} after seq \
         {cursor} carrying {expected_status:?}, but the committed updates were: {updates:?}"
    );
    matches[0].seq
}

async fn committed_status_update(
    storage: &Storage,
    thread_id: &str,
    expected_status: ThreadStatus,
    trigger_type: &str,
    cursor: i64,
) -> i64 {
    let (_, created_at) = first_event_after(storage, thread_id, trigger_type, cursor).await;
    committed_status_update_seq(storage, thread_id, expected_status, created_at, cursor).await
}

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
// Current-state thread fork (AC-028/AC-029). The new command is decoded through JSON so the
// assertions observe the public wire contract rather than a compile-time private type.
// ---------------------------------------------------------------------------

fn thread_fork_command(thread_id: &str) -> Command {
    serde_json::from_value(json!({
        "method": "thread_fork",
        "thread_id": thread_id
    }))
    .expect("thread_fork must decode")
}

fn fork_caps() -> ProviderCapabilities {
    ProviderCapabilities {
        supports_session_fork: true,
        ..Default::default()
    }
}

async fn thread_count(storage: &Storage, project_id: &str) -> i64 {
    storage
        .read_scalar_i64(&format!(
            "SELECT COUNT(*) FROM proj_threads WHERE project_id = '{}'",
            project_id.replace('\'', "''")
        ))
        .await
        .expect("thread count")
}

async fn turn_count(storage: &Storage, thread_id: &str) -> i64 {
    storage
        .read_scalar_i64(&format!(
            "SELECT COUNT(*) FROM proj_turns WHERE thread_id = '{}'",
            thread_id.replace('\'', "''")
        ))
        .await
        .expect("turn count")
}

async fn activity_count(storage: &Storage, thread_id: &str) -> i64 {
    storage
        .read_scalar_i64(&format!(
            "SELECT COUNT(*) FROM events WHERE stream_id = 'thread:{}' AND event_type = 'activity'",
            thread_id.replace('\'', "''")
        ))
        .await
        .expect("activity count")
}

fn is_fork_refusal(response: &CommandResponse) -> bool {
    response.status == CommandStatus::Rejected
        && matches!(
            response.error.as_ref().map(|error| &error.code),
            Some(ErrorCode::InvalidState) | Some(ErrorCode::Unsupported)
        )
        && response
            .error
            .as_ref()
            .is_some_and(|error| error.message.to_lowercase().contains("fork"))
}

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
mod lightweight_and_handoff {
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

    async fn drive_title(
        storage: &Storage,
        handle: &RuntimeHandle,
        tid: &str,
        expected: &str,
    ) -> bool {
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
}

// AC-015: read-only PR Stack sync projects the port's records and persists one update event on the
// thread stream without failing the turn that triggered the effect.
mod pr_sync {
    use super::*;

    use braid_core::ports::{PortError, PullRequestPort, PullRequestSyncRequest};
    use braid_core::runtime::RuntimePorts;
    use braid_protocol::error::ErrorCode;
    use braid_protocol::http::{PullRequestRecord, PullRequestState};

    #[derive(Clone, Default)]
    struct PrCalls {
        thread_ids: Vec<String>,
    }

    #[derive(Clone)]
    struct MockPullRequestPort {
        calls: Arc<Mutex<PrCalls>>,
        records: Vec<PullRequestRecord>,
        fail: bool,
    }

    impl MockPullRequestPort {
        fn success(records: Vec<PullRequestRecord>) -> Self {
            Self {
                calls: Arc::new(Mutex::new(PrCalls::default())),
                records,
                fail: false,
            }
        }

        fn failing() -> Self {
            Self {
                calls: Arc::new(Mutex::new(PrCalls::default())),
                records: Vec::new(),
                fail: true,
            }
        }

        fn thread_ids(&self) -> Vec<String> {
            self.calls.lock().expect("PR calls lock").thread_ids.clone()
        }
    }

    #[async_trait::async_trait]
    impl PullRequestPort for MockPullRequestPort {
        async fn sync(
            &self,
            request: PullRequestSyncRequest,
        ) -> Result<Vec<PullRequestRecord>, PortError> {
            self.calls
                .lock()
                .expect("PR calls lock")
                .thread_ids
                .push(request.thread_id);
            if self.fail {
                Err(PortError::new(ErrorCode::Internal, "PR sync unavailable"))
            } else {
                Ok(self.records.clone())
            }
        }
    }

    fn pr_records() -> Vec<PullRequestRecord> {
        let record = |number: i64, branch: &str, base: &str, stack_order: i64| PullRequestRecord {
            number,
            title: branch.to_owned(),
            state: PullRequestState::Open,
            head_branch: branch.to_owned(),
            base_branch: base.to_owned(),
            stack_order,
            url: format!("https://github.com/o/r/pull/{number}"),
        };
        vec![
            record(11, "feat/a", "main", 1),
            record(12, "feat/b", "feat/a", 2),
        ]
    }

    struct PrRig {
        _dir: tempfile::TempDir,
        storage: Storage,
        handle: RuntimeHandle,
        tid: String,
    }

    impl PrRig {
        async fn new(port: Arc<MockPullRequestPort>) -> Self {
            let dir = tempfile::tempdir().expect("temp dir");
            let storage = open_storage(dir.path()).await;
            let provider = Arc::new(MockProvider::new("codex", caps(true, true, true)));
            let registry: Arc<dyn ProviderRegistry> =
                Arc::new(MockRegistry::new(vec![provider.clone()]));
            let handle = Runtime::spawn_with_ports(
                storage.clone(),
                registry,
                BlobStore::new(dir.path().join("blobs")),
                fast_runtime_config(),
                RuntimePorts {
                    pull_request: port,
                    ..RuntimePorts::default()
                },
            )
            .await
            .expect("runtime should spawn with an injected pull-request port");
            let pid = project(&storage).await;
            let tid = create_thread(
                &handle,
                "pr-thread-create",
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
                tid,
            }
        }

        async fn send(&self, id: &str) -> String {
            let response = self
                .handle
                .submit(envelope(
                    id,
                    message(
                        &self.tid,
                        "hello",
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
            response.data["turn_id"]
                .as_str()
                .expect("turn id")
                .to_owned()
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
    }

    #[tokio::test]
    async fn completed_turn_projects_pull_requests_and_persists_update_event() {
        let port = Arc::new(MockPullRequestPort::success(pr_records()));
        let rig = PrRig::new(port.clone()).await;
        let turn_id = rig.send("pr-success").await;
        assert!(
            rig.status(&turn_id, TurnStatus::Completed).await,
            "turn must complete while PR sync runs"
        );

        let storage = rig.storage.clone();
        let tid = rig.tid.clone();
        let projected = tokio::time::timeout(
            Duration::from_secs(10),
            wait_until(move || {
                let storage = storage.clone();
                let tid = tid.clone();
                async move {
                    storage
                        .read_scalar_i64(&format!(
                            "SELECT COUNT(*) FROM proj_pull_requests WHERE thread_id = '{tid}'"
                        ))
                        .await
                        .is_ok_and(|count| count == 2)
                }
            }),
        )
        .await
        .expect("PR projection must settle within the bounded wait");
        assert!(
            projected,
            "both pull requests must be projected for the thread"
        );

        let rows = sqlx::query(
            "SELECT number, stack_order, state, head_branch, base_branch, url \
             FROM proj_pull_requests WHERE thread_id = ? ORDER BY stack_order",
        )
        .bind(&rig.tid)
        .fetch_all(rig.storage.read_pool())
        .await
        .expect("persisted pull requests");
        assert_eq!(rows.len(), 2);
        let orders: Vec<i64> = rows
            .iter()
            .map(|row| row.try_get::<i64, _>("stack_order").expect("stack_order"))
            .collect();
        assert_eq!(orders, vec![1, 2]);
        let numbers: Vec<i64> = rows
            .iter()
            .map(|row| row.try_get::<i64, _>("number").expect("number"))
            .collect();
        assert_eq!(numbers, vec![11, 12]);
        let heads: Vec<String> = rows
            .iter()
            .map(|row| {
                row.try_get::<String, _>("head_branch")
                    .expect("head_branch")
            })
            .collect();
        assert_eq!(heads, vec!["feat/a", "feat/b"]);

        let types = committed_event_types(&rig.storage, &rig.tid).await;
        assert!(
            types
                .iter()
                .any(|event_type| event_type == "pull_requests_updated"),
            "a pull_requests_updated event must be persisted on the thread stream"
        );
        let payloads = committed_payloads(&rig.storage, &rig.tid, "pull_requests_updated").await;
        assert_eq!(
            payloads.len(),
            1,
            "exactly one update event must be persisted"
        );
        let records = payloads[0]["pull_requests"]
            .as_array()
            .expect("pull_requests array");
        assert_eq!(records.len(), 2, "the event must carry both records");
        assert!(
            records
                .iter()
                .any(|record| record["number"].as_i64() == Some(11)
                    && record["stack_order"].as_i64() == Some(1))
        );
        assert!(
            records
                .iter()
                .any(|record| record["number"].as_i64() == Some(12)
                    && record["stack_order"].as_i64() == Some(2))
        );
        assert!(
            port.thread_ids().contains(&rig.tid),
            "the port must receive the persisted thread id"
        );
        rig.handle.shutdown().await;
    }

    #[tokio::test]
    async fn failing_pull_request_sync_keeps_turn_completed_and_omits_projection() {
        let port = Arc::new(MockPullRequestPort::failing());
        let rig = PrRig::new(port.clone()).await;
        let turn_id = rig.send("pr-failure").await;
        assert!(
            rig.status(&turn_id, TurnStatus::Completed).await,
            "a PR sync error must not fail the turn"
        );

        let storage = rig.storage.clone();
        assert!(
            wait_until(move || {
                let storage = storage.clone();
                async move {
                    storage
                        .read_scalar_i64(
                            "SELECT COUNT(*) FROM outbox_effects WHERE effect_type = 'sync_pr' \
                             AND (status IN ('done', 'dead_letter') OR retry_count >= 1)",
                        )
                        .await
                        .is_ok_and(|count| count >= 1)
                }
            })
            .await,
            "the sync_pr effect must have finished its attempt"
        );
        assert_eq!(
            rig.storage
                .read_scalar_i64(&format!(
                    "SELECT COUNT(*) FROM proj_pull_requests WHERE thread_id = '{}'",
                    rig.tid
                ))
                .await
                .expect("projection count"),
            0,
            "a failed sync must leave no projected rows"
        );
        let types = committed_event_types(&rig.storage, &rig.tid).await;
        assert!(
            !types
                .iter()
                .any(|event_type| event_type == "pull_requests_updated"),
            "a failed sync must not persist an update event"
        );
        assert!(port.thread_ids().contains(&rig.tid));
        rig.handle.shutdown().await;
    }
}

// Hidden "No Project" space: an explicit worktree mode must stay on the existing main workspace,
// and a completed turn must skip checkpoints and pull-request sync entirely.
#[tokio::test]
async fn hidden_space_worktree_thread_skips_worktrees_checkpoints_and_pr_sync() {
    let dir = tempfile::tempdir().expect("temp dir");
    let home = dir.path().join("home");
    std::fs::create_dir_all(&home).expect("home directory");
    let scratch = dir.path().join("no-project-scratch");
    let storage = open_storage(&dir.path().join("db")).await;
    let space = storage
        .ensure_no_project_space(&home, &scratch)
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
    assert_eq!(
        thread.workspace_id, main_ws.workspace_id,
        "a hidden thread stays bound to the existing main workspace"
    );
    let workspaces = storage
        .list_workspaces(NO_PROJECT_ID)
        .await
        .expect("workspaces after create");
    assert_eq!(
        workspaces.len(),
        1,
        "no worktree workspace row may be created for the hidden space"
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
async fn thread_lifecycle_commands_reject_active_turns_without_mutation() {
    let rig = Rig::new(
        caps(true, true, true),
        Some(MockTurnScript {
            gate_start: true,
            hold_until_cancel: true,
            ..Default::default()
        }),
    )
    .await;
    let first = rig.send("m-active", "hold").await;
    let turn_id = first.data["turn_id"].as_str().expect("turn id").to_owned();
    assert!(rig.active(&turn_id).await);

    for (id, command) in [
        (
            "archive-active",
            Command::ThreadArchive {
                thread_id: rig.tid.clone(),
            },
        ),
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

const CHILD_ID: &str = "sa-child";

fn child_capabilities(steer: bool, cancel: bool) -> SubagentCapabilities {
    SubagentCapabilities {
        native_child_events: true,
        steer,
        cancel,
        child_approval: false,
        session_fork: false,
    }
}

fn child_provider_capabilities() -> ProviderCapabilities {
    ProviderCapabilities {
        supports_active_steering: true,
        supports_queued_messages: true,
        supports_subagent_events: true,
        supports_subagent_steer: true,
        supports_subagent_cancel: true,
        ..Default::default()
    }
}

/// A script that announces one live child. When `ended` the child and parent both finish, so the
/// run is no longer actionable; otherwise the parent turn stays live until cancellation.
fn child_script(capabilities: SubagentCapabilities, ended: bool) -> MockTurnScript {
    let mut events = vec![NormalizedAgentEvent::SubagentStarted {
        subagent_id: CHILD_ID.to_owned(),
        parent_tool_call_id: Some("call-child".to_owned()),
        title: "Explore the module".to_owned(),
        prompt: "Inspect the parser".to_owned(),
        capabilities,
    }];
    if ended {
        events.push(NormalizedAgentEvent::SubagentCompleted {
            subagent_id: CHILD_ID.to_owned(),
            status: SubagentStatus::Completed,
            result_preview: Some("done".to_owned()),
            error_code: None,
        });
    }
    MockTurnScript {
        events,
        hold_until_cancel: !ended,
        ..Default::default()
    }
}

struct ChildControlRig {
    _dir: tempfile::TempDir,
    storage: Storage,
    handle: RuntimeHandle,
    provider: Arc<RecordingProvider>,
    thread_id: String,
}

impl ChildControlRig {
    async fn new(capabilities: SubagentCapabilities, ended: bool) -> Self {
        let dir = tempfile::tempdir().expect("temp dir");
        let provider = RecordingProvider::new(child_provider_capabilities());
        provider
            .inner()
            .queue_turn(child_script(capabilities, ended));
        let storage = open_storage(dir.path()).await;
        let blobs = BlobStore::new(dir.path().join("blobs"));
        let registry: Arc<dyn ProviderRegistry> = Arc::new(RecordingRegistry {
            provider: provider.clone(),
        });
        let handle = Runtime::spawn(storage.clone(), registry, blobs, fast_runtime_config())
            .await
            .expect("runtime should spawn");
        let project_id = project(&storage).await;
        let thread_id = create_thread(
            &handle,
            "thread-create",
            &project_id,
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
            thread_id,
        }
    }

    async fn start_parent_turn(&self) -> String {
        let response = self
            .handle
            .submit(envelope(
                "parent-turn",
                message(
                    &self.thread_id,
                    "launch a child",
                    DispatchMode::StartImmediately,
                    DeliveryIntent::Auto,
                    None,
                    None,
                    None,
                ),
            ))
            .await
            .expect("parent turn submit");
        assert_eq!(response.status, CommandStatus::Accepted);
        response.data["turn_id"]
            .as_str()
            .expect("turn id")
            .to_owned()
    }

    async fn wait_for_run(&self, expected: SubagentStatus) -> SubagentRun {
        let storage = self.storage.clone();
        let found = wait_until(move || {
            let storage = storage.clone();
            async move {
                storage
                    .get_subagent(CHILD_ID)
                    .await
                    .ok()
                    .flatten()
                    .is_some_and(|run| run.status == expected)
            }
        })
        .await;
        assert!(found, "child run never reached {expected:?}");
        self.storage
            .get_subagent(CHILD_ID)
            .await
            .expect("run lookup")
            .expect("run exists")
    }

    async fn control(&self, id: &str, command: Command) -> CommandResponse {
        self.handle
            .submit(envelope(id, command))
            .await
            .expect("control submit")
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
}

fn steer_command(thread_id: &str, text: &str) -> Command {
    Command::SubagentSteer {
        thread_id: thread_id.to_owned(),
        subagent_id: CHILD_ID.to_owned(),
        text: text.to_owned(),
    }
}

fn cancel_command(thread_id: &str) -> Command {
    Command::SubagentCancel {
        thread_id: thread_id.to_owned(),
        subagent_id: CHILD_ID.to_owned(),
    }
}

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

// REQ-015 / REQ-016: a child run is durable state, so a host restart or an operator cancel must
// close it exactly like the provider's own completion frame, and a fresh parent snapshot must stop
// reporting it as running.
const RECONCILE_CHILD_ID: &str = "sa-reconcile-crash";
const RECONCILE_TURN_ID: &str = "turn-with-live-child";

async fn seed_running_child_run(storage: &Storage, run: &SubagentRun) {
    let capabilities = serde_json::to_string(&run.capabilities).expect("capabilities json");
    storage
        .execute_write(&format!(
            "INSERT INTO proj_subagents \
             (subagent_id, thread_id, parent_turn_id, parent_tool_call_id, provider, model, title, \
              prompt, status, progress, result_preview, error_code, started_at, finished_at, \
              capabilities_json, item_count, last_sequence) \
             VALUES ('{}', '{}', '{}', '{}', '{}', '{}', '{}', '{}', '{}', '{}', NULL, NULL, {}, \
              NULL, '{}', 0, 0)",
            run.subagent_id,
            run.thread_id,
            run.parent_turn_id.as_deref().unwrap_or_default(),
            run.parent_tool_call_id.as_deref().unwrap_or_default(),
            run.provider,
            run.model,
            run.title,
            run.prompt,
            run.status.as_str(),
            run.progress.as_deref().unwrap_or_default(),
            run.started_at,
            capabilities,
        ))
        .await
        .expect("seed the child run row");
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
