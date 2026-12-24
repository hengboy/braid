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

impl Rig {
    async fn new() -> Self {
        Self::new_with_runtime_config(RuntimeConfig::default()).await
    }

    async fn new_on_failure() -> Self {
        Self::new_with_runtime_config(RuntimeConfig {
            background_service_failure_wake: BackgroundTaskWakePolicy::OnFailure,
            ..RuntimeConfig::default()
        })
        .await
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
        BackgroundTaskClass::Service,
        BackgroundTaskWakePolicy::NotifyOnly,
        BackgroundTaskStatus::Completed,
    )
    .await;
    rig.emit_wake(&first_turn, "session-1:first:1").await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        rig.turns().await.len(),
        1,
        "a notify-only service task must not create a wake turn"
    );
    let state = rig.state.lock().unwrap();
    assert_eq!(state.started, vec![first_turn.clone()]);
    assert!(state.attached.is_empty());
    drop(state);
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
async fn on_failure_service_failure_creates_one_directed_wake_turn_without_attach_wake() {
    let rig = Rig::new_on_failure().await;
    let first_turn = rig.submit("first", DispatchMode::StartImmediately).await;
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
        "Background service failed: Dev server. Continuing automatically."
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
    let state = rig.state.lock().unwrap();
    assert_eq!(state.started, vec![first_turn]);
    assert!(state.attached.is_empty());
    drop(state);
    rig.shutdown().await;
}

#[tokio::test]
async fn cancelled_completed_and_non_service_outcomes_do_not_create_directed_wake() {
    let rig = Rig::new_on_failure().await;
    rig.hold_next.store(true, Ordering::SeqCst);
    let first_turn = rig.submit("first", DispatchMode::StartImmediately).await;
    assert!(
        wait_until(|| async { rig.state.lock().unwrap().started.contains(&first_turn) }).await,
        "first turn should start"
    );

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
        wait_until(|| async {
            rig.storage
                .get_background_task("call-completed")
                .await
                .ok()
                .flatten()
                .is_some_and(|task| task.status == BackgroundTaskStatus::Running)
        })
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
        wait_until(|| async {
            rig.storage
                .get_background_task("call-cancelled")
                .await
                .ok()
                .flatten()
                .is_some_and(|task| task.status == BackgroundTaskStatus::Running)
        })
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

    rig.release.notify_one();
    rig.release.notify_waiters();
    assert!(
        rig.wait_turns(1, TurnStatus::Completed).await,
        "source turn should complete"
    );
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        rig.turns().await.len(),
        1,
        "completed, cancelled and non-service outcomes must not create a directed wake"
    );
    rig.shutdown().await;
}

#[tokio::test]
async fn on_failure_tool_service_failure_creates_a_directed_wake_turn() {
    let rig = Rig::new_on_failure().await;
    rig.hold_next.store(true, Ordering::SeqCst);
    let first_turn = rig.submit("first", DispatchMode::StartImmediately).await;
    assert!(
        wait_until(|| async { rig.state.lock().unwrap().started.contains(&first_turn) }).await,
        "first turn should start"
    );
    rig.hold_next.store(false, Ordering::SeqCst);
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
        wait_until(|| async {
            rig.storage
                .get_background_task("call-dev")
                .await
                .ok()
                .flatten()
                .is_some_and(|task| {
                    task.status == BackgroundTaskStatus::Running
                        && task.wake_policy == BackgroundTaskWakePolicy::OnFailure
                })
        })
        .await,
        "service task should be projected with the on_failure policy"
    );
    rig.emit_event(
        &first_turn,
        NormalizedAgentEvent::ToolCompleted {
            tool_call_id: "call-dev".to_owned(),
            status: ToolCallStatus::Failed,
            output_preview: Some("port in use".to_owned()),
            exit_code: Some(1),
            metadata: None,
        },
    )
    .await;
    rig.release.notify_one();
    rig.release.notify_waiters();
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
        "Background service failed: Service · dev (exit code 1). Continuing automatically."
    );
    let state = rig.state.lock().unwrap();
    assert!(
        state.calls.iter().all(|(kind, _)| *kind == "start"),
        "directed wake must dispatch through start_turn: {:?}",
        state.calls
    );
    drop(state);
    rig.shutdown().await;
}

#[tokio::test]
async fn on_failure_service_job_update_from_running_to_failed_creates_one_directed_wake_turn() {
    let rig = Rig::new_on_failure().await;
    rig.hold_next.store(true, Ordering::SeqCst);
    let first_turn = rig.submit("first", DispatchMode::StartImmediately).await;
    assert!(
        wait_until(|| async { rig.state.lock().unwrap().started.contains(&first_turn) }).await,
        "first turn should start"
    );
    rig.hold_next.store(false, Ordering::SeqCst);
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
        wait_until(|| async {
            rig.storage
                .get_background_task("call-dev")
                .await
                .ok()
                .flatten()
                .is_some_and(|task| {
                    task.status == BackgroundTaskStatus::Running
                        && task.wake_policy == BackgroundTaskWakePolicy::OnFailure
                })
        })
        .await,
        "service tool task should be projected as running"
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
        wait_until(|| async {
            rig.storage
                .get_background_task("call-dev")
                .await
                .ok()
                .flatten()
                .is_some_and(|task| task.status == BackgroundTaskStatus::Failed)
        })
        .await,
        "service task should reach failed through the provider job update"
    );
    rig.release.notify_one();
    rig.release.notify_waiters();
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
    let state = rig.state.lock().unwrap();
    assert!(
        state.calls.iter().all(|(kind, _)| *kind == "start"),
        "directed wake must dispatch through start_turn: {:?}",
        state.calls
    );
    drop(state);
    rig.shutdown().await;
}

#[tokio::test]
async fn directed_wake_queues_behind_user_turn_and_runs_after_it() {
    let rig = Rig::new_on_failure().await;
    rig.hold_next.store(true, Ordering::SeqCst);
    let first_turn = rig.submit("first", DispatchMode::StartImmediately).await;
    assert!(
        wait_until(|| async { rig.state.lock().unwrap().started.contains(&first_turn) }).await,
        "first turn should start"
    );
    rig.hold_next.store(false, Ordering::SeqCst);
    let user_turn = rig.submit("user", DispatchMode::QueueAfterActive).await;
    rig.emit_failed_service_job(&first_turn, "job-queue").await;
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

    rig.release.notify_one();
    rig.release.notify_waiters();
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
