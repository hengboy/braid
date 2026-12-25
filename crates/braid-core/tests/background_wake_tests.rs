//! Cross-turn provider background wake: actor validation, deduplication, implicit continuation and
//! attachment through the provider adapter.

use braid_core::sync::MutexRecovery;
use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use braid_core::blob_store::BlobStore;
use braid_core::ports::{
    AdapterError, NormalizedAgentEvent, ProviderAdapter, ProviderRegistry, SteerAck, SteerInput,
    TurnContext, TurnHandle, UserInputAnswers,
};
use braid_core::runtime::{Runtime, RuntimeConfig, RuntimeHandle};
use braid_core::storage::{Storage, StorageConfig};
use braid_protocol::domain::{
    ApprovalDecision, BackgroundTaskClass, BackgroundTaskKind, BackgroundTaskSource,
    BackgroundTaskStatus, BackgroundTaskSummary, BackgroundTaskWakePolicy, DeliveryIntent,
    DispatchMode, InteractionMode, PermissionMode, ThreadStatus, ToolCallStatus, Turn, TurnOrigin,
    TurnStatus, UserMessage,
};
use braid_protocol::host::{
    ModelDescriptor, ProviderCapabilities, ProviderHealth, ProviderHealthStatus, ProviderSummary,
};
use braid_protocol::rpc::{
    Command, CommandEnvelope, CommandStatus, MessageSubmitParams, ThreadCreateParams,
};
use tokio::sync::{Notify, mpsc};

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
    Fut: std::future::Future<Output = bool>,
{
    for _ in 0..800 {
        if predicate().await {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    false
}

#[derive(Default)]
struct WakeState {
    started: Vec<String>,
    attached: Vec<(String, TurnContext)>,
    cancelled_wakes: Vec<String>,
    calls: Vec<(&'static str, String)>,
    senders: HashMap<String, mpsc::Sender<NormalizedAgentEvent>>,
}

struct WakeProvider {
    state: Arc<Mutex<WakeState>>,
    release: Arc<Notify>,
    hold_next: AtomicBool,
}

struct WakeRegistry {
    provider: Arc<dyn ProviderAdapter>,
}

impl ProviderRegistry for WakeRegistry {
    fn get(&self, provider_id: &str) -> Option<Arc<dyn ProviderAdapter>> {
        (self.provider.provider_id() == provider_id).then(|| self.provider.clone())
    }

    fn summaries(&self) -> Vec<ProviderSummary> {
        vec![ProviderSummary {
            provider_id: "opencode".to_owned(),
            display_name: "opencode".to_owned(),
            version: None,
            health: ProviderHealth {
                status: ProviderHealthStatus::Ready,
                detail: None,
            },
            capabilities: ProviderCapabilities::default(),
            models: Vec::new(),
            catalog_is_authoritative: true,
        }]
    }
}

#[async_trait]
impl ProviderAdapter for WakeProvider {
    fn provider_id(&self) -> &'static str {
        "opencode"
    }

    fn capabilities(&self) -> ProviderCapabilities {
        ProviderCapabilities::default()
    }

    async fn probe_health(&self) -> ProviderHealth {
        ProviderHealth {
            status: ProviderHealthStatus::Ready,
            detail: None,
        }
    }

    async fn list_models(&self) -> Result<Vec<ModelDescriptor>, AdapterError> {
        Ok(Vec::new())
    }

    async fn start_turn(
        &self,
        ctx: TurnContext,
        tx: mpsc::Sender<NormalizedAgentEvent>,
    ) -> Result<TurnHandle, AdapterError> {
        let hold = self.hold_next.swap(false, Ordering::SeqCst);
        let handle = TurnHandle {
            thread_id: ctx.thread_id.clone(),
            turn_id: ctx.turn_id.clone(),
            provider_session_id: Some("session-1".to_owned()),
        };
        {
            let mut state = self.state.lock_or_recover();
            state.started.push(ctx.turn_id.clone());
            state.calls.push(("start", ctx.turn_id.clone()));
            state.senders.insert(ctx.turn_id.clone(), tx.clone());
        }
        let release = Arc::clone(&self.release);
        let scripted = handle.clone();
        tokio::spawn(async move {
            let _ = tx
                .send(NormalizedAgentEvent::TurnStarted {
                    provider_session_id: scripted.provider_session_id.clone(),
                })
                .await;
            let _ = tx
                .send(NormalizedAgentEvent::TextDelta {
                    text: "turn answer".to_owned(),
                    segment_id: None,
                })
                .await;
            if hold {
                release.notified().await;
            }
            let _ = tx
                .send(NormalizedAgentEvent::TurnCompleted { usage: None })
                .await;
        });
        Ok(handle)
    }

    async fn attach_wake(
        &self,
        wake_key: &str,
        ctx: TurnContext,
        tx: mpsc::Sender<NormalizedAgentEvent>,
    ) -> Result<TurnHandle, AdapterError> {
        {
            let mut state = self.state.lock_or_recover();
            state.attached.push((wake_key.to_owned(), ctx.clone()));
            state.calls.push(("wake", ctx.turn_id.clone()));
        }
        let _ = tx
            .send(NormalizedAgentEvent::TurnStarted {
                provider_session_id: Some("session-1".to_owned()),
            })
            .await;
        let _ = tx
            .send(NormalizedAgentEvent::TextDelta {
                text: "wake answer".to_owned(),
                segment_id: None,
            })
            .await;
        let _ = tx
            .send(NormalizedAgentEvent::TurnCompleted { usage: None })
            .await;
        Ok(TurnHandle {
            thread_id: ctx.thread_id,
            turn_id: ctx.turn_id,
            provider_session_id: Some("session-1".to_owned()),
        })
    }

    async fn cancel_wake(&self, wake_key: &str) -> Result<(), AdapterError> {
        let mut state = self.state.lock_or_recover();
        state.cancelled_wakes.push(wake_key.to_owned());
        state.calls.push(("cancel_wake", wake_key.to_owned()));
        Ok(())
    }

    async fn steer_turn(
        &self,
        _handle: &TurnHandle,
        _input: SteerInput,
    ) -> Result<SteerAck, AdapterError> {
        Ok(SteerAck { accepted: true })
    }

    async fn cancel(&self, _handle: &TurnHandle) -> Result<(), AdapterError> {
        Ok(())
    }

    async fn respond_approval(
        &self,
        _handle: &TurnHandle,
        _request_id: &str,
        _decision: ApprovalDecision,
    ) -> Result<(), AdapterError> {
        Ok(())
    }

    async fn respond_user_input(
        &self,
        _handle: &TurnHandle,
        _request_id: &str,
        _answers: UserInputAnswers,
    ) -> Result<(), AdapterError> {
        Ok(())
    }
}

struct Rig {
    _dir: tempfile::TempDir,
    storage: Storage,
    handle: RuntimeHandle,
    state: Arc<Mutex<WakeState>>,
    release: Arc<Notify>,
    hold_next: Arc<AtomicBool>,
    thread_id: String,
}

struct ToolTaskTerminal<'a> {
    turn_id: &'a str,
    tool_call_id: &'a str,
    command: &'a str,
    tool_status: ToolCallStatus,
    output: &'a str,
    exit_code: Option<i32>,
    expected: BackgroundTaskStatus,
}

impl Rig {
    async fn new() -> Self {
        Self::new_with_runtime_config(RuntimeConfig::default()).await
    }

    async fn new_with_runtime_config(runtime_config: RuntimeConfig) -> Self {
        let dir = tempfile::tempdir().expect("temp dir");
        let storage = Storage::open(config(dir.path()))
            .await
            .expect("storage opens");
        let state = Arc::new(Mutex::new(WakeState::default()));
        let release = Arc::new(Notify::new());
        let hold_next = Arc::new(AtomicBool::new(false));
        let provider = Arc::new(WakeProvider {
            state: Arc::clone(&state),
            release: Arc::clone(&release),
            hold_next: AtomicBool::new(false),
        });
        // A small adapter lets the test toggle the hold flag shared with the provider.
        let shared_hold = Arc::clone(&hold_next);
        let provider: Arc<dyn ProviderAdapter> = Arc::new(HoldBridge {
            provider,
            hold: shared_hold,
        });
        let registry: Arc<dyn ProviderRegistry> = Arc::new(WakeRegistry { provider });
        let repository = dir.path().join("repo");
        std::fs::create_dir_all(&repository).expect("fixture repository");
        let handle = Runtime::spawn(
            storage.clone(),
            registry,
            BlobStore::new(dir.path().join("blobs")),
            RuntimeConfig {
                outbox_poll_interval: Duration::from_millis(20),
                maintenance_interval: Duration::from_millis(50),
                ..runtime_config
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
                    provider: "opencode".to_owned(),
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
            state,
            release,
            hold_next,
            thread_id,
        }
    }

    async fn submit(&self, command_id: &str, dispatch_mode: DispatchMode) -> String {
        let response = self
            .handle
            .submit(envelope(
                command_id,
                Command::MessageSubmit(MessageSubmitParams {
                    thread_id: self.thread_id.clone(),
                    message: UserMessage {
                        text: format!("message {command_id}"),
                        attachments: vec![],
                    },
                    dispatch_mode,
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
            .or_else(|| response.data["queued_turn_id"].as_str())
            .expect("turn id")
            .to_owned()
    }

    async fn emit_event(&self, source_turn_id: &str, event: NormalizedAgentEvent) {
        let sender = self
            .state
            .lock_or_recover()
            .senders
            .get(source_turn_id)
            .cloned()
            .expect("source turn sender recorded");
        sender.send(event).await.expect("agent event sent");
    }

    async fn emit_wake(&self, source_turn_id: &str, wake_key: &str) {
        self.emit_event(
            source_turn_id,
            NormalizedAgentEvent::WakeRequested {
                wake_key: wake_key.to_owned(),
                provider_session_id: "session-1".to_owned(),
            },
        )
        .await;
    }

    async fn emit_failed_service_job(&self, source_turn_id: &str, job_id: &str) {
        self.emit_event(
            source_turn_id,
            NormalizedAgentEvent::BackgroundJobUpdated {
                job_id: job_id.to_owned(),
                title: Some("Dev server".to_owned()),
                command: Some("npm run dev".to_owned()),
                output_preview: Some("port in use".to_owned()),
                status: BackgroundTaskStatus::Failed,
            },
        )
        .await;
    }

    async fn start_held_turn(&self, command_id: &str) -> String {
        self.hold_next.store(true, Ordering::SeqCst);
        let turn_id = self
            .submit(command_id, DispatchMode::StartImmediately)
            .await;
        assert!(
            wait_until(|| async { self.state.lock().unwrap().started.contains(&turn_id) }).await,
            "held turn should start"
        );
        self.hold_next.store(false, Ordering::SeqCst);
        turn_id
    }

    async fn arm_notify_hook(&self, turn_id: &str) {
        self.handle
            .register_background_task_notify_hook(self.thread_id.clone(), turn_id.to_owned())
            .await
            .expect("notify hook registers");
    }

    async fn wait_task_status(&self, task_id: &str, status: BackgroundTaskStatus) -> bool {
        wait_until(|| async {
            self.storage
                .get_background_task(task_id)
                .await
                .ok()
                .flatten()
                .is_some_and(|task| task.status == status)
        })
        .await
    }

    async fn emit_tool_task_terminal(&self, case: ToolTaskTerminal<'_>) {
        self.emit_event(
            case.turn_id,
            NormalizedAgentEvent::ToolStarted {
                tool_call_id: case.tool_call_id.to_owned(),
                name: "Bash".to_owned(),
                input: serde_json::json!({ "command": case.command }),
            },
        )
        .await;
        assert!(
            self.wait_task_status(case.tool_call_id, BackgroundTaskStatus::Running)
                .await,
            "background tool task should be projected as running"
        );
        self.emit_event(
            case.turn_id,
            NormalizedAgentEvent::ToolCompleted {
                tool_call_id: case.tool_call_id.to_owned(),
                status: case.tool_status,
                output_preview: Some(case.output.to_owned()),
                exit_code: case.exit_code,
                metadata: None,
            },
        )
        .await;
        assert!(
            self.wait_task_status(case.tool_call_id, case.expected)
                .await,
            "background tool task should reach {:?}",
            case.expected
        );
    }

    async fn release_turn(&self) {
        self.release.notify_one();
        self.release.notify_waiters();
    }

    async fn upsert_source_job_task(
        &self,
        source_turn_id: &str,
        class: BackgroundTaskClass,
        wake_policy: BackgroundTaskWakePolicy,
        status: BackgroundTaskStatus,
    ) {
        let task = BackgroundTaskSummary {
            task_id: "job-1".to_owned(),
            thread_id: self.thread_id.clone(),
            turn_id: source_turn_id.to_owned(),
            turn_ordinal: Some(1),
            kind: BackgroundTaskKind::ProviderJob,
            source: BackgroundTaskSource::ProviderJob,
            status,
            title: "pnpm dev".to_owned(),
            badge: Some("Background".to_owned()),
            command: Some("pnpm dev".to_owned()),
            cwd: None,
            output_preview: None,
            output_blob_sha256: None,
            output_truncated: false,
            exit_code: None,
            returned_to_session: false,
            can_cancel: false,
            class,
            wake_policy,
            service_ready: false,
            service_url: None,
            started_at: 1,
            finished_at: Some(2),
            updated_at: 2,
        };
        self.storage
            .upsert_background_task(&task)
            .await
            .expect("background task is stored");
    }

    async fn upsert_provider_job_task(
        &self,
        task_id: &str,
        source_turn_id: &str,
        class: BackgroundTaskClass,
        wake_policy: BackgroundTaskWakePolicy,
        status: BackgroundTaskStatus,
        updated_at: i64,
    ) {
        let task = BackgroundTaskSummary {
            task_id: task_id.to_owned(),
            thread_id: self.thread_id.clone(),
            turn_id: source_turn_id.to_owned(),
            turn_ordinal: Some(1),
            kind: BackgroundTaskKind::ProviderJob,
            source: BackgroundTaskSource::ProviderJob,
            status,
            title: "pnpm dev".to_owned(),
            badge: Some("Background".to_owned()),
            command: Some("pnpm dev".to_owned()),
            cwd: None,
            output_preview: None,
            output_blob_sha256: None,
            output_truncated: false,
            exit_code: None,
            returned_to_session: false,
            can_cancel: false,
            class,
            wake_policy,
            service_ready: false,
            service_url: None,
            started_at: 1,
            finished_at: (status != BackgroundTaskStatus::Running).then_some(updated_at),
            updated_at,
        };
        self.storage
            .upsert_background_task(&task)
            .await
            .expect("background task is stored");
    }

    async fn turns(&self) -> Vec<Turn> {
        self.storage
            .list_turns(&self.thread_id)
            .await
            .expect("list turns")
    }

    async fn wait_turns(&self, count: usize, status: TurnStatus) -> bool {
        wait_until(|| async {
            let turns = self.turns().await;
            turns.len() == count
                && turns
                    .iter()
                    .find(|turn| turn.ordinal as usize == count)
                    .is_some_and(|turn| turn.status == status)
        })
        .await
    }

    async fn wait_thread_status(&self, status: ThreadStatus) -> bool {
        wait_until(|| async {
            self.storage
                .get_thread(&self.thread_id)
                .await
                .ok()
                .flatten()
                .is_some_and(|thread| thread.status == status)
        })
        .await
    }

    async fn shutdown(self) {
        self.handle.shutdown().await;
    }
}

/// Forwards to the provider while pointing its hold flag at the test-owned atomic.
struct HoldBridge {
    provider: Arc<WakeProvider>,
    hold: Arc<AtomicBool>,
}

#[async_trait]
impl ProviderAdapter for HoldBridge {
    fn provider_id(&self) -> &'static str {
        self.provider.provider_id()
    }

    fn capabilities(&self) -> ProviderCapabilities {
        self.provider.capabilities()
    }

    async fn probe_health(&self) -> ProviderHealth {
        self.provider.probe_health().await
    }

    async fn list_models(&self) -> Result<Vec<ModelDescriptor>, AdapterError> {
        self.provider.list_models().await
    }

    async fn start_turn(
        &self,
        ctx: TurnContext,
        tx: mpsc::Sender<NormalizedAgentEvent>,
    ) -> Result<TurnHandle, AdapterError> {
        // Mirror the test-owned hold flag right before each start.
        self.provider
            .hold_next
            .store(self.hold.load(Ordering::SeqCst), Ordering::SeqCst);
        self.provider.start_turn(ctx, tx).await
    }

    async fn attach_wake(
        &self,
        wake_key: &str,
        ctx: TurnContext,
        tx: mpsc::Sender<NormalizedAgentEvent>,
    ) -> Result<TurnHandle, AdapterError> {
        self.provider.attach_wake(wake_key, ctx, tx).await
    }

    async fn cancel_wake(&self, wake_key: &str) -> Result<(), AdapterError> {
        self.provider.cancel_wake(wake_key).await
    }

    async fn steer_turn(
        &self,
        handle: &TurnHandle,
        input: SteerInput,
    ) -> Result<SteerAck, AdapterError> {
        self.provider.steer_turn(handle, input).await
    }

    async fn cancel(&self, handle: &TurnHandle) -> Result<(), AdapterError> {
        self.provider.cancel(handle).await
    }

    async fn respond_approval(
        &self,
        handle: &TurnHandle,
        request_id: &str,
        decision: ApprovalDecision,
    ) -> Result<(), AdapterError> {
        self.provider
            .respond_approval(handle, request_id, decision)
            .await
    }

    async fn respond_user_input(
        &self,
        handle: &TurnHandle,
        request_id: &str,
        answers: UserInputAnswers,
    ) -> Result<(), AdapterError> {
        self.provider
            .respond_user_input(handle, request_id, answers)
            .await
    }
}

#[tokio::test]
async fn wake_request_creates_one_background_wake_turn_and_attaches() {
    let rig = Rig::new().await;
    let first_turn = rig.submit("first", DispatchMode::StartImmediately).await;
    assert!(
        rig.wait_turns(1, TurnStatus::Completed).await,
        "source turn should complete"
    );
    assert!(
        wait_until(|| async {
            rig.storage
                .get_thread(&rig.thread_id)
                .await
                .ok()
                .flatten()
                .and_then(|thread| thread.provider_session_id)
                .as_deref()
                == Some("session-1")
        })
        .await,
        "thread should persist the provider session"
    );
    rig.upsert_source_job_task(
        &first_turn,
        BackgroundTaskClass::Task,
        BackgroundTaskWakePolicy::OnCompletion,
        BackgroundTaskStatus::Completed,
    )
    .await;
    rig.emit_wake(&first_turn, "session-1:first:1").await;
    assert!(
        rig.wait_turns(2, TurnStatus::Completed).await,
        "wake should create and complete a second turn"
    );
    let turns = rig.turns().await;
    assert_eq!(turns.len(), 2);
    assert_eq!(turns[0].status, TurnStatus::Completed);
    assert_eq!(turns[0].assistant_message.as_deref(), Some("turn answer"));
    assert_eq!(turns[1].status, TurnStatus::Completed);
    assert_eq!(turns[1].origin, Some(TurnOrigin::BackgroundWake));
    assert_eq!(
        turns[1].wake_of_turn_id.as_deref(),
        Some(first_turn.as_str())
    );
    assert!(
        turns[1].user_message.text.is_empty(),
        "implicit wake must not synthesize a user message"
    );
    assert_eq!(turns[1].assistant_message.as_deref(), Some("wake answer"));
    {
        let state = rig.state.lock().unwrap();
        assert_eq!(state.started, vec![first_turn.clone()]);
        assert_eq!(state.attached.len(), 1);
        assert_eq!(state.attached[0].0, "session-1:first:1");
        assert_eq!(state.attached[0].1.turn_id, turns[1].turn_id);
    }
    assert!(rig.wait_thread_status(ThreadStatus::Idle).await);

    // Repeating the same wake key is inert even after the wake turn finished.
    rig.emit_wake(&first_turn, "session-1:first:1").await;
    tokio::time::sleep(Duration::from_millis(250)).await;
    assert_eq!(rig.turns().await.len(), 2);

    // An archived thread ignores a fresh wake without creating another turn.
    let archived = rig
        .handle
        .submit(envelope(
            "archive",
            Command::ThreadArchive {
                thread_id: rig.thread_id.clone(),
            },
        ))
        .await
        .expect("archive command");
    assert_eq!(archived.status, CommandStatus::Accepted);
    rig.emit_wake(&first_turn, "session-1:first:2").await;
    tokio::time::sleep(Duration::from_millis(250)).await;
    assert_eq!(rig.turns().await.len(), 2);
    rig.shutdown().await;
}

#[tokio::test]
async fn notify_only_service_task_blocks_a_provider_wake_turn() {
    let rig = Rig::new().await;
    let first_turn = rig.submit("first", DispatchMode::StartImmediately).await;
    assert!(
        rig.wait_turns(1, TurnStatus::Completed).await,
        "source turn should complete"
    );
    assert!(
        wait_until(|| async {
            rig.storage
                .get_thread(&rig.thread_id)
                .await
                .ok()
                .flatten()
                .and_then(|thread| thread.provider_session_id)
                .as_deref()
                == Some("session-1")
        })
        .await,
        "thread should persist the provider session"
    );
    rig.upsert_source_job_task(
        &first_turn,
        BackgroundTaskClass::Task,
        BackgroundTaskWakePolicy::NotifyOnly,
        BackgroundTaskStatus::Completed,
    )
    .await;
    rig.emit_wake(&first_turn, "session-1:first:1").await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        rig.turns().await.len(),
        1,
        "a notify-only task must not create a wake turn"
    );
    {
        let state = rig.state.lock().unwrap();
        assert_eq!(state.started, vec![first_turn.clone()]);
        assert!(state.attached.is_empty());
        assert!(
            state
                .cancelled_wakes
                .iter()
                .any(|key| key == "session-1:first:1"),
            "an unarmed provider wake must be cancelled"
        );
    }
    rig.shutdown().await;
}

#[tokio::test]
async fn provider_wake_without_a_source_task_is_cancelled_and_creates_no_turn() {
    let rig = Rig::new().await;
    let first_turn = rig.submit("first", DispatchMode::StartImmediately).await;
    assert!(rig.wait_turns(1, TurnStatus::Completed).await);
    assert!(
        wait_until(|| async {
            rig.storage
                .get_thread(&rig.thread_id)
                .await
                .ok()
                .flatten()
                .and_then(|thread| thread.provider_session_id)
                .as_deref()
                == Some("session-1")
        })
        .await,
        "thread should persist the provider session"
    );
    rig.emit_wake(&first_turn, "session-1:missing:1").await;
    assert!(
        wait_until(|| async {
            rig.state
                .lock()
                .unwrap()
                .cancelled_wakes
                .iter()
                .any(|key| key == "session-1:missing:1")
        })
        .await,
        "a wake without an armed source task must be cancelled"
    );
    assert_eq!(rig.turns().await.len(), 1);
    assert!(rig.state.lock().unwrap().attached.is_empty());
    rig.shutdown().await;
}

#[tokio::test]
async fn on_completion_task_still_allows_a_provider_wake_turn() {
    let rig = Rig::new().await;
    let first_turn = rig.submit("first", DispatchMode::StartImmediately).await;
    assert!(
        rig.wait_turns(1, TurnStatus::Completed).await,
        "source turn should complete"
    );
    assert!(
        wait_until(|| async {
            rig.storage
                .get_thread(&rig.thread_id)
                .await
                .ok()
                .flatten()
                .and_then(|thread| thread.provider_session_id)
                .as_deref()
                == Some("session-1")
        })
        .await,
        "thread should persist the provider session"
    );
    rig.upsert_source_job_task(
        &first_turn,
        BackgroundTaskClass::Task,
        BackgroundTaskWakePolicy::OnCompletion,
        BackgroundTaskStatus::Completed,
    )
    .await;
    rig.emit_wake(&first_turn, "session-1:first:1").await;
    assert!(
        rig.wait_turns(2, TurnStatus::Completed).await,
        "an on-completion task should create and complete a wake turn"
    );
    let turns = rig.turns().await;
    assert_eq!(turns.len(), 2);
    assert_eq!(turns[1].origin, Some(TurnOrigin::BackgroundWake));
    assert_eq!(
        turns[1].wake_of_turn_id.as_deref(),
        Some(first_turn.as_str())
    );
    {
        let state = rig.state.lock().unwrap();
        assert_eq!(state.attached.len(), 1);
        assert_eq!(state.attached[0].0, "session-1:first:1");
        assert_eq!(state.attached[0].1.turn_id, turns[1].turn_id);
    }
    rig.shutdown().await;
}

#[tokio::test]
async fn armed_failed_provider_job_task_allows_provider_wake_attach() {
    let rig = Rig::new().await;
    let first_turn = rig.submit("first", DispatchMode::StartImmediately).await;
    assert!(rig.wait_turns(1, TurnStatus::Completed).await);
    assert!(
        wait_until(|| async {
            rig.storage
                .get_thread(&rig.thread_id)
                .await
                .ok()
                .flatten()
                .and_then(|thread| thread.provider_session_id)
                .as_deref()
                == Some("session-1")
        })
        .await,
        "thread should persist the provider session"
    );
    rig.upsert_source_job_task(
        &first_turn,
        BackgroundTaskClass::Task,
        BackgroundTaskWakePolicy::OnCompletion,
        BackgroundTaskStatus::Failed,
    )
    .await;
    rig.emit_wake(&first_turn, "session-1:failed:1").await;
    assert!(
        rig.wait_turns(2, TurnStatus::Completed).await,
        "an armed failed provider job should allow a wake turn"
    );
    let turns = rig.turns().await;
    assert_eq!(turns.len(), 2);
    assert_eq!(turns[1].origin, Some(TurnOrigin::BackgroundWake));
    {
        let state = rig.state.lock().unwrap();
        assert_eq!(state.attached.len(), 1);
        assert_eq!(state.attached[0].0, "session-1:failed:1");
    }
    rig.shutdown().await;
}

#[tokio::test]
async fn wake_pending_while_active_stays_hidden_and_runs_before_ordinary_queued_turns() {
    let rig = Rig::new().await;
    let first_turn = rig.submit("first", DispatchMode::StartImmediately).await;
    assert!(rig.wait_turns(1, TurnStatus::Completed).await);

    // Hold the second user turn open so the wake request arrives while a turn is active.
    rig.hold_next.store(true, Ordering::SeqCst);
    let second_turn = rig.submit("second", DispatchMode::StartImmediately).await;
    assert!(
        wait_until(|| async { rig.state.lock().unwrap().started.contains(&second_turn) }).await,
        "second turn should start"
    );
    rig.hold_next.store(false, Ordering::SeqCst);
    let third_turn = rig.submit("third", DispatchMode::QueueAfterActive).await;

    rig.upsert_source_job_task(
        &first_turn,
        BackgroundTaskClass::Task,
        BackgroundTaskWakePolicy::OnCompletion,
        BackgroundTaskStatus::Completed,
    )
    .await;
    rig.emit_wake(&first_turn, "session-1:first:queued").await;
    // Repeating the same wake key while it is pending stays inert.
    rig.emit_wake(&first_turn, "session-1:first:queued").await;
    tokio::time::sleep(Duration::from_millis(200)).await;

    let turns = rig.turns().await;
    assert_eq!(
        turns.len(),
        3,
        "implicit wake must not create a queued turn row"
    );
    assert!(
        turns
            .iter()
            .all(|turn| turn.origin != Some(TurnOrigin::BackgroundWake)),
        "no background wake turn may exist while its thread is active"
    );
    let queued = rig
        .storage
        .list_queued_turns(&rig.thread_id)
        .await
        .expect("list queued turns");
    assert_eq!(
        queued
            .iter()
            .map(|turn| turn.turn_id.clone())
            .collect::<Vec<_>>(),
        vec![third_turn.clone()],
        "only the ordinary user turn is visible in the queue"
    );

    rig.release.notify_waiters();
    assert!(
        wait_until(|| async {
            let turns = rig.turns().await;
            turns.len() == 4
                && turns
                    .iter()
                    .all(|turn| turn.status == TurnStatus::Completed)
        })
        .await,
        "all turns should complete after releasing the active turn"
    );
    let turns = rig.turns().await;
    let wake_turn = turns
        .iter()
        .find(|turn| turn.origin == Some(TurnOrigin::BackgroundWake))
        .expect("dispatched implicit wake turn");
    assert_eq!(
        wake_turn.wake_of_turn_id.as_deref(),
        Some(first_turn.as_str())
    );
    assert_eq!(wake_turn.queue_position, None);
    assert!(wake_turn.user_message.text.is_empty());
    let calls = rig.state.lock().unwrap().calls.clone();
    assert_eq!(
        calls.iter().filter(|(kind, _)| *kind == "wake").count(),
        1,
        "a duplicated wake key must attach exactly once: {calls:?}"
    );
    let wake_index = calls
        .iter()
        .position(|(kind, turn_id)| *kind == "wake" && *turn_id == wake_turn.turn_id)
        .expect("wake was attached");
    let third_index = calls
        .iter()
        .position(|(kind, turn_id)| *kind == "start" && *turn_id == third_turn)
        .expect("third turn started");
    assert!(
        wake_index < third_index,
        "pending wake should attach before the ordinary queued user turn: {calls:?}"
    );
    rig.shutdown().await;
}

#[tokio::test]
async fn armed_service_failure_creates_one_directed_wake_turn_without_attach_wake() {
    let rig = Rig::new().await;
    let first_turn = rig.start_held_turn("first").await;
    rig.arm_notify_hook(&first_turn).await;
    rig.emit_event(
        &first_turn,
        NormalizedAgentEvent::BackgroundJobUpdated {
            job_id: "job-service".to_owned(),
            title: Some("Dev server".to_owned()),
            command: Some("npm run dev".to_owned()),
            output_preview: Some("starting".to_owned()),
            status: BackgroundTaskStatus::Running,
        },
    )
    .await;
    rig.release_turn().await;
    assert!(
        rig.wait_turns(1, TurnStatus::Completed).await,
        "source turn should complete"
    );
    assert!(rig.wait_thread_status(ThreadStatus::Idle).await);
    rig.emit_failed_service_job(&first_turn, "job-service")
        .await;
    assert!(
        rig.wait_turns(2, TurnStatus::Completed).await,
        "directed wake should create and complete a second turn"
    );
    let turns = rig.turns().await;
    assert_eq!(turns.len(), 2);
    assert_eq!(turns[1].origin, Some(TurnOrigin::DirectedWake));
    assert_eq!(
        turns[1].wake_of_turn_id.as_deref(),
        Some(first_turn.as_str())
    );
    assert_eq!(
        turns[1].user_message.text,
        "Background task finished: Dev server\nStatus: failed\nport in use"
    );
    {
        let state = rig.state.lock().unwrap();
        assert_eq!(
            state.started,
            vec![first_turn.clone(), turns[1].turn_id.clone()]
        );
        assert!(state.attached.is_empty(), "directed wake must not attach");
        assert!(
            state.calls.iter().all(|(kind, _)| *kind == "start"),
            "directed wake must dispatch through start_turn: {:?}",
            state.calls
        );
    }

    // A repeated terminal frame for the same task is inert.
    rig.emit_failed_service_job(&first_turn, "job-service")
        .await;
    tokio::time::sleep(Duration::from_millis(250)).await;
    assert_eq!(rig.turns().await.len(), 2);
    rig.shutdown().await;
}

#[tokio::test]
async fn notify_only_service_failure_does_not_create_a_directed_wake_turn() {
    let rig = Rig::new().await;
    let first_turn = rig.submit("first", DispatchMode::StartImmediately).await;
    assert!(
        rig.wait_turns(1, TurnStatus::Completed).await,
        "source turn should complete"
    );
    assert!(rig.wait_thread_status(ThreadStatus::Idle).await);
    rig.emit_failed_service_job(&first_turn, "job-service")
        .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        rig.turns().await.len(),
        1,
        "notify_only service failure must not create a wake turn"
    );
    {
        let state = rig.state.lock().unwrap();
        assert_eq!(state.started, vec![first_turn]);
        assert!(state.attached.is_empty());
    }
    rig.shutdown().await;
}

#[tokio::test]
async fn unarmed_outcomes_do_not_create_directed_wake() {
    let rig = Rig::new().await;
    let first_turn = rig.start_held_turn("first").await;

    rig.emit_event(
        &first_turn,
        NormalizedAgentEvent::ToolStarted {
            tool_call_id: "call-completed".to_owned(),
            name: "Bash".to_owned(),
            input: serde_json::json!({ "command": "npm run dev" }),
        },
    )
    .await;
    assert!(
        rig.wait_task_status("call-completed", BackgroundTaskStatus::Running)
            .await,
        "service task should be projected as running"
    );
    rig.emit_event(
        &first_turn,
        NormalizedAgentEvent::ToolCompleted {
            tool_call_id: "call-completed".to_owned(),
            status: ToolCallStatus::Completed,
            output_preview: Some("ok".to_owned()),
            exit_code: Some(0),
            metadata: None,
        },
    )
    .await;

    rig.emit_event(
        &first_turn,
        NormalizedAgentEvent::ToolStarted {
            tool_call_id: "call-cancelled".to_owned(),
            name: "Bash".to_owned(),
            input: serde_json::json!({ "command": "pnpm dev" }),
        },
    )
    .await;
    assert!(
        rig.wait_task_status("call-cancelled", BackgroundTaskStatus::Running)
            .await,
        "cancellable service task should be projected as running"
    );
    rig.emit_event(
        &first_turn,
        NormalizedAgentEvent::ToolCompleted {
            tool_call_id: "call-cancelled".to_owned(),
            status: ToolCallStatus::Cancelled,
            output_preview: Some("cancelled".to_owned()),
            exit_code: None,
            metadata: None,
        },
    )
    .await;

    rig.emit_event(
        &first_turn,
        NormalizedAgentEvent::BackgroundJobUpdated {
            job_id: "job-nonservice".to_owned(),
            title: Some("Verify".to_owned()),
            command: Some("pnpm verify".to_owned()),
            output_preview: Some("tests failed".to_owned()),
            status: BackgroundTaskStatus::Failed,
        },
    )
    .await;
    assert!(
        wait_until(|| async {
            rig.storage
                .get_background_task("call-completed")
                .await
                .ok()
                .flatten()
                .is_some_and(|task| task.status == BackgroundTaskStatus::Completed)
                && rig
                    .storage
                    .get_background_task("call-cancelled")
                    .await
                    .ok()
                    .flatten()
                    .is_some_and(|task| task.status == BackgroundTaskStatus::Cancelled)
                && rig
                    .storage
                    .get_background_task("job-nonservice")
                    .await
                    .ok()
                    .flatten()
                    .is_some_and(|task| task.status == BackgroundTaskStatus::Failed)
        })
        .await,
        "terminal outcomes should be projected before the active turn ends"
    );
    for task_id in ["call-completed", "call-cancelled", "job-nonservice"] {
        let task = rig
            .storage
            .get_background_task(task_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            task.wake_policy,
            BackgroundTaskWakePolicy::NotifyOnly,
            "{task_id} must stay notify-only without an armed hook"
        );
    }

    rig.release_turn().await;
    assert!(
        rig.wait_turns(1, TurnStatus::Completed).await,
        "source turn should complete"
    );
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        rig.turns().await.len(),
        1,
        "unarmed completed, cancelled and failed outcomes must not create a directed wake"
    );
    rig.shutdown().await;
}

#[tokio::test]
async fn armed_tool_task_terminal_statuses_create_one_directed_wake_with_summary() {
    for (tool_status, expected_status, output, exit_code, expected_message) in [
        (
            ToolCallStatus::Completed,
            BackgroundTaskStatus::Completed,
            "ready",
            Some(0),
            "Background task finished: Service · dev\nStatus: completed (exit code 0)\nready",
        ),
        (
            ToolCallStatus::Failed,
            BackgroundTaskStatus::Failed,
            "port in use",
            Some(1),
            "Background task finished: Service · dev\nStatus: failed (exit code 1)\nport in use",
        ),
        (
            ToolCallStatus::Cancelled,
            BackgroundTaskStatus::Cancelled,
            "cancelled",
            None,
            "Background task finished: Service · dev\nStatus: cancelled\ncancelled",
        ),
    ] {
        let rig = Rig::new().await;
        let first_turn = rig.start_held_turn("first").await;
        rig.arm_notify_hook(&first_turn).await;
        rig.emit_event(
            &first_turn,
            NormalizedAgentEvent::ToolStarted {
                tool_call_id: "call-armed".to_owned(),
                name: "Bash".to_owned(),
                input: serde_json::json!({ "command": "pnpm dev" }),
            },
        )
        .await;
        assert!(
            rig.wait_task_status("call-armed", BackgroundTaskStatus::Running)
                .await
        );
        let armed = rig
            .storage
            .get_background_task("call-armed")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(armed.wake_policy, BackgroundTaskWakePolicy::OnCompletion);
        rig.emit_event(
            &first_turn,
            NormalizedAgentEvent::ToolCompleted {
                tool_call_id: "call-armed".to_owned(),
                status: tool_status,
                output_preview: Some(output.to_owned()),
                exit_code,
                metadata: None,
            },
        )
        .await;
        assert!(rig.wait_task_status("call-armed", expected_status).await);
        // A repeated terminal tool frame must not create a second wake.
        rig.emit_event(
            &first_turn,
            NormalizedAgentEvent::ToolCompleted {
                tool_call_id: "call-armed".to_owned(),
                status: tool_status,
                output_preview: Some(output.to_owned()),
                exit_code,
                metadata: None,
            },
        )
        .await;
        rig.release_turn().await;
        assert!(
            wait_until(|| async {
                let turns = rig.turns().await;
                turns.len() == 2
                    && turns
                        .iter()
                        .all(|turn| turn.status == TurnStatus::Completed)
            })
            .await,
            "armed {expected_status:?} task should queue and complete one directed wake"
        );
        let turns = rig.turns().await;
        assert_eq!(turns.len(), 2);
        assert_eq!(turns[1].origin, Some(TurnOrigin::DirectedWake));
        assert_eq!(
            turns[1].wake_of_turn_id.as_deref(),
            Some(first_turn.as_str())
        );
        assert_eq!(turns[1].user_message.text, expected_message);
        let calls = rig.state.lock().unwrap().calls.clone();
        assert!(
            calls.iter().all(|(kind, _)| *kind == "start"),
            "directed wake must dispatch through start_turn: {calls:?}"
        );
        rig.shutdown().await;
    }
}

#[tokio::test]
async fn armed_service_tool_task_provider_update_preserves_marker_and_wakes() {
    let rig = Rig::new().await;
    let first_turn = rig.start_held_turn("first").await;
    rig.arm_notify_hook(&first_turn).await;
    rig.emit_event(
        &first_turn,
        NormalizedAgentEvent::ToolStarted {
            tool_call_id: "call-dev".to_owned(),
            name: "Bash".to_owned(),
            input: serde_json::json!({ "command": "pnpm dev" }),
        },
    )
    .await;
    assert!(
        rig.wait_task_status("call-dev", BackgroundTaskStatus::Running)
            .await
    );
    rig.emit_event(
        &first_turn,
        NormalizedAgentEvent::BackgroundJobUpdated {
            job_id: "call-dev".to_owned(),
            title: None,
            command: None,
            output_preview: Some("port in use".to_owned()),
            status: BackgroundTaskStatus::Failed,
        },
    )
    .await;
    assert!(
        rig.wait_task_status("call-dev", BackgroundTaskStatus::Failed)
            .await
    );
    let task = rig
        .storage
        .get_background_task("call-dev")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(task.class, BackgroundTaskClass::Service);
    assert_eq!(task.wake_policy, BackgroundTaskWakePolicy::OnCompletion);
    rig.release_turn().await;
    assert!(
        wait_until(|| async {
            let turns = rig.turns().await;
            turns.len() == 2
                && turns
                    .iter()
                    .all(|turn| turn.status == TurnStatus::Completed)
        })
        .await,
        "directed wake should be queued and complete after the source turn"
    );
    let turns = rig.turns().await;
    assert_eq!(turns[1].origin, Some(TurnOrigin::DirectedWake));
    assert_eq!(
        turns[1].wake_of_turn_id.as_deref(),
        Some(first_turn.as_str())
    );
    assert_eq!(
        turns[1].user_message.text,
        "Background task finished: Service · dev\nStatus: failed\nport in use"
    );
    {
        let state = rig.state.lock().unwrap();
        assert!(
            state.calls.iter().all(|(kind, _)| *kind == "start"),
            "directed wake must dispatch through start_turn: {:?}",
            state.calls
        );
    }
    rig.shutdown().await;
}

#[tokio::test]
async fn notify_hook_binds_next_tool_task_one_shot_then_provider_task_stays_unarmed() {
    let rig = Rig::new().await;
    let first_turn = rig.start_held_turn("first").await;
    rig.arm_notify_hook(&first_turn).await;
    rig.emit_event(
        &first_turn,
        NormalizedAgentEvent::ToolStarted {
            tool_call_id: "call-armed".to_owned(),
            name: "Bash".to_owned(),
            input: serde_json::json!({ "command": "pnpm dev" }),
        },
    )
    .await;
    assert!(
        rig.wait_task_status("call-armed", BackgroundTaskStatus::Running)
            .await
    );
    let armed = rig
        .storage
        .get_background_task("call-armed")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(armed.wake_policy, BackgroundTaskWakePolicy::OnCompletion);

    rig.emit_event(
        &first_turn,
        NormalizedAgentEvent::BackgroundJobUpdated {
            job_id: "job-second".to_owned(),
            title: Some("Verify".to_owned()),
            command: Some("pnpm verify".to_owned()),
            output_preview: Some("boom".to_owned()),
            status: BackgroundTaskStatus::Failed,
        },
    )
    .await;
    assert!(
        rig.wait_task_status("job-second", BackgroundTaskStatus::Failed)
            .await
    );
    let second = rig
        .storage
        .get_background_task("job-second")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        second.wake_policy,
        BackgroundTaskWakePolicy::NotifyOnly,
        "one hook must bind only the next launched task"
    );
    assert_eq!(rig.turns().await.len(), 1);
    rig.release_turn().await;
    assert!(rig.wait_turns(1, TurnStatus::Completed).await);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(rig.turns().await.len(), 1);
    rig.shutdown().await;
}

#[tokio::test]
async fn notify_hook_binds_provider_job_candidate_and_opencode_task_wakes_only_by_provider() {
    let rig = Rig::new().await;
    let first_turn = rig.start_held_turn("first").await;
    rig.arm_notify_hook(&first_turn).await;
    rig.emit_event(
        &first_turn,
        NormalizedAgentEvent::BackgroundJobUpdated {
            job_id: "job-hooked".to_owned(),
            title: Some("Verify".to_owned()),
            command: Some("pnpm verify".to_owned()),
            output_preview: Some("started".to_owned()),
            status: BackgroundTaskStatus::Running,
        },
    )
    .await;
    rig.emit_event(
        &first_turn,
        NormalizedAgentEvent::BackgroundJobUpdated {
            job_id: "job-hooked".to_owned(),
            title: None,
            command: None,
            output_preview: Some("tests failed".to_owned()),
            status: BackgroundTaskStatus::Failed,
        },
    )
    .await;
    assert!(
        rig.wait_task_status("job-hooked", BackgroundTaskStatus::Failed)
            .await
    );
    let task = rig
        .storage
        .get_background_task("job-hooked")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(task.source, BackgroundTaskSource::ProviderJob);
    assert_eq!(task.class, BackgroundTaskClass::Task);
    assert_eq!(task.wake_policy, BackgroundTaskWakePolicy::OnCompletion);

    // A second provider job in the same turn is not armed by the consumed hook.
    rig.emit_event(
        &first_turn,
        NormalizedAgentEvent::BackgroundJobUpdated {
            job_id: "job-second".to_owned(),
            title: Some("Verify again".to_owned()),
            command: Some("pnpm verify".to_owned()),
            output_preview: Some("boom".to_owned()),
            status: BackgroundTaskStatus::Failed,
        },
    )
    .await;
    assert!(
        rig.wait_task_status("job-second", BackgroundTaskStatus::Failed)
            .await
    );
    let second = rig
        .storage
        .get_background_task("job-second")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(second.wake_policy, BackgroundTaskWakePolicy::NotifyOnly);

    // An OpenCode provider job in class task keeps the provider-native wake path: no host wake.
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(rig.turns().await.len(), 1);
    rig.release_turn().await;
    assert!(rig.wait_turns(1, TurnStatus::Completed).await);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(rig.turns().await.len(), 1);
    rig.shutdown().await;
}

#[tokio::test]
async fn unbound_notify_hook_expires_when_turn_ends() {
    let rig = Rig::new().await;
    let first_turn = rig.start_held_turn("first").await;
    rig.arm_notify_hook(&first_turn).await;
    rig.release_turn().await;
    assert!(rig.wait_turns(1, TurnStatus::Completed).await);

    let second_turn = rig.start_held_turn("second").await;
    rig.emit_event(
        &second_turn,
        NormalizedAgentEvent::ToolStarted {
            tool_call_id: "call-after".to_owned(),
            name: "Bash".to_owned(),
            input: serde_json::json!({ "command": "pnpm dev" }),
        },
    )
    .await;
    assert!(
        rig.wait_task_status("call-after", BackgroundTaskStatus::Running)
            .await
    );
    let task = rig
        .storage
        .get_background_task("call-after")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        task.wake_policy,
        BackgroundTaskWakePolicy::NotifyOnly,
        "an unbound hook must expire when its turn reaches a terminal state"
    );
    rig.emit_event(
        &second_turn,
        NormalizedAgentEvent::ToolCompleted {
            tool_call_id: "call-after".to_owned(),
            status: ToolCallStatus::Completed,
            output_preview: Some("ready".to_owned()),
            exit_code: Some(0),
            metadata: None,
        },
    )
    .await;
    assert!(
        rig.wait_task_status("call-after", BackgroundTaskStatus::Completed)
            .await
    );
    rig.release_turn().await;
    assert!(rig.wait_turns(2, TurnStatus::Completed).await);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(rig.turns().await.len(), 2);
    rig.shutdown().await;
}

