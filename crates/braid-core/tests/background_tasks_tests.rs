//! Background-task projection coverage: classification boundaries, bounded persistence, output
//! spill, provider jobs, background-flagged commands and abnormal-turn convergence.

use std::future::Future;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use braid_core::blob_store::BlobStore;
use braid_core::ports::{NormalizedAgentEvent, ProviderRegistry};
use braid_core::runtime::{Runtime, RuntimeConfig, RuntimeHandle};
use braid_core::storage::{Storage, StorageConfig};
use braid_core::testing::{MockProvider, MockRegistry, MockTurnScript};
use braid_protocol::domain::{
    BackgroundTaskKind, BackgroundTaskSource, BackgroundTaskStatus, BackgroundTaskSummary,
    DeliveryIntent, DispatchMode, InteractionMode, PermissionMode, ServerEvent, ToolCallStatus,
    TurnStatus, UserMessage,
};
use braid_protocol::host::ProviderCapabilities;
use braid_protocol::rpc::{
    Command, CommandEnvelope, CommandStatus, MessageSubmitParams, ThreadCreateParams,
};
use serde_json::json;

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
    thread_id: String,
    workspace_path: String,
}

impl Rig {
    async fn new(script: Option<MockTurnScript>) -> Self {
        let dir = tempfile::tempdir().expect("temp dir");
        let repository = dir.path().join("repo");
        std::fs::create_dir_all(&repository).expect("fixture repository");
        let storage = Storage::open(config(dir.path()))
            .await
            .expect("storage opens");
        let provider = Arc::new(MockProvider::new("codex", ProviderCapabilities::default()));
        if let Some(script) = script {
            provider.queue_turn(script);
        }
        let registry: Arc<dyn ProviderRegistry> = Arc::new(MockRegistry::new(vec![provider]));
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

    let closed = storage
        .close_running_background_tasks_for_turn("turn-1", BackgroundTaskStatus::Cancelled, 3_000)
        .await
        .expect("close");
    assert_eq!(closed.len(), 1);
    assert_eq!(closed[0].status, BackgroundTaskStatus::Cancelled);
    assert_eq!(closed[0].finished_at, Some(3_000));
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
        inter_event_delay: Some(Duration::from_millis(5_100)),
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
    assert_eq!(task.status, BackgroundTaskStatus::Completed);
    assert!(task.returned_to_session);
    assert!(task.finished_at.is_some());
    rig.shutdown().await;
}

#[tokio::test]
async fn provider_job_updates_create_and_complete_a_provider_job_task() {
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
    let tasks = rig.tasks().await;
    assert_eq!(tasks.len(), 1);
    let task = &tasks[0];
    assert_eq!(task.task_id, "job-1");
    assert_eq!(task.kind, BackgroundTaskKind::ProviderJob);
    assert_eq!(task.source, BackgroundTaskSource::ProviderJob);
    assert_eq!(task.status, BackgroundTaskStatus::Completed);
    assert_eq!(task.title, "Deploy");
    assert_eq!(task.badge.as_deref(), Some("Background"));
    assert_eq!(task.command.as_deref(), Some("npm run dev"));
    assert_eq!(task.output_preview.as_deref(), Some("ready"));
    assert!(task.returned_to_session);
    assert!(task.finished_at.is_some());
    rig.shutdown().await;
}

#[tokio::test]
async fn provider_job_cancelled_update_persists_cancelled_status() {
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
    let tasks = rig.tasks().await;
    assert_eq!(tasks.len(), 1);
    let task = &tasks[0];
    assert_eq!(task.task_id, "job-cancel");
    assert_eq!(task.status, BackgroundTaskStatus::Cancelled);
    assert!(task.returned_to_session);
    assert!(task.finished_at.is_some());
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
                tool_call_id: "call-dev".to_owned(),
                name: "Bash".to_owned(),
                input: json!({ "command": "pnpm dev" }),
            },
            NormalizedAgentEvent::ToolCompleted {
                tool_call_id: "call-dev".to_owned(),
                status: ToolCallStatus::Completed,
                output_preview: Some("ready".to_owned()),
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
    assert_eq!(tasks.len(), 4, "read-only commands are not projected");
    let http = tasks
        .iter()
        .find(|task| task.task_id == "call-http")
        .expect("http service task");
    assert_eq!(http.kind, BackgroundTaskKind::LocalService);
    assert_eq!(http.title, "Service · http");
    assert_eq!(
        http.command.as_deref(),
        Some("nohup python3 -m http.server 8080 &")
    );
    let dev = tasks
        .iter()
        .find(|task| task.task_id == "call-dev")
        .expect("dev service task");
    assert_eq!(dev.kind, BackgroundTaskKind::LocalService);
    assert_eq!(dev.title, "Service · dev");
    let serve = tasks
        .iter()
        .find(|task| task.task_id == "call-serve")
        .expect("api service task");
    assert_eq!(serve.kind, BackgroundTaskKind::LocalService);
    assert_eq!(serve.title, "Service · api");
    let run = tasks
        .iter()
        .find(|task| task.task_id == "call-run")
        .expect("cli delegation task");
    assert_eq!(run.kind, BackgroundTaskKind::CliDelegation);
    assert_eq!(run.title, "CLI · opencode");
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
async fn failed_turn_closes_running_background_tasks() {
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
    assert_eq!(task.status, BackgroundTaskStatus::Failed);
    assert!(task.finished_at.is_some(), "a failed turn closes its tasks");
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
