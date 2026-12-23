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
    let registry: Arc<dyn ProviderRegistry> = Arc::new(MockRegistry::new(providers));
    runtime_with_registry(dir, registry, config).await
}

async fn runtime_with_registry(
    dir: &Path,
    registry: Arc<dyn ProviderRegistry>,
    config: RuntimeConfig,
) -> (Storage, RuntimeHandle) {
    let storage = open_storage(dir).await;
    let blobs = BlobStore::new(dir.join("blobs"));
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
    // A dispatched turn runs in the workspace directory, so the fixture's project root must exist.
    std::fs::create_dir_all("/tmp/braid-demo").expect("fixture project root");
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

    async fn fork_session(
        &self,
        session_id: &str,
        cwd: &std::path::Path,
    ) -> Result<String, AdapterError> {
        self.inner.fork_session(session_id, cwd).await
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
            segment_id: None,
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

    fn release_start(&self) {
        self.inner.release_start();
    }

    fn start_calls(&self) -> usize {
        self.inner.start_calls()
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

    async fn fork_session(
        &self,
        session_id: &str,
        cwd: &std::path::Path,
    ) -> Result<String, AdapterError> {
        self.inner.fork_session(session_id, cwd).await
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

// Test-local adapter double: blocks a provider cancel until the test releases the gate, so a test
// can observe a persisted terminal turn whose worker still holds its supervised slot.
struct GatedCancelProvider {
    inner: Arc<MockProvider>,
    cancel_entered: AtomicBool,
    cancel_gate_open: AtomicBool,
    cancel_entered_notify: tokio::sync::Notify,
    cancel_gate: tokio::sync::Notify,
}

impl GatedCancelProvider {
    fn new(capabilities: ProviderCapabilities) -> Arc<Self> {
        Arc::new(Self {
            inner: Arc::new(MockProvider::new("codex", capabilities)),
            cancel_entered: AtomicBool::new(false),
            cancel_gate_open: AtomicBool::new(false),
            cancel_entered_notify: tokio::sync::Notify::new(),
            cancel_gate: tokio::sync::Notify::new(),
        })
    }

    fn queue_turn(&self, script: MockTurnScript) {
        self.inner.queue_turn(script);
    }

    fn inner(&self) -> &Arc<MockProvider> {
        &self.inner
    }

    async fn wait_cancel_entered(&self) {
        loop {
            if self.cancel_entered.load(Ordering::SeqCst) {
                return;
            }
            let notified = self.cancel_entered_notify.notified();
            if self.cancel_entered.load(Ordering::SeqCst) {
                return;
            }
            notified.await;
        }
    }

    fn release_cancel(&self) {
        self.cancel_gate_open.store(true, Ordering::SeqCst);
        self.cancel_gate.notify_waiters();
        self.cancel_gate.notify_one();
    }
}

#[async_trait::async_trait]
impl ProviderAdapter for GatedCancelProvider {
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
        self.cancel_entered.store(true, Ordering::SeqCst);
        self.cancel_entered_notify.notify_waiters();
        self.cancel_entered_notify.notify_one();
        while !self.cancel_gate_open.load(Ordering::SeqCst) {
            let notified = self.cancel_gate.notified();
            if self.cancel_gate_open.load(Ordering::SeqCst) {
                break;
            }
            notified.await;
        }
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

    async fn fork_session(
        &self,
        session_id: &str,
        cwd: &std::path::Path,
    ) -> Result<String, AdapterError> {
        self.inner.fork_session(session_id, cwd).await
    }

    async fn rewind(&self, session_id: &str, num_turns: u64) -> Result<(), AdapterError> {
        self.inner.rewind(session_id, num_turns).await
    }

    async fn close_session(&self, session_id: &str) -> Result<(), AdapterError> {
        self.inner.close_session(session_id).await
    }
}

struct GatedCancelRegistry {
    provider: Arc<GatedCancelProvider>,
}

impl ProviderRegistry for GatedCancelRegistry {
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

async fn gen_title_payloads(storage: &Storage) -> Vec<Value> {
    storage
        .read_string_column("SELECT payload_json FROM outbox_effects WHERE effect_type='gen_title'")
        .await
        .expect("gen_title payloads")
        .iter()
        .map(|raw| serde_json::from_str::<Value>(raw).expect("gen_title json"))
        .collect()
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

mod lightweight_and_handoff;
mod pr_sync;
mod restart_resume;
mod slice_b1;
mod steering_and_queue;
mod turns_and_approvals;
mod workspace_and_fork;