#[tokio::test]
async fn stream_closed_event_forces_directed_wake_for_armed_provider_job() {
    let rig = Rig::new().await;
    let first_turn = rig.start_held_turn("first").await;
    rig.arm_notify_hook(&first_turn).await;
    rig.emit_event(
        &first_turn,
        NormalizedAgentEvent::BackgroundJobUpdated {
            job_id: "job-stream".to_owned(),
            title: Some("Verify".to_owned()),
            command: Some("pnpm verify".to_owned()),
            output_preview: Some("running".to_owned()),
            status: BackgroundTaskStatus::Running,
        },
    )
    .await;
    rig.emit_event(
        &first_turn,
        NormalizedAgentEvent::BackgroundJobUpdated {
            job_id: "job-stream".to_owned(),
            title: None,
            command: None,
            output_preview: Some(
                "OpenCode event stream closed before the background job reported terminal"
                    .to_owned(),
            ),
            status: BackgroundTaskStatus::Failed,
        },
    )
    .await;
    assert!(
        rig.wait_task_status("job-stream", BackgroundTaskStatus::Failed)
            .await
    );
    let task = rig
        .storage
        .get_background_task("job-stream")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(task.wake_policy, BackgroundTaskWakePolicy::OnCompletion);
    // The OpenCode provider-native path would attach, so no host wake is created on Failed alone.
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(rig.turns().await.len(), 1);

    rig.emit_event(
        &first_turn,
        NormalizedAgentEvent::BackgroundJobStreamClosed {
            job_id: "job-stream".to_owned(),
        },
    )
    .await;
    assert!(
        wait_until(|| async {
            let turns = rig.turns().await;
            turns.len() == 2
                && turns
                    .iter()
                    .any(|turn| turn.origin == Some(TurnOrigin::DirectedWake))
        })
        .await,
        "stream close must create the directed wake for an armed provider job"
    );
    // Repeating the stream-close signal is inert.
    rig.emit_event(
        &first_turn,
        NormalizedAgentEvent::BackgroundJobStreamClosed {
            job_id: "job-stream".to_owned(),
        },
    )
    .await;
    rig.release_turn().await;
    assert!(
        wait_until(|| async {
            rig.turns()
                .await
                .iter()
                .all(|turn| turn.status == TurnStatus::Completed)
        })
        .await,
        "all turns should complete"
    );
    let turns = rig.turns().await;
    assert_eq!(turns.len(), 2);
    assert_eq!(turns[1].origin, Some(TurnOrigin::DirectedWake));
    assert_eq!(
        turns[1].wake_of_turn_id.as_deref(),
        Some(first_turn.as_str())
    );
    assert_eq!(
        turns[1].user_message.text,
        "Background task finished: Verify\nStatus: failed\nOpenCode event stream closed before the background job reported terminal"
    );
    let calls = rig.state.lock().unwrap().calls.clone();
    assert!(
        calls.iter().all(|(kind, _)| *kind == "start"),
        "stream-closed directed wake must dispatch through start_turn: {calls:?}"
    );
    rig.shutdown().await;
}

