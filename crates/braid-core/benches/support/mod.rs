//! Fixed benchmark fixtures shared by `benches/hot_path.rs` and its regression test.
//!
//! Every fixture is deterministic and sized to the baseline scenarios described by the
//! performance plan: a 1000-turn session, eight concurrent fake providers, a 10 MiB tool output
//! and a high-frequency code-block stream.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use braid_core::blob_store::BlobStore;
use braid_core::error::CoreError;
use braid_core::ports::NormalizedAgentEvent;
use braid_core::runtime::{Runtime, RuntimeConfig, RuntimeHandle};
use braid_core::storage::{Storage, StorageConfig};
use braid_core::testing::{MockProvider, MockRegistry};
use braid_protocol::domain::{
    DeliveryIntent, DispatchMode, InteractionMode, PermissionMode, UserMessage,
};
use braid_protocol::host::ProviderCapabilities;
use braid_protocol::rpc::{
    Command, CommandEnvelope, CommandStatus, MessageSubmitParams, ThreadCreateParams,
};

/// Number of turns seeded into the long-session fixture.
pub const TURN_FIXTURE_COUNT: usize = 1000;
/// Number of fake provider adapters started together.
pub const CONCURRENT_PROVIDER_COUNT: usize = 8;
/// Exact payload size of the tool-output fixture.
pub const TOOL_OUTPUT_FIXTURE_BYTES: usize = 10 * 1024 * 1024;
/// Chunk size used when streaming the 10 MiB tool output.
pub const TOOL_OUTPUT_CHUNK_BYTES: usize = 64 * 1024;
/// Number of text deltas in the high-frequency code-block stream.
pub const STREAM_DELTA_FIXTURE_COUNT: usize = 2_000;

/// Provider ids of the eight fake adapters, all `'static` as the trait requires.
const PROVIDER_IDS: [&str; CONCURRENT_PROVIDER_COUNT] = [
    "bench-0", "bench-1", "bench-2", "bench-3", "bench-4", "bench-5", "bench-6", "bench-7",
];

/// A seeded 1000-turn session.
#[derive(Clone, Debug)]
pub struct BenchSession {
    /// Project owning the session.
    pub project_id: String,
    /// Workspace the session runs in.
    pub workspace_id: String,
    /// Thread with the seeded turns.
    pub thread_id: String,
}

/// Open a storage instance under `dir` with default budgets.
pub async fn open_storage(dir: &Path) -> Result<Storage, CoreError> {
    Storage::open(StorageConfig {
        data_dir: dir.to_path_buf(),
        ..StorageConfig::default()
    })
    .await
}

