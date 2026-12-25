//! Background-task projection coverage: classification boundaries, bounded persistence, output
//! spill, provider jobs, background-flagged commands and abnormal-turn convergence.

use std::future::Future;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use braid_core::blob_store::BlobStore;
use braid_core::error::CoreError;
use braid_core::ports::{
    AdapterError, NormalizedAgentEvent, ProviderAdapter, ProviderRegistry, SteerAck, SteerInput,
    TurnContext, TurnHandle, UserInputAnswers,
};
use braid_core::runtime::{Runtime, RuntimeConfig, RuntimeHandle};
use braid_core::storage::{Storage, StorageConfig};
use braid_core::testing::{MockProvider, MockRegistry, MockTurnScript};
use braid_protocol::domain::{
    ApprovalDecision, BackgroundTaskClass, BackgroundTaskKind, BackgroundTaskSource,
    BackgroundTaskStatus, BackgroundTaskSummary, BackgroundTaskWakePolicy, DeliveryIntent,
    DispatchMode, InteractionMode, PermissionMode, ServerEvent, ThreadStatus, ToolCallStatus,
    TurnOrigin, TurnStatus, UserMessage,
};
use braid_protocol::error::ErrorCode;
use braid_protocol::host::{
    ModelDescriptor, ProviderCapabilities, ProviderHealth, ProviderHealthStatus, ProviderSummary,
};
use braid_protocol::rpc::{
    Command, CommandEnvelope, CommandStatus, MessageSubmitParams, ThreadCreateParams,
};
use serde_json::json;
use tokio::sync::{Notify, mpsc};

const KIB: usize = 1024;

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

struct Rig {
    dir: tempfile::TempDir,
    storage: Storage,
    handle: RuntimeHandle,
    provider: Arc<MockProvider>,
    thread_id: String,
    workspace_path: String,
}

impl Rig {
    async fn new(script: Option<MockTurnScript>) -> Self {
        Self::new_with_runtime_config(script, RuntimeConfig::default()).await
    }

    async fn new_with_runtime_config(
        script: Option<MockTurnScript>,
        runtime_config: RuntimeConfig,
    ) -> Self {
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
        Self::start_with_config(dir, storage, provider, registry, runtime_config).await
    }

    async fn new_post_turn_update() -> (Self, Arc<Notify>) {
        Self::new_with_post_turn_provider(
            vec![NormalizedAgentEvent::ToolStarted {
                tool_call_id: "call-bg".to_owned(),
                name: "Bash".to_owned(),
                input: json!({ "command": "pnpm dev" }),
            }],
            vec![NormalizedAgentEvent::BackgroundJobUpdated {
                job_id: "call-bg".to_owned(),
                title: Some("Provider title".to_owned()),
                command: None,
                output_preview: Some("post-turn output".to_owned()),
                status: BackgroundTaskStatus::Completed,
            }],
        )
        .await
    }

    async fn new_with_post_turn_provider(
        before_completion: Vec<NormalizedAgentEvent>,
        after_completion: Vec<NormalizedAgentEvent>,
    ) -> (Self, Arc<Notify>) {
        let dir = tempfile::tempdir().expect("temp dir");
        let storage = Storage::open(config(dir.path()))
            .await
            .expect("storage opens");
        let provider = Arc::new(MockProvider::new("codex", ProviderCapabilities::default()));
        let release = Arc::new(Notify::new());
        let custom: Arc<dyn ProviderAdapter> = Arc::new(PostTurnProvider {
            release: release.clone(),
            before_completion,
            after_completion,
        });
        let registry: Arc<dyn ProviderRegistry> = Arc::new(PostTurnRegistry { provider: custom });
        let rig =
            Self::start_with_config(dir, storage, provider, registry, RuntimeConfig::default())
                .await;
        (rig, release)
    }

    async fn start_with_config(
        dir: tempfile::TempDir,
        storage: Storage,
        provider: Arc<MockProvider>,
        registry: Arc<dyn ProviderRegistry>,
        runtime_config: RuntimeConfig,
    ) -> Self {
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
        let thread = storage
            .get_thread(&thread_id)
            .await
            .expect("thread lookup")
            .expect("thread exists");
        let workspace = storage
            .get_workspace(&thread.workspace_id)
            .await
            .expect("workspace lookup")
            .expect("workspace exists");
        Self {
            dir,
            storage,
            handle,
            provider,
            thread_id,
            workspace_path: workspace.worktree_path,
        }
    }