#[tokio::test]
async fn directed_wake_queues_behind_user_turn_and_runs_after_it() {
    let rig = Rig::new().await;
    let first_turn = rig.start_held_turn("first").await;
    rig.arm_notify_hook(&first_turn).await;
    let user_turn = rig.submit("user", DispatchMode::QueueAfterActive).await;
    rig.emit_tool_task_terminal(ToolTaskTerminal {
        turn_id: &first_turn,
        tool_call_id: "call-queue",
        command: "pnpm dev",
        tool_status: ToolCallStatus::Failed,
        output: "port in use",
        exit_code: Some(1),
        expected: BackgroundTaskStatus::Failed,
    })
    .await;
    assert!(
        wait_until(|| async {
            let turns = rig.turns().await;
            turns.len() == 3
                && turns
                    .iter()
                    .filter(|turn| turn.turn_id != first_turn)
                    .all(|turn| turn.status == TurnStatus::Queued)
        })
        .await,
        "directed wake and user turn should both be queued behind the active turn"
    );
    let turns = rig.turns().await;
    let user = turns
        .iter()
        .find(|turn| turn.turn_id == user_turn)
        .expect("queued user turn");
    let directed = turns
        .iter()
        .find(|turn| turn.origin == Some(TurnOrigin::DirectedWake))
        .expect("queued directed wake turn");
    assert_eq!(
        directed.wake_of_turn_id.as_deref(),
        Some(first_turn.as_str())
    );
    assert!(
        directed.queue_position > user.queue_position,
        "directed wake must sit at the queue tail after the user turn: user={:?} directed={:?}",
        user.queue_position,
        directed.queue_position
    );
    let directed_turn_id = directed.turn_id.clone();

    rig.release_turn().await;
    assert!(
        wait_until(|| async {
            rig.turns()
                .await
                .iter()
                .all(|turn| turn.status == TurnStatus::Completed)
        })
        .await,
        "all turns should complete after releasing the active turn"
    );
    let calls = rig.state.lock().unwrap().calls.clone();
    let first_index = calls
        .iter()
        .position(|(kind, turn_id)| *kind == "start" && *turn_id == first_turn)
        .expect("first turn started");
    let user_index = calls
        .iter()
        .position(|(kind, turn_id)| *kind == "start" && *turn_id == user_turn)
        .expect("user turn started");
    let directed_index = calls
        .iter()
        .position(|(kind, turn_id)| *kind == "start" && *turn_id == directed_turn_id)
        .expect("directed turn started");
    assert!(
        first_index < user_index && user_index < directed_index,
        "calls must start first, then user, then directed wake: {calls:?}"
    );
    assert!(
        calls.iter().all(|(kind, _)| *kind == "start"),
        "no provider attach_wake for directed wake: {calls:?}"
    );
    rig.shutdown().await;
}