/// Seed one project, workspace, thread and [`TURN_FIXTURE_COUNT`] completed turns.
pub async fn seed_thousand_turn_session(storage: &Storage) -> Result<BenchSession, CoreError> {
    let root = storage.data_dir().join("bench-session-project");
    std::fs::create_dir_all(&root).map_err(CoreError::Io)?;
    let project = storage
        .create_project("Bench Session", &root.to_string_lossy(), "main")
        .await?;
    let workspace_id: String =
        sqlx::query_scalar("SELECT workspace_id FROM proj_workspaces WHERE project_id = ?")
            .bind(&project.project_id)
            .fetch_one(storage.read_pool())
            .await?;
    let thread_id = "bench-1000-turn-thread";
    let now = braid_core::now_ms();
    let mut transaction = storage.write_pool().begin().await?;
    sqlx::query(
        "INSERT INTO proj_threads \
         (thread_id, project_id, workspace_id, title, status, provider, provider_session_id, \
          model, reasoning_effort, permission_mode, interaction_mode, last_event_seq, updated_at) \
         VALUES (?, ?, ?, ?, 'idle', 'bench-0', 'bench-session', 'bench-model', 'low', \
          'supervised', 'normal', ?, ?)",
    )
    .bind(thread_id)
    .bind(&project.project_id)
    .bind(&workspace_id)
    .bind("1000-turn session")
    .bind(i64::try_from(TURN_FIXTURE_COUNT).unwrap_or(i64::MAX))
    .bind(now)
    .execute(&mut *transaction)
    .await?;
    let provider = "bench-0";
    let model = "bench-model";
    for ordinal in 1..=TURN_FIXTURE_COUNT {
        let turn_id = format!("bench-turn-{ordinal:04}");
        let user_message = format!(r#"{{"text":"bench request {ordinal}","attachments":[]}}"#);
        let assistant = format!("bench reply {ordinal}: {}", "answer ".repeat(20));
        sqlx::query(
            "INSERT INTO proj_turns \
             (turn_id, thread_id, ordinal, status, provider, model, reasoning_effort, \
              user_message_json, created_at, started_at, finished_at, assistant_message, \
              tool_calls_json, items_json) \
             VALUES (?, ?, ?, 'completed', ?, ?, 'low', ?, ?, ?, ?, ?, '[]', '[]')",
        )
        .bind(&turn_id)
        .bind(thread_id)
        .bind(i64::try_from(ordinal).unwrap_or(i64::MAX))
        .bind(provider)
        .bind(model)
        .bind(&user_message)
        .bind(now)
        .bind(now)
        .bind(now)
        .bind(&assistant)
        .execute(&mut *transaction)
        .await?;
    }
    transaction.commit().await?;
    Ok(BenchSession {
        project_id: project.project_id,
        workspace_id,
        thread_id: thread_id.to_owned(),
    })
}

/// Split the 10 MiB tool-output fixture into UTF-8 chunk strings.
pub fn tool_output_10mb_chunks() -> Vec<String> {
    let mut chunks = Vec::with_capacity(TOOL_OUTPUT_FIXTURE_BYTES / TOOL_OUTPUT_CHUNK_BYTES);
    let mut remaining = TOOL_OUTPUT_FIXTURE_BYTES;
    let mut index = 0usize;
    while remaining > 0 {
        let size = remaining.min(TOOL_OUTPUT_CHUNK_BYTES);
        let mut chunk = format!("{index:06}:");
        while chunk.len() < size {
            chunk.push_str("tool output line 0123456789abcdef\n");
        }
        chunk.truncate(size);
        chunks.push(chunk);
        remaining -= size;
        index += 1;
    }
    chunks
}

/// Build the high-frequency code-block streaming events.
pub fn streaming_code_block_deltas() -> Vec<NormalizedAgentEvent> {
    let mut events = Vec::with_capacity(STREAM_DELTA_FIXTURE_COUNT);
    events.push(stream_delta("```rust\n".to_owned()));
    for index in 0..STREAM_DELTA_FIXTURE_COUNT - 2 {
        events.push(stream_delta(format!(
            "fn streamed_line_{index}() -> usize {{ {index} + 1 }}\n"
        )));
    }
    events.push(stream_delta("```\n".to_owned()));
    events
}

fn stream_delta(text: String) -> NormalizedAgentEvent {
    NormalizedAgentEvent::TextDelta {
        text,
        segment_id: Some("bench-code-block".to_owned()),
    }
}

/// A runtime with eight threads pinned to eight fake providers.
pub struct EightProviderFixture {
    /// Storage shared with the runtime.
    pub storage: Storage,
    /// Runtime handle used to submit one message per provider concurrently.
    pub handle: RuntimeHandle,
    /// Project owning the eight threads.
    pub project_id: String,
    /// Thread ids bound to the eight fake providers.
    pub thread_ids: Vec<String>,
    rounds: AtomicU64,
}

impl EightProviderFixture {
    /// Submit one message to each of the eight threads concurrently and wait for every turn to
    /// complete.
    pub async fn run_round(&self) -> Result<(), CoreError> {
        let round = self.rounds.fetch_add(1, Ordering::SeqCst) + 1;
        let mut tasks = Vec::with_capacity(self.thread_ids.len());
        for (index, thread_id) in self.thread_ids.iter().enumerate() {
            let handle = self.handle.clone();
            let thread_id = thread_id.clone();
            let command_id = format!("bench-message-{round}-{index}");
            tasks.push(tokio::spawn(async move {
                handle
                    .submit(CommandEnvelope {
                        command_id,
                        command: Command::MessageSubmit(MessageSubmitParams {
                            thread_id,
                            message: UserMessage {
                                text: "benchmark turn".to_owned(),
                                attachments: Vec::new(),
                            },
                            dispatch_mode: DispatchMode::StartImmediately,
                            delivery_intent: DeliveryIntent::Auto,
                            provider: None,
                            model: None,
                            reasoning_effort: None,
                            permission_mode: None,
                            interaction_mode: None,
                            confirmed_path_grants: Vec::new(),
                        }),
                    })
                    .await
            }));
        }
        for task in tasks {
            let response = task.await.map_err(|error| {
                CoreError::InvalidState(format!("benchmark task failed: {error}"))
            })??;
            if !matches!(
                response.status,
                CommandStatus::Accepted | CommandStatus::AlreadyAccepted
            ) {
                return Err(CoreError::InvalidState(
                    "benchmark message submit was rejected".to_owned(),
                ));
            }
        }
        for thread_id in &self.thread_ids {
            let mut attempts = 0;
            loop {
                if self.storage.count_completed_turns(thread_id).await? >= round {
                    break;
                }
                attempts += 1;
                if attempts > 2_000 {
                    return Err(CoreError::InvalidState(format!(
                        "benchmark thread {thread_id} did not complete round {round}"
                    )));
                }
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        }
        Ok(())
    }
}

/// Spawn one runtime with eight fake providers and one thread bound to each.
pub async fn spawn_eight_provider_runtime(
    storage: Storage,
) -> Result<EightProviderFixture, CoreError> {
    let providers = PROVIDER_IDS
        .iter()
        .map(|provider_id| {
            Arc::new(MockProvider::new(
                provider_id,
                ProviderCapabilities::default(),
            ))
        })
        .collect::<Vec<_>>();
    let registry = Arc::new(MockRegistry::new(providers));
    let blobs = BlobStore::new(storage.data_dir().join("blobs"));
    let handle = Runtime::spawn(
        storage.clone(),
        registry,
        blobs,
        RuntimeConfig {
            outbox_poll_interval: Duration::from_millis(20),
            maintenance_interval: Duration::from_secs(3_600),
            ..RuntimeConfig::default()
        },
    )
    .await?;
    let root = storage.data_dir().join("bench-provider-project");
    std::fs::create_dir_all(&root).map_err(CoreError::Io)?;
    let project = storage
        .create_project("Bench Providers", &root.to_string_lossy(), "main")
        .await?;
    let mut thread_ids = Vec::with_capacity(CONCURRENT_PROVIDER_COUNT);
    for (index, provider_id) in PROVIDER_IDS.iter().enumerate() {
        let response = handle
            .submit(CommandEnvelope {
                command_id: format!("bench-thread-{index}"),
                command: Command::ThreadCreate(ThreadCreateParams {
                    project_id: project.project_id.clone(),
                    title: format!("Bench Thread {index}"),
                    provider: (*provider_id).to_owned(),
                    model: "bench-model".to_owned(),
                    reasoning_effort: None,
                    permission_mode: PermissionMode::Supervised,
                    interaction_mode: InteractionMode::Normal,
                    workspace_mode: None,
                    worktree_base_branch: None,
                }),
            })
            .await?;
        if !matches!(
            response.status,
            CommandStatus::Accepted | CommandStatus::AlreadyAccepted
        ) {
            return Err(CoreError::InvalidState(format!(
                "benchmark thread {index} creation was rejected"
            )));
        }
        let thread_id = response
            .data
            .get("thread_id")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| CoreError::InvalidState("thread create returned no id".to_owned()))?;
        thread_ids.push(thread_id.to_owned());
    }
    Ok(EightProviderFixture {
        storage,
        handle,
        project_id: project.project_id,
        thread_ids,
        rounds: AtomicU64::new(0),
    })
}