    async fn send(&self) -> String {
        let response = self
            .handle
            .submit(envelope(
                "message-submit",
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

    async fn tasks(&self) -> Vec<BackgroundTaskSummary> {
        self.storage
            .list_background_tasks_by_thread(&self.thread_id)
            .await
            .expect("background tasks")
    }

    async fn shutdown(self) {
        self.handle.shutdown().await;
    }
}

/// A provider that completes a turn while keeping its event sender alive, then delivers one
/// post-terminal `BackgroundJobUpdated` once the test releases it.
struct PostTurnProvider {
    release: Arc<Notify>,
    before_completion: Vec<NormalizedAgentEvent>,
    after_completion: Vec<NormalizedAgentEvent>,
}

struct PostTurnRegistry {
    provider: Arc<dyn ProviderAdapter>,
}

impl ProviderRegistry for PostTurnRegistry {
    fn get(&self, provider_id: &str) -> Option<Arc<dyn ProviderAdapter>> {
        (self.provider.provider_id() == provider_id).then(|| self.provider.clone())
    }

    fn summaries(&self) -> Vec<ProviderSummary> {
        vec![ProviderSummary {
            provider_id: "codex".to_owned(),
            display_name: "codex".to_owned(),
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
impl ProviderAdapter for PostTurnProvider {
    fn provider_id(&self) -> &'static str {
        "codex"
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
        let handle = TurnHandle {
            thread_id: ctx.thread_id.clone(),
            turn_id: ctx.turn_id.clone(),
            provider_session_id: Some(format!("post-turn-session-{}", ctx.turn_id)),
        };
        let release = self.release.clone();
        let before = self.before_completion.clone();
        let after = self.after_completion.clone();
        let scripted = handle.clone();
        tokio::spawn(async move {
            let _ = tx
                .send(NormalizedAgentEvent::TurnStarted {
                    provider_session_id: scripted.provider_session_id.clone(),
                })
                .await;
            let mut streams_text = false;
            for event in before {
                if matches!(event, NormalizedAgentEvent::TextDelta { .. }) {
                    streams_text = true;
                }
                let _ = tx.send(event).await;
            }
            if !streams_text {
                let _ = tx
                    .send(NormalizedAgentEvent::TextDelta {
                        text: "ok".to_owned(),
                        segment_id: None,
                    })
                    .await;
            }
            let _ = tx
                .send(NormalizedAgentEvent::TurnCompleted { usage: None })
                .await;
            release.notified().await;
            for event in after {
                let _ = tx.send(event).await;
            }
        });
        Ok(handle)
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

fn task_summary(task_id: &str, thread_id: &str, turn_id: &str) -> BackgroundTaskSummary {
    BackgroundTaskSummary {
        task_id: task_id.to_owned(),
        thread_id: thread_id.to_owned(),
        turn_id: turn_id.to_owned(),
        turn_ordinal: Some(1),
        kind: BackgroundTaskKind::Verification,
        source: BackgroundTaskSource::ProviderTool,
        status: BackgroundTaskStatus::Running,
        title: "Verify · cargo".to_owned(),
        badge: None,
        command: Some("cargo test".to_owned()),
        cwd: Some("/tmp/repo".to_owned()),
        output_preview: Some("running".to_owned()),
        output_blob_sha256: None,
        output_truncated: false,
        exit_code: None,
        returned_to_session: false,
        can_cancel: false,
        class: BackgroundTaskClass::Task,
        wake_policy: BackgroundTaskWakePolicy::OnCompletion,
        service_url: None,
        service_ready: false,
        started_at: 1_000,
        finished_at: None,
        updated_at: 1_000,
    }
}

#[tokio::test]
async fn storage_round_trips_lists_closes_and_deletes_background_tasks() {
    let dir = tempfile::tempdir().expect("temp dir");
    let storage = Storage::open(config(dir.path())).await.expect("storage");
    let mut task = task_summary("task-1", "thread-1", "turn-1");
    storage.upsert_background_task(&task).await.expect("upsert");

    let stored = storage
        .get_background_task("task-1")
        .await
        .expect("get")
        .expect("row exists");
    assert_eq!(stored, task);

    task.updated_at = 2_000;
    storage.upsert_background_task(&task).await.expect("update");
    let listed = storage
        .list_background_tasks_by_thread("thread-1")
        .await
        .expect("list");
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].updated_at, 2_000);
    let running = storage
        .list_running_background_tasks()
        .await
        .expect("list running");
    assert_eq!(running.len(), 1);
    assert_eq!(running[0].task_id, "task-1");

    let closed = storage
        .close_running_background_tasks_for_turn("turn-1", BackgroundTaskStatus::Cancelled, 3_000)
        .await
        .expect("close");
    assert_eq!(closed.len(), 1);
    assert_eq!(closed[0].status, BackgroundTaskStatus::Cancelled);
    assert_eq!(closed[0].finished_at, Some(3_000));
    assert!(
        storage
            .list_running_background_tasks()
            .await
            .expect("list running after close")
            .is_empty(),
        "a closed task must leave the running list"
    );
    let again = storage
        .close_running_background_tasks_for_turn("turn-1", BackgroundTaskStatus::Failed, 4_000)
        .await
        .expect("second close");
    assert!(again.is_empty(), "a terminal task keeps its first outcome");

    assert_eq!(
        storage
            .delete_background_tasks_for_thread("thread-1")
            .await
            .expect("delete thread rows"),
        1
    );
    assert!(
        storage
            .list_background_tasks_by_thread("thread-1")
            .await
            .expect("list after delete")
            .is_empty()
    );
}

#[tokio::test]
async fn verification_tool_is_projected_with_workspace_cwd_and_large_output_blob() {
    let output = format!("{}tail", "x".repeat(20 * KIB));
    let rig = Rig::new(Some(MockTurnScript {
        events: vec![
            NormalizedAgentEvent::ToolStarted {
                tool_call_id: "call-1".to_owned(),
                name: "Bash".to_owned(),
                input: json!({ "command": "pnpm dev" }),
            },
            NormalizedAgentEvent::ToolCompleted {
                tool_call_id: "call-1".to_owned(),
                status: ToolCallStatus::Completed,
                output_preview: Some(output.clone()),
                exit_code: Some(0),
                metadata: None,
            },
        ],
        ..Default::default()
    }))
    .await;
    let turn_id = rig.send().await;
    let storage = rig.storage.clone();
    let turn = turn_id.clone();
    assert!(
        wait_until(|| {
            let storage = storage.clone();
            let turn = turn.clone();
            async move {
                storage
                    .get_turn(&turn)
                    .await
                    .ok()
                    .flatten()
                    .is_some_and(|turn| turn.status == TurnStatus::Completed)
            }
        })
        .await,
        "the turn must complete"
    );
    let tasks = rig.tasks().await;
    assert_eq!(tasks.len(), 1, "one command is one task");
    let task = &tasks[0];
    assert_eq!(task.kind, BackgroundTaskKind::LocalService);
    assert_eq!(task.source, BackgroundTaskSource::ProviderTool);
    assert_eq!(task.status, BackgroundTaskStatus::Completed);
    assert_eq!(task.title, "Service · dev");
    assert_eq!(task.cwd.as_deref(), Some(rig.workspace_path.as_str()));
    assert_eq!(task.exit_code, Some(0));
    assert!(task.returned_to_session);
    assert!(task.output_truncated);
    assert!(task.finished_at.is_some());
    let preview = task.output_preview.as_deref().expect("bounded preview");
    assert!(
        preview.len() <= braid_core::runtime::background_tasks::INLINE_OUTPUT_CAP_BYTES,
        "the inline preview must respect its cap"
    );
    let digest = task.output_blob_sha256.as_deref().expect("output digest");
    let stored = BlobStore::new(rig.dir.path().join("blobs"))
        .get(digest)
        .await
        .expect("the whole output is addressable");
    assert_eq!(stored, output.as_bytes());

    let events = rig
        .storage
        .events_after(&format!("thread:{}", rig.thread_id), 0, i64::MAX)
        .await
        .expect("events");
    assert!(
        events.iter().any(|entry| matches!(
            &entry.event,
            ServerEvent::BackgroundTaskUpdated { task }
                if task.task_id == "call-1" && task.status == BackgroundTaskStatus::Running
        )),
        "the started task must be published before its completion"
    );
    rig.shutdown().await;
}

#[tokio::test]
async fn slow_synchronous_command_completes_without_creating_a_task() {
    let rig = Rig::new(Some(MockTurnScript {
        events: vec![
            NormalizedAgentEvent::ToolStarted {
                tool_call_id: "call-slow".to_owned(),
                name: "Bash".to_owned(),
                input: json!({ "command": "sleep 30" }),
            },
            NormalizedAgentEvent::ToolCompleted {
                tool_call_id: "call-slow".to_owned(),
                status: ToolCallStatus::Completed,
                output_preview: Some("done".to_owned()),
                exit_code: Some(0),
                metadata: None,
            },
        ],
        inter_event_delay: Some(Duration::from_millis(200)),
        ..Default::default()
    }))
    .await;
    let turn_id = rig.send().await;
    let storage = rig.storage.clone();
    let turn = turn_id.clone();
    assert!(
        wait_until(|| {
            let storage = storage.clone();
            let turn = turn.clone();
            async move {
                storage
                    .get_turn(&turn)
                    .await
                    .ok()
                    .flatten()
                    .is_some_and(|turn| turn.status == TurnStatus::Completed)
            }
        })
        .await,
        "the slow command must complete"
    );
    assert!(
        rig.tasks().await.is_empty(),
        "a slow synchronous command is not a background task"
    );
    rig.shutdown().await;
}

#[tokio::test]
async fn synchronous_git_shell_and_verification_commands_create_no_tasks() {
    let commands = [
        "cargo test",
        "pnpm test",
        "make",
        "docker build .",
        "python3 app.py",
        "node server.js",
        "bash ./scripts/build.sh",
        "./scripts/build.sh",
        "uv run python app.py",
        "poetry run pytest",
        "git commit -m x",
        "git push",
        "sed -i s/a/b/ file",
        "grep foo",
        "npm install",
    ];
    let mut events = Vec::new();
    for (index, command) in commands.iter().enumerate() {
        let tool_call_id = format!("call-sync-{index}");
        events.push(NormalizedAgentEvent::ToolStarted {
            tool_call_id: tool_call_id.clone(),
            name: "Bash".to_owned(),
            input: json!({ "command": command }),
        });
        events.push(NormalizedAgentEvent::ToolCompleted {
            tool_call_id,
            status: ToolCallStatus::Completed,
            output_preview: Some("done".to_owned()),
            exit_code: Some(0),
            metadata: None,
        });
    }
    let rig = Rig::new(Some(MockTurnScript {
        events,
        ..Default::default()
    }))
    .await;
    let turn_id = rig.send().await;
    let storage = rig.storage.clone();
    let turn = turn_id.clone();
    assert!(
        wait_until(|| {
            let storage = storage.clone();
            let turn = turn.clone();
            async move {
                storage
                    .get_turn(&turn)
                    .await
                    .ok()
                    .flatten()
                    .is_some_and(|turn| turn.status == TurnStatus::Completed)
            }
        })
        .await,
        "the turn must complete"
    );
    assert!(
        rig.tasks().await.is_empty(),
        "synchronous commands must not create background tasks"
    );
    rig.shutdown().await;
}

#[tokio::test]
async fn run_in_background_plain_command_projects_provider_job_with_semantic_title() {
    let rig = Rig::new(Some(MockTurnScript {
        events: vec![
            NormalizedAgentEvent::ToolStarted {
                tool_call_id: "call-bg".to_owned(),
                name: "Bash".to_owned(),
                input: json!({ "command": "sleep 600", "run_in_background": true }),
            },
            NormalizedAgentEvent::ToolCompleted {
                tool_call_id: "call-bg".to_owned(),
                status: ToolCallStatus::Completed,
                output_preview: Some("done".to_owned()),
                exit_code: Some(0),
                metadata: None,
            },
        ],
        ..Default::default()
    }))
    .await;
    let turn_id = rig.send().await;
    let storage = rig.storage.clone();
    let turn = turn_id.clone();
    assert!(
        wait_until(|| {
            let storage = storage.clone();
            let turn = turn.clone();
            async move {
                storage
                    .get_turn(&turn)
                    .await
                    .ok()
                    .flatten()
                    .is_some_and(|turn| turn.status == TurnStatus::Completed)
            }
        })
        .await,
        "the turn must complete"
    );
    let tasks = rig.tasks().await;
    assert_eq!(tasks.len(), 1);
    let task = &tasks[0];
    assert_eq!(task.task_id, "call-bg");
    assert_eq!(task.kind, BackgroundTaskKind::ProviderJob);
    assert_eq!(task.source, BackgroundTaskSource::ProviderTool);
    assert_eq!(task.title, "Shell · sleep");
    assert_eq!(task.badge.as_deref(), Some("Background"));
    assert_eq!(task.command.as_deref(), Some("sleep 600"));
    assert_eq!(task.class, BackgroundTaskClass::Task);
    assert_eq!(task.wake_policy, BackgroundTaskWakePolicy::NotifyOnly);
    assert_eq!(task.service_url, None);
    assert!(!task.service_ready);
    assert_eq!(task.status, BackgroundTaskStatus::Completed);
    assert!(task.returned_to_session);
    assert!(task.finished_at.is_some());
    rig.shutdown().await;
}

#[tokio::test]
async fn short_completed_provider_job_does_not_create_a_task() {
    let rig = Rig::new(Some(MockTurnScript {
        events: vec![
            NormalizedAgentEvent::BackgroundJobUpdated {
                job_id: "job-1".to_owned(),
                title: Some("Deploy".to_owned()),
                command: Some("npm run dev".to_owned()),
                output_preview: Some("starting".to_owned()),
                status: BackgroundTaskStatus::Running,
            },
            NormalizedAgentEvent::BackgroundJobUpdated {
                job_id: "job-1".to_owned(),
                title: Some("Deploy".to_owned()),
                command: Some("npm run dev".to_owned()),
                output_preview: Some("ready".to_owned()),
                status: BackgroundTaskStatus::Completed,
            },
        ],
        ..Default::default()
    }))
    .await;
    let turn_id = rig.send().await;
    let storage = rig.storage.clone();
    let turn = turn_id.clone();
    assert!(
        wait_until(|| {
            let storage = storage.clone();
            let turn = turn.clone();
            async move {
                storage
                    .get_turn(&turn)
                    .await
                    .ok()
                    .flatten()
                    .is_some_and(|turn| turn.status == TurnStatus::Completed)
            }
        })
        .await,
        "the turn must complete"
    );
    assert!(
        rig.tasks().await.is_empty(),
        "a provider job that succeeds within the admission window must leave no row"
    );
    rig.shutdown().await;
}

#[tokio::test]
async fn short_cancelled_provider_job_does_not_create_a_task() {
    let rig = Rig::new(Some(MockTurnScript {
        events: vec![
            NormalizedAgentEvent::BackgroundJobUpdated {
                job_id: "job-cancel".to_owned(),
                title: Some("Deploy".to_owned()),
                command: Some("npm run dev".to_owned()),
                output_preview: Some("starting".to_owned()),
                status: BackgroundTaskStatus::Running,
            },
            NormalizedAgentEvent::BackgroundJobUpdated {
                job_id: "job-cancel".to_owned(),
                title: Some("Deploy".to_owned()),
                command: Some("npm run dev".to_owned()),
                output_preview: None,
                status: BackgroundTaskStatus::Cancelled,
            },
        ],
        ..Default::default()
    }))
    .await;
    let turn_id = rig.send().await;
    let storage = rig.storage.clone();
    let turn = turn_id.clone();
    assert!(
        wait_until(|| {
            let storage = storage.clone();
            let turn = turn.clone();
            async move {
                storage
                    .get_turn(&turn)
                    .await
                    .ok()
                    .flatten()
                    .is_some_and(|turn| turn.status == TurnStatus::Completed)
            }
        })
        .await,
        "the turn must complete"
    );
    assert!(
        rig.tasks().await.is_empty(),
        "a provider job cancelled within the admission window must leave no row"
    );
    rig.shutdown().await;
}

#[tokio::test]
async fn short_failed_provider_job_is_persisted() {
    let rig = Rig::new(Some(MockTurnScript {
        events: vec![
            NormalizedAgentEvent::BackgroundJobUpdated {
                job_id: "job-failed".to_owned(),
                title: Some("Deploy".to_owned()),
                command: Some("npm run dev".to_owned()),
                output_preview: Some("starting".to_owned()),
                status: BackgroundTaskStatus::Running,
            },
            NormalizedAgentEvent::BackgroundJobUpdated {
                job_id: "job-failed".to_owned(),
                title: Some("Deploy".to_owned()),
                command: Some("npm run dev".to_owned()),
                output_preview: Some("boom".to_owned()),
                status: BackgroundTaskStatus::Failed,
            },
        ],
        ..Default::default()
    }))
    .await;
    let turn_id = rig.send().await;
    let storage = rig.storage.clone();
    let turn = turn_id.clone();
    assert!(
        wait_until(|| {
            let storage = storage.clone();
            let turn = turn.clone();
            async move {
                storage
                    .get_turn(&turn)
                    .await
                    .ok()
                    .flatten()
                    .is_some_and(|turn| turn.status == TurnStatus::Completed)
            }
        })
        .await,
        "the turn must complete"
    );
    let tasks = rig.tasks().await;
    assert_eq!(tasks.len(), 1);
    let task = &tasks[0];
    assert_eq!(task.task_id, "job-failed");
    assert_eq!(task.status, BackgroundTaskStatus::Failed);
    assert_eq!(task.title, "Deploy");
    assert_eq!(task.command.as_deref(), Some("npm run dev"));
    assert_eq!(task.output_preview.as_deref(), Some("boom"));
    assert!(task.returned_to_session);
    assert!(task.finished_at.is_some());
    assert!(!task.can_cancel);
    rig.shutdown().await;
}

#[tokio::test]
async fn running_provider_job_is_promoted_after_the_admission_threshold() {
    let rig = Rig::new(Some(MockTurnScript {
        events: vec![
            NormalizedAgentEvent::BackgroundJobUpdated {
                job_id: "job-long".to_owned(),
                title: Some("Long job".to_owned()),
                command: Some("sleep 600".to_owned()),
                output_preview: Some("started".to_owned()),
                status: BackgroundTaskStatus::Running,
            },
            NormalizedAgentEvent::BackgroundJobUpdated {
                job_id: "job-long".to_owned(),
                title: Some("Long job".to_owned()),
                command: Some("sleep 600".to_owned()),
                output_preview: Some("done".to_owned()),
                status: BackgroundTaskStatus::Completed,
            },
        ],
        inter_event_delay: Some(Duration::from_millis(5_600)),
        ..Default::default()
    }))
    .await;
    rig.provider.set_can_cancel_background_tasks(true);
    let started = Instant::now();
    let turn_id = rig.send().await;
    let storage = rig.storage.clone();
    let thread_id = rig.thread_id.clone();
    assert!(
        wait_until(|| {
            let storage = storage.clone();
            let thread_id = thread_id.clone();
            async move {
                storage
                    .list_background_tasks_by_thread(&thread_id)
                    .await
                    .is_ok_and(|tasks| tasks.iter().any(|task| task.task_id == "job-long"))
            }
        })
        .await,
        "the running job must be promoted after five seconds"
    );
    assert!(
        started.elapsed() >= Duration::from_millis(4_900),
        "the job must not be persisted before the admission threshold"
    );
    let promoted = rig
        .tasks()
        .await
        .into_iter()
        .find(|task| task.task_id == "job-long")
        .expect("promoted task");
    assert_eq!(promoted.kind, BackgroundTaskKind::ProviderJob);
    assert_eq!(promoted.source, BackgroundTaskSource::ProviderJob);
    assert_eq!(promoted.status, BackgroundTaskStatus::Running);
    assert_eq!(promoted.title, "Long job");
    assert_eq!(promoted.badge.as_deref(), Some("Background"));
    assert_eq!(promoted.command.as_deref(), Some("sleep 600"));
    assert_eq!(promoted.class, BackgroundTaskClass::Task);
    assert_eq!(promoted.wake_policy, BackgroundTaskWakePolicy::NotifyOnly);
    assert_eq!(promoted.output_preview.as_deref(), Some("started"));
    assert!(promoted.can_cancel);
    let turn = turn_id.clone();
    assert!(
        wait_until(|| {
            let storage = storage.clone();
            let turn = turn.clone();
            async move {
                storage
                    .get_turn(&turn)
                    .await
                    .ok()
                    .flatten()
                    .is_some_and(|turn| turn.status == TurnStatus::Completed)
            }
        })
        .await,
        "the turn must complete"
    );
    let completed = rig
        .tasks()
        .await
        .into_iter()
        .find(|task| task.task_id == "job-long")
        .expect("completed task");
    assert_eq!(completed.status, BackgroundTaskStatus::Completed);
    assert_eq!(completed.output_preview.as_deref(), Some("done"));
    assert!(!completed.can_cancel);
    assert!(completed.finished_at.is_some());
    rig.shutdown().await;
}

#[tokio::test]
async fn existing_tool_task_keeps_fields_and_stays_running_after_tool_completion() {
    let rig = Rig::new(Some(MockTurnScript {
        events: vec![
            NormalizedAgentEvent::ToolStarted {
                tool_call_id: "call-bg".to_owned(),
                name: "Bash".to_owned(),
                input: json!({ "command": "pnpm dev" }),
            },
            NormalizedAgentEvent::BackgroundJobUpdated {
                job_id: "call-bg".to_owned(),
                title: Some("Provider title".to_owned()),
                command: Some("provider command".to_owned()),
                output_preview: Some("provider output".to_owned()),
                status: BackgroundTaskStatus::Running,
            },
            NormalizedAgentEvent::ToolCompleted {
                tool_call_id: "call-bg".to_owned(),
                status: ToolCallStatus::Completed,
                output_preview: Some("launched in background".to_owned()),
                exit_code: Some(0),
                metadata: None,
            },
        ],
        hold_until_cancel: true,
        ..Default::default()
    }))
    .await;
    rig.provider.set_can_cancel_background_tasks(true);
    let turn_id = rig.send().await;
    let storage = rig.storage.clone();
    let thread_id = rig.thread_id.clone();
    assert!(
        wait_until(|| {
            let storage = storage.clone();
            let thread_id = thread_id.clone();
            async move {
                storage
                    .list_background_tasks_by_thread(&thread_id)
                    .await
                    .is_ok_and(|tasks| {
                        tasks.iter().any(|task| {
                            task.task_id == "call-bg"
                                && task.output_preview.as_deref() == Some("launched in background")
                        })
                    })
            }
        })
        .await,
        "the tool completion must be applied before inspecting the task"
    );
    let task = rig
        .tasks()
        .await
        .into_iter()
        .find(|task| task.task_id == "call-bg")
        .expect("task");
    assert_eq!(task.kind, BackgroundTaskKind::LocalService);
    assert_eq!(task.source, BackgroundTaskSource::ProviderTool);
    assert_eq!(task.title, "Service · dev");
    assert_eq!(task.badge, None);
    assert_eq!(task.command.as_deref(), Some("pnpm dev"));
    assert_eq!(task.status, BackgroundTaskStatus::Running);
    assert!(task.finished_at.is_none());
    assert!(!task.returned_to_session);
    assert!(task.can_cancel);
    let _ = rig
        .handle
        .submit(envelope(
            "turn-cancel",
            Command::TurnCancel {
                thread_id,
                turn_id,
                hold_queue: false,
            },
        ))
        .await
        .expect("turn cancel");
    rig.shutdown().await;
}

#[tokio::test]
async fn background_task_cancel_marks_only_target_task_cancelled() {
    let rig = Rig::new(Some(MockTurnScript {
        events: vec![
            NormalizedAgentEvent::ToolStarted {
                tool_call_id: "call-a".to_owned(),
                name: "Bash".to_owned(),
                input: json!({ "command": "pnpm dev" }),
            },
            NormalizedAgentEvent::ToolStarted {
                tool_call_id: "call-b".to_owned(),
                name: "Bash".to_owned(),
                input: json!({ "command": "python3 -m http.server 8080" }),
            },
        ],
        hold_until_cancel: true,
        ..Default::default()
    }))
    .await;
    rig.provider.set_can_cancel_background_tasks(true);
    let turn_id = rig.send().await;
    let storage = rig.storage.clone();
    let thread_id = rig.thread_id.clone();
    assert!(
        wait_until(|| {
            let storage = storage.clone();
            let thread_id = thread_id.clone();
            async move {
                storage
                    .list_background_tasks_by_thread(&thread_id)
                    .await
                    .is_ok_and(|tasks| {
                        tasks.len() == 2
                            && tasks
                                .iter()
                                .all(|task| task.status == BackgroundTaskStatus::Running)
                    })
            }
        })
        .await,
        "both tasks must be running"
    );
    let response = rig
        .handle
        .submit(envelope(
            "cancel-task",
            Command::BackgroundTaskCancel {
                thread_id: thread_id.clone(),
                task_id: "call-a".to_owned(),
            },
        ))
        .await
        .expect("background task cancel");
    assert_eq!(response.status, CommandStatus::Accepted);
    assert_eq!(response.data["task"]["task_id"], json!("call-a"));
    assert_eq!(response.data["task"]["status"], json!("cancelled"));
    assert_eq!(response.data["task"]["can_cancel"], json!(false));
    assert_eq!(rig.provider.background_task_cancels(), vec!["call-a"]);
    let tasks = rig.tasks().await;
    let target = tasks
        .iter()
        .find(|task| task.task_id == "call-a")
        .expect("target");
    assert_eq!(target.status, BackgroundTaskStatus::Cancelled);
    assert!(target.finished_at.is_some());
    assert!(!target.can_cancel);
    let other = tasks
        .iter()
        .find(|task| task.task_id == "call-b")
        .expect("other");
    assert_eq!(other.status, BackgroundTaskStatus::Running);
    assert!(other.can_cancel);
    assert!(other.finished_at.is_none());
    let turn = storage
        .get_turn(&turn_id)
        .await
        .expect("turn lookup")
        .expect("turn exists");
    assert_eq!(turn.status, TurnStatus::Running);
    let _ = rig
        .handle
        .submit(envelope(
            "turn-cancel",
            Command::TurnCancel {
                thread_id,
                turn_id,
                hold_queue: false,
            },
        ))
        .await
        .expect("turn cancel");
    rig.shutdown().await;
}

#[tokio::test]
async fn terminal_tool_completion_does_not_flip_cancelled_task() {
    let rig = Rig::new(Some(MockTurnScript {
        events: vec![
            NormalizedAgentEvent::ToolStarted {
                tool_call_id: "call-a".to_owned(),
                name: "Bash".to_owned(),
                input: json!({ "command": "pnpm dev" }),
            },
            NormalizedAgentEvent::ToolCompleted {
                tool_call_id: "call-a".to_owned(),
                status: ToolCallStatus::Completed,
                output_preview: Some("done".to_owned()),
                exit_code: Some(0),
                metadata: None,
            },
        ],
        inter_event_delay: Some(Duration::from_millis(800)),
        ..Default::default()
    }))
    .await;
    rig.provider.set_can_cancel_background_tasks(true);
    let turn_id = rig.send().await;
    let storage = rig.storage.clone();
    let thread_id = rig.thread_id.clone();
    assert!(
        wait_until(|| {
            let storage = storage.clone();
            let thread_id = thread_id.clone();
            async move {
                storage
                    .list_background_tasks_by_thread(&thread_id)
                    .await
                    .is_ok_and(|tasks| {
                        tasks.iter().any(|task| {
                            task.task_id == "call-a"
                                && task.status == BackgroundTaskStatus::Running
                                && task.can_cancel
                        })
                    })
            }
        })
        .await,
        "the task must be running before it is cancelled"
    );
    let response = rig
        .handle
        .submit(envelope(
            "cancel-task",
            Command::BackgroundTaskCancel {
                thread_id,
                task_id: "call-a".to_owned(),
            },
        ))
        .await
        .expect("background task cancel");
    assert_eq!(response.status, CommandStatus::Accepted);
    let turn = turn_id.clone();
    assert!(
        wait_until(|| {
            let storage = storage.clone();
            let turn = turn.clone();
            async move {
                storage
                    .get_turn(&turn)
                    .await
                    .ok()
                    .flatten()
                    .is_some_and(|turn| turn.status == TurnStatus::Completed)
            }
        })
        .await,
        "the turn must complete after its tool finishes"
    );
    let task = rig
        .tasks()
        .await
        .into_iter()
        .find(|task| task.task_id == "call-a")
        .expect("task");
    assert_eq!(task.status, BackgroundTaskStatus::Cancelled);
    assert!(!task.can_cancel);
    assert!(task.finished_at.is_some());
    rig.shutdown().await;
}

#[tokio::test]
async fn background_task_cancel_requires_adapter_support() {
    let rig = Rig::new(Some(MockTurnScript {
        events: vec![NormalizedAgentEvent::ToolStarted {
            tool_call_id: "call-a".to_owned(),
            name: "Bash".to_owned(),
            input: json!({ "command": "pnpm dev" }),
        }],
        hold_until_cancel: true,
        ..Default::default()
    }))
    .await;
    let turn_id = rig.send().await;
    let storage = rig.storage.clone();
    let thread_id = rig.thread_id.clone();
    assert!(
        wait_until(|| {
            let storage = storage.clone();
            let thread_id = thread_id.clone();
            async move {
                storage
                    .list_background_tasks_by_thread(&thread_id)
                    .await
                    .is_ok_and(|tasks| {
                        tasks.iter().any(|task| {
                            task.task_id == "call-a" && task.status == BackgroundTaskStatus::Running
                        })
                    })
            }
        })
        .await,
        "the task must be running"
    );
    let task = rig.tasks().await.into_iter().next().expect("task");
    assert!(!task.can_cancel);
    let response = rig
        .handle
        .submit(envelope(
            "cancel-task",
            Command::BackgroundTaskCancel {
                thread_id: thread_id.clone(),
                task_id: "call-a".to_owned(),
            },
        ))
        .await
        .expect("background task cancel");
    assert_eq!(response.status, CommandStatus::Rejected);
    assert_eq!(
        response.error.as_ref().map(|error| error.code),
        Some(ErrorCode::InvalidState)
    );
    assert!(rig.provider.background_task_cancels().is_empty());
    let task = rig.tasks().await.into_iter().next().expect("task");
    assert_eq!(task.status, BackgroundTaskStatus::Running);
    assert!(task.finished_at.is_none());
    let _ = rig
        .handle
        .submit(envelope(
            "turn-cancel",
            Command::TurnCancel {
                thread_id,
                turn_id,
                hold_queue: false,
            },
        ))
        .await
        .expect("turn cancel");
    rig.shutdown().await;
}

#[tokio::test]
async fn background_task_cancel_adapter_failure_leaves_task_running() {
    let rig = Rig::new(Some(MockTurnScript {
        events: vec![NormalizedAgentEvent::ToolStarted {
            tool_call_id: "call-a".to_owned(),
            name: "Bash".to_owned(),
            input: json!({ "command": "pnpm dev" }),
        }],
        hold_until_cancel: true,
        ..Default::default()
    }))
    .await;
    rig.provider.set_can_cancel_background_tasks(true);
    rig.provider.set_fail_background_task_cancel(true);
    let turn_id = rig.send().await;
    let storage = rig.storage.clone();
    let thread_id = rig.thread_id.clone();
    assert!(
        wait_until(|| {
            let storage = storage.clone();
            let thread_id = thread_id.clone();
            async move {
                storage
                    .list_background_tasks_by_thread(&thread_id)
                    .await
                    .is_ok_and(|tasks| {
                        tasks
                            .iter()
                            .any(|task| task.task_id == "call-a" && task.can_cancel)
                    })
            }
        })
        .await,
        "the task must be cancellable before the failing call"
    );
    let response = rig
        .handle
        .submit(envelope(
            "cancel-task",
            Command::BackgroundTaskCancel {
                thread_id: thread_id.clone(),
                task_id: "call-a".to_owned(),
            },
        ))
        .await
        .expect("background task cancel");
    assert_eq!(response.status, CommandStatus::Rejected);
    assert_eq!(
        response.error.as_ref().map(|error| error.code),
        Some(ErrorCode::ProviderError)
    );
    let task = rig.tasks().await.into_iter().next().expect("task");
    assert_eq!(task.status, BackgroundTaskStatus::Running);
    assert!(task.can_cancel);
    assert!(task.finished_at.is_none());
    let turn = storage
        .get_turn(&turn_id)
        .await
        .expect("turn lookup")
        .expect("turn exists");
    assert_eq!(turn.status, TurnStatus::Running);
    let _ = rig
        .handle
        .submit(envelope(
            "turn-cancel",
            Command::TurnCancel {
                thread_id,
                turn_id,
                hold_queue: false,
            },
        ))
        .await
        .expect("turn cancel");
    rig.shutdown().await;
}

#[tokio::test]
async fn cancelled_turn_closes_running_background_tasks() {
    let rig = Rig::new(Some(MockTurnScript {
        events: vec![NormalizedAgentEvent::ToolStarted {
            tool_call_id: "call-cancel".to_owned(),
            name: "Bash".to_owned(),
            input: json!({ "command": "pnpm dev" }),
        }],
        hold_until_cancel: true,
        ..Default::default()
    }))
    .await;
    let turn_id = rig.send().await;
    let storage = rig.storage.clone();
    let thread_id = rig.thread_id.clone();
    let turn = turn_id.clone();
    assert!(
        wait_until(|| {
            let storage = storage.clone();
            let thread = thread_id.clone();
            async move {
                storage
                    .list_background_tasks_by_thread(&thread)
                    .await
                    .is_ok_and(|tasks| {
                        tasks
                            .iter()
                            .any(|task| task.status == BackgroundTaskStatus::Running)
                    })
            }
        })
        .await,
        "the command must be running before the cancel"
    );
    let response = rig
        .handle
        .submit(envelope(
            "turn-cancel",
            Command::TurnCancel {
                thread_id: rig.thread_id.clone(),
                turn_id: turn.clone(),
                hold_queue: false,
            },
        ))
        .await
        .expect("turn cancel");
    assert_eq!(response.status, CommandStatus::Accepted);
    assert!(
        wait_until(|| {
            let storage = storage.clone();
            let turn = turn.clone();
            async move {
                storage
                    .get_turn(&turn)
                    .await
                    .ok()
                    .flatten()
                    .is_some_and(|turn| turn.status == TurnStatus::Cancelled)
            }
        })
        .await,
        "the turn must reach cancelled"
    );
    let tasks = rig.tasks().await;
    assert_eq!(tasks.len(), 1);
    assert_eq!(tasks[0].status, BackgroundTaskStatus::Cancelled);
    assert!(tasks[0].finished_at.is_some());
    rig.shutdown().await;
}

#[tokio::test]
async fn armed_task_closed_by_turn_cancel_creates_directed_wake() {
    let rig = Rig::new(Some(MockTurnScript {
        gate_start: true,
        events: vec![NormalizedAgentEvent::ToolStarted {
            tool_call_id: "call-cancel".to_owned(),
            name: "Bash".to_owned(),
            input: json!({ "command": "pnpm dev" }),
        }],
        hold_until_cancel: true,
        ..Default::default()
    }))
    .await;
    let turn_id = rig.send().await;
    rig.handle
        .register_background_task_notify_hook(rig.thread_id.clone(), turn_id.clone())
        .await
        .expect("hook registers");
    rig.provider.release_start();
    assert!(
        wait_until(|| {
            let storage = rig.storage.clone();
            let thread = rig.thread_id.clone();
            async move {
                storage
                    .list_background_tasks_by_thread(&thread)
                    .await
                    .is_ok_and(|tasks| {
                        tasks.iter().any(|task| {
                            task.task_id == "call-cancel"
                                && task.status == BackgroundTaskStatus::Running
                                && task.wake_policy == BackgroundTaskWakePolicy::OnCompletion
                        })
                    })
            }
        })
        .await,
        "the armed task must be running before the turn cancel"
    );
    let response = rig
        .handle
        .submit(envelope(
            "turn-cancel-armed",
            Command::TurnCancel {
                thread_id: rig.thread_id.clone(),
                turn_id: turn_id.clone(),
                hold_queue: false,
            },
        ))
        .await
        .expect("turn cancel");
    assert_eq!(response.status, CommandStatus::Accepted);
    assert!(
        wait_until(|| {
            let storage = rig.storage.clone();
            let thread = rig.thread_id.clone();
            async move {
                storage.list_turns(&thread).await.is_ok_and(|turns| {
                    turns.len() == 2
                        && turns.iter().any(|turn| {
                            turn.origin == Some(TurnOrigin::DirectedWake)
                                && turn.status == TurnStatus::Completed
                        })
                })
            }
        })
        .await,
        "an armed task closed by turn cancel must create one directed wake"
    );
    let turns = rig.storage.list_turns(&rig.thread_id).await.expect("turns");
    let directed = turns
        .iter()
        .find(|turn| turn.origin == Some(TurnOrigin::DirectedWake))
        .expect("directed wake turn");
    assert_eq!(directed.wake_of_turn_id.as_deref(), Some(turn_id.as_str()));
    assert_eq!(
        directed.user_message.text,
        "Background task finished: Service · dev\nStatus: cancelled"
    );
    let task = rig
        .storage
        .get_background_task("call-cancel")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(task.status, BackgroundTaskStatus::Cancelled);
    rig.shutdown().await;
}

#[tokio::test]
async fn armed_task_user_cancel_creates_directed_wake() {
    let rig = Rig::new(Some(MockTurnScript {
        gate_start: true,
        events: vec![NormalizedAgentEvent::ToolStarted {
            tool_call_id: "call-stop".to_owned(),
            name: "Bash".to_owned(),
            input: json!({ "command": "pnpm dev" }),
        }],
        hold_until_cancel: true,
        ..Default::default()
    }))
    .await;
    rig.provider.set_can_cancel_background_tasks(true);
    let turn_id = rig.send().await;
    rig.handle
        .register_background_task_notify_hook(rig.thread_id.clone(), turn_id.clone())
        .await
        .expect("hook registers");
    rig.provider.release_start();
    assert!(
        wait_until(|| {
            let storage = rig.storage.clone();
            let thread = rig.thread_id.clone();
            async move {
                storage
                    .list_background_tasks_by_thread(&thread)
                    .await
                    .is_ok_and(|tasks| {
                        tasks.iter().any(|task| {
                            task.task_id == "call-stop"
                                && task.status == BackgroundTaskStatus::Running
                                && task.can_cancel
                                && task.wake_policy == BackgroundTaskWakePolicy::OnCompletion
                        })
                    })
            }
        })
        .await,
        "the armed task must be running and cancellable"
    );
    let response = rig
        .handle
        .submit(envelope(
            "task-cancel-armed",
            Command::BackgroundTaskCancel {
                thread_id: rig.thread_id.clone(),
                task_id: "call-stop".to_owned(),
            },
        ))
        .await
        .expect("background task cancel");
    assert_eq!(response.status, CommandStatus::Accepted);
    assert!(
        wait_until(|| {
            let storage = rig.storage.clone();
            let thread = rig.thread_id.clone();
            async move {
                storage.list_turns(&thread).await.is_ok_and(|turns| {
                    turns.iter().any(|turn| {
                        turn.origin == Some(TurnOrigin::DirectedWake)
                            && turn.status == TurnStatus::Queued
                    })
                })
            }
        })
        .await,
        "cancelling an armed task must queue one directed wake behind the active turn"
    );
    let turns = rig.storage.list_turns(&rig.thread_id).await.expect("turns");
    let directed = turns
        .iter()
        .find(|turn| turn.origin == Some(TurnOrigin::DirectedWake))
        .expect("directed wake turn");
    assert_eq!(directed.wake_of_turn_id.as_deref(), Some(turn_id.as_str()));
    assert_eq!(
        directed.user_message.text,
        "Background task finished: Service · dev\nStatus: cancelled"
    );
    rig.shutdown().await;
}

#[tokio::test]
async fn local_service_tools_are_projected_with_service_kind_and_original_command() {
    let rig = Rig::new(Some(MockTurnScript {
        events: vec![
            NormalizedAgentEvent::ToolStarted {
                tool_call_id: "call-http".to_owned(),
                name: "Bash".to_owned(),
                input: json!({ "command": "nohup python3 -m http.server 8080 &" }),
            },
            NormalizedAgentEvent::ToolCompleted {
                tool_call_id: "call-http".to_owned(),
                status: ToolCallStatus::Completed,
                output_preview: Some("serving".to_owned()),
                exit_code: Some(0),
                metadata: None,
            },
            NormalizedAgentEvent::ToolStarted {
                tool_call_id: "call-fixture".to_owned(),
                name: "Bash".to_owned(),
                input: json!({
                    "command": "nohup node /tmp/fixture.mjs > /tmp/fixture.log 2>&1 & sleep 1; cat /tmp/ports.json"
                }),
            },
            NormalizedAgentEvent::ToolCompleted {
                tool_call_id: "call-fixture".to_owned(),
                status: ToolCallStatus::Completed,
                output_preview: Some("{\"mainPort\":62427}".to_owned()),
                exit_code: Some(0),
                metadata: None,
            },
            NormalizedAgentEvent::ToolStarted {
                tool_call_id: "call-dev".to_owned(),
                name: "Bash".to_owned(),
                input: json!({ "command": "pnpm dev" }),
            },
            NormalizedAgentEvent::ToolCompleted {
                tool_call_id: "call-dev".to_owned(),
                status: ToolCallStatus::Completed,
                output_preview: Some("Local: http://localhost:5173/".to_owned()),
                exit_code: Some(0),
                metadata: None,
            },
            NormalizedAgentEvent::ToolStarted {
                tool_call_id: "call-serve".to_owned(),
                name: "Bash".to_owned(),
                input: json!({ "command": "opencode serve" }),
            },
            NormalizedAgentEvent::ToolCompleted {
                tool_call_id: "call-serve".to_owned(),
                status: ToolCallStatus::Completed,
                output_preview: Some("listening".to_owned()),
                exit_code: Some(0),
                metadata: None,
            },
            NormalizedAgentEvent::ToolStarted {
                tool_call_id: "call-run".to_owned(),
                name: "Bash".to_owned(),
                input: json!({ "command": "opencode run fix" }),
            },
            NormalizedAgentEvent::ToolCompleted {
                tool_call_id: "call-run".to_owned(),
                status: ToolCallStatus::Completed,
                output_preview: Some("done".to_owned()),
                exit_code: Some(0),
                metadata: None,
            },
            NormalizedAgentEvent::ToolStarted {
                tool_call_id: "call-docker-ps".to_owned(),
                name: "Bash".to_owned(),
                input: json!({ "command": "docker ps" }),
            },
            NormalizedAgentEvent::ToolCompleted {
                tool_call_id: "call-docker-ps".to_owned(),
                status: ToolCallStatus::Completed,
                output_preview: Some("containers".to_owned()),
                exit_code: Some(0),
                metadata: None,
            },
        ],
        ..Default::default()
    }))
    .await;
    let turn_id = rig.send().await;
    let storage = rig.storage.clone();
    let turn = turn_id.clone();
    assert!(
        wait_until(|| {
            let storage = storage.clone();
            let turn = turn.clone();
            async move {
                storage
                    .get_turn(&turn)
                    .await
                    .ok()
                    .flatten()
                    .is_some_and(|turn| turn.status == TurnStatus::Completed)
            }
        })
        .await,
        "the turn must complete"
    );
    let tasks = rig.tasks().await;
    assert_eq!(tasks.len(), 5, "read-only commands are not projected");
    let http = tasks
        .iter()
        .find(|task| task.task_id == "call-http")
        .expect("http service task");
    assert_eq!(http.kind, BackgroundTaskKind::LocalService);
    assert_eq!(http.title, "Service · http");
    assert_eq!(http.class, BackgroundTaskClass::Service);
    assert_eq!(http.wake_policy, BackgroundTaskWakePolicy::NotifyOnly);
    assert_eq!(http.service_url, None);
    assert!(!http.service_ready);
    assert_eq!(http.status, BackgroundTaskStatus::Running);
    assert_eq!(http.finished_at, None);
    assert_eq!(
        http.command.as_deref(),
        Some("nohup python3 -m http.server 8080 &")
    );
    let fixture = tasks
        .iter()
        .find(|task| task.task_id == "call-fixture")
        .expect("detached node fixture service task");
    assert_eq!(fixture.kind, BackgroundTaskKind::LocalService);
    assert_eq!(fixture.title, "Service · node");
    assert_eq!(fixture.class, BackgroundTaskClass::Service);
    assert_eq!(fixture.wake_policy, BackgroundTaskWakePolicy::NotifyOnly);
    assert_eq!(fixture.status, BackgroundTaskStatus::Running);
    assert_eq!(fixture.finished_at, None);
    assert_eq!(
        fixture.command.as_deref(),
        Some("nohup node /tmp/fixture.mjs > /tmp/fixture.log 2>&1 & sleep 1; cat /tmp/ports.json")
    );
    let dev = tasks
        .iter()
        .find(|task| task.task_id == "call-dev")
        .expect("dev service task");
    assert_eq!(dev.kind, BackgroundTaskKind::LocalService);
    assert_eq!(dev.title, "Service · dev");
    assert_eq!(dev.class, BackgroundTaskClass::Service);
    assert_eq!(dev.wake_policy, BackgroundTaskWakePolicy::NotifyOnly);
    assert_eq!(dev.service_url.as_deref(), Some("http://localhost:5173/"));
    assert!(dev.service_ready);
    let serve = tasks
        .iter()
        .find(|task| task.task_id == "call-serve")
        .expect("api service task");
    assert_eq!(serve.kind, BackgroundTaskKind::LocalService);
    assert_eq!(serve.title, "Service · api");
    assert_eq!(serve.class, BackgroundTaskClass::Service);
    assert_eq!(serve.wake_policy, BackgroundTaskWakePolicy::NotifyOnly);
    let run = tasks
        .iter()
        .find(|task| task.task_id == "call-run")
        .expect("cli delegation task");
    assert_eq!(run.kind, BackgroundTaskKind::CliDelegation);
    assert_eq!(run.title, "CLI · opencode");
    assert_eq!(run.class, BackgroundTaskClass::Task);
    assert_eq!(run.wake_policy, BackgroundTaskWakePolicy::NotifyOnly);
    rig.shutdown().await;
}

#[tokio::test]
async fn provider_jobs_classify_service_commands_and_extract_local_url() {
    let rig = Rig::new(Some(MockTurnScript {
        events: vec![
            NormalizedAgentEvent::BackgroundJobUpdated {
                job_id: "job-service".to_owned(),
                title: Some("Dev server".to_owned()),
                command: Some("npm run dev".to_owned()),
                output_preview: Some("Local: http://localhost:5173/".to_owned()),
                status: BackgroundTaskStatus::Failed,
            },
            NormalizedAgentEvent::BackgroundJobUpdated {
                job_id: "job-task".to_owned(),
                title: Some("Verify".to_owned()),
                command: Some("pnpm verify".to_owned()),
                output_preview: Some("ok".to_owned()),
                status: BackgroundTaskStatus::Failed,
            },
        ],
        ..Default::default()
    }))
    .await;
    let turn_id = rig.send().await;
    let storage = rig.storage.clone();
    let turn = turn_id.clone();
    assert!(
        wait_until(|| {
            let storage = storage.clone();
            let turn = turn.clone();
            async move {
                storage
                    .get_turn(&turn)
                    .await
                    .ok()
                    .flatten()
                    .is_some_and(|turn| turn.status == TurnStatus::Completed)
            }
        })
        .await,
        "the turn must complete"
    );
    let tasks = rig.tasks().await;
    assert_eq!(tasks.len(), 2);
    let service = tasks
        .iter()
        .find(|task| task.task_id == "job-service")
        .expect("service provider job");
    assert_eq!(service.kind, BackgroundTaskKind::ProviderJob);
    assert_eq!(service.class, BackgroundTaskClass::Service);
    assert_eq!(service.wake_policy, BackgroundTaskWakePolicy::NotifyOnly);
    assert_eq!(
        service.service_url.as_deref(),
        Some("http://localhost:5173/")
    );
    assert!(service.service_ready);
    let task = tasks
        .iter()
        .find(|task| task.task_id == "job-task")
        .expect("plain provider job");
    assert_eq!(task.kind, BackgroundTaskKind::ProviderJob);
    assert_eq!(task.class, BackgroundTaskClass::Task);
    assert_eq!(task.wake_policy, BackgroundTaskWakePolicy::NotifyOnly);
    assert_eq!(task.service_url, None);
    assert!(!task.service_ready);
    rig.shutdown().await;
}

#[tokio::test]
async fn default_config_keeps_service_tasks_notify_only() {
    let rig = Rig::new(Some(MockTurnScript {
        events: vec![
            NormalizedAgentEvent::ToolStarted {
                tool_call_id: "call-default-dev".to_owned(),
                name: "Bash".to_owned(),
                input: json!({ "command": "pnpm dev" }),
            },
            NormalizedAgentEvent::ToolCompleted {
                tool_call_id: "call-default-dev".to_owned(),
                status: ToolCallStatus::Completed,
                output_preview: Some("Local: http://localhost:5173/".to_owned()),
                exit_code: Some(0),
                metadata: None,
            },
        ],
        ..Default::default()
    }))
    .await;
    let turn_id = rig.send().await;
    let storage = rig.storage.clone();
    let turn = turn_id.clone();
    assert!(
        wait_until(|| {
            let storage = storage.clone();
            let turn = turn.clone();
            async move {
                storage
                    .get_turn(&turn)
                    .await
                    .ok()
                    .flatten()
                    .is_some_and(|turn| turn.status == TurnStatus::Completed)
            }
        })
        .await,
        "the turn must complete"
    );
    let task = rig
        .tasks()
        .await
        .into_iter()
        .find(|task| task.task_id == "call-default-dev")
        .expect("default service task");
    assert_eq!(task.class, BackgroundTaskClass::Service);
    assert_eq!(task.wake_policy, BackgroundTaskWakePolicy::NotifyOnly);
    rig.shutdown().await;
}

#[tokio::test]
async fn existing_provider_job_update_reclassifies_service_and_sets_url() {
    let rig = Rig::new(Some(MockTurnScript {
        events: vec![
            NormalizedAgentEvent::BackgroundJobUpdated {
                job_id: "job-update".to_owned(),
                title: Some("Dev server".to_owned()),
                command: Some("npm run dev".to_owned()),
                output_preview: Some("starting".to_owned()),
                status: BackgroundTaskStatus::Failed,
            },
            NormalizedAgentEvent::BackgroundJobUpdated {
                job_id: "job-update".to_owned(),
                title: Some("Dev server".to_owned()),
                command: Some("npm run dev".to_owned()),
                output_preview: Some("Local: http://localhost:5173/".to_owned()),
                status: BackgroundTaskStatus::Completed,
            },
        ],
        ..Default::default()
    }))
    .await;
    let turn_id = rig.send().await;
    let storage = rig.storage.clone();
    let turn = turn_id.clone();
    assert!(
        wait_until(|| {
            let storage = storage.clone();
            let turn = turn.clone();
            async move {
                storage
                    .get_turn(&turn)
                    .await
                    .ok()
                    .flatten()
                    .is_some_and(|turn| turn.status == TurnStatus::Completed)
            }
        })
        .await,
        "the turn must complete"
    );
    let task = rig
        .tasks()
        .await
        .into_iter()
        .find(|task| task.task_id == "job-update")
        .expect("updated provider job");
    assert_eq!(task.status, BackgroundTaskStatus::Completed);
    assert_eq!(task.class, BackgroundTaskClass::Service);
    assert_eq!(task.wake_policy, BackgroundTaskWakePolicy::NotifyOnly);
    assert_eq!(task.service_url.as_deref(), Some("http://localhost:5173/"));
    assert!(task.service_ready);
    rig.shutdown().await;
}

#[tokio::test]
async fn read_only_service_probes_do_not_create_background_tasks() {
    let rig = Rig::new(Some(MockTurnScript {
        events: vec![
            NormalizedAgentEvent::ToolStarted {
                tool_call_id: "call-vite-version".to_owned(),
                name: "Bash".to_owned(),
                input: json!({ "command": "vite --version" }),
            },
            NormalizedAgentEvent::ToolCompleted {
                tool_call_id: "call-vite-version".to_owned(),
                status: ToolCallStatus::Completed,
                output_preview: Some("6.0.0".to_owned()),
                exit_code: Some(0),
                metadata: None,
            },
            NormalizedAgentEvent::ToolStarted {
                tool_call_id: "call-pnpm-install".to_owned(),
                name: "Bash".to_owned(),
                input: json!({ "command": "pnpm install" }),
            },
            NormalizedAgentEvent::ToolCompleted {
                tool_call_id: "call-pnpm-install".to_owned(),
                status: ToolCallStatus::Completed,
                output_preview: Some("ok".to_owned()),
                exit_code: Some(0),
                metadata: None,
            },
        ],
        ..Default::default()
    }))
    .await;
    let turn_id = rig.send().await;
    let storage = rig.storage.clone();
    let turn = turn_id.clone();
    assert!(
        wait_until(|| {
            let storage = storage.clone();
            let turn = turn.clone();
            async move {
                storage
                    .get_turn(&turn)
                    .await
                    .ok()
                    .flatten()
                    .is_some_and(|turn| turn.status == TurnStatus::Completed)
            }
        })
        .await,
        "the turn must complete"
    );
    assert!(rig.tasks().await.is_empty());
    rig.shutdown().await;
}

#[tokio::test]
async fn failed_turn_leaves_running_background_task_running() {
    let rig = Rig::new(Some(MockTurnScript {
        events: vec![NormalizedAgentEvent::ToolStarted {
            tool_call_id: "call-running".to_owned(),
            name: "Bash".to_owned(),
            input: json!({ "command": "pnpm dev" }),
        }],
        fail: Some(("boom".to_owned(), "the provider failed".to_owned())),
        ..Default::default()
    }))
    .await;
    let turn_id = rig.send().await;
    let storage = rig.storage.clone();
    let turn = turn_id.clone();
    assert!(
        wait_until(|| {
            let storage = storage.clone();
            let turn = turn.clone();
            async move {
                storage
                    .get_turn(&turn)
                    .await
                    .ok()
                    .flatten()
                    .is_some_and(|turn| turn.status == TurnStatus::Failed)
            }
        })
        .await,
        "the turn must fail"
    );
    let tasks = rig.tasks().await;
    assert_eq!(tasks.len(), 1);
    let task = &tasks[0];
    assert_eq!(task.kind, BackgroundTaskKind::LocalService);
    assert_eq!(task.status, BackgroundTaskStatus::Running);
    assert!(
        task.finished_at.is_none(),
        "a failed turn leaves its background task running"
    );
    rig.shutdown().await;
}

#[tokio::test]
async fn completed_turn_leaves_running_background_task_running() {
    let rig = Rig::new(Some(MockTurnScript {
        events: vec![NormalizedAgentEvent::ToolStarted {
            tool_call_id: "call-running".to_owned(),
            name: "Bash".to_owned(),
            input: json!({ "command": "pnpm dev" }),
        }],
        ..Default::default()
    }))
    .await;
    rig.provider.set_can_cancel_background_tasks(true);
    let turn_id = rig.send().await;
    let storage = rig.storage.clone();
    let turn = turn_id.clone();
    assert!(
        wait_until(|| {
            let storage = storage.clone();
            let turn = turn.clone();
            async move {
                storage
                    .get_turn(&turn)
                    .await
                    .ok()
                    .flatten()
                    .is_some_and(|turn| turn.status == TurnStatus::Completed)
            }
        })
        .await,
        "the turn must complete"
    );
    let tasks = rig.tasks().await;
    assert_eq!(tasks.len(), 1);
    let task = &tasks[0];
    assert_eq!(task.task_id, "call-running");
    assert_eq!(task.status, BackgroundTaskStatus::Running);
    assert!(task.finished_at.is_none());
    assert!(task.can_cancel);
    rig.shutdown().await;
}

#[tokio::test]
async fn background_task_cancel_is_accepted_after_turn_completed() {
    let rig = Rig::new(Some(MockTurnScript {
        events: vec![NormalizedAgentEvent::ToolStarted {
            tool_call_id: "call-can-cancel".to_owned(),
            name: "Bash".to_owned(),
            input: json!({ "command": "pnpm dev" }),
        }],
        ..Default::default()
    }))
    .await;
    rig.provider.set_can_cancel_background_tasks(true);
    let turn_id = rig.send().await;
    let storage = rig.storage.clone();
    let turn = turn_id.clone();
    assert!(
        wait_until(|| {
            let storage = storage.clone();
            let turn = turn.clone();
            async move {
                storage
                    .get_turn(&turn)
                    .await
                    .ok()
                    .flatten()
                    .is_some_and(|turn| turn.status == TurnStatus::Completed)
            }
        })
        .await,
        "the turn must complete before the cancel"
    );
    let response = rig
        .handle
        .submit(envelope(
            "cancel-after-turn",
            Command::BackgroundTaskCancel {
                thread_id: rig.thread_id.clone(),
                task_id: "call-can-cancel".to_owned(),
            },
        ))
        .await
        .expect("background task cancel");
    assert_eq!(response.status, CommandStatus::Accepted);
    assert_eq!(response.data["task"]["status"], json!("cancelled"));
    assert_eq!(
        rig.provider.background_task_cancels(),
        vec!["call-can-cancel"]
    );
    let task = rig
        .tasks()
        .await
        .into_iter()
        .find(|task| task.task_id == "call-can-cancel")
        .expect("task");
    assert_eq!(task.status, BackgroundTaskStatus::Cancelled);
    assert!(!task.can_cancel);
    assert!(task.finished_at.is_some());
    rig.shutdown().await;
}

#[tokio::test]
async fn background_job_update_after_turn_completion_updates_persisted_task() {
    let (rig, release) = Rig::new_post_turn_update().await;
    let turn_id = rig.send().await;
    let storage = rig.storage.clone();
    let turn = turn_id.clone();
    assert!(
        wait_until(|| {
            let storage = storage.clone();
            let turn = turn.clone();
            async move {
                storage
                    .get_turn(&turn)
                    .await
                    .ok()
                    .flatten()
                    .is_some_and(|turn| turn.status == TurnStatus::Completed)
            }
        })
        .await,
        "the turn must complete while its provider sender stays alive"
    );
    let task = rig
        .tasks()
        .await
        .into_iter()
        .find(|task| task.task_id == "call-bg")
        .expect("task");
    assert_eq!(task.status, BackgroundTaskStatus::Running);
    release.notify_one();
    let storage = rig.storage.clone();
    let thread_id = rig.thread_id.clone();
    assert!(
        wait_until(|| {
            let storage = storage.clone();
            let thread_id = thread_id.clone();
            async move {
                storage
                    .list_background_tasks_by_thread(&thread_id)
                    .await
                    .is_ok_and(|tasks| {
                        tasks.iter().any(|task| {
                            task.task_id == "call-bg"
                                && task.status == BackgroundTaskStatus::Completed
                                && task.output_preview.as_deref() == Some("post-turn output")
                        })
                    })
            }
        })
        .await,
        "a post-terminal background job update must update the persisted task"
    );
    let task = rig
        .tasks()
        .await
        .into_iter()
        .find(|task| task.task_id == "call-bg")
        .expect("task");
    assert_eq!(task.status, BackgroundTaskStatus::Completed);
    assert_eq!(task.output_preview.as_deref(), Some("post-turn output"));
    assert!(task.finished_at.is_some());
    rig.shutdown().await;
}

#[tokio::test]
async fn pending_provider_job_promotes_after_turn_completion_when_timer_fires_later() {
    let rig = Rig::new(Some(MockTurnScript {
        events: vec![NormalizedAgentEvent::BackgroundJobUpdated {
            job_id: "job-after-turn".to_owned(),
            title: Some("Late promotion".to_owned()),
            command: Some("sleep 600".to_owned()),
            output_preview: Some("started".to_owned()),
            status: BackgroundTaskStatus::Running,
        }],
        ..Default::default()
    }))
    .await;
    let started = Instant::now();
    let turn_id = rig.send().await;
    let storage = rig.storage.clone();
    let turn = turn_id.clone();
    assert!(
        wait_until(|| {
            let storage = storage.clone();
            let turn = turn.clone();
            async move {
                storage
                    .get_turn(&turn)
                    .await
                    .ok()
                    .flatten()
                    .is_some_and(|turn| turn.status == TurnStatus::Completed)
            }
        })
        .await,
        "the turn must complete inside the admission window"
    );
    assert!(
        started.elapsed() < Duration::from_secs(4_500),
        "the turn must complete before the admission timer fires"
    );
    assert!(
        rig.tasks().await.is_empty(),
        "a running job is not persisted before the admission threshold"
    );
    let storage = rig.storage.clone();
    let thread_id = rig.thread_id.clone();
    assert!(
        wait_until(|| {
            let storage = storage.clone();
            let thread_id = thread_id.clone();
            async move {
                storage
                    .list_background_tasks_by_thread(&thread_id)
                    .await
                    .is_ok_and(|tasks| tasks.iter().any(|task| task.task_id == "job-after-turn"))
            }
        })
        .await,
        "the admission timer must promote the job after its turn completed"
    );
    assert!(
        started.elapsed() >= Duration::from_millis(4_900),
        "the job must not be persisted before the admission threshold"
    );
    let task = rig
        .tasks()
        .await
        .into_iter()
        .find(|task| task.task_id == "job-after-turn")
        .expect("promoted task");
    assert_eq!(task.kind, BackgroundTaskKind::ProviderJob);
    assert_eq!(task.source, BackgroundTaskSource::ProviderJob);
    assert_eq!(task.status, BackgroundTaskStatus::Running);
    assert_eq!(task.title, "Late promotion");
    assert_eq!(task.output_preview.as_deref(), Some("started"));
    assert!(task.finished_at.is_none());
    rig.shutdown().await;
}

#[tokio::test]
async fn short_completed_provider_job_after_turn_completion_is_dropped() {
    let (rig, release) = Rig::new_with_post_turn_provider(
        vec![NormalizedAgentEvent::BackgroundJobUpdated {
            job_id: "job-short-after-turn".to_owned(),
            title: Some("Short job".to_owned()),
            command: Some("sleep 600".to_owned()),
            output_preview: Some("started".to_owned()),
            status: BackgroundTaskStatus::Running,
        }],
        vec![NormalizedAgentEvent::BackgroundJobUpdated {
            job_id: "job-short-after-turn".to_owned(),
            title: Some("Short job".to_owned()),
            command: None,
            output_preview: Some("done".to_owned()),
            status: BackgroundTaskStatus::Completed,
        }],
    )
    .await;
    let started = Instant::now();
    let turn_id = rig.send().await;
    let storage = rig.storage.clone();
    let turn = turn_id.clone();
    assert!(
        wait_until(|| {
            let storage = storage.clone();
            let turn = turn.clone();
            async move {
                storage
                    .get_turn(&turn)
                    .await
                    .ok()
                    .flatten()
                    .is_some_and(|turn| turn.status == TurnStatus::Completed)
            }
        })
        .await,
        "the turn must complete"
    );
    release.notify_one();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(
        rig.tasks().await.is_empty(),
        "a short completed job after turn completion must leave no row"
    );
    let remaining = Duration::from_millis(5_300).saturating_sub(started.elapsed());
    if !remaining.is_zero() {
        tokio::time::sleep(remaining).await;
    }
    assert!(
        rig.tasks().await.is_empty(),
        "the dropped candidate must not be admitted by its old timer"
    );
    rig.shutdown().await;
}

#[tokio::test]
async fn long_completed_provider_job_after_turn_completion_persists_from_original_start() {
    let (rig, release) = Rig::new_with_post_turn_provider(
        vec![NormalizedAgentEvent::BackgroundJobUpdated {
            job_id: "job-long-after-turn".to_owned(),
            title: Some("Long job".to_owned()),
            command: Some("sleep 600".to_owned()),
            output_preview: Some("started".to_owned()),
            status: BackgroundTaskStatus::Running,
        }],
        vec![NormalizedAgentEvent::BackgroundJobUpdated {
            job_id: "job-long-after-turn".to_owned(),
            title: Some("Long job".to_owned()),
            command: None,
            output_preview: Some("late done".to_owned()),
            status: BackgroundTaskStatus::Completed,
        }],
    )
    .await;
    let started = Instant::now();
    let turn_id = rig.send().await;
    let storage = rig.storage.clone();
    let turn = turn_id.clone();
    assert!(
        wait_until(|| {
            let storage = storage.clone();
            let turn = turn.clone();
            async move {
                storage
                    .get_turn(&turn)
                    .await
                    .ok()
                    .flatten()
                    .is_some_and(|turn| turn.status == TurnStatus::Completed)
            }
        })
        .await,
        "the turn must complete"
    );
    let turn_finished_at = storage
        .get_turn(&turn_id)
        .await
        .expect("turn lookup")
        .expect("turn exists")
        .finished_at
        .expect("completed turn has finished_at");
    let remaining = Duration::from_millis(5_300).saturating_sub(started.elapsed());
    if !remaining.is_zero() {
        tokio::time::sleep(remaining).await;
    }
    release.notify_one();
    let storage = rig.storage.clone();
    let thread_id = rig.thread_id.clone();
    assert!(
        wait_until(|| {
            let storage = storage.clone();
            let thread_id = thread_id.clone();
            async move {
                storage
                    .list_background_tasks_by_thread(&thread_id)
                    .await
                    .is_ok_and(|tasks| {
                        tasks.iter().any(|task| {
                            task.task_id == "job-long-after-turn"
                                && task.status == BackgroundTaskStatus::Completed
                                && task.output_preview.as_deref() == Some("late done")
                        })
                    })
            }
        })
        .await,
        "a long job completing after turn completion must persist a terminal row"
    );
    let task = rig
        .tasks()
        .await
        .into_iter()
        .find(|task| task.task_id == "job-long-after-turn")
        .expect("task");
    assert_eq!(task.status, BackgroundTaskStatus::Completed);
    assert_eq!(task.output_preview.as_deref(), Some("late done"));
    assert!(
        task.started_at <= turn_finished_at,
        "the admitted task must keep the candidate's original start time"
    );
    assert!(task.finished_at.is_some());
    rig.shutdown().await;
}

#[tokio::test]
async fn cancelled_turn_clears_pending_provider_job_candidate() {
    let rig = Rig::new(Some(MockTurnScript {
        events: vec![
            NormalizedAgentEvent::BackgroundJobUpdated {
                job_id: "job-cancelled-pending".to_owned(),
                title: Some("Cancelled pending".to_owned()),
                command: Some("sleep 600".to_owned()),
                output_preview: Some("started".to_owned()),
                status: BackgroundTaskStatus::Running,
            },
            NormalizedAgentEvent::TitleSuggested {
                title: "Pending job turn".to_owned(),
            },
        ],
        hold_until_cancel: true,
        ..Default::default()
    }))
    .await;
    let started = Instant::now();
    let turn_id = rig.send().await;
    let storage = rig.storage.clone();
    let thread_id = rig.thread_id.clone();
    assert!(
        wait_until(|| {
            let storage = storage.clone();
            let thread_id = thread_id.clone();
            async move {
                storage
                    .get_thread(&thread_id)
                    .await
                    .ok()
                    .flatten()
                    .is_some_and(|thread| thread.title == "Pending job turn")
            }
        })
        .await,
        "the pending candidate must be stored before the turn is cancelled"
    );
    let response = rig
        .handle
        .submit(envelope(
            "turn-cancel",
            Command::TurnCancel {
                thread_id: thread_id.clone(),
                turn_id: turn_id.clone(),
                hold_queue: false,
            },
        ))
        .await
        .expect("turn cancel");
    assert_eq!(response.status, CommandStatus::Accepted);
    let turn = turn_id.clone();
    assert!(
        wait_until(|| {
            let storage = storage.clone();
            let turn = turn.clone();
            async move {
                storage
                    .get_turn(&turn)
                    .await
                    .ok()
                    .flatten()
                    .is_some_and(|turn| turn.status == TurnStatus::Cancelled)
            }
        })
        .await,
        "the turn must reach cancelled"
    );
    assert!(rig.tasks().await.is_empty());
    let remaining = Duration::from_millis(5_300).saturating_sub(started.elapsed());
    if !remaining.is_zero() {
        tokio::time::sleep(remaining).await;
    }
    assert!(
        rig.tasks().await.is_empty(),
        "a cancelled turn's pending candidate must be cleared before its timer fires"
    );
    rig.shutdown().await;
}

#[tokio::test]
async fn migration_0013_prunes_legacy_noisy_background_task_rows() {
    let dir = tempfile::tempdir().expect("temp dir");
    let storage = Storage::open(config(dir.path())).await.expect("storage");
    assert_eq!(
        storage
            .read_scalar_i64(
                "SELECT COUNT(*) FROM _sqlx_migrations WHERE version = 13 AND success = 1"
            )
            .await
            .expect("migration row"),
        1
    );
    for (task_id, kind) in [
        ("legacy-long", BackgroundTaskKind::LongRunningCommand),
        ("legacy-script", BackgroundTaskKind::Script),
        ("legacy-verify", BackgroundTaskKind::Verification),
        ("kept-service", BackgroundTaskKind::LocalService),
    ] {
        let mut task = task_summary(task_id, "thread-1", "turn-1");
        task.kind = kind;
        storage.upsert_background_task(&task).await.expect("insert");
    }
    storage
        .execute_write("DELETE FROM _sqlx_migrations WHERE version = 13")
        .await
        .expect("forget migration application");
    drop(storage);

    let reopened = Storage::open(config(dir.path()))
        .await
        .expect("reopen applies migration 0013");
    let remaining = reopened
        .list_background_tasks_by_thread("thread-1")
        .await
        .expect("list tasks");
    let ids: Vec<&str> = remaining.iter().map(|task| task.task_id.as_str()).collect();
    assert_eq!(ids, vec!["kept-service"]);
}

#[tokio::test]
async fn migration_0016_adds_defaulted_can_cancel_and_prunes_legacy_kinds() {
    let dir = tempfile::tempdir().expect("temp dir");
    let storage = Storage::open(config(dir.path())).await.expect("storage");
    assert_eq!(
        storage
            .read_scalar_i64(
                "SELECT COUNT(*) FROM _sqlx_migrations WHERE version = 16 AND success = 1"
            )
            .await
            .expect("migration row"),
        1
    );
    for (task_id, kind) in [
        ("legacy-long", BackgroundTaskKind::LongRunningCommand),
        ("legacy-script", BackgroundTaskKind::Script),
        ("legacy-verify", BackgroundTaskKind::Verification),
        ("kept-cli", BackgroundTaskKind::CliDelegation),
        ("kept-service", BackgroundTaskKind::LocalService),
        ("kept-job", BackgroundTaskKind::ProviderJob),
    ] {
        let mut task = task_summary(task_id, "thread-1", "turn-1");
        task.kind = kind;
        storage.upsert_background_task(&task).await.expect("insert");
    }
    // Simulate a database that predates migration 0016 so the ALTER TABLE runs again and the
    // pre-existing rows receive the column default.
    storage
        .execute_write("ALTER TABLE proj_background_tasks DROP COLUMN can_cancel")
        .await
        .expect("drop applied column");
    storage
        .execute_write("DELETE FROM _sqlx_migrations WHERE version = 16")
        .await
        .expect("forget migration application");
    drop(storage);

    let reopened = Storage::open(config(dir.path()))
        .await
        .expect("reopen applies migration 0016");
    assert_eq!(
        reopened
            .read_scalar_i64(
                "SELECT COUNT(*) FROM _sqlx_migrations WHERE version = 16 AND success = 1"
            )
            .await
            .expect("migration row"),
        1
    );
    let remaining = reopened
        .list_background_tasks_by_thread("thread-1")
        .await
        .expect("list tasks");
    let mut ids: Vec<&str> = remaining.iter().map(|task| task.task_id.as_str()).collect();
    ids.sort_unstable();
    assert_eq!(ids, vec!["kept-cli", "kept-job", "kept-service"]);
    assert!(
        remaining.iter().all(|task| !task.can_cancel),
        "the added column must default existing rows to 0"
    );
}

#[tokio::test]
async fn migration_0037_normalizes_legacy_wake_policies_to_notify_only() {
    let dir = tempfile::tempdir().expect("temp dir");
    let storage = Storage::open(config(dir.path())).await.expect("storage");
    assert_eq!(
        storage
            .read_scalar_i64(
                "SELECT COUNT(*) FROM _sqlx_migrations WHERE version = 37 AND success = 1"
            )
            .await
            .expect("migration row"),
        1
    );
    for (task_id, policy) in [
        ("legacy-armed", BackgroundTaskWakePolicy::OnCompletion),
        ("legacy-failure", BackgroundTaskWakePolicy::OnFailure),
        ("legacy-notify", BackgroundTaskWakePolicy::NotifyOnly),
        ("host-never", BackgroundTaskWakePolicy::Never),
    ] {
        let mut task = task_summary(task_id, "thread-1", "turn-1");
        task.wake_policy = policy;
        storage.upsert_background_task(&task).await.expect("insert");
    }
    storage
        .execute_write("DELETE FROM _sqlx_migrations WHERE version = 37")
        .await
        .expect("forget migration application");
    drop(storage);

    let reopened = Storage::open(config(dir.path()))
        .await
        .expect("reopen applies migration 0037");
    let tasks = reopened
        .list_background_tasks_by_thread("thread-1")
        .await
        .expect("list tasks");
    for task in &tasks {
        let expected = if task.task_id == "host-never" {
            BackgroundTaskWakePolicy::Never
        } else {
            BackgroundTaskWakePolicy::NotifyOnly
        };
        assert_eq!(
            task.wake_policy, expected,
            "{} must normalize legacy wake policies",
            task.task_id
        );
    }
}

#[tokio::test]
async fn ten_megabyte_tool_output_coalesces_persists_and_seals_for_background_task() {
    const CHUNK: usize = 10 * KIB;
    const CHUNKS: usize = 1000;
    let mut events = vec![NormalizedAgentEvent::ToolStarted {
        tool_call_id: "call-big".to_owned(),
        name: "Bash".to_owned(),
        input: json!({ "command": "cargo test", "run_in_background": true }),
    }];
    let mut expected = String::with_capacity(CHUNK * CHUNKS);
    for index in 0..CHUNKS {
        let chunk = format!("{index:08}-{}", "x".repeat(CHUNK - 9));
        expected.push_str(&chunk);
        events.push(NormalizedAgentEvent::ToolOutput {
            tool_call_id: "call-big".to_owned(),
            chunk,
        });
    }
    events.push(NormalizedAgentEvent::ToolCompleted {
        tool_call_id: "call-big".to_owned(),
        status: ToolCallStatus::Completed,
        output_preview: None,
        exit_code: Some(0),
        metadata: None,
    });

    let rig = Rig::new(Some(MockTurnScript {
        events,
        ..Default::default()
    }))
    .await;
    let turn_id = rig.send().await;
    let storage = rig.storage.clone();
    let turn = turn_id.clone();
    assert!(
        wait_until(|| {
            let storage = storage.clone();
            let turn = turn.clone();
            async move {
                storage
                    .get_turn(&turn)
                    .await
                    .ok()
                    .flatten()
                    .is_some_and(|turn| turn.status == TurnStatus::Completed)
            }
        })
        .await,
        "the large-output turn must complete"
    );

    let tool_progress_rows = rig
        .storage
        .read_scalar_i64(&format!(
            "SELECT COUNT(*) FROM events WHERE stream_id = 'thread:{}' \
             AND event_type IN ('tool_progress', 'background_task_updated')",
            rig.thread_id
        ))
        .await
        .expect("event count");
    assert!(
        tool_progress_rows <= 100,
        "1000 streamed chunks must coalesce into at most 100 persisted progress transactions/events, got {tool_progress_rows}"
    );

    let tasks = rig.tasks().await;
    assert_eq!(tasks.len(), 1);
    let task = &tasks[0];
    assert_eq!(task.status, BackgroundTaskStatus::Completed);
    let digest = task
        .output_blob_sha256
        .as_deref()
        .expect("tool completion seals and exposes the full output digest");
    let stored = BlobStore::new(rig.dir.path().join("blobs"))
        .get(digest)
        .await
        .expect("sealed tool blob is readable");
    assert_eq!(stored, expected.as_bytes());
    rig.shutdown().await;
}

#[tokio::test]
async fn host_service_task_registers_finishes_and_survives_turn_cancel() {
    let rig = Rig::new(Some(MockTurnScript {
        events: vec![NormalizedAgentEvent::ToolStarted {
            tool_call_id: "call-live".to_owned(),
            name: "Bash".to_owned(),
            input: json!({ "command": "pnpm dev" }),
        }],
        hold_until_cancel: true,
        ..Default::default()
    }))
    .await;

    let service_origin = "http://127.0.0.1:43210";
    let task = rig
        .handle
        .register_host_service_task(
            rig.thread_id.clone(),
            "index.html".to_owned(),
            service_origin.to_owned(),
        )
        .await
        .expect("host service task registers");
    assert_eq!(task.kind, BackgroundTaskKind::LocalService);
    assert_eq!(task.source, BackgroundTaskSource::HostService);
    assert_eq!(task.class, BackgroundTaskClass::HostService);
    assert_eq!(task.wake_policy, BackgroundTaskWakePolicy::Never);
    assert!(!task.can_cancel);
    assert_eq!(task.title, "index.html");
    assert_eq!(task.badge.as_deref(), Some("Host preview"));
    assert_eq!(task.turn_id, format!("host-service:{}", task.task_id));
    assert_eq!(task.turn_ordinal, None);
    assert_eq!(task.command, None);
    assert_eq!(task.cwd, None);
    assert_eq!(task.service_url.as_deref(), Some(service_origin));
    assert!(task.service_ready);
    assert_eq!(task.status, BackgroundTaskStatus::Running);
    assert!(task.finished_at.is_none());

    let stored = rig.tasks().await;
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].task_id, task.task_id);
    let thread = rig
        .storage
        .get_thread(&rig.thread_id)
        .await
        .expect("thread lookup")
        .expect("thread exists");
    assert_eq!(thread.status, ThreadStatus::Idle);
    assert_eq!(thread.queued_count, 0);

    // Cancelling an unrelated turn must not touch the host service task.
    let turn_id = rig.send().await;
    let response = rig
        .handle
        .submit(envelope(
            "turn-cancel",
            Command::TurnCancel {
                thread_id: rig.thread_id.clone(),
                turn_id: turn_id.clone(),
                hold_queue: false,
            },
        ))
        .await
        .expect("turn cancel");
    assert_eq!(response.status, CommandStatus::Accepted);
    let storage = rig.storage.clone();
    let turn = turn_id.clone();
    assert!(
        wait_until(|| {
            let storage = storage.clone();
            let turn = turn.clone();
            async move {
                storage
                    .get_turn(&turn)
                    .await
                    .ok()
                    .flatten()
                    .is_some_and(|turn| turn.status == TurnStatus::Cancelled)
            }
        })
        .await,
        "the unrelated turn must reach cancelled"
    );
    let after_cancel = rig.tasks().await;
    let host_service = after_cancel
        .iter()
        .find(|candidate| candidate.task_id == task.task_id)
        .expect("host service task survives an unrelated turn cancel");
    assert_eq!(host_service.status, BackgroundTaskStatus::Running);
    assert!(host_service.finished_at.is_none());

    let error = rig
        .handle
        .finish_host_service_task(task.task_id.clone(), BackgroundTaskStatus::Running)
        .await
        .expect_err("Running is not a terminal status");
    assert!(matches!(error, CoreError::InvalidState(_)), "{error}");

    let finished = rig
        .handle
        .finish_host_service_task(task.task_id.clone(), BackgroundTaskStatus::Completed)
        .await
        .expect("finish completed")
        .expect("running task is returned");
    assert_eq!(finished.status, BackgroundTaskStatus::Completed);
    assert!(!finished.can_cancel);
    assert!(finished.finished_at.is_some());
    let second = rig
        .handle
        .finish_host_service_task(task.task_id.clone(), BackgroundTaskStatus::Completed)
        .await
        .expect("finish is idempotent");
    assert!(second.is_none());

    let cancelled_task = rig
        .handle
        .register_host_service_task(
            rig.thread_id.clone(),
            "docs/index.html".to_owned(),
            service_origin.to_owned(),
        )
        .await
        .expect("second host service task registers");
    let cancelled = rig
        .handle
        .finish_host_service_task(
            cancelled_task.task_id.clone(),
            BackgroundTaskStatus::Cancelled,
        )
        .await
        .expect("finish cancelled")
        .expect("running task is returned");
    assert_eq!(cancelled.status, BackgroundTaskStatus::Cancelled);
    assert!(cancelled.finished_at.is_some());

    let missing = rig
        .handle
        .finish_host_service_task("missing-task".to_owned(), BackgroundTaskStatus::Completed)
        .await
        .expect_err("missing task is rejected");
    assert!(matches!(missing, CoreError::NotFound), "{missing}");

    rig.shutdown().await;
}