#[tokio::test]
async fn notify_hook_binds_shared_provider_candidate_and_tool_frame_once() {
    let rig = Rig::new().await;
    let first_turn = rig.start_held_turn("first").await;
    rig.arm_notify_hook(&first_turn).await;

    // The provider candidate arrives before the tool frame for the same id. It consumes the hook
    // while still an in-memory candidate.
    rig.emit_event(
        &first_turn,
        NormalizedAgentEvent::BackgroundJobUpdated {
            job_id: "job-shared".to_owned(),
            title: Some("Long job".to_owned()),
            command: Some("sleep 600".to_owned()),
            output_preview: Some("started".to_owned()),
            status: BackgroundTaskStatus::Running,
        },
    )
    .await;
    assert!(
        wait_until(|| async {
            rig.storage
                .get_background_task("job-shared")
                .await
                .ok()
                .flatten()
                .is_none()
        })
        .await,
        "a running provider job must stay pending before admission"
    );
    rig.emit_event(
        &first_turn,
        NormalizedAgentEvent::ToolStarted {
            tool_call_id: "job-shared".to_owned(),
            name: "Bash".to_owned(),
            input: serde_json::json!({ "command": "sleep 600", "run_in_background": true }),
        },
    )
    .await;
    assert!(
        rig.wait_task_status("job-shared", BackgroundTaskStatus::Running)
            .await
    );
    let task = rig
        .storage
        .get_background_task("job-shared")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(task.class, BackgroundTaskClass::Task);
    assert_eq!(
        task.wake_policy,
        BackgroundTaskWakePolicy::OnCompletion,
        "the tool frame must inherit the pending candidate's armed marker"
    );

    // A later provider update keeps the armed marker even though its candidate classification is
    // notify-only.
    rig.emit_event(
        &first_turn,
        NormalizedAgentEvent::BackgroundJobUpdated {
            job_id: "job-shared".to_owned(),
            title: None,
            command: None,
            output_preview: Some("still running".to_owned()),
            status: BackgroundTaskStatus::Running,
        },
    )
    .await;
    assert!(
        wait_until(|| async {
            rig.storage
                .get_background_task("job-shared")
                .await
                .ok()
                .flatten()
                .is_some_and(|task| task.output_preview.as_deref() == Some("still running"))
        })
        .await
    );
    let updated = rig
        .storage
        .get_background_task("job-shared")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(updated.wake_policy, BackgroundTaskWakePolicy::OnCompletion);

    // The single hook was consumed once; the next task needs its own hook.
    rig.emit_event(
        &first_turn,
        NormalizedAgentEvent::ToolStarted {
            tool_call_id: "call-second".to_owned(),
            name: "Bash".to_owned(),
            input: serde_json::json!({ "command": "sleep 600", "run_in_background": true }),
        },
    )
    .await;
    assert!(
        rig.wait_task_status("call-second", BackgroundTaskStatus::Running)
            .await
    );
    let second = rig
        .storage
        .get_background_task("call-second")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(second.wake_policy, BackgroundTaskWakePolicy::NotifyOnly);

    rig.arm_notify_hook(&first_turn).await;
    rig.emit_event(
        &first_turn,
        NormalizedAgentEvent::ToolStarted {
            tool_call_id: "call-third".to_owned(),
            name: "Bash".to_owned(),
            input: serde_json::json!({ "command": "sleep 600", "run_in_background": true }),
        },
    )
    .await;
    assert!(
        rig.wait_task_status("call-third", BackgroundTaskStatus::Running)
            .await
    );
    let third = rig
        .storage
        .get_background_task("call-third")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(third.wake_policy, BackgroundTaskWakePolicy::OnCompletion);
    rig.release_turn().await;
    rig.shutdown().await;
}

#[tokio::test]
async fn two_notify_hooks_arm_two_tasks_not_one() {
    let rig = Rig::new().await;
    let first_turn = rig.start_held_turn("first").await;
    rig.arm_notify_hook(&first_turn).await;
    rig.arm_notify_hook(&first_turn).await;
    for (tool_call_id, expected) in [
        ("call-first", BackgroundTaskWakePolicy::OnCompletion),
        ("call-second", BackgroundTaskWakePolicy::OnCompletion),
        ("call-third", BackgroundTaskWakePolicy::NotifyOnly),
    ] {
        rig.emit_event(
            &first_turn,
            NormalizedAgentEvent::ToolStarted {
                tool_call_id: tool_call_id.to_owned(),
                name: "Bash".to_owned(),
                input: serde_json::json!({ "command": "pnpm dev" }),
            },
        )
        .await;
        assert!(
            rig.wait_task_status(tool_call_id, BackgroundTaskStatus::Running)
                .await
        );
        let task = rig
            .storage
            .get_background_task(tool_call_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            task.wake_policy, expected,
            "{tool_call_id} must consume exactly one hook"
        );
    }
    rig.release_turn().await;
    rig.shutdown().await;
}

#[tokio::test]
async fn armed_opencode_provider_job_closed_by_auth_forces_directed_wake() {
    let rig = Rig::new().await;
    let first_turn = rig.start_held_turn("first").await;
    rig.upsert_source_job_task(
        &first_turn,
        BackgroundTaskClass::Task,
        BackgroundTaskWakePolicy::OnCompletion,
        BackgroundTaskStatus::Running,
    )
    .await;
    rig.emit_event(
        &first_turn,
        NormalizedAgentEvent::AuthRequired {
            message: "credentials expired".to_owned(),
        },
    )
    .await;
    assert!(
        rig.wait_task_status("job-1", BackgroundTaskStatus::Failed)
            .await,
        "auth closure must fail the running task"
    );
    let task = rig
        .storage
        .get_background_task("job-1")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(task.wake_policy, BackgroundTaskWakePolicy::OnCompletion);
    assert!(
        wait_until(|| async {
            let turns = rig.turns().await;
            turns
                .iter()
                .any(|turn| turn.origin == Some(TurnOrigin::DirectedWake))
        })
        .await,
        "auth closure must still create one host-directed wake for a provider job"
    );
    let turns = rig.turns().await;
    let directed = turns
        .iter()
        .find(|turn| turn.origin == Some(TurnOrigin::DirectedWake))
        .expect("directed wake turn");
    assert_eq!(
        directed.wake_of_turn_id.as_deref(),
        Some(first_turn.as_str())
    );
    assert_eq!(
        directed.user_message.text,
        "Background task finished: pnpm dev\nStatus: failed"
    );
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(
        rig.turns()
            .await
            .iter()
            .filter(|turn| turn.origin == Some(TurnOrigin::DirectedWake))
            .count(),
        1,
        "auth closure must create exactly one directed wake"
    );
    rig.shutdown().await;
}

#[tokio::test]
async fn wake_requested_accepts_any_armed_terminal_provider_job_task() {
    let rig = Rig::new().await;
    let first_turn = rig.submit("first", DispatchMode::StartImmediately).await;
    assert!(rig.wait_turns(1, TurnStatus::Completed).await);
    assert!(
        wait_until(|| async {
            rig.storage
                .get_thread(&rig.thread_id)
                .await
                .ok()
                .flatten()
                .and_then(|thread| thread.provider_session_id)
                .as_deref()
                == Some("session-1")
        })
        .await,
        "thread should persist the provider session"
    );
    rig.upsert_provider_job_task(
        "job-old-armed",
        &first_turn,
        BackgroundTaskClass::Task,
        BackgroundTaskWakePolicy::OnCompletion,
        BackgroundTaskStatus::Completed,
        10,
    )
    .await;
    rig.upsert_provider_job_task(
        "job-new-unarmed",
        &first_turn,
        BackgroundTaskClass::Task,
        BackgroundTaskWakePolicy::NotifyOnly,
        BackgroundTaskStatus::Completed,
        20,
    )
    .await;
    rig.upsert_provider_job_task(
        "job-newest-cancelled",
        &first_turn,
        BackgroundTaskClass::Task,
        BackgroundTaskWakePolicy::OnCompletion,
        BackgroundTaskStatus::Cancelled,
        30,
    )
    .await;
    rig.emit_wake(&first_turn, "session-1:any:1").await;
    assert!(
        rig.wait_turns(2, TurnStatus::Completed).await,
        "an older armed terminal provider job must still accept the provider wake"
    );
    let turns = rig.turns().await;
    assert_eq!(turns.len(), 2);
    assert_eq!(turns[1].origin, Some(TurnOrigin::BackgroundWake));
    {
        let state = rig.state.lock().unwrap();
        assert_eq!(state.attached.len(), 1);
        assert_eq!(state.attached[0].0, "session-1:any:1");
        assert!(state.cancelled_wakes.is_empty());
    }
    rig.shutdown().await;
}

#[tokio::test]
async fn late_running_frame_keeps_finished_at_and_dedupes_the_wake() {
    let rig = Rig::new().await;
    let first_turn = rig.start_held_turn("first").await;
    rig.arm_notify_hook(&first_turn).await;
    rig.emit_event(
        &first_turn,
        NormalizedAgentEvent::BackgroundJobUpdated {
            job_id: "job-late".to_owned(),
            title: Some("Dev server".to_owned()),
            command: Some("pnpm dev".to_owned()),
            output_preview: Some("port in use".to_owned()),
            status: BackgroundTaskStatus::Failed,
        },
    )
    .await;
    assert!(
        rig.wait_task_status("job-late", BackgroundTaskStatus::Failed)
            .await
    );
    let failed = rig
        .storage
        .get_background_task("job-late")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(failed.wake_policy, BackgroundTaskWakePolicy::OnCompletion);
    let finished_at = failed.finished_at.expect("first terminal timestamp");
    assert!(
        wait_until(|| async {
            rig.turns()
                .await
                .iter()
                .any(|turn| turn.origin == Some(TurnOrigin::DirectedWake))
        })
        .await,
        "the terminal task should create a directed wake"
    );

    rig.emit_event(
        &first_turn,
        NormalizedAgentEvent::BackgroundJobUpdated {
            job_id: "job-late".to_owned(),
            title: None,
            command: None,
            output_preview: Some("still running".to_owned()),
            status: BackgroundTaskStatus::Running,
        },
    )
    .await;
    assert!(
        rig.wait_task_status("job-late", BackgroundTaskStatus::Running)
            .await
    );
    let running = rig
        .storage
        .get_background_task("job-late")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        running.finished_at,
        Some(finished_at),
        "a late running frame must preserve the first terminal timestamp"
    );
    assert_eq!(
        running.wake_policy,
        BackgroundTaskWakePolicy::OnCompletion,
        "arming survives the running projection"
    );

    rig.emit_event(
        &first_turn,
        NormalizedAgentEvent::BackgroundJobUpdated {
            job_id: "job-late".to_owned(),
            title: None,
            command: None,
            output_preview: Some("port still in use".to_owned()),
            status: BackgroundTaskStatus::Failed,
        },
    )
    .await;
    assert!(
        rig.wait_task_status("job-late", BackgroundTaskStatus::Failed)
            .await
    );
    let failed_again = rig
        .storage
        .get_background_task("job-late")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(failed_again.finished_at, Some(finished_at));
    rig.release_turn().await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(
        rig.turns()
            .await
            .iter()
            .filter(|turn| turn.origin == Some(TurnOrigin::DirectedWake))
            .count(),
        1,
        "the deterministic wake key must dedupe the repeated terminal transition"
    );
    rig.shutdown().await;
}

#[tokio::test]
async fn archived_thread_skips_directed_wake_for_closed_armed_task() {
    let rig = Rig::new().await;
    let first_turn = rig.start_held_turn("first").await;
    rig.arm_notify_hook(&first_turn).await;
    rig.emit_event(
        &first_turn,
        NormalizedAgentEvent::ToolStarted {
            tool_call_id: "call-archived".to_owned(),
            name: "Bash".to_owned(),
            input: serde_json::json!({ "command": "pnpm dev" }),
        },
    )
    .await;
    assert!(
        rig.wait_task_status("call-archived", BackgroundTaskStatus::Running)
            .await
    );
    rig.release_turn().await;
    assert!(rig.wait_turns(1, TurnStatus::Completed).await);
    let response = rig
        .handle
        .submit(envelope(
            "archive-armed",
            Command::ThreadArchive {
                thread_id: rig.thread_id.clone(),
            },
        ))
        .await
        .expect("archive command");
    assert_eq!(response.status, CommandStatus::Accepted);
    assert!(
        rig.wait_task_status("call-archived", BackgroundTaskStatus::Cancelled)
            .await
    );
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(
        rig.turns().await.len(),
        1,
        "an archived thread must not receive a directed wake for its closed armed task"
    );
    let thread = rig
        .storage
        .get_thread(&rig.thread_id)
        .await
        .unwrap()
        .unwrap();
    assert!(thread.archived_at.is_some());
    rig.shutdown().await;
}
