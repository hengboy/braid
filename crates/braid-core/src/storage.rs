//! SQLite persistence with isolated read and write pools.

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

use async_trait::async_trait;
use braid_protocol::agent_team::{
    AgentTeamPlaybookRun, AgentTeamPolicy, AgentTeamWorkerSummary, ThreadArtifact,
};
use braid_protocol::domain::{
    ActionApproval, ActionApprovalOutcome, ActionApprovalStatus, Activity, Approval,
    ApprovalDecision, ApprovalKind, ApprovalRequest, ApprovalStatus, BackgroundTaskClass,
    BackgroundTaskKind, BackgroundTaskSource, BackgroundTaskStatus, BackgroundTaskSummary,
    BackgroundTaskWakePolicy, CheckpointKind, ContextUsage, DirectedWakeSource, InteractionMode,
    MergeConflict, PermissionMode, Project, QuickActionCommand, ReviewNote, ReviewNoteSide,
    ReviewNoteStatus, ServerEvent, SubagentCapabilities, SubagentItem, SubagentItemKind,
    SubagentRun, SubagentStatus, SubagentSummary, Thread, ThreadStatus, ThreadTeamMode,
    ToolCallProgress, Turn, TurnItem, TurnOrigin, TurnStatus, TurnUsage, TurnWaitKind,
    TurnWaitSummary, UserMessage, Workspace, WorkspaceKind, WorkspaceStatus,
};
use braid_protocol::http::{
    ArchivedSessionCleanupRules, AttachmentInfo, ThreadMatchKind, ThreadSearchResponse,
    ThreadSearchResult, UsageBucket, UsageCost, UsageGroup, UsageSource, UsageSourceUsage,
    UsageSummary, WorktreeCleanupRules,
};
use braid_protocol::rpc::EventEnvelope;
use sqlx::query::Query;
use sqlx::sqlite::{
    SqliteArguments, SqliteConnectOptions, SqliteConnection, SqliteJournalMode, SqlitePool,
    SqlitePoolOptions, SqliteRow, SqliteSynchronous,
};
use sqlx::{AssertSqlSafe, Row, Sqlite, Transaction};
use uuid::Uuid;

pub mod agent_history;
pub mod agent_team;
pub mod artifacts;
pub mod browser;

pub use agent_team::{
    AgentTeamAgentProfileField, AgentTeamAgentProfileRecord, AgentTeamWorkerPatch,
};
pub use artifacts::ThreadArtifactUpsert;

/// Recovery snapshot of a running turn's live output written during host shutdown.
pub struct TurnProgressOutputs<'a> {
    pub assistant_message: Option<&'a str>,
    pub reasoning_summary: Option<&'a str>,
    pub assistant_blob_sha256: Option<&'a str>,
    pub tool_calls: &'a [ToolCallProgress],
    pub items: &'a [TurnItem],
    pub first_token_at: Option<i64>,
}

use crate::blob_store::BlobStore;
use crate::error::CoreError;
use crate::ports::ResolvedAttachment;
use crate::runtime::event_bus::{StreamSnapshotReader, thread_stream_id};

/// Selected columns of a persisted project, in the order [`project_from_row`] reads them.
pub(crate) const PROJECT_COLUMNS: &str =
    "project_id, name, root_path, default_branch, created_at, updated_at, auto_worktree";

/// Selected columns of a persisted workspace, in the order [`workspace_from_row`] reads them.
pub(crate) const WORKSPACE_COLUMNS: &str = "workspace_id, project_id, kind, status, branch_name, \
     worktree_path, created_at, updated_at, base_branch, merge_conflict_target_branch, \
     merge_conflict_at, setup_gate";

/// Selected columns of a persisted thread, in the order [`thread_from_row`] reads them.
///
/// The trailing `queued_count` is a correlated subquery, so every query interpolating this list
/// must select `FROM proj_threads` unaliased for `proj_threads.thread_id` to resolve.
pub(crate) const THREAD_COLUMNS: &str = "thread_id, project_id, workspace_id, title, status, \
     provider, provider_session_id, model, reasoning_effort, permission_mode, interaction_mode, \
     queue_held, last_event_seq, updated_at, archived_at, pinned_at, completed_at, \
     forked_from_thread_id, context_usage_json, team_mode, \
     promoted_to_orchestrator_after_turn_id, promoted_discussion_rounds, \
     (SELECT COUNT(*) FROM proj_turns qt WHERE qt.thread_id = proj_threads.thread_id \
     AND qt.status = 'queued' AND qt.origin != 'background_wake') AS queued_count";

/// One background wait start committed by [`Storage::start_turn_wait_in_tx`].
pub(crate) struct TurnWaitStart<'a> {
    pub wait_id: &'a str,
    pub kind: TurnWaitKind,
    pub summary: &'a str,
    pub references: &'a [String],
    pub started_at: i64,
    pub deadline_at: i64,
}

/// One committed observation event read from the durable thread event log.
#[derive(Debug, Clone)]
pub struct ObservationEventRecord {
    pub seq: i64,
    pub thread_id: String,
    pub event: ServerEvent,
    pub hook_event_id: String,
    pub created_at: i64,
}

/// Selected columns of a persisted turn, in the order [`turn_from_row`] reads them.
///
/// The trailing `wait_*` columns are correlated subqueries over the newest active row of
/// `proj_turn_waits`, so every query interpolating this list must select `FROM proj_turns`
/// unaliased for `proj_turns.turn_id` to resolve.
pub(crate) const TURN_COLUMNS: &str = "turn_id, thread_id, ordinal, status, queue_position, \
     steer_when_ready_turn_id, provider, model, reasoning_effort, user_message_json, origin, \
     wake_of_turn_id, wake_source, usage_json, \
     error_code, error_message, created_at, started_at, finished_at, first_token_at, \
     checkpoint_id, assistant_message, reasoning_summary, assistant_blob_sha256, tool_calls_json, \
     items_json, rolled_back_at, rolled_back_by_checkpoint_id, \
     (SELECT w.wait_id FROM proj_turn_waits w WHERE w.turn_id = proj_turns.turn_id \
     AND w.status = 'waiting' ORDER BY w.started_at DESC, w.rowid DESC LIMIT 1) AS wait_id, \
     (SELECT w.kind FROM proj_turn_waits w WHERE w.turn_id = proj_turns.turn_id \
     AND w.status = 'waiting' ORDER BY w.started_at DESC, w.rowid DESC LIMIT 1) AS wait_kind, \
     (SELECT w.summary FROM proj_turn_waits w WHERE w.turn_id = proj_turns.turn_id \
     AND w.status = 'waiting' ORDER BY w.started_at DESC, w.rowid DESC LIMIT 1) AS wait_summary, \
     (SELECT w.started_at FROM proj_turn_waits w WHERE w.turn_id = proj_turns.turn_id \
     AND w.status = 'waiting' ORDER BY w.started_at DESC, w.rowid DESC LIMIT 1) \
     AS wait_started_at, \
     (SELECT w.last_activity_at FROM proj_turn_waits w WHERE w.turn_id = proj_turns.turn_id \
     AND w.status = 'waiting' ORDER BY w.started_at DESC, w.rowid DESC LIMIT 1) \
     AS wait_last_activity_at, \
     (SELECT w.deadline_at FROM proj_turn_waits w WHERE w.turn_id = proj_turns.turn_id \
     AND w.status = 'waiting' ORDER BY w.started_at DESC, w.rowid DESC LIMIT 1) \
     AS wait_deadline_at";

/// Selected columns of a persisted approval, in the order [`approval_from_row`] reads them.
pub(crate) const APPROVAL_COLUMNS: &str = "approval_id, thread_id, turn_id, kind, status, \
     request_json, decision_json, resolved_by_client, created_at, resolved_at, subagent_id, \
     agent_team_worker_id";

/// Selected columns of a persisted subagent run, in the order [`subagent_from_row`] reads them.
pub(crate) const SUBAGENT_COLUMNS: &str = "subagent_id, thread_id, parent_turn_id, \
     parent_tool_call_id, provider, model, title, prompt, status, progress, result_preview, \
     error_code, started_at, finished_at, capabilities_json, item_count, last_sequence";

/// Selected columns of a persisted subagent item, in the order [`subagent_item_from_row`] reads
/// them.
pub(crate) const SUBAGENT_ITEM_COLUMNS: &str = "item_id, ordinal, sequence, kind, text, \
     text_truncated, blob_sha256, created_at";

/// Selected columns of a persisted background task, in the order
/// [`background_task_from_row`] reads them.
pub(crate) const BACKGROUND_TASK_COLUMNS: &str = "task_id, thread_id, turn_id, turn_ordinal, \
     kind, source, status, title, badge, command, cwd, output_preview, output_blob_sha256, \
     output_truncated, exit_code, returned_to_session, can_cancel, class, wake_policy, \
     service_url, service_ready, started_at, finished_at, updated_at";

/// Selected columns of a persisted checkpoint, in the order [`checkpoint_from_row`] reads them.
pub(crate) const CHECKPOINT_COLUMNS: &str = "checkpoint_id, thread_id, turn_id, kind, git_ref, \
     commit_sha, skipped_files_json, captured_max_turn_ordinal, created_at";

/// Selected columns of a persisted attachment, in the order [`attachment_from_row`] reads them.
pub(crate) const ATTACHMENT_COLUMNS: &str =
    "attachment_id, thread_id, sha256, filename, mime_type, size_bytes, created_at";

/// Selected columns of a persisted Quick Action approval, in the order
/// [`action_approval_from_row`] reads them.
pub(crate) const ACTION_APPROVAL_COLUMNS: &str = "approval_id, project_id, workspace_id, \
     thread_id, action_id, canonical_commands_json, command_sha256, status, outcome, created_at, \
     resolved_at";

/// Selected columns of a persisted review note, in the order [`review_note_from_row`] reads them.
pub(crate) const REVIEW_NOTE_COLUMNS: &str = "note_id, project_id, workspace_id, path, side, \
     start_line, end_line, snippet, body, status, created_at, updated_at";

/// Selected columns of a cached forge analysis, in the order [`forge_analysis_from_row`] reads
/// them.
pub(crate) const FORGE_ANALYSIS_COLUMNS: &str = "project_id, kind, number, fingerprint, \
     result_json, provider_id, created_at, updated_at";

/// How many SQLite virtual-machine instructions may run between timeout checks.
const PROGRESS_INSTRUCTIONS: i32 = 1_000;
/// File name of the database inside the data directory.
const DATABASE_FILE: &str = "braid.db";
/// Subdirectory of the data directory that holds content-addressed blobs.
const BLOB_DIRECTORY: &str = "blobs";
/// Connections allowed in the writer pool; a single writer serialises every mutation.
const WRITE_CONNECTIONS: u32 = 1;
/// Connections allowed in the reader pool.
const READ_CONNECTIONS: u32 = 4;
/// Milliseconds in one day, used by checkpoint age predicates.
const DAY_MS: i64 = 24 * 60 * 60 * 1_000;
/// Age after which an unreferenced attachment row becomes collectable.
const ATTACHMENT_ORPHAN_AGE_MS: i64 = DAY_MS;
/// Short unconditional grace window protecting freshly written blobs from maintenance before the
/// row that references them commits, independent of whether a turn is still live.
const BLOB_SPILL_GRACE_MS: i64 = 10 * 60 * 1_000;
/// Age after which a leftover blob `.tmp-*` staging file from a crash becomes collectable.
const BLOB_TEMP_GRACE_MS: i64 = 10 * 60 * 1_000;
/// Age after which historical streaming noise of an idle thread becomes collectable.
const STREAMING_EVENT_MAX_AGE_DAYS: u64 = 7;
/// Default age after which other historical non-activity events of an idle thread are collectable.
///
/// The host may override this through [`Storage::maintenance_with_event_retention_days`]; `0`
/// disables this retention tier while leaving the streaming-noise cleanup enabled.
pub const DEFAULT_EVENTS_RETENTION_DAYS: u64 = 30;
/// Rows one batched prune call may delete, bounding its single-writer transaction. Maintenance
/// drains up to [`MAINTENANCE_PRUNE_MAX_ROUNDS`] batches per retention tier; the direct methods
/// remain single batch.
const EVENT_PRUNE_LIMIT: i64 = 5_000;
/// Batches one maintenance pass may drain per retention tier, bounding its total writer time.
const MAINTENANCE_PRUNE_MAX_ROUNDS: usize = 4;
/// Newest reasoning items retained per terminal subagent run.
pub const SUBAGENT_REASONING_ITEM_CAP: i64 = 256;
/// Reasoning rows one batched subagent-item prune may delete.
pub const SUBAGENT_ITEM_PRUNE_LIMIT: i64 = 5_000;

/// Configuration of a [`Storage`] instance.
#[derive(Clone, Debug)]
pub struct StorageConfig {
    /// Directory holding the database and other host state.
    pub data_dir: PathBuf,
    /// Deadline applied to each read query on the reader pool.
    pub read_timeout: Duration,
    /// Age after which a command receipt is pruned.
    pub receipt_ttl: Duration,
}

impl Default for StorageConfig {
    fn default() -> Self {
        Self {
            data_dir: default_data_dir(),
            read_timeout: Duration::from_secs(5),
            receipt_ttl: Duration::from_secs(7 * 24 * 60 * 60),
        }
    }
}

/// Default host data directory: `~/.braid`.
pub fn default_data_dir() -> PathBuf {
    dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".braid")
}

/// Default home directory of the current user, when the platform reports one.
pub fn default_home_directory() -> Option<PathBuf> {
    dirs::home_dir()
}

/// Identifier of the hidden "No Project" scratch space.
///
/// The value is a fixed URL-safe token that is never the shape of a UUIDv7 project identifier, so
/// it can never collide with a registered project. The hidden space owns its own threads without
/// appearing in the visible project listing.
pub const NO_PROJECT_ID: &str = "no-project";

/// Display name of the hidden "No Project" scratch space.
const NO_PROJECT_NAME: &str = "No Project";

/// Directory under the host data directory that holds one folder per No Project thread.
pub const NO_PROJECT_DIRECTORY: &str = "loose";

/// Root of the hidden "No Project" space under the host data directory.
pub fn no_project_root(data_dir: &Path) -> PathBuf {
    data_dir.join(NO_PROJECT_DIRECTORY)
}

/// Folder one No Project thread owns beneath [`no_project_root`].
pub fn no_project_thread_directory(data_dir: &Path, thread_id: &str) -> PathBuf {
    no_project_root(data_dir).join(thread_id)
}

/// Directory under the host data directory that holds one folder per thread's session documents.
pub const SESSION_DOCUMENTS_DIRECTORY: &str = "session-documents";

/// Root of the temporary session documents under the host data directory.
pub fn session_documents_root(data_dir: &Path) -> PathBuf {
    data_dir.join(SESSION_DOCUMENTS_DIRECTORY)
}

/// Folder one thread owns beneath [`session_documents_root`].
pub fn session_documents_thread_directory(data_dir: &Path, thread_id: &str) -> PathBuf {
    session_documents_root(data_dir).join(thread_id)
}

/// Outcome of a background maintenance pass.
#[derive(Debug, Clone)]
pub struct MaintenanceReport {
    /// Number of expired command receipts deleted.
    pub receipts_purged: u64,
    /// Whether the passive WAL checkpoint ran in this pass.
    pub checkpoint_ran: bool,
    /// Number of orphaned attachment rows deleted.
    pub attachments_purged: u64,
    /// Number of blob files deleted because nothing referenced them.
    pub blobs_purged: u64,
    /// Number of stale `.tmp-*` staging files removed from the blob store.
    pub temp_files_purged: u64,
    /// Number of historical streaming-noise events deleted from idle threads.
    pub streaming_events_purged: u64,
    /// Number of other historical non-activity events deleted from idle threads.
    pub events_purged: u64,
    /// Number of oldest reasoning items deleted from terminal subagent runs beyond the cap.
    pub subagent_items_purged: u64,
}

/// A persisted checkpoint snapshot, including whether it is a turn or pre-rollback baseline.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CheckpointInfo {
    /// Checkpoint identifier.
    pub checkpoint_id: String,
    /// Thread the snapshot belongs to.
    pub thread_id: String,
    /// Turn the snapshot was captured for.
    pub turn_id: String,
    /// Baseline kind this snapshot represents.
    pub kind: CheckpointKind,
    /// Git reference holding the snapshot commit.
    pub git_ref: String,
    /// Commit the snapshot resolved to.
    pub commit_sha: String,
    /// JSON array of paths the snapshot had to skip.
    pub skipped_files_json: String,
    /// Highest turn ordinal present when a pre-rollback snapshot was captured.
    pub captured_max_turn_ordinal: Option<i64>,
    /// Capture time in epoch milliseconds.
    pub created_at: i64,
}

/// A checkpoint the collector may remove, with the project its Git reference lives in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CollectableCheckpoint {
    /// Checkpoint identifier.
    pub checkpoint_id: String,
    /// Project whose repository holds the reference.
    pub project_id: String,
    /// Fully qualified reference to delete before the row.
    pub git_ref: String,
}

/// A persisted attachment row referencing one content-addressed blob.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AttachmentRecord {
    /// Attachment identifier.
    pub attachment_id: String,
    /// Thread the upload was attributed to; absent for an orphaned row.
    pub thread_id: Option<String>,
    /// Digest of the stored file content.
    pub sha256: String,
    /// Sanitized original file name.
    pub filename: String,
    /// Media type reported at upload time.
    pub mime_type: String,
    /// Exact file size in bytes.
    pub size_bytes: i64,
    /// Upload time in epoch milliseconds.
    pub created_at: i64,
}

/// A persisted Quick Action approval and its immutable command snapshot.
///
/// The row is workspace-scoped and intentionally has no thread foreign key, so an approval for a
/// workspace survives thread cleanup and can be cancelled in bulk when the workspace is cleaned.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActionApprovalRecord {
    /// Approval identifier.
    pub approval_id: String,
    /// Project the approval belongs to.
    pub project_id: String,
    /// Workspace whose commands would run.
    pub workspace_id: String,
    /// Thread that requested the action, when one did.
    pub thread_id: Option<String>,
    /// Action identifier declared by the workspace config file.
    pub action_id: String,
    /// JSON snapshot of the normalized commands, replayed instead of re-reading the file.
    pub canonical_commands_json: String,
    /// Digest of the same normalized commands.
    pub command_sha256: String,
    /// Current resolution state.
    pub status: ActionApprovalStatus,
    /// Decision recorded when the approval was resolved.
    pub outcome: Option<ActionApprovalOutcome>,
    /// Request time in epoch milliseconds.
    pub created_at: i64,
    /// Resolution time in epoch milliseconds.
    pub resolved_at: Option<i64>,
}

/// A cached host-side forge analysis result for one forge item.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ForgeAnalysisRecord {
    /// Project the analysis belongs to.
    pub project_id: String,
    /// Analysis kind, such as `prereview` or `research`.
    pub kind: String,
    /// Forge pull request or issue number.
    pub number: i64,
    /// Fingerprint of the forge context the result was computed from.
    pub fingerprint: String,
    /// Serialized structured result.
    pub result_json: String,
    /// Identifier of the source that produced the result.
    pub provider_id: String,
    /// Row creation time in epoch milliseconds.
    pub created_at: i64,
    /// Time the stored result was produced in epoch milliseconds.
    pub updated_at: i64,
}

/// A consistent read-only snapshot backing one `thread.subscribe` reply.
///
/// Every field is read inside one explicit transaction on one read-only connection, so the
/// thread header, its turns window, queued turns, approvals, attachments, subagents, background
/// tasks, activities, committed watermark and bounded replay all describe the same database state.
///
/// Activities are intentionally not windowed by the turn limit: timeline boundary cards are
/// permanently retained and a subscription always returns the complete ordered activity history.
#[derive(Clone, Debug)]
pub struct ThreadSubscriptionSnapshot {
    /// Thread header row.
    pub thread: Thread,
    /// Turns of the requested window, in ascending ordinal order.
    pub turns: Vec<Turn>,
    /// Whether `turns` omits older turns beyond the requested window.
    pub turns_truncated: bool,
    /// Ordinal of the oldest returned turn, or `None` when the thread has no turns.
    pub oldest_turn_ordinal: Option<i64>,
    /// Turns still waiting in the thread's queue, in dequeue order.
    pub queued_turns: Vec<Turn>,
    /// Every persisted approval of the thread, resolved and cancelled included, ordered by
    /// `created_at` and `approval_id`.
    pub approvals: Vec<Approval>,
    /// Pending Quick Action approvals of the thread's workspace.
    pub action_approvals: Vec<ActionApproval>,
    /// Attachments attributed to the thread.
    pub attachments: Vec<AttachmentInfo>,
    /// Bounded subagent run summaries, oldest first.
    pub subagents: Vec<SubagentSummary>,
    /// Background task summaries, most recently active first.
    pub background_tasks: Vec<BackgroundTaskSummary>,
    /// Persisted timeline cards, ordered by stream sequence.
    pub activities: Vec<Activity>,
    /// Highest committed sequence of the thread's event stream.
    pub committed_seq: i64,
    /// Bounded replay of committed events after the client cursor.
    pub replay: Vec<EventEnvelope>,
    /// Whether the replay window was cut on its oldest end.
    pub replay_truncated: bool,
    /// Whether the owning project is the hidden "No Project" scratch space.
    pub hidden_project: bool,
    /// Workspace row of the thread, when it still exists.
    pub workspace: Option<Workspace>,
    /// Agent Team workers attached to the thread, oldest first.
    pub agent_team_workers: Vec<AgentTeamWorkerSummary>,
    /// Persisted Agent Team policy of the thread, when explicitly configured.
    pub agent_team_policy: Option<AgentTeamPolicy>,
    /// Agent Team playbook runs attached to the thread, oldest first.
    pub agent_team_playbook_runs: Vec<AgentTeamPlaybookRun>,
    /// Persisted generic thread artifacts, oldest first.
    pub thread_artifacts: Vec<ThreadArtifact>,
}

/// A host's local database with a serial writer pool and a read-only reader pool.
///
/// The writer pool holds a single connection so mutations are serialised; the reader pool opens
/// the same file read-only, so an accidental write on a read path fails at the SQLite level
/// instead of silently succeeding. Every read query carries its own SQLite progress handler that
/// interrupts the statement at the configured deadline, which keeps a long-running query from
/// pinning a WAL snapshot and starving checkpoints.
#[derive(Clone)]
pub struct Storage {
    config: StorageConfig,
    data_dir: PathBuf,
    db_path: PathBuf,
    write_pool: SqlitePool,
    read_pool: SqlitePool,
}

/// Fields refreshed on one live waiting turn wait.
pub(crate) struct TurnWaitUpdate<'a> {
    pub turn_id: &'a str,
    pub wait_id: &'a str,
    pub kind: TurnWaitKind,
    pub summary: &'a str,
    pub references: &'a [String],
    pub deadline_at: i64,
    pub now: i64,
}

impl Storage {
    /// Open (and migrate) the database inside `config.data_dir`.
    pub async fn open(config: StorageConfig) -> Result<Self, CoreError> {
        let data_dir = config.data_dir.clone();
        ensure_private_dir(&data_dir)?;
        let db_path = data_dir.join(DATABASE_FILE);

        let write_options = SqliteConnectOptions::new()
            .filename(&db_path)
            .create_if_missing(true)
            .journal_mode(SqliteJournalMode::Wal)
            .synchronous(SqliteSynchronous::Normal)
            .busy_timeout(Duration::from_secs(5))
            .foreign_keys(true)
            .pragma("temp_store", "MEMORY");
        let write_pool = SqlitePoolOptions::new()
            .max_connections(WRITE_CONNECTIONS)
            .connect_with(write_options)
            .await?;

        sqlx::migrate!("./migrations").run(&write_pool).await?;
        restrict_file_permissions(&db_path)?;

        let read_options = SqliteConnectOptions::new()
            .filename(&db_path)
            .read_only(true)
            .busy_timeout(Duration::from_secs(5))
            .foreign_keys(true)
            .pragma("temp_store", "MEMORY");
        let read_pool = SqlitePoolOptions::new()
            .max_connections(READ_CONNECTIONS)
            .connect_with(read_options)
            .await?;

        Ok(Self {
            config,
            data_dir,
            db_path,
            write_pool,
            read_pool,
        })
    }

    /// Path of the SQLite database file.
    pub fn db_path(&self) -> &Path {
        &self.db_path
    }

    /// Directory holding the database and other host state.
    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    /// Content-addressed store holding attachment and spilled-output blobs of this host.
    pub fn blob_store(&self) -> BlobStore {
        BlobStore::new(self.data_dir.join(BLOB_DIRECTORY))
    }

    /// Serial writer pool.
    pub fn write_pool(&self) -> &SqlitePool {
        &self.write_pool
    }

    /// Read-only reader pool.
    pub fn read_pool(&self) -> &SqlitePool {
        &self.read_pool
    }

    /// Configured writer pool size.
    pub fn write_pool_max_connections(&self) -> u32 {
        self.write_pool.options().get_max_connections()
    }

    /// Configured reader pool size.
    pub fn read_pool_max_connections(&self) -> u32 {
        self.read_pool.options().get_max_connections()
    }

    /// Begin one persisted write transaction and count it.
    pub async fn begin_write(&self) -> Result<Transaction<'_, Sqlite>, CoreError> {
        crate::metrics::global().record_persist_tx();
        Ok(self.write_pool.begin().await?)
    }

    /// Run `sql` on the writer pool and return the number of affected rows.
    pub async fn execute_write(&self, sql: &str) -> Result<u64, CoreError> {
        crate::metrics::global().record_persist_tx();
        let result = sqlx::query(AssertSqlSafe(sql))
            .execute(&self.write_pool)
            .await?;
        Ok(result.rows_affected())
    }

    /// Run `sql` on the reader pool and return the number of affected rows.
    ///
    /// A write statement fails because the connection itself is read-only.
    pub async fn execute_read(&self, sql: &str) -> Result<u64, CoreError> {
        let deadline = read_deadline(self.config.read_timeout);
        let mut conn = self.read_pool.acquire().await?;
        install_timeout(&mut conn, deadline).await?;
        let result = sqlx::query(AssertSqlSafe(sql)).execute(&mut *conn).await;
        clear_timeout(&mut conn).await;
        result
            .map(|outcome| outcome.rows_affected())
            .map_err(map_read_error)
    }

    /// Read the first column of every row as a string, formatting numeric values.
    pub async fn read_string_column(&self, sql: &str) -> Result<Vec<String>, CoreError> {
        let rows = self.fetch_all_read(sqlx::query(AssertSqlSafe(sql))).await?;
        let mut values = Vec::with_capacity(rows.len());
        for row in &rows {
            if let Ok(value) = row.try_get::<Option<String>, _>(0) {
                values.push(value.unwrap_or_default());
                continue;
            }
            if let Ok(Some(value)) = row.try_get::<Option<i64>, _>(0) {
                values.push(value.to_string());
                continue;
            }
            if let Ok(Some(value)) = row.try_get::<Option<f64>, _>(0) {
                values.push(value.to_string());
                continue;
            }
            return Err(CoreError::InvalidInput(
                "first column is not a text or numeric value".to_string(),
            ));
        }
        Ok(values)
    }

    /// Read the first column of the first row as an integer, parsing textual values.
    pub async fn read_scalar_i64(&self, sql: &str) -> Result<i64, CoreError> {
        let rows = self.fetch_all_read(sqlx::query(AssertSqlSafe(sql))).await?;
        let row = rows.into_iter().next().ok_or(CoreError::NotFound)?;

        if let Ok(Some(value)) = row.try_get::<Option<i64>, _>(0) {
            return Ok(value);
        }
        match row.try_get::<Option<String>, _>(0) {
            Ok(Some(text)) => text.trim().parse::<i64>().map_err(|_| {
                CoreError::InvalidInput(format!("column value `{text}` is not an integer"))
            }),
            Ok(None) => Err(CoreError::NotFound),
            Err(error) => Err(CoreError::Storage(error)),
        }
    }

    /// Register a project and provision its single `main` workspace in one transaction.
    ///
    /// `root_path` is expected to be canonical. A second registration of the same canonical
    /// directory — reached directly or through a symlink — is refused with
    /// [`CoreError::InvalidState`] so one directory never backs two projects.
    pub async fn create_project(
        &self,
        name: &str,
        root_path: &str,
        default_branch: &str,
    ) -> Result<Project, CoreError> {
        let timestamp = crate::now_ms();
        let project = Project {
            project_id: Uuid::now_v7().to_string(),
            name: name.to_string(),
            root_path: root_path.to_string(),
            default_branch: default_branch.to_string(),
            created_at: timestamp,
            updated_at: timestamp,
            auto_worktree: Some(false),
        };
        let workspace = Workspace {
            workspace_id: Uuid::now_v7().to_string(),
            project_id: project.project_id.clone(),
            kind: WorkspaceKind::Main,
            status: WorkspaceStatus::Active,
            branch_name: default_branch.to_string(),
            worktree_path: root_path.to_string(),
            created_at: timestamp,
            updated_at: timestamp,
            base_branch: None,
            merge_conflict: None,
            setup_gate: braid_protocol::domain::WorkspaceSetupGate::None,
        };

        let mut transaction = self.begin_write().await?;
        // Comparing canonical forms catches an alias registered through a symlink; one write
        // transaction also keeps two concurrent registrations from both passing the check.
        let stored_roots: Vec<String> = sqlx::query_scalar("SELECT root_path FROM proj_projects")
            .fetch_all(&mut *transaction)
            .await?;
        let canonical_root = Path::new(root_path);
        let duplicate = stored_roots.iter().any(|stored| {
            stored == root_path
                || std::fs::canonicalize(stored).is_ok_and(|path| path == canonical_root)
        });
        if duplicate {
            return Err(CoreError::InvalidState(format!(
                "a project is already registered at {root_path}"
            )));
        }
        sqlx::query(
            "INSERT INTO proj_projects \
             (project_id, name, root_path, default_branch, created_at, updated_at, auto_worktree) \
             VALUES (?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&project.project_id)
        .bind(&project.name)
        .bind(&project.root_path)
        .bind(&project.default_branch)
        .bind(project.created_at)
        .bind(project.updated_at)
        .bind(i64::from(project.auto_worktree.unwrap_or(false)))
        .execute(&mut *transaction)
        .await?;
        sqlx::query(
            "INSERT INTO proj_workspaces \
             (workspace_id, project_id, kind, status, branch_name, worktree_path, created_at, updated_at) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&workspace.workspace_id)
        .bind(&workspace.project_id)
        .bind(workspace.kind.as_str())
        .bind(workspace.status.as_str())
        .bind(&workspace.branch_name)
        .bind(&workspace.worktree_path)
        .bind(workspace.created_at)
        .bind(workspace.updated_at)
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;

        Ok(project)
    }

    /// Ensure the hidden "No Project" space exists and return it.
    ///
    /// The hidden root is always `<data dir>/loose`. A hidden project created before that root
    /// existed is re-pointed there without touching its workspaces, so old threads keep their
    /// original checkout while new threads receive their own folder beneath the same root.
    ///
    /// The space is idempotent: an existing hidden project is updated in place only when its root
    /// changed, and the root conflict is re-checked inside the write transaction so two concurrent
    /// ensures cannot both insert one.
    pub async fn ensure_no_project_space(&self) -> Result<Project, CoreError> {
        let root = no_project_root(&self.data_dir);
        ensure_private_dir(&root)?;
        let root = root.canonicalize()?;

        if let Some(existing) = self.get_no_project_space().await? {
            return self.adopt_no_project_root(existing, &root).await;
        }

        let root_path = root.to_string_lossy().to_string();
        let timestamp = crate::now_ms();
        let project = Project {
            project_id: NO_PROJECT_ID.to_string(),
            name: NO_PROJECT_NAME.to_string(),
            root_path: root_path.clone(),
            default_branch: "main".to_string(),
            created_at: timestamp,
            updated_at: timestamp,
            auto_worktree: Some(false),
        };

        let mut transaction = self.begin_write().await?;
        // Both the hidden row and the root conflict are re-read here so two concurrent ensures
        // cannot both pass the pre-check above.
        if let Some(existing) = no_project_in_tx(&mut transaction).await? {
            transaction.commit().await?;
            return self.adopt_no_project_root(existing, &root).await;
        }
        let stored_roots = registered_project_roots_except(&mut transaction, NO_PROJECT_ID).await?;
        if root_is_registered(&stored_roots, &root) {
            return Err(CoreError::InvalidState(format!(
                "a project is already registered at {root_path}"
            )));
        }
        sqlx::query(
            "INSERT INTO proj_projects \
             (project_id, name, root_path, default_branch, created_at, updated_at, auto_worktree, \
              hidden) VALUES (?, ?, ?, ?, ?, ?, 0, 1)",
        )
        .bind(&project.project_id)
        .bind(&project.name)
        .bind(&project.root_path)
        .bind(&project.default_branch)
        .bind(project.created_at)
        .bind(project.updated_at)
        .execute(&mut *transaction)
        .await?;
        sqlx::query(
            "INSERT INTO proj_workspaces \
             (workspace_id, project_id, kind, status, branch_name, worktree_path, created_at, \
              updated_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(Uuid::now_v7().to_string())
        .bind(&project.project_id)
        .bind(WorkspaceKind::Main.as_str())
        .bind(WorkspaceStatus::Active.as_str())
        .bind(&project.default_branch)
        .bind(&project.root_path)
        .bind(timestamp)
        .bind(timestamp)
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;

        Ok(project)
    }

    /// Point an existing hidden project at `root` while leaving every workspace untouched.
    ///
    /// Old No Project threads keep their original checkout path; only the project row moves. A
    /// visible project already registered at the new root refuses the move before any write.
    async fn adopt_no_project_root(
        &self,
        mut project: Project,
        root: &Path,
    ) -> Result<Project, CoreError> {
        let root_path = root.to_string_lossy().to_string();
        if project.root_path == root_path {
            return Ok(project);
        }
        let rows = self
            .fetch_all_read(
                sqlx::query("SELECT root_path FROM proj_projects WHERE project_id <> ?")
                    .bind(NO_PROJECT_ID),
            )
            .await?;
        let stored_roots: Vec<String> = rows
            .iter()
            .filter_map(|row| row.try_get("root_path").ok())
            .collect();
        if root_is_registered(&stored_roots, root) {
            return Err(CoreError::InvalidState(format!(
                "a project is already registered at {root_path}"
            )));
        }
        let timestamp = crate::now_ms();
        sqlx::query("UPDATE proj_projects SET root_path = ?, updated_at = ? WHERE project_id = ?")
            .bind(&root_path)
            .bind(timestamp)
            .bind(NO_PROJECT_ID)
            .execute(&self.write_pool)
            .await?;
        project.root_path = root_path;
        project.updated_at = timestamp;
        Ok(project)
    }

    /// The hidden "No Project" scratch space, when it has been ensured.
    pub async fn get_no_project_space(&self) -> Result<Option<Project>, CoreError> {
        let sql = format!("SELECT {PROJECT_COLUMNS} FROM proj_projects WHERE project_id = ?");
        let rows = self
            .fetch_all_read(sqlx::query(AssertSqlSafe(sql)).bind(NO_PROJECT_ID))
            .await?;
        rows.first().map(project_from_row).transpose()
    }

    /// List the workspaces of a project ordered by creation.
    pub async fn list_workspaces(&self, project_id: &str) -> Result<Vec<Workspace>, CoreError> {
        let sql = format!(
            "SELECT {WORKSPACE_COLUMNS} FROM proj_workspaces WHERE project_id = ? \
             ORDER BY created_at, workspace_id"
        );
        let rows = self
            .fetch_all_read(sqlx::query(AssertSqlSafe(sql)).bind(project_id))
            .await?;
        rows.iter().map(workspace_from_row).collect()
    }

    /// List every thread of one project including archived rows, used by the resource manager.
    pub async fn list_threads_for_resources(
        &self,
        project_id: &str,
    ) -> Result<Vec<Thread>, CoreError> {
        let sql = format!(
            "SELECT {THREAD_COLUMNS} FROM proj_threads WHERE project_id = ? \
             ORDER BY updated_at DESC, thread_id"
        );
        let rows = self
            .fetch_all_read(sqlx::query(AssertSqlSafe(sql)).bind(project_id))
            .await?;
        rows.iter().map(thread_from_row).collect()
    }

    /// Read the host-wide worktree cleanup rules; a missing row means disabled with seven days.
    pub async fn get_worktree_cleanup_rules(&self) -> Result<WorktreeCleanupRules, CoreError> {
        let row = sqlx::query(
            "SELECT enabled, idle_days, updated_at FROM host_worktree_cleanup_rules WHERE id = 1",
        )
        .fetch_optional(self.read_pool())
        .await?;
        match row {
            Some(row) => Ok(WorktreeCleanupRules {
                enabled: row.try_get::<i64, _>("enabled")? != 0,
                idle_days: row.try_get::<i64, _>("idle_days")?.max(1) as u32,
                updated_at: row.try_get("updated_at")?,
            }),
            None => Ok(WorktreeCleanupRules {
                enabled: false,
                idle_days: 7,
                updated_at: 0,
            }),
        }
    }

    /// Persist the host-wide worktree cleanup rules and return the stored row.
    pub async fn set_worktree_cleanup_rules(
        &self,
        enabled: bool,
        idle_days: u32,
        now: i64,
    ) -> Result<WorktreeCleanupRules, CoreError> {
        let idle = i64::from(idle_days.clamp(1, 3650));
        sqlx::query(
            "INSERT INTO host_worktree_cleanup_rules (id, enabled, idle_days, updated_at) \
             VALUES (1, ?, ?, ?) \
             ON CONFLICT(id) DO UPDATE SET enabled = excluded.enabled, \
             idle_days = excluded.idle_days, updated_at = excluded.updated_at",
        )
        .bind(if enabled { 1_i64 } else { 0_i64 })
        .bind(idle)
        .bind(now)
        .execute(self.write_pool())
        .await?;
        Ok(WorktreeCleanupRules {
            enabled,
            idle_days: idle as u32,
            updated_at: now,
        })
    }

    /// Read the host-wide archived-session cleanup rules; a missing row means enabled with thirty days.
    pub async fn get_archived_session_cleanup_rules(
        &self,
    ) -> Result<ArchivedSessionCleanupRules, CoreError> {
        let row = sqlx::query(
            "SELECT enabled, retention_days, updated_at FROM host_archived_session_cleanup_rules WHERE id = 1",
        )
        .fetch_optional(self.read_pool())
        .await?;
        match row {
            Some(row) => Ok(ArchivedSessionCleanupRules {
                enabled: row.try_get::<i64, _>("enabled")? != 0,
                retention_days: row.try_get::<i64, _>("retention_days")?.max(1) as u32,
                updated_at: row.try_get("updated_at")?,
            }),
            None => Ok(ArchivedSessionCleanupRules {
                enabled: true,
                retention_days: 30,
                updated_at: 0,
            }),
        }
    }

    /// Persist the host-wide archived-session cleanup rules and return the stored row.
    pub async fn set_archived_session_cleanup_rules(
        &self,
        enabled: bool,
        retention_days: u32,
        updated_at: i64,
    ) -> Result<ArchivedSessionCleanupRules, CoreError> {
        let retention = i64::from(retention_days.clamp(1, 3650));
        sqlx::query(
            "INSERT INTO host_archived_session_cleanup_rules (id, enabled, retention_days, updated_at) \
             VALUES (1, ?, ?, ?) \
             ON CONFLICT(id) DO UPDATE SET enabled = excluded.enabled, \
             retention_days = excluded.retention_days, updated_at = excluded.updated_at",
        )
        .bind(if enabled { 1_i64 } else { 0_i64 })
        .bind(retention)
        .bind(updated_at)
        .execute(self.write_pool())
        .await?;
        Ok(ArchivedSessionCleanupRules {
            enabled,
            retention_days: retention as u32,
            updated_at,
        })
    }

    /// Every isolated checkout the host still owns, ordered by creation.
    ///
    /// Startup re-locking reads this once: a cleaned workspace has no directory to protect and a
    /// shared main workspace is the project root rather than a managed checkout.
    pub async fn list_active_worktree_workspaces(&self) -> Result<Vec<Workspace>, CoreError> {
        let sql = format!(
            "SELECT {WORKSPACE_COLUMNS} FROM proj_workspaces \
             WHERE kind = 'worktree' AND status = 'active' ORDER BY created_at, workspace_id"
        );
        let rows = self.fetch_all_read(sqlx::query(AssertSqlSafe(sql))).await?;
        rows.iter().map(workspace_from_row).collect()
    }

    /// Delete command receipts older than the configured TTL and return how many were removed.
    pub async fn purge_expired_receipts(&self, now_ms: i64) -> Result<u64, CoreError> {
        let cutoff = now_ms.saturating_sub(self.config.receipt_ttl.as_millis() as i64);
        let result = sqlx::query("DELETE FROM command_receipts WHERE accepted_at < ?")
            .bind(cutoff)
            .execute(&self.write_pool)
            .await?;
        Ok(result.rows_affected())
    }

    /// Run `PRAGMA wal_checkpoint(PASSIVE)` on the writer pool.
    ///
    /// The checkpoint returns a status row, so it is fetched rather than executed.
    pub async fn wal_checkpoint_passive(&self) -> Result<(), CoreError> {
        sqlx::query("PRAGMA wal_checkpoint(PASSIVE)")
            .fetch_all(&self.write_pool)
            .await?;
        Ok(())
    }

    /// Checkpoint the WAL, prune expired receipts and historical events, then collect orphaned
    /// attachments, stale blob staging files and unreferenced blobs.
    ///
    /// An attachment row is collectable when it lost its thread binding or is older than 24 hours
    /// and no queued or completed user message refers to it. A blob file is deleted only when it
    /// is outside the grace window and no persisted row still addresses its digest.
    pub async fn maintenance(&self) -> Result<MaintenanceReport, CoreError> {
        self.maintenance_with_event_retention_days(DEFAULT_EVENTS_RETENTION_DAYS)
            .await
    }

    /// Run maintenance with an explicit age for the historical non-activity event tier.
    ///
    /// `events_retention_days == 0` disables that tier; streaming-noise cleanup keeps its fixed
    /// seven-day window. This is the parameter hook for the host's `events_retention_days`.
    pub async fn maintenance_with_event_retention_days(
        &self,
        events_retention_days: u64,
    ) -> Result<MaintenanceReport, CoreError> {
        self.wal_checkpoint_passive().await?;
        let now_ms = crate::now_ms();
        let receipts_purged = self.purge_expired_receipts(now_ms).await?;
        let mut streaming_events_purged = 0u64;
        for _ in 0..MAINTENANCE_PRUNE_MAX_ROUNDS {
            let purged = self
                .prune_old_streaming_events(now_ms, STREAMING_EVENT_MAX_AGE_DAYS)
                .await?;
            streaming_events_purged += purged;
            if purged < EVENT_PRUNE_LIMIT as u64 {
                break;
            }
        }
        let mut events_purged = 0u64;
        for _ in 0..MAINTENANCE_PRUNE_MAX_ROUNDS {
            let purged = self.prune_old_events(now_ms, events_retention_days).await?;
            events_purged += purged;
            if purged < EVENT_PRUNE_LIMIT as u64 {
                break;
            }
        }
        let mut subagent_items_purged = 0u64;
        for _ in 0..MAINTENANCE_PRUNE_MAX_ROUNDS {
            let purged = self
                .prune_old_subagent_reasoning(SUBAGENT_REASONING_ITEM_CAP)
                .await?;
            subagent_items_purged += purged;
            if purged < SUBAGENT_ITEM_PRUNE_LIMIT as u64 {
                break;
            }
        }
        let attachments_purged = self.purge_orphan_attachments(now_ms).await?;
        let blobs_purged = self.purge_unreferenced_blobs().await?;
        let temp_files_purged = self
            .blob_store()
            .purge_stale_temp_files(BLOB_TEMP_GRACE_MS)?;
        Ok(MaintenanceReport {
            receipts_purged,
            checkpoint_ran: true,
            attachments_purged,
            blobs_purged,
            temp_files_purged,
            streaming_events_purged,
            events_purged,
            subagent_items_purged,
        })
    }

    /// Delete old streaming-noise events of threads that are not actively running.
    ///
    /// Only `subagent_delta` and `tool_progress` rows older than `max_age_days` are collectable,
    /// and only when their thread is not in an active run: a live run keeps its deltas because
    /// hot-state resume and the open subscription may still read them. One call deletes at most
    /// [`EVENT_PRUNE_LIMIT`] rows so maintenance cannot hold the single writer for long.
    ///
    /// `proj_threads.last_event_seq` is never touched. Pruning leaves seq gaps, and the watermark
    /// stays a monotonic resume cursor rather than a row count.
    pub async fn prune_old_streaming_events(
        &self,
        now_ms: i64,
        max_age_days: u64,
    ) -> Result<u64, CoreError> {
        let max_age_ms = (max_age_days as i64).saturating_mul(DAY_MS);
        let cutoff = now_ms.saturating_sub(max_age_ms);
        self.prune_events(
            "DELETE FROM events WHERE seq IN (\
                 SELECT e.seq FROM events e \
                 JOIN proj_threads t ON e.stream_id = 'thread:' || t.thread_id \
                 WHERE e.event_type IN ('subagent_delta', 'tool_progress') \
                   AND e.created_at < ? \
                   AND t.status NOT IN ('working', 'running', 'waiting_approval', 'preparing') \
                 ORDER BY e.seq LIMIT ?\
             ) RETURNING seq",
            cutoff,
        )
        .await
    }

    /// Delete historical non-activity events of threads that are not actively running.
    ///
    /// `activity` rows are permanently retained so historical session boundary cards never vanish.
    /// Every other event type older than `retention_days` on an idle thread is collectable,
    /// batched to at most [`EVENT_PRUNE_LIMIT`] rows per pass. Passing `0` disables this tier.
    pub async fn prune_old_events(
        &self,
        now_ms: i64,
        retention_days: u64,
    ) -> Result<u64, CoreError> {
        if retention_days == 0 {
            return Ok(0);
        }
        let max_age_ms = (retention_days as i64).saturating_mul(DAY_MS);
        let cutoff = now_ms.saturating_sub(max_age_ms);
        self.prune_events(
            "DELETE FROM events WHERE seq IN (\
                 SELECT e.seq FROM events e \
                 JOIN proj_threads t ON e.stream_id = 'thread:' || t.thread_id \
                 WHERE e.event_type != 'activity' \
                   AND e.created_at < ? \
                   AND t.status NOT IN ('working', 'running', 'waiting_approval', 'preparing') \
                 ORDER BY e.seq LIMIT ?\
             ) RETURNING seq",
            cutoff,
        )
        .await
    }

    /// Delete the oldest reasoning items beyond `reasoning_item_cap` of terminal subagent runs.
    ///
    /// Only `kind = 'reasoning'` rows of `completed`, `failed` or `cancelled` runs are collectable;
    /// active runs and `tool`, `message` and `user` items are never touched. One call deletes at
    /// most [`SUBAGENT_ITEM_PRUNE_LIMIT`] rows. Passing a cap of `0` disables this cleanup.
    pub async fn prune_old_subagent_reasoning(
        &self,
        reasoning_item_cap: i64,
    ) -> Result<u64, CoreError> {
        if reasoning_item_cap <= 0 {
            return Ok(0);
        }
        let mut transaction = self.begin_write().await?;
        let rows = sqlx::query(
            "DELETE FROM proj_subagent_items WHERE item_id IN (\
                 SELECT item_id FROM (\
                     SELECT i.item_id AS item_id, \
                            ROW_NUMBER() OVER (\
                                PARTITION BY i.subagent_id \
                                ORDER BY i.ordinal DESC, i.sequence DESC, i.item_id DESC\
                            ) AS rank \
                     FROM proj_subagent_items i \
                     JOIN proj_subagents s ON s.subagent_id = i.subagent_id \
                     WHERE i.kind = 'reasoning' \
                       AND s.status IN ('completed', 'failed', 'cancelled')\
                 ) \
                 WHERE rank > ? \
                 ORDER BY item_id \
                 LIMIT ?\
             ) RETURNING item_id",
        )
        .bind(reasoning_item_cap)
        .bind(SUBAGENT_ITEM_PRUNE_LIMIT)
        .fetch_all(&mut *transaction)
        .await?;
        transaction.commit().await?;
        Ok(rows.len() as u64)
    }

    /// Run one batched event deletion and advance the durable retention floor atomically.
    ///
    /// The floor is stored as `min_retained_seq` in `maintenance_state`: every sequence below it
    /// may have been pruned, so a cursor older than the floor must resynchronise from a snapshot.
    async fn prune_events(&self, sql: &'static str, cutoff: i64) -> Result<u64, CoreError> {
        let mut transaction = self.begin_write().await?;
        let rows = sqlx::query(sql)
            .bind(cutoff)
            .bind(EVENT_PRUNE_LIMIT)
            .fetch_all(&mut *transaction)
            .await?;
        if rows.is_empty() {
            transaction.commit().await?;
            return Ok(0);
        }
        let mut max_deleted_seq = 0i64;
        for row in &rows {
            max_deleted_seq = max_deleted_seq.max(row.try_get::<i64, _>(0)?);
        }
        let floor = max_deleted_seq.saturating_add(1);
        sqlx::query(
            "INSERT INTO maintenance_state (key, value) VALUES ('min_retained_seq', ?) \
             ON CONFLICT(key) DO UPDATE SET value = MAX(value, excluded.value)",
        )
        .bind(floor)
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        Ok(rows.len() as u64)
    }

    /// Lowest event sequence below which this database may have pruned events.
    ///
    /// `0` means no event retention pass has deleted a row yet.
    pub async fn min_retained_seq(&self) -> Result<i64, CoreError> {
        let rows = self
            .fetch_all_read(sqlx::query(
                "SELECT value FROM maintenance_state WHERE key = 'min_retained_seq'",
            ))
            .await?;
        match rows.first() {
            Some(row) => Ok(row.try_get::<i64, _>("value")?),
            None => Ok(0),
        }
    }

    /// Delete attachment rows that no user message still refers to and that are orphaned.
    async fn purge_orphan_attachments(&self, now_ms: i64) -> Result<u64, CoreError> {
        let cutoff = now_ms.saturating_sub(ATTACHMENT_ORPHAN_AGE_MS);
        let rows = self
            .fetch_all_read(
                sqlx::query(
                    "SELECT attachment_id, thread_id, created_at FROM attachments \
                     WHERE thread_id IS NULL OR created_at <= ?",
                )
                .bind(cutoff),
            )
            .await?;
        if rows.is_empty() {
            return Ok(0);
        }
        let referenced = self.referenced_attachment_ids().await?;

        let mut purge = Vec::new();
        for row in &rows {
            let attachment_id: String = row.try_get("attachment_id")?;
            let thread_id: Option<String> = row.try_get("thread_id")?;
            let created_at: i64 = row.try_get("created_at")?;
            let orphaned = thread_id.is_none();
            let stale = created_at <= cutoff && !referenced.contains(&attachment_id);
            if orphaned || stale {
                purge.push(attachment_id);
            }
        }
        if purge.is_empty() {
            return Ok(0);
        }

        let mut transaction = self.begin_write().await?;
        for attachment_id in &purge {
            sqlx::query("DELETE FROM attachments WHERE attachment_id = ?")
                .bind(attachment_id)
                .execute(&mut *transaction)
                .await?;
        }
        transaction.commit().await?;
        Ok(purge.len() as u64)
    }

    /// Attachment identifiers still named by a persisted user message.
    async fn referenced_attachment_ids(&self) -> Result<HashSet<String>, CoreError> {
        let rows = self
            .fetch_all_read(sqlx::query(
                "SELECT user_message_json FROM proj_turns \
                 WHERE user_message_json LIKE '%\"attachments\":[\"%'",
            ))
            .await?;
        let mut referenced = HashSet::new();
        for row in &rows {
            let raw: String = row.try_get("user_message_json")?;
            let Ok(message) = serde_json::from_str::<UserMessage>(&raw) else {
                continue;
            };
            referenced.extend(message.attachments);
        }
        Ok(referenced)
    }

    /// Delete blob files whose digest no attachment row, no persisted assistant answer, no
    /// persisted tool-call output and no background task output addresses.
    ///
    /// References are scanned from attachment rows, turns (assistant answer, tool calls and item
    /// timeline JSON), background tasks and subagent items. A freshly written blob inside the
    /// unconditional grace window is always kept even when nothing references it yet, so an
    /// upload or spill that has not committed its referencing row can never be collected.
    async fn purge_unreferenced_blobs(&self) -> Result<u64, CoreError> {
        let blob_store = self.blob_store();
        let digests = blob_store.digests()?;
        if digests.is_empty() {
            return Ok(0);
        }

        let attachments = self
            .fetch_all_read(sqlx::query("SELECT DISTINCT sha256 FROM attachments"))
            .await?;
        let mut referenced: HashSet<String> = HashSet::new();
        for row in &attachments {
            referenced.insert(row.try_get::<String, _>("sha256")?);
        }
        let answers = self
            .fetch_all_read(sqlx::query(
                "SELECT DISTINCT assistant_blob_sha256 FROM proj_turns \
                 WHERE assistant_blob_sha256 IS NOT NULL",
            ))
            .await?;
        for row in &answers {
            referenced.insert(row.try_get::<String, _>("assistant_blob_sha256")?);
        }
        let background_outputs = self
            .fetch_all_read(sqlx::query(
                "SELECT DISTINCT output_blob_sha256 FROM proj_background_tasks \
                 WHERE output_blob_sha256 IS NOT NULL",
            ))
            .await?;
        for row in &background_outputs {
            referenced.insert(row.try_get::<String, _>("output_blob_sha256")?);
        }
        let tool_calls = self
            .fetch_all_read(sqlx::query(
                "SELECT tool_calls_json FROM proj_turns WHERE tool_calls_json != '[]'",
            ))
            .await?;
        for row in &tool_calls {
            let raw: String = row.try_get("tool_calls_json")?;
            let Ok(calls) = serde_json::from_str::<Vec<ToolCallProgress>>(&raw) else {
                continue;
            };
            referenced.extend(calls.into_iter().filter_map(|call| call.blob_sha256));
        }
        let items = self
            .fetch_all_read(sqlx::query(
                "SELECT items_json FROM proj_turns WHERE items_json != '[]'",
            ))
            .await?;
        for row in &items {
            let raw: String = row.try_get("items_json")?;
            collect_blob_sha256_values_from_json(&raw, &mut referenced);
        }
        let background_tasks = self
            .fetch_all_read(sqlx::query(
                "SELECT DISTINCT output_blob_sha256 FROM proj_background_tasks \
                 WHERE output_blob_sha256 IS NOT NULL",
            ))
            .await?;
        for row in &background_tasks {
            referenced.insert(row.try_get::<String, _>("output_blob_sha256")?);
        }
        let subagent_items = self
            .fetch_all_read(sqlx::query(
                "SELECT DISTINCT blob_sha256 FROM proj_subagent_items \
                 WHERE blob_sha256 IS NOT NULL",
            ))
            .await?;
        for row in &subagent_items {
            referenced.insert(row.try_get::<String, _>("blob_sha256")?);
        }
        let browser_snapshots = self
            .fetch_all_read(sqlx::query(
                "SELECT DISTINCT screenshot_blob_sha256 FROM browser_snapshots \
                 WHERE screenshot_blob_sha256 IS NOT NULL",
            ))
            .await?;
        for row in &browser_snapshots {
            referenced.insert(row.try_get::<String, _>("screenshot_blob_sha256")?);
        }
        let browser_actions = self
            .fetch_all_read(sqlx::query(
                "SELECT host_facts_json FROM browser_actions \
                 WHERE host_facts_json LIKE '%screenshot_blob_sha256%'",
            ))
            .await?;
        for row in &browser_actions {
            let raw: String = row.try_get("host_facts_json")?;
            collect_browser_screenshot_sha256s_from_json(&raw, &mut referenced);
        }
        let browser_subagent_steps = self
            .fetch_all_read(sqlx::query(
                "SELECT DISTINCT screenshot_blob_sha256 FROM browser_subagent_steps \
                 WHERE screenshot_blob_sha256 IS NOT NULL",
            ))
            .await?;
        for row in &browser_subagent_steps {
            referenced.insert(row.try_get::<String, _>("screenshot_blob_sha256")?);
        }
        let browser_subagent_runs = self
            .fetch_all_read(sqlx::query(
                "SELECT screenshot_blobs_json, host_facts_json FROM browser_subagent_runs \
                 WHERE screenshot_blobs_json != '[]' \
                 OR host_facts_json LIKE '%screenshot_blob_sha256%'",
            ))
            .await?;
        for row in &browser_subagent_runs {
            let blobs_json: String = row.try_get("screenshot_blobs_json")?;
            if let Ok(digests) = serde_json::from_str::<Vec<String>>(&blobs_json) {
                referenced.extend(digests);
            }
            let facts_json: String = row.try_get("host_facts_json")?;
            collect_browser_screenshot_sha256s_from_json(&facts_json, &mut referenced);
        }

        let mut deleted = 0u64;
        for digest in digests {
            if referenced.contains(&digest) {
                continue;
            }
            let Ok(path) = blob_store.path_for(&digest) else {
                continue;
            };
            if blob_modified_within(&path, BLOB_SPILL_GRACE_MS) {
                continue;
            }
            if blob_store.remove(&digest).await? {
                deleted += 1;
            }
        }
        Ok(deleted)
    }

    /// List every registered project ordered by creation, then by identifier.
    ///
    /// The hidden "No Project" scratch space is excluded; it stays directly readable through
    /// [`Storage::get_project`] so existence checks and thread listings keep working.
    pub async fn list_projects(&self) -> Result<Vec<Project>, CoreError> {
        let sql = format!(
            "SELECT {PROJECT_COLUMNS} FROM proj_projects WHERE hidden = 0 \
             ORDER BY created_at, project_id"
        );
        let rows = self.fetch_all_read(sqlx::query(AssertSqlSafe(sql))).await?;
        rows.iter().map(project_from_row).collect()
    }

    /// Look up one project by identifier.
    pub async fn get_project(&self, project_id: &str) -> Result<Option<Project>, CoreError> {
        let sql = format!("SELECT {PROJECT_COLUMNS} FROM proj_projects WHERE project_id = ?");
        let rows = self
            .fetch_all_read(sqlx::query(AssertSqlSafe(sql)).bind(project_id))
            .await?;
        rows.first().map(project_from_row).transpose()
    }

    /// Look up one cached forge analysis by project, kind and forge number.
    pub async fn get_forge_analysis(
        &self,
        project_id: &str,
        kind: &str,
        number: i64,
    ) -> Result<Option<ForgeAnalysisRecord>, CoreError> {
        let sql = format!(
            "SELECT {FORGE_ANALYSIS_COLUMNS} FROM forge_analyses \
             WHERE project_id = ? AND kind = ? AND number = ?"
        );
        let rows = self
            .fetch_all_read(
                sqlx::query(AssertSqlSafe(sql))
                    .bind(project_id)
                    .bind(kind)
                    .bind(number),
            )
            .await?;
        rows.first().map(forge_analysis_from_row).transpose()
    }

    /// Insert or replace one cached forge analysis result.
    ///
    /// The row keeps its original `created_at`; a refreshed result replaces the fingerprint,
    /// serialized result, provider and `updated_at`.
    pub async fn upsert_forge_analysis(
        &self,
        record: &ForgeAnalysisRecord,
    ) -> Result<(), CoreError> {
        crate::metrics::global().record_persist_tx();
        sqlx::query(
            "INSERT INTO forge_analyses \
             (project_id, kind, number, fingerprint, result_json, provider_id, created_at, \
              updated_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?) \
             ON CONFLICT(project_id, kind, number) DO UPDATE SET \
             fingerprint = excluded.fingerprint, \
             result_json = excluded.result_json, \
             provider_id = excluded.provider_id, \
             updated_at = excluded.updated_at",
        )
        .bind(&record.project_id)
        .bind(&record.kind)
        .bind(record.number)
        .bind(&record.fingerprint)
        .bind(&record.result_json)
        .bind(&record.provider_id)
        .bind(record.created_at)
        .bind(record.updated_at)
        .execute(&self.write_pool)
        .await?;
        Ok(())
    }

    /// List the threads of a project, most recently updated first.
    ///
    /// Archived threads are an explicit separate listing, so an ordinary project listing never
    /// returns them; [`Storage::get_thread`] still reads one directly.
    pub async fn list_threads(&self, project_id: &str) -> Result<Vec<Thread>, CoreError> {
        let sql = format!(
            "SELECT {THREAD_COLUMNS} FROM proj_threads WHERE project_id = ? \
             AND archived_at IS NULL ORDER BY updated_at DESC, thread_id"
        );
        let rows = self
            .fetch_all_read(sqlx::query(AssertSqlSafe(sql)).bind(project_id))
            .await?;
        rows.iter().map(thread_from_row).collect()
    }

    /// List the most recently updated threads across every project, newest first.
    ///
    /// The bound is caller-supplied and read exactly as given, so the route exposing this listing
    /// owns the request limit. Ties fall back to the identifier to keep the order stable. Archived
    /// threads are excluded, matching the project listing.
    pub async fn list_recent_threads(&self, limit: i64) -> Result<Vec<Thread>, CoreError> {
        let sql = format!(
            "SELECT {THREAD_COLUMNS} FROM proj_threads WHERE archived_at IS NULL \
             ORDER BY updated_at DESC, thread_id LIMIT ?"
        );
        let rows = self
            .fetch_all_read(sqlx::query(AssertSqlSafe(sql)).bind(limit))
            .await?;
        rows.iter().map(thread_from_row).collect()
    }

    /// List every archived thread, most recently archived first.
    pub async fn list_archived_threads(&self) -> Result<Vec<Thread>, CoreError> {
        let sql = format!(
            "SELECT {THREAD_COLUMNS} FROM proj_threads WHERE archived_at IS NOT NULL \
             ORDER BY archived_at DESC, thread_id"
        );
        let rows = self.fetch_all_read(sqlx::query(AssertSqlSafe(sql))).await?;
        rows.iter().map(thread_from_row).collect()
    }

    /// Search titles and stored turn text across every project, title matches first.
    ///
    /// Archived and hidden-project threads are included because search is how an operator reaches
    /// them. The query is trimmed, wildcard characters are matched literally and the result count is
    /// clamped, so a caller can neither scan without a bound nor turn `%` into a full-table match.
    pub async fn search_threads(
        &self,
        query: &str,
        project_ids: &[String],
        limit: i64,
    ) -> Result<ThreadSearchResponse, CoreError> {
        let trimmed = query.trim();
        if trimmed.is_empty() {
            return Ok(ThreadSearchResponse::default());
        }
        let pattern = format!("%{}%", escape_like(trimmed));
        let limit = limit.clamp(1, 50);
        let mut sql = String::from(
            "SELECT thread_id, project_id, title, archived_at, updated_at, \
             CASE WHEN title LIKE ? ESCAPE '\\' THEN 1 ELSE 0 END AS title_match \
             FROM proj_threads WHERE (title LIKE ? ESCAPE '\\' \
             OR EXISTS (SELECT 1 FROM proj_turns \
                        WHERE proj_turns.thread_id = proj_threads.thread_id \
                        AND (json_extract(user_message_json, '$.text') LIKE ? ESCAPE '\\' \
                             OR assistant_message LIKE ? ESCAPE '\\')))",
        );
        if !project_ids.is_empty() {
            let placeholders = vec!["?"; project_ids.len()].join(", ");
            sql.push_str(&format!(" AND project_id IN ({placeholders})"));
        }
        sql.push_str(" ORDER BY title_match DESC, updated_at DESC, thread_id LIMIT ?");
        let mut query = sqlx::query(AssertSqlSafe(sql))
            .bind(pattern.clone())
            .bind(pattern.clone())
            .bind(pattern.clone())
            .bind(pattern);
        for project_id in project_ids {
            query = query.bind(project_id.clone());
        }
        let rows = self.fetch_all_read(query.bind(limit)).await?;
        let mut results = Vec::with_capacity(rows.len());
        for row in &rows {
            let match_kind = if row.try_get::<i64, _>("title_match")? > 0 {
                ThreadMatchKind::Title
            } else {
                ThreadMatchKind::Message
            };
            results.push(ThreadSearchResult {
                thread_id: row.try_get("thread_id")?,
                project_id: row.try_get("project_id")?,
                title: row.try_get("title")?,
                match_kind,
                archived_at: row.try_get("archived_at")?,
                updated_at: row.try_get("updated_at")?,
            });
        }
        Ok(ThreadSearchResponse { results })
    }

    /// Aggregate turn usage over the trailing `days` local calendar days, clamped to 1..=365.
    ///
    /// Tokens sum across every stored Main Session turn and every Agent Team worker (from its
    /// cumulative `total_usage_json`) whose local calendar day falls inside the period, including
    /// today. A cost is reported only when every included record reports a finite one, so a mixed
    /// group omits cost instead of exposing a partial total; `cost` carries the reported-cost sum,
    /// the count of records that reported one (including a zero cost) and the count of records that
    /// omitted one. Daily buckets cover every local calendar day of the period and weekly buckets
    /// every Monday-start week touching it. Missing usage rows contribute no tokens.
    pub async fn usage_summary(&self, days: i64) -> Result<UsageSummary, CoreError> {
        let days = days.clamp(1, 365);
        let keys = self
            .fetch_all_read(
                sqlx::query(
                    "SELECT date('now', 'localtime', ?) AS start_key, \
                     date('now', 'localtime') AS today_key",
                )
                .bind(format!("-{} days", days - 1)),
            )
            .await?;
        let key_row = keys
            .first()
            .ok_or_else(|| CoreError::Internal("usage period query returned no row".to_owned()))?;
        let start_key: String = key_row.try_get("start_key")?;
        let today_key: String = key_row.try_get("today_key")?;
        let start_days = parse_date_key(&start_key).ok_or_else(|| {
            CoreError::Internal(format!("invalid usage start date key: {start_key}"))
        })?;
        let today_days = parse_date_key(&today_key).ok_or_else(|| {
            CoreError::Internal(format!("invalid usage end date key: {today_key}"))
        })?;
        let cutoff = crate::now_ms() - (days + 2) * DAY_MS;
        let rows = self
            .fetch_all_read(
                sqlx::query(
                    "SELECT t.provider, t.model, th.project_id, t.usage_json, \
                     date(t.created_at / 1000, 'unixepoch', 'localtime') AS day_key \
                     FROM proj_turns t JOIN proj_threads th ON th.thread_id = t.thread_id \
                     WHERE t.created_at >= ? \
                     AND date(t.created_at / 1000, 'unixepoch', 'localtime') >= ? \
                     AND date(t.created_at / 1000, 'unixepoch', 'localtime') <= ?",
                )
                .bind(cutoff)
                .bind(&start_key)
                .bind(&today_key),
            )
            .await?;
        let worker_rows = self
            .fetch_all_read(
                sqlx::query(
                    "SELECT w.provider, w.model, w.agent_id, th.project_id, w.total_usage_json, \
                     date(w.created_at / 1000, 'unixepoch', 'localtime') AS day_key \
                     FROM proj_agent_team_workers w \
                     JOIN proj_threads th ON th.thread_id = w.parent_thread_id \
                     WHERE w.created_at >= ? \
                     AND date(w.created_at / 1000, 'unixepoch', 'localtime') >= ? \
                     AND date(w.created_at / 1000, 'unixepoch', 'localtime') <= ?",
                )
                .bind(cutoff)
                .bind(&start_key)
                .bind(&today_key),
            )
            .await?;
        let mut totals = UsageAccumulator::default();
        let mut main_source = UsageAccumulator::default();
        let mut agent_source = UsageAccumulator::default();
        let mut main_seen = false;
        let mut agent_seen = false;
        let mut by_agent = BTreeMap::<String, UsageAccumulator>::new();
        let mut providers = BTreeMap::<String, UsageAccumulator>::new();
        let mut models = BTreeMap::<String, UsageAccumulator>::new();
        let mut projects = BTreeMap::<String, UsageAccumulator>::new();
        let mut daily = BTreeMap::<String, UsageAccumulator>::new();
        let mut weekly = BTreeMap::<String, UsageAccumulator>::new();
        for row in &rows {
            let usage = match row.try_get::<Option<String>, _>("usage_json")? {
                Some(raw) => serde_json::from_str::<Option<TurnUsage>>(&raw)?,
                None => None,
            };
            let provider: String = row.try_get("provider")?;
            let model: String = row.try_get("model")?;
            let project_id: String = row.try_get("project_id")?;
            let day_key: String = row.try_get("day_key")?;
            let week_key = monday_key(&day_key)
                .ok_or_else(|| CoreError::Internal(format!("invalid usage day key: {day_key}")))?;
            totals.add(usage.as_ref());
            main_seen = true;
            main_source.add(usage.as_ref());
            by_agent
                .entry("main_session".to_owned())
                .or_default()
                .add(usage.as_ref());
            providers.entry(provider).or_default().add(usage.as_ref());
            models.entry(model).or_default().add(usage.as_ref());
            projects.entry(project_id).or_default().add(usage.as_ref());
            daily.entry(day_key).or_default().add(usage.as_ref());
            weekly.entry(week_key).or_default().add(usage.as_ref());
        }
        for row in &worker_rows {
            let usage = match row.try_get::<Option<String>, _>("total_usage_json")? {
                Some(raw) if !raw.trim().is_empty() => {
                    serde_json::from_str::<Option<TurnUsage>>(&raw)?
                }
                _ => None,
            };
            let provider: String = row.try_get("provider")?;
            let model: String = row.try_get("model")?;
            let project_id: String = row.try_get("project_id")?;
            let day_key: String = row.try_get("day_key")?;
            let week_key = monday_key(&day_key)
                .ok_or_else(|| CoreError::Internal(format!("invalid usage day key: {day_key}")))?;
            let agent_key = row
                .try_get::<Option<String>, _>("agent_id")?
                .map(|value| value.trim().to_owned())
                .filter(|value| !value.is_empty())
                .unwrap_or_else(|| "unknown".to_owned());
            totals.add(usage.as_ref());
            agent_seen = true;
            agent_source.add(usage.as_ref());
            by_agent.entry(agent_key).or_default().add(usage.as_ref());
            providers.entry(provider).or_default().add(usage.as_ref());
            models.entry(model).or_default().add(usage.as_ref());
            projects.entry(project_id).or_default().add(usage.as_ref());
            daily.entry(day_key).or_default().add(usage.as_ref());
            weekly.entry(week_key).or_default().add(usage.as_ref());
        }
        let mut daily_buckets = Vec::with_capacity(days as usize);
        for day in start_days..=today_days {
            let key = date_key(day);
            let accumulator = daily.remove(&key).unwrap_or_default();
            daily_buckets.push(accumulator.finish_bucket(&key));
        }
        let mut weekly_buckets = Vec::new();
        let mut monday = monday_of_day(start_days);
        let end_monday = monday_of_day(today_days);
        while monday <= end_monday {
            let key = date_key(monday);
            let accumulator = weekly.remove(&key).unwrap_or_default();
            weekly_buckets.push(accumulator.finish_bucket(&key));
            monday += 7;
        }
        let mut sources = Vec::new();
        if main_seen {
            sources.push(UsageSourceUsage {
                source: UsageSource::MainSession,
                usage: main_source.finish(),
                cost: main_source.cost(),
            });
        }
        if agent_seen {
            sources.push(UsageSourceUsage {
                source: UsageSource::AgentTeam,
                usage: agent_source.finish(),
                cost: agent_source.cost(),
            });
        }
        Ok(UsageSummary {
            days,
            totals: totals.finish(),
            sources,
            by_agent: usage_groups(by_agent),
            providers: usage_groups(providers),
            models: usage_groups(models),
            projects: usage_groups(projects),
            cost: totals.cost(),
            daily: daily_buckets,
            weekly: weekly_buckets,
        })
    }

    /// Mark a thread archived and return its refreshed projection.
    ///
    /// Archiving stamps `archived_at` with the current time and refreshes `updated_at`, so the
    /// archive listing sorts by when the operator archived it. Re-archiving keeps working and
    /// simply reports the new stamp.
    pub async fn archive_thread(&self, thread_id: &str) -> Result<Thread, CoreError> {
        let now = crate::now_ms();
        let affected = sqlx::query(
            "UPDATE proj_threads SET archived_at = ?, updated_at = ? WHERE thread_id = ?",
        )
        .bind(now)
        .bind(now)
        .bind(thread_id)
        .execute(&self.write_pool)
        .await?
        .rows_affected();
        if affected == 0 {
            return Err(CoreError::NotFound);
        }
        self.get_thread(thread_id).await?.ok_or(CoreError::NotFound)
    }

    /// Clear a thread's archive marker and return its refreshed projection.
    pub async fn unarchive_thread(&self, thread_id: &str) -> Result<Thread, CoreError> {
        let now = crate::now_ms();
        let affected = sqlx::query(
            "UPDATE proj_threads SET archived_at = NULL, updated_at = ? WHERE thread_id = ?",
        )
        .bind(now)
        .bind(thread_id)
        .execute(&self.write_pool)
        .await?
        .rows_affected();
        if affected == 0 {
            return Err(CoreError::NotFound);
        }
        self.get_thread(thread_id).await?.ok_or(CoreError::NotFound)
    }

    /// Permanently remove a thread and every row that belongs to it.
    ///
    /// One transaction deletes the thread's turns (queued turns included), approvals, checkpoints
    /// and pull-request rows before the thread row itself. Project, workspace and on-disk state are
    /// never touched: deleting a conversation must not remove the checkout it ran in. Attachment
    /// metadata rows are left in place with their thread reference intact; the ordinary
    /// maintenance age-cutoff purge collects them once they are stale and no remaining user message
    /// refers to them, after which ordinary blob maintenance drops any unreferenced blob file.
    pub async fn delete_thread(&self, thread_id: &str) -> Result<(), CoreError> {
        let mut transaction = self.begin_write().await?;
        for statement in [
            "DELETE FROM proj_approvals WHERE thread_id = ?",
            "DELETE FROM proj_subagent_items WHERE subagent_id IN \
             (SELECT subagent_id FROM proj_subagents WHERE thread_id = ?)",
            "DELETE FROM proj_subagents WHERE thread_id = ?",
            "DELETE FROM proj_background_tasks WHERE thread_id = ?",
            "DELETE FROM proj_turns WHERE thread_id = ?",
            "DELETE FROM checkpoints WHERE thread_id = ?",
            "DELETE FROM proj_pull_requests WHERE thread_id = ?",
        ] {
            sqlx::query(statement)
                .bind(thread_id)
                .execute(&mut *transaction)
                .await?;
        }
        let affected = sqlx::query("DELETE FROM proj_threads WHERE thread_id = ?")
            .bind(thread_id)
            .execute(&mut *transaction)
            .await?
            .rows_affected();
        if affected == 0 {
            return Err(CoreError::NotFound);
        }
        transaction.commit().await?;
        Ok(())
    }

    /// Permanently remove every Braid row of one project in a single transaction.
    ///
    /// Child rows are deleted before their parents: tool approvals, checkpoints, pull requests and
    /// attachment metadata for the project's threads, then turns (queued ones included), threads,
    /// Quick Action approvals, workspaces and finally the project row. Only this host's metadata is
    /// removed; the project root, its worktrees, checkouts and blob files on disk stay untouched.
    /// An unknown project is [`CoreError::NotFound`].
    pub async fn delete_project(&self, project_id: &str) -> Result<(), CoreError> {
        let mut transaction = self.begin_write().await?;
        for statement in [
            "DELETE FROM proj_approvals WHERE thread_id IN \
             (SELECT thread_id FROM proj_threads WHERE project_id = ?)",
            "DELETE FROM proj_subagent_items WHERE subagent_id IN \
             (SELECT subagent_id FROM proj_subagents WHERE thread_id IN \
              (SELECT thread_id FROM proj_threads WHERE project_id = ?))",
            "DELETE FROM proj_subagents WHERE thread_id IN \
             (SELECT thread_id FROM proj_threads WHERE project_id = ?)",
            "DELETE FROM proj_background_tasks WHERE thread_id IN \
             (SELECT thread_id FROM proj_threads WHERE project_id = ?)",
            "DELETE FROM checkpoints WHERE thread_id IN \
             (SELECT thread_id FROM proj_threads WHERE project_id = ?)",
            "DELETE FROM proj_pull_requests WHERE thread_id IN \
             (SELECT thread_id FROM proj_threads WHERE project_id = ?)",
            "DELETE FROM attachments WHERE thread_id IN \
             (SELECT thread_id FROM proj_threads WHERE project_id = ?)",
            "DELETE FROM proj_turns WHERE thread_id IN \
             (SELECT thread_id FROM proj_threads WHERE project_id = ?)",
            "DELETE FROM proj_action_approvals WHERE project_id = ?",
        ] {
            sqlx::query(statement)
                .bind(project_id)
                .execute(&mut *transaction)
                .await?;
        }
        for statement in [
            "DELETE FROM proj_threads WHERE project_id = ?",
            "DELETE FROM proj_workspaces WHERE project_id = ?",
        ] {
            sqlx::query(statement)
                .bind(project_id)
                .execute(&mut *transaction)
                .await?;
        }
        let affected = sqlx::query("DELETE FROM proj_projects WHERE project_id = ?")
            .bind(project_id)
            .execute(&mut *transaction)
            .await?
            .rows_affected();
        if affected == 0 {
            return Err(CoreError::NotFound);
        }
        transaction.commit().await?;
        Ok(())
    }

    pub async fn list_thread_ids_by_workspace(
        &self,
        workspace_id: &str,
    ) -> Result<Vec<String>, CoreError> {
        let rows = self
            .fetch_all_read(
                sqlx::query(
                    "SELECT thread_id FROM proj_threads WHERE workspace_id = ? \
                     ORDER BY updated_at DESC, thread_id",
                )
                .bind(workspace_id),
            )
            .await?;
        rows.iter()
            .map(|row| row.try_get("thread_id").map_err(CoreError::from))
            .collect()
    }

    /// Look up one thread by identifier.
    pub async fn get_thread(&self, thread_id: &str) -> Result<Option<Thread>, CoreError> {
        let sql = format!("SELECT {THREAD_COLUMNS} FROM proj_threads WHERE thread_id = ?");
        let rows = self
            .fetch_all_read(sqlx::query(AssertSqlSafe(sql)).bind(thread_id))
            .await?;
        rows.first().map(thread_from_row).transpose()
    }

    /// Read the pending orchestrator handoff brief stored on a thread, when any.
    ///
    /// The brief is written when a thread is promoted or switched into orchestrator mode and
    /// consumed once by the first main-session turn; it is deliberately not part of the wire
    /// `Thread` projection.
    pub async fn get_thread_orchestrator_handoff_brief(
        &self,
        thread_id: &str,
    ) -> Result<Option<String>, CoreError> {
        let row =
            sqlx::query("SELECT orchestrator_handoff_brief FROM proj_threads WHERE thread_id = ?")
                .bind(thread_id)
                .fetch_optional(&self.read_pool)
                .await?;
        match row {
            Some(row) => Ok(row.try_get::<Option<String>, _>(0)?),
            None => Ok(None),
        }
    }

    /// Replace (or clear) the pending orchestrator handoff brief stored on a thread.
    pub async fn set_thread_orchestrator_handoff_brief(
        &self,
        thread_id: &str,
        brief: Option<&str>,
    ) -> Result<(), CoreError> {
        sqlx::query("UPDATE proj_threads SET orchestrator_handoff_brief = ? WHERE thread_id = ?")
            .bind(brief)
            .bind(thread_id)
            .execute(&self.write_pool)
            .await?;
        Ok(())
    }

    /// Look up one turn by identifier.
    pub async fn get_turn(&self, turn_id: &str) -> Result<Option<Turn>, CoreError> {
        let sql = format!("SELECT {TURN_COLUMNS} FROM proj_turns WHERE turn_id = ?");
        let rows = self
            .fetch_all_read(sqlx::query(AssertSqlSafe(sql)).bind(turn_id))
            .await?;
        rows.first().map(turn_from_row).transpose()
    }

    /// Deduplication key of a provider background wake turn, absent on ordinary turns.
    pub async fn turn_wake_key(&self, turn_id: &str) -> Result<Option<String>, CoreError> {
        let rows = self
            .fetch_all_read(
                sqlx::query("SELECT wake_key FROM proj_turns WHERE turn_id = ?").bind(turn_id),
            )
            .await?;
        rows.first()
            .map(|row| row.try_get::<Option<String>, _>(0).map_err(CoreError::from))
            .transpose()
            .map(Option::flatten)
    }

    /// Whether the operator fixed a thread's title against automatic renames.
    pub async fn thread_title_locked(&self, thread_id: &str) -> Result<bool, CoreError> {
        let rows = self
            .fetch_all_read(
                sqlx::query("SELECT title_locked FROM proj_threads WHERE thread_id = ?")
                    .bind(thread_id),
            )
            .await?;
        rows.first()
            .map(|row| {
                row.try_get::<i64, _>(0)
                    .map(|value| value != 0)
                    .map_err(CoreError::from)
            })
            .transpose()
            .map(Option::unwrap_or_default)
    }

    /// Number of turns of the thread that finished successfully.
    pub async fn count_completed_turns(&self, thread_id: &str) -> Result<u64, CoreError> {
        let rows = self
            .fetch_all_read(
                sqlx::query(
                    "SELECT COUNT(*) FROM proj_turns WHERE thread_id = ? AND status = 'completed'",
                )
                .bind(thread_id),
            )
            .await?;
        rows.first()
            .map(|row| row.try_get::<i64, _>(0).map_err(CoreError::from))
            .transpose()
            .map(|count| count.unwrap_or_default().max(0) as u64)
    }

    /// The most recent completed turns of a thread, oldest first, capped at `limit`.
    pub async fn list_completed_turns(
        &self,
        thread_id: &str,
        limit: u32,
    ) -> Result<Vec<Turn>, CoreError> {
        let sql = format!(
            "SELECT {TURN_COLUMNS} FROM proj_turns \
             WHERE thread_id = ? AND status = 'completed' \
             ORDER BY ordinal DESC, created_at DESC LIMIT ?"
        );
        let rows = self
            .fetch_all_read(
                sqlx::query(AssertSqlSafe(sql))
                    .bind(thread_id)
                    .bind(i64::from(limit)),
            )
            .await?;
        let mut turns: Vec<Turn> = rows.iter().map(turn_from_row).collect::<Result<_, _>>()?;
        turns.reverse();
        Ok(turns)
    }

    /// Look up one approval by identifier.
    pub async fn get_approval(&self, approval_id: &str) -> Result<Option<Approval>, CoreError> {
        let sql = format!("SELECT {APPROVAL_COLUMNS} FROM proj_approvals WHERE approval_id = ?");
        let rows = self
            .fetch_all_read(sqlx::query(AssertSqlSafe(sql)).bind(approval_id))
            .await?;
        rows.first().map(approval_from_row).transpose()
    }

    /// Every turn of a thread in ordinal order.
    pub async fn list_turns(&self, thread_id: &str) -> Result<Vec<Turn>, CoreError> {
        let sql = format!(
            "SELECT {TURN_COLUMNS} FROM proj_turns WHERE thread_id = ? \
             ORDER BY ordinal, created_at"
        );
        let rows = self
            .fetch_all_read(sqlx::query(AssertSqlSafe(sql)).bind(thread_id))
            .await?;
        rows.iter().map(turn_from_row).collect()
    }

    /// One page of a thread's turns, optionally older than `before_ordinal`.
    ///
    /// With neither selector the complete ordered history is returned, preserving the legacy
    /// listing. A supplied `limit` keeps the newest turns up to the bound and returns them in
    /// ascending ordinal order, so a client paging older history reads it in timeline order.
    pub async fn list_turns_page(
        &self,
        thread_id: &str,
        before_ordinal: Option<i64>,
        limit: Option<u32>,
    ) -> Result<Vec<Turn>, CoreError> {
        let Some(limit) = limit else {
            return match before_ordinal {
                None => self.list_turns(thread_id).await,
                Some(before_ordinal) => {
                    let sql = format!(
                        "SELECT {TURN_COLUMNS} FROM proj_turns \
                         WHERE thread_id = ? AND ordinal < ? \
                         ORDER BY ordinal, created_at"
                    );
                    let rows = self
                        .fetch_all_read(
                            sqlx::query(AssertSqlSafe(sql))
                                .bind(thread_id)
                                .bind(before_ordinal),
                        )
                        .await?;
                    rows.iter().map(turn_from_row).collect()
                }
            };
        };
        let sql = match before_ordinal {
            Some(_) => format!(
                "SELECT {TURN_COLUMNS} FROM proj_turns \
                 WHERE thread_id = ? AND ordinal < ? \
                 ORDER BY ordinal DESC, created_at DESC LIMIT ?"
            ),
            None => format!(
                "SELECT {TURN_COLUMNS} FROM proj_turns \
                 WHERE thread_id = ? \
                 ORDER BY ordinal DESC, created_at DESC LIMIT ?"
            ),
        };
        let mut query = sqlx::query(AssertSqlSafe(sql)).bind(thread_id);
        if let Some(before_ordinal) = before_ordinal {
            query = query.bind(before_ordinal);
        }
        let rows = self.fetch_all_read(query.bind(i64::from(limit))).await?;
        let mut turns: Vec<Turn> = rows.iter().map(turn_from_row).collect::<Result<_, _>>()?;
        turns.reverse();
        Ok(turns)
    }

    /// Newest interrupted turn of every unarchived thread, newest thread activity first.
    ///
    /// Startup resume only ever restarts the turn a thread was last working on; an older interrupted
    /// turn that a later turn already superseded must stay terminal. Queued turns are future
    /// messages rather than work a thread was running, so they never supersede the last turn, and a
    /// rolled-back turn stays terminal because the operator already reverted it.
    pub async fn list_latest_interrupted_turns(&self) -> Result<Vec<(String, String)>, CoreError> {
        let rows = self
            .fetch_all_read(sqlx::query(
                "SELECT t.thread_id, t.turn_id FROM proj_turns t \
                 JOIN proj_threads th ON th.thread_id = t.thread_id \
                 WHERE t.status = 'interrupted' AND t.rolled_back_at IS NULL \
                 AND th.archived_at IS NULL \
                 AND t.ordinal = (SELECT MAX(latest.ordinal) FROM proj_turns latest \
                 WHERE latest.thread_id = t.thread_id AND latest.status <> 'queued') \
                 ORDER BY th.updated_at DESC, t.turn_id",
            ))
            .await?;
        let mut latest = Vec::with_capacity(rows.len());
        for row in &rows {
            latest.push((
                row.try_get::<String, _>("thread_id")?,
                row.try_get::<String, _>("turn_id")?,
            ));
        }
        Ok(latest)
    }

    /// Every non-terminal turn with its owning thread, in thread and ordinal order.
    pub async fn list_unfinished_turns(&self) -> Result<Vec<(String, String)>, CoreError> {
        let rows = self
            .fetch_all_read(sqlx::query(
                "SELECT thread_id, turn_id FROM proj_turns \
                 WHERE status IN ('preparing', 'running', 'waiting_approval') \
                 ORDER BY thread_id, ordinal",
            ))
            .await?;
        let mut turns = Vec::with_capacity(rows.len());
        for row in &rows {
            turns.push((
                row.try_get::<String, _>("thread_id")?,
                row.try_get::<String, _>("turn_id")?,
            ));
        }
        Ok(turns)
    }

    /// Persist the live outputs of a still-active turn without changing its status.
    ///
    /// The hot buffer stays the live source while a turn runs; this writes a recovery snapshot on
    /// shutdown so the next host process can keep the partial answer instead of clearing it on
    /// restart resume.
    pub async fn persist_turn_progress_outputs(
        &self,
        turn_id: &str,
        outputs: TurnProgressOutputs<'_>,
    ) -> Result<(), CoreError> {
        let tool_calls_json = serde_json::to_string(outputs.tool_calls)?;
        let items_json = serde_json::to_string(outputs.items)?;
        let mut transaction = self.begin_write().await?;
        sqlx::query(
            "UPDATE proj_turns SET assistant_message = ?, reasoning_summary = ?, \
             assistant_blob_sha256 = ?, tool_calls_json = ?, items_json = ?, \
             first_token_at = COALESCE(first_token_at, ?) \
             WHERE turn_id = ? AND status IN ('preparing', 'running', 'waiting_approval')",
        )
        .bind(outputs.assistant_message)
        .bind(outputs.reasoning_summary)
        .bind(outputs.assistant_blob_sha256)
        .bind(&tool_calls_json)
        .bind(&items_json)
        .bind(outputs.first_token_at)
        .bind(turn_id)
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        Ok(())
    }

    /// Persist a project's isolated-worktree policy and return the refreshed projection.
    pub async fn set_project_auto_worktree(
        &self,
        project_id: &str,
        auto_worktree: bool,
    ) -> Result<Project, CoreError> {
        let updated_at = crate::now_ms();
        let affected = sqlx::query(
            "UPDATE proj_projects SET auto_worktree = ?, updated_at = ? WHERE project_id = ?",
        )
        .bind(i64::from(auto_worktree))
        .bind(updated_at)
        .bind(project_id)
        .execute(&self.write_pool)
        .await?
        .rows_affected();
        if affected == 0 {
            return Err(CoreError::NotFound);
        }
        self.require_project(project_id).await
    }

    /// Record the branch an isolated worktree was cut from and return the refreshed projection.
    pub async fn set_workspace_base_branch(
        &self,
        workspace_id: &str,
        base_branch: &str,
    ) -> Result<Workspace, CoreError> {
        let updated_at = crate::now_ms();
        let affected = sqlx::query(
            "UPDATE proj_workspaces SET base_branch = ?, updated_at = ? WHERE workspace_id = ?",
        )
        .bind(base_branch)
        .bind(updated_at)
        .bind(workspace_id)
        .execute(&self.write_pool)
        .await?
        .rows_affected();
        if affected == 0 {
            return Err(CoreError::NotFound);
        }
        self.require_workspace(workspace_id).await
    }

    /// Mark a terminal turn as conversation-soft-rolled-back and return the refreshed row.
    pub async fn mark_turn_rolled_back(
        &self,
        turn_id: &str,
        rolled_back_at: i64,
        rolled_back_by_checkpoint_id: &str,
    ) -> Result<Turn, CoreError> {
        let affected = sqlx::query(
            "UPDATE proj_turns SET rolled_back_at = ?, rolled_back_by_checkpoint_id = ? \
             WHERE turn_id = ?",
        )
        .bind(rolled_back_at)
        .bind(rolled_back_by_checkpoint_id)
        .bind(turn_id)
        .execute(&self.write_pool)
        .await?
        .rows_affected();
        if affected == 0 {
            return Err(CoreError::NotFound);
        }
        self.get_turn(turn_id).await?.ok_or(CoreError::NotFound)
    }

    /// Look up one workspace by identifier.
    /// List every persisted review note of one workspace, oldest first.
    pub async fn list_review_notes(
        &self,
        workspace_id: &str,
    ) -> Result<Vec<ReviewNote>, CoreError> {
        let sql = format!(
            "SELECT {REVIEW_NOTE_COLUMNS} FROM proj_review_notes WHERE workspace_id = ? \
             ORDER BY created_at, note_id"
        );
        let rows = self
            .fetch_all_read(sqlx::query(AssertSqlSafe(sql)).bind(workspace_id))
            .await?;
        rows.iter().map(review_note_from_row).collect()
    }

    pub async fn get_workspace(&self, workspace_id: &str) -> Result<Option<Workspace>, CoreError> {
        let sql = format!("SELECT {WORKSPACE_COLUMNS} FROM proj_workspaces WHERE workspace_id = ?");
        let rows = self
            .fetch_all_read(sqlx::query(AssertSqlSafe(sql)).bind(workspace_id))
            .await?;
        rows.first().map(workspace_from_row).transpose()
    }

    /// Canonical workspace checkout path a thread is bound to.
    pub async fn thread_workspace_root(
        &self,
        thread_id: &str,
    ) -> Result<Option<PathBuf>, CoreError> {
        let rows = self
            .fetch_all_read(
                sqlx::query(
                    "SELECT w.worktree_path FROM proj_threads t \
                     JOIN proj_workspaces w ON w.workspace_id = t.workspace_id \
                     WHERE t.thread_id = ?",
                )
                .bind(thread_id),
            )
            .await?;
        rows.first()
            .map(|row| row.try_get::<String, _>("worktree_path").map(PathBuf::from))
            .transpose()
            .map_err(CoreError::from)
    }

    /// Checkpoints the collector may delete, with the project whose repository holds each ref.
    ///
    /// Selection is read-only and mirrors the durable retention rule: a thread with an active or
    /// queued turn is skipped entirely, `turn` snapshots are ranked by `created_at DESC, rowid DESC`
    /// and become collectable only past `max_count` and once their age reaches `max_age_days`, and
    /// only the newest `pre_rollback` snapshot of a thread is retained. Deleting the references is
    /// the caller's job because it owns the Git port; the returned rows stay untouched here.
    pub async fn collectable_checkpoints(
        &self,
        thread_id: Option<&str>,
        max_count: u64,
        max_age_days: u64,
    ) -> Result<Vec<CollectableCheckpoint>, CoreError> {
        let max_age_ms = i64::try_from(max_age_days)
            .unwrap_or(i64::MAX / DAY_MS)
            .saturating_mul(DAY_MS);
        let cutoff = crate::now_ms().saturating_sub(max_age_ms);
        let thread_ids: Vec<String> = match thread_id {
            Some(id) => vec![id.to_owned()],
            None => self
                .fetch_all_read(sqlx::query("SELECT DISTINCT thread_id FROM checkpoints"))
                .await?
                .iter()
                .map(|row| row.try_get("thread_id"))
                .collect::<Result<_, _>>()?,
        };

        let mut collectable = Vec::new();
        for thread_id in thread_ids {
            let busy = sqlx::query(
                "SELECT COUNT(*) FROM proj_turns WHERE thread_id = ? \
                 AND status IN ('preparing', 'running', 'waiting_approval', 'queued')",
            )
            .bind(&thread_id)
            .fetch_one(self.read_pool())
            .await?
            .try_get::<i64, _>(0)?;
            if busy > 0 {
                continue;
            }
            let Some(project_id) = sqlx::query_scalar::<_, String>(
                "SELECT project_id FROM proj_threads WHERE thread_id = ?",
            )
            .bind(&thread_id)
            .fetch_optional(self.read_pool())
            .await?
            else {
                continue;
            };

            let mut ids = Vec::new();
            let turns = sqlx::query(
                "SELECT checkpoint_id, created_at FROM checkpoints \
                 WHERE thread_id = ? AND kind = 'turn' ORDER BY created_at DESC, rowid DESC",
            )
            .bind(&thread_id)
            .fetch_all(self.read_pool())
            .await?;
            for (index, turn) in turns.iter().enumerate() {
                let rank = index as u64 + 1;
                let created_at: i64 = turn.try_get("created_at")?;
                if rank > max_count && created_at <= cutoff {
                    ids.push(turn.try_get::<String, _>("checkpoint_id")?);
                }
            }

            let pre_rollbacks = sqlx::query(
                "SELECT checkpoint_id FROM checkpoints \
                 WHERE thread_id = ? AND kind = 'pre_rollback' ORDER BY rowid DESC",
            )
            .bind(&thread_id)
            .fetch_all(self.read_pool())
            .await?;
            for pre_rollback in pre_rollbacks.iter().skip(1) {
                ids.push(pre_rollback.try_get("checkpoint_id")?);
            }

            for checkpoint_id in ids {
                let git_ref = sqlx::query_scalar::<_, String>(
                    "SELECT git_ref FROM checkpoints WHERE checkpoint_id = ?",
                )
                .bind(&checkpoint_id)
                .fetch_one(self.read_pool())
                .await?;
                collectable.push(CollectableCheckpoint {
                    checkpoint_id,
                    project_id: project_id.clone(),
                    git_ref,
                });
            }
        }
        Ok(collectable)
    }

    /// Delete one checkpoint row and clear the turns that referenced it.
    pub async fn delete_checkpoint_row(&self, checkpoint_id: &str) -> Result<(), CoreError> {
        let mut transaction = self.begin_write().await?;
        sqlx::query("UPDATE proj_turns SET checkpoint_id = NULL WHERE checkpoint_id = ?")
            .bind(checkpoint_id)
            .execute(&mut *transaction)
            .await?;
        sqlx::query("DELETE FROM checkpoints WHERE checkpoint_id = ?")
            .bind(checkpoint_id)
            .execute(&mut *transaction)
            .await?;
        transaction.commit().await?;
        Ok(())
    }

    /// Look up one checkpoint by identifier.
    pub async fn get_checkpoint(
        &self,
        checkpoint_id: &str,
    ) -> Result<Option<CheckpointInfo>, CoreError> {
        let sql = format!("SELECT {CHECKPOINT_COLUMNS} FROM checkpoints WHERE checkpoint_id = ?");
        let rows = self
            .fetch_all_read(sqlx::query(AssertSqlSafe(sql)).bind(checkpoint_id))
            .await?;
        rows.first().map(checkpoint_from_row).transpose()
    }

    /// Delete collectable checkpoints and clear the turns that referenced them.
    ///
    /// A thread with an active or queued turn is skipped entirely, because pruning its snapshot
    /// refs would strip the baseline a live restore depends on. For the remaining threads, a
    /// `turn` checkpoint is collectable only when its rank by capture time is beyond `max_count`
    /// and its age reaches `max_age_days`; a `pre_rollback` snapshot keeps only the most recently
    /// inserted one. The returned identifiers are the deleted rows.
    pub async fn prune_checkpoints(
        &self,
        max_count: u64,
        max_age_days: u64,
    ) -> Result<Vec<String>, CoreError> {
        let max_age_ms = i64::try_from(max_age_days)
            .unwrap_or(i64::MAX / DAY_MS)
            .saturating_mul(DAY_MS);
        let cutoff = crate::now_ms().saturating_sub(max_age_ms);
        let threads = self
            .fetch_all_read(sqlx::query("SELECT DISTINCT thread_id FROM checkpoints"))
            .await?;

        let mut pruned: Vec<String> = Vec::new();
        let mut transaction = self.begin_write().await?;
        for row in &threads {
            let thread_id: String = row.try_get("thread_id")?;
            let busy = sqlx::query(
                "SELECT COUNT(*) FROM proj_turns WHERE thread_id = ? \
                 AND status IN ('preparing', 'running', 'waiting_approval', 'queued')",
            )
            .bind(&thread_id)
            .fetch_one(&mut *transaction)
            .await?
            .try_get::<i64, _>(0)?;
            if busy > 0 {
                continue;
            }

            let turns = sqlx::query(
                "SELECT checkpoint_id, created_at FROM checkpoints \
                 WHERE thread_id = ? AND kind = 'turn' ORDER BY created_at DESC, rowid DESC",
            )
            .bind(&thread_id)
            .fetch_all(&mut *transaction)
            .await?;
            for (index, turn) in turns.iter().enumerate() {
                let rank = index as u64 + 1;
                let created_at: i64 = turn.try_get("created_at")?;
                if rank > max_count && created_at <= cutoff {
                    pruned.push(turn.try_get("checkpoint_id")?);
                }
            }

            let pre_rollbacks = sqlx::query(
                "SELECT checkpoint_id FROM checkpoints \
                 WHERE thread_id = ? AND kind = 'pre_rollback' ORDER BY rowid DESC",
            )
            .bind(&thread_id)
            .fetch_all(&mut *transaction)
            .await?;
            for pre_rollback in pre_rollbacks.iter().skip(1) {
                pruned.push(pre_rollback.try_get("checkpoint_id")?);
            }
        }

        for checkpoint_id in &pruned {
            sqlx::query("UPDATE proj_turns SET checkpoint_id = NULL WHERE checkpoint_id = ?")
                .bind(checkpoint_id)
                .execute(&mut *transaction)
                .await?;
            sqlx::query("DELETE FROM checkpoints WHERE checkpoint_id = ?")
                .bind(checkpoint_id)
                .execute(&mut *transaction)
                .await?;
        }
        transaction.commit().await?;
        Ok(pruned)
    }

    /// Record an attachment row referencing an already stored blob.
    #[allow(clippy::too_many_arguments)]
    pub async fn insert_attachment(
        &self,
        attachment_id: &str,
        thread_id: Option<&str>,
        sha256: &str,
        filename: &str,
        mime_type: &str,
        size_bytes: i64,
        created_at: i64,
    ) -> Result<(), CoreError> {
        sqlx::query(
            "INSERT INTO attachments \
             (attachment_id, thread_id, sha256, filename, mime_type, size_bytes, created_at) \
             VALUES (?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(attachment_id)
        .bind(thread_id)
        .bind(sha256)
        .bind(filename)
        .bind(mime_type)
        .bind(size_bytes)
        .bind(created_at)
        .execute(&self.write_pool)
        .await?;
        Ok(())
    }

    /// Attachments attributed to a thread, oldest first.
    pub async fn list_attachments(
        &self,
        thread_id: &str,
    ) -> Result<Vec<AttachmentRecord>, CoreError> {
        let sql = format!(
            "SELECT {ATTACHMENT_COLUMNS} FROM attachments WHERE thread_id = ? \
             ORDER BY created_at, attachment_id"
        );
        let rows = self
            .fetch_all_read(sqlx::query(AssertSqlSafe(sql)).bind(thread_id))
            .await?;
        rows.iter().map(attachment_from_row).collect()
    }

    /// Look up one attachment by identifier.
    pub async fn get_attachment(
        &self,
        attachment_id: &str,
    ) -> Result<Option<AttachmentRecord>, CoreError> {
        let sql = format!("SELECT {ATTACHMENT_COLUMNS} FROM attachments WHERE attachment_id = ?");
        let rows = self
            .fetch_all_read(sqlx::query(AssertSqlSafe(sql)).bind(attachment_id))
            .await?;
        rows.first().map(attachment_from_row).transpose()
    }

    /// Resolve attachment identifiers into readable blobs for a provider turn.
    ///
    /// Every identifier must name an attachment uploaded for `thread_id`; a missing or foreign
    /// record fails before an adapter could read another thread's file. Resolved entries expose the
    /// blob path so an adapter can forward it unchanged or encode its bytes.
    pub async fn resolve_attachments(
        &self,
        thread_id: &str,
        attachment_ids: &[String],
    ) -> Result<Vec<ResolvedAttachment>, CoreError> {
        let mut resolved = Vec::with_capacity(attachment_ids.len());
        for attachment_id in attachment_ids {
            let record = self.get_attachment(attachment_id).await?.ok_or_else(|| {
                CoreError::InvalidInput(format!("attachment `{attachment_id}` does not exist"))
            })?;
            if record.thread_id.as_deref() != Some(thread_id) {
                return Err(CoreError::InvalidInput(format!(
                    "attachment `{attachment_id}` does not belong to thread `{thread_id}`"
                )));
            }
            let path = self.blob_store().path_for(&record.sha256)?;
            resolved.push(ResolvedAttachment {
                attachment_id: record.attachment_id,
                filename: record.filename,
                mime_type: record.mime_type,
                size_bytes: record.size_bytes,
                sha256: record.sha256,
                path,
            });
        }
        Ok(resolved)
    }

    /// Persist a Quick Action approval request with its immutable command snapshot.
    pub async fn insert_action_approval(
        &self,
        approval: &ActionApprovalRecord,
    ) -> Result<(), CoreError> {
        sqlx::query(
            "INSERT INTO proj_action_approvals \
             (approval_id, project_id, workspace_id, thread_id, action_id, \
              canonical_commands_json, command_sha256, status, outcome, created_at, resolved_at) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&approval.approval_id)
        .bind(&approval.project_id)
        .bind(&approval.workspace_id)
        .bind(&approval.thread_id)
        .bind(&approval.action_id)
        .bind(&approval.canonical_commands_json)
        .bind(&approval.command_sha256)
        .bind(approval.status.as_str())
        .bind(approval.outcome.map(|outcome| outcome.as_str()))
        .bind(approval.created_at)
        .bind(approval.resolved_at)
        .execute(&self.write_pool)
        .await?;
        Ok(())
    }

    /// Look up one Quick Action approval by identifier.
    pub async fn get_action_approval(
        &self,
        approval_id: &str,
    ) -> Result<Option<ActionApprovalRecord>, CoreError> {
        let sql = format!(
            "SELECT {ACTION_APPROVAL_COLUMNS} FROM proj_action_approvals \
             WHERE approval_id = ?"
        );
        let rows = self
            .fetch_all_read(sqlx::query(AssertSqlSafe(sql)).bind(approval_id))
            .await?;
        rows.first().map(action_approval_from_row).transpose()
    }

    /// Pending Quick Action approvals of one workspace, oldest first.
    pub async fn list_pending_action_approvals(
        &self,
        workspace_id: &str,
    ) -> Result<Vec<ActionApprovalRecord>, CoreError> {
        let sql = format!(
            "SELECT {ACTION_APPROVAL_COLUMNS} FROM proj_action_approvals \
             WHERE workspace_id = ? AND status = 'pending' ORDER BY created_at, approval_id"
        );
        let rows = self
            .fetch_all_read(sqlx::query(AssertSqlSafe(sql)).bind(workspace_id))
            .await?;
        rows.iter().map(action_approval_from_row).collect()
    }

    /// Pending Quick Action approvals of every workspace as wire values, oldest first.
    ///
    /// A host-wide subscriber renders one overview across workspaces, so it needs the same ordered
    /// projection the per-workspace listing produces, already decoded into the wire shape.
    pub async fn list_all_pending_action_approvals(
        &self,
    ) -> Result<Vec<ActionApproval>, CoreError> {
        let sql = format!(
            "SELECT {ACTION_APPROVAL_COLUMNS} FROM proj_action_approvals \
             WHERE status = 'pending' ORDER BY created_at, approval_id"
        );
        let rows = self.fetch_all_read(sqlx::query(AssertSqlSafe(sql))).await?;
        rows.iter()
            .map(action_approval_from_row)
            .map(|record| record.and_then(|record| action_approval_to_wire(&record)))
            .collect()
    }

    /// Thread identifiers currently waiting on provider authentication, ordered by identifier.
    pub async fn list_auth_required_thread_ids(&self) -> Result<Vec<String>, CoreError> {
        let rows = self
            .fetch_all_read(sqlx::query(
                "SELECT thread_id FROM proj_threads WHERE status = 'auth_required' \
                 ORDER BY thread_id",
            ))
            .await?;
        rows.iter()
            .map(|row| row.try_get("thread_id").map_err(CoreError::from))
            .collect()
    }

    /// Cancel every pending Quick Action approval of one workspace, returning their identifiers.
    ///
    /// Cancellation is workspace-scoped so cleaning one worktree can never resolve an approval
    /// that belongs to a different checkout.
    pub async fn cancel_pending_action_approvals(
        &self,
        workspace_id: &str,
    ) -> Result<Vec<String>, CoreError> {
        let resolved_at = crate::now_ms();
        let sql = format!(
            "SELECT {ACTION_APPROVAL_COLUMNS} FROM proj_action_approvals \
             WHERE workspace_id = ? AND status = 'pending' ORDER BY created_at, approval_id"
        );
        let rows = self
            .fetch_all_read(sqlx::query(AssertSqlSafe(sql)).bind(workspace_id))
            .await?;
        let cancelled = action_approval_ids(&rows)?;
        self.cancel_action_approvals(&cancelled, resolved_at)
            .await?;
        Ok(cancelled)
    }

    /// Cancel every pending Quick Action approval left behind by a previous run.
    ///
    /// Startup reconciliation calls this before the runtime accepts commands, so an approval the
    /// operator never answered can never be resumed by a later process.
    pub async fn cancel_all_pending_action_approvals(&self) -> Result<Vec<String>, CoreError> {
        let resolved_at = crate::now_ms();
        let sql = format!(
            "SELECT {ACTION_APPROVAL_COLUMNS} FROM proj_action_approvals \
             WHERE status = 'pending' ORDER BY created_at, approval_id"
        );
        let rows = self.fetch_all_read(sqlx::query(AssertSqlSafe(sql))).await?;
        let cancelled = action_approval_ids(&rows)?;
        self.cancel_action_approvals(&cancelled, resolved_at)
            .await?;
        Ok(cancelled)
    }

    async fn cancel_action_approvals(
        &self,
        cancelled: &[String],
        resolved_at: i64,
    ) -> Result<(), CoreError> {
        if cancelled.is_empty() {
            return Ok(());
        }
        let mut transaction = self.begin_write().await?;
        for approval_id in cancelled {
            sqlx::query(
                "UPDATE proj_action_approvals SET status = 'cancelled', resolved_at = ? \
                 WHERE approval_id = ? AND status = 'pending'",
            )
            .bind(resolved_at)
            .bind(approval_id)
            .execute(&mut *transaction)
            .await?;
        }
        transaction.commit().await?;
        Ok(())
    }

    /// Insert one subagent run inside a command transaction.
    pub async fn insert_subagent_run_in_tx(
        transaction: &mut Transaction<'_, Sqlite>,
        run: &SubagentRun,
    ) -> Result<(), CoreError> {
        sqlx::query(
            "INSERT INTO proj_subagents \
             (subagent_id, thread_id, parent_turn_id, parent_tool_call_id, provider, model, title, \
              prompt, status, progress, result_preview, error_code, started_at, finished_at, \
              capabilities_json, item_count, last_sequence) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&run.subagent_id)
        .bind(&run.thread_id)
        .bind(&run.parent_turn_id)
        .bind(&run.parent_tool_call_id)
        .bind(&run.provider)
        .bind(&run.model)
        .bind(&run.title)
        .bind(&run.prompt)
        .bind(run.status.as_str())
        .bind(&run.progress)
        .bind(&run.result_preview)
        .bind(&run.error_code)
        .bind(run.started_at)
        .bind(run.finished_at)
        .bind(serde_json::to_string(&run.capabilities)?)
        .bind(run.item_count)
        .bind(run.last_sequence)
        .execute(&mut **transaction)
        .await?;
        Ok(())
    }

    /// Replace the mutable projection of one subagent run inside a command transaction.
    pub async fn update_subagent_run_in_tx(
        transaction: &mut Transaction<'_, Sqlite>,
        run: &SubagentRun,
    ) -> Result<(), CoreError> {
        let affected = sqlx::query(
            "UPDATE proj_subagents SET status = ?, parent_tool_call_id = ?, progress = ?, \
             result_preview = ?, error_code = ?, finished_at = ?, item_count = ?, last_sequence = ? \
             WHERE subagent_id = ?",
        )
        .bind(run.status.as_str())
        .bind(&run.parent_tool_call_id)
        .bind(&run.progress)
        .bind(&run.result_preview)
        .bind(&run.error_code)
        .bind(run.finished_at)
        .bind(run.item_count)
        .bind(run.last_sequence)
        .bind(&run.subagent_id)
        .execute(&mut **transaction)
        .await?
        .rows_affected();
        if affected == 0 {
            return Err(CoreError::NotFound);
        }
        Ok(())
    }

    /// Insert one bounded subagent item inside a command transaction.
    pub async fn insert_subagent_item_in_tx(
        transaction: &mut Transaction<'_, Sqlite>,
        subagent_id: &str,
        item: &SubagentItem,
    ) -> Result<(), CoreError> {
        sqlx::query(
            "INSERT INTO proj_subagent_items \
             (item_id, subagent_id, ordinal, sequence, kind, text, text_truncated, blob_sha256, \
              created_at) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&item.item_id)
        .bind(subagent_id)
        .bind(item.ordinal)
        .bind(item.sequence)
        .bind(item.kind.as_str())
        .bind(&item.text)
        .bind(i64::from(item.text_truncated))
        .bind(&item.blob_sha256)
        .bind(item.created_at)
        .execute(&mut **transaction)
        .await?;
        Ok(())
    }

    /// Every nonterminal subagent run launched by one turn, inside a command transaction.
    ///
    /// A run that already reached a terminal state is excluded so closing an interrupted, cancelled
    /// or failed turn never rewrites an outcome the provider already reported.
    pub(crate) async fn list_nonterminal_subagents_for_turn_in_tx(
        transaction: &mut Transaction<'_, Sqlite>,
        turn_id: &str,
    ) -> Result<Vec<SubagentRun>, CoreError> {
        let sql = format!(
            "SELECT {SUBAGENT_COLUMNS} FROM proj_subagents \
             WHERE parent_turn_id = ? AND status NOT IN ('completed', 'failed', 'cancelled') \
             ORDER BY started_at, subagent_id"
        );
        let rows = sqlx::query(AssertSqlSafe(sql))
            .bind(turn_id)
            .fetch_all(&mut **transaction)
            .await?;
        rows.iter().map(subagent_from_row).collect()
    }

    /// Look up one subagent run inside a command transaction.
    pub(crate) async fn get_subagent_in_tx(
        transaction: &mut Transaction<'_, Sqlite>,
        subagent_id: &str,
    ) -> Result<Option<SubagentRun>, CoreError> {
        let sql = format!("SELECT {SUBAGENT_COLUMNS} FROM proj_subagents WHERE subagent_id = ?");
        let row = sqlx::query(AssertSqlSafe(sql))
            .bind(subagent_id)
            .fetch_optional(&mut **transaction)
            .await?;
        row.as_ref().map(subagent_from_row).transpose()
    }

    /// Look up one subagent run by identifier.
    pub async fn get_subagent(&self, subagent_id: &str) -> Result<Option<SubagentRun>, CoreError> {
        let sql = format!("SELECT {SUBAGENT_COLUMNS} FROM proj_subagents WHERE subagent_id = ?");
        let rows = self
            .fetch_all_read(sqlx::query(AssertSqlSafe(sql)).bind(subagent_id))
            .await?;
        rows.first().map(subagent_from_row).transpose()
    }

    /// The bounded run summaries of a thread, oldest first.
    ///
    /// Each summary carries the files its own run wrote: the projection reads that run's `kind =
    /// 'tool'` items keyed by `subagent_id`, never a parent tool-call link, so a read-only run
    /// stays empty and a historical parent link cannot misattribute a file.
    pub async fn list_subagent_summaries(
        &self,
        thread_id: &str,
    ) -> Result<Vec<SubagentSummary>, CoreError> {
        let sql = format!(
            "SELECT {SUBAGENT_COLUMNS} FROM proj_subagents WHERE thread_id = ? \
             ORDER BY started_at, subagent_id"
        );
        let rows = self
            .fetch_all_read(sqlx::query(AssertSqlSafe(sql)).bind(thread_id))
            .await?;
        let blobs = self.blob_store();
        let mut summaries = Vec::with_capacity(rows.len());
        for row in &rows {
            let mut summary = SubagentSummary::from(subagent_from_row(row)?);
            summary.changed_files = crate::subagent_files::changed_files_for_subagent(
                self,
                &blobs,
                &summary.subagent_id,
            )
            .await?;
            summaries.push(summary);
        }
        Ok(summaries)
    }

    /// Ordered `kind = 'tool'` items of one subagent.
    pub async fn list_subagent_tool_items(
        &self,
        subagent_id: &str,
    ) -> Result<Vec<SubagentItem>, CoreError> {
        let sql = format!(
            "SELECT {SUBAGENT_ITEM_COLUMNS} FROM proj_subagent_items \
             WHERE subagent_id = ? AND kind = 'tool' ORDER BY ordinal, sequence"
        );
        let rows = self
            .fetch_all_read(sqlx::query(AssertSqlSafe(sql)).bind(subagent_id))
            .await?;
        rows.iter().map(subagent_item_from_row).collect()
    }

    /// Ordered `kind = 'tool'` items of one subagent inside a command transaction.
    pub(crate) async fn list_subagent_tool_items_in_tx(
        transaction: &mut Transaction<'_, Sqlite>,
        subagent_id: &str,
    ) -> Result<Vec<SubagentItem>, CoreError> {
        let sql = format!(
            "SELECT {SUBAGENT_ITEM_COLUMNS} FROM proj_subagent_items \
             WHERE subagent_id = ? AND kind = 'tool' ORDER BY ordinal, sequence"
        );
        let rows = sqlx::query(AssertSqlSafe(sql))
            .bind(subagent_id)
            .fetch_all(&mut **transaction)
            .await?;
        rows.iter().map(subagent_item_from_row).collect()
    }

    /// Ordered items of one subagent, optionally only those past `after_sequence`.
    ///
    /// Items are ordered by their render ordinal; the optional selector keeps a reconnecting client
    /// from replaying a delta its snapshot already contained, while the row keeps the complete
    /// `last_sequence` as the authoritative cursor.
    pub async fn list_subagent_items(
        &self,
        subagent_id: &str,
        after_sequence: Option<i64>,
    ) -> Result<Vec<SubagentItem>, CoreError> {
        let sql = match after_sequence {
            Some(_) => format!(
                "SELECT {SUBAGENT_ITEM_COLUMNS} FROM proj_subagent_items \
                 WHERE subagent_id = ? AND sequence > ? ORDER BY ordinal, sequence"
            ),
            None => format!(
                "SELECT {SUBAGENT_ITEM_COLUMNS} FROM proj_subagent_items \
                 WHERE subagent_id = ? ORDER BY ordinal, sequence"
            ),
        };
        let query = sqlx::query(AssertSqlSafe(sql)).bind(subagent_id);
        let query = match after_sequence {
            Some(sequence) => query.bind(sequence),
            None => query,
        };
        let rows = self.fetch_all_read(query).await?;
        rows.iter().map(subagent_item_from_row).collect()
    }

    /// Insert or replace one background task projection.
    pub async fn upsert_background_task(
        &self,
        task: &BackgroundTaskSummary,
    ) -> Result<(), CoreError> {
        let mut transaction = self.begin_write().await?;
        Self::upsert_background_task_in_tx(&mut transaction, task).await?;
        transaction.commit().await?;
        Ok(())
    }

    /// Insert or replace one background task inside an existing transaction.
    pub(crate) async fn upsert_background_task_in_tx(
        transaction: &mut Transaction<'_, Sqlite>,
        task: &BackgroundTaskSummary,
    ) -> Result<(), CoreError> {
        sqlx::query(
            "INSERT OR REPLACE INTO proj_background_tasks \
             (task_id, thread_id, turn_id, turn_ordinal, kind, source, status, title, badge, \
              command, cwd, output_preview, output_blob_sha256, output_truncated, exit_code, \
              returned_to_session, can_cancel, class, wake_policy, service_url, service_ready, \
              started_at, finished_at, updated_at) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&task.task_id)
        .bind(&task.thread_id)
        .bind(&task.turn_id)
        .bind(task.turn_ordinal)
        .bind(task.kind.as_str())
        .bind(task.source.as_str())
        .bind(task.status.as_str())
        .bind(&task.title)
        .bind(task.badge.as_deref())
        .bind(task.command.as_deref())
        .bind(task.cwd.as_deref())
        .bind(task.output_preview.as_deref())
        .bind(task.output_blob_sha256.as_deref())
        .bind(i64::from(task.output_truncated))
        .bind(task.exit_code)
        .bind(i64::from(task.returned_to_session))
        .bind(i64::from(task.can_cancel))
        .bind(task.class.as_str())
        .bind(task.wake_policy.as_str())
        .bind(task.service_url.as_deref())
        .bind(i64::from(task.service_ready))
        .bind(task.started_at)
        .bind(task.finished_at)
        .bind(task.updated_at)
        .execute(&mut **transaction)
        .await?;
        Ok(())
    }

    /// Look up one background task by identifier.
    pub async fn get_background_task(
        &self,
        task_id: &str,
    ) -> Result<Option<BackgroundTaskSummary>, CoreError> {
        let sql = format!(
            "SELECT {BACKGROUND_TASK_COLUMNS} FROM proj_background_tasks WHERE task_id = ?"
        );
        let rows = self
            .fetch_all_read(sqlx::query(AssertSqlSafe(sql)).bind(task_id))
            .await?;
        rows.first().map(background_task_from_row).transpose()
    }

    /// Look up one background task inside an existing transaction.
    pub(crate) async fn get_background_task_in_tx(
        transaction: &mut Transaction<'_, Sqlite>,
        task_id: &str,
    ) -> Result<Option<BackgroundTaskSummary>, CoreError> {
        let sql = format!(
            "SELECT {BACKGROUND_TASK_COLUMNS} FROM proj_background_tasks WHERE task_id = ?"
        );
        let row = sqlx::query(AssertSqlSafe(sql))
            .bind(task_id)
            .fetch_optional(&mut **transaction)
            .await?;
        row.as_ref().map(background_task_from_row).transpose()
    }

    /// The background tasks of a thread, most recently active first.
    pub async fn list_background_tasks_by_thread(
        &self,
        thread_id: &str,
    ) -> Result<Vec<BackgroundTaskSummary>, CoreError> {
        let sql = format!(
            "SELECT {BACKGROUND_TASK_COLUMNS} FROM proj_background_tasks WHERE thread_id = ? \
             ORDER BY updated_at DESC, started_at DESC, task_id"
        );
        let rows = self
            .fetch_all_read(sqlx::query(AssertSqlSafe(sql)).bind(thread_id))
            .await?;
        rows.iter().map(background_task_from_row).collect()
    }

    /// Every background task of any thread that is still running.
    pub async fn list_running_background_tasks(
        &self,
    ) -> Result<Vec<BackgroundTaskSummary>, CoreError> {
        let sql = format!(
            "SELECT {BACKGROUND_TASK_COLUMNS} FROM proj_background_tasks \
             WHERE status = 'running' ORDER BY updated_at DESC, started_at DESC, task_id"
        );
        let rows = self.fetch_all_read(sqlx::query(AssertSqlSafe(sql))).await?;
        rows.iter().map(background_task_from_row).collect()
    }

    /// Converge every running background task of one turn to a terminal status.
    ///
    /// Returns the refreshed rows so the caller can publish them in the same commit. A row that
    /// already reached a terminal status keeps its first outcome.
    pub async fn close_running_background_tasks_for_turn(
        &self,
        turn_id: &str,
        status: BackgroundTaskStatus,
        now: i64,
    ) -> Result<Vec<BackgroundTaskSummary>, CoreError> {
        let mut transaction = self.begin_write().await?;
        let closed = Self::close_running_background_tasks_for_turn_in_tx(
            &mut transaction,
            turn_id,
            status,
            now,
        )
        .await?;
        transaction.commit().await?;
        Ok(closed)
    }

    /// Same as [`Self::close_running_background_tasks_for_turn`] inside an existing transaction.
    pub(crate) async fn close_running_background_tasks_for_turn_in_tx(
        transaction: &mut Transaction<'_, Sqlite>,
        turn_id: &str,
        status: BackgroundTaskStatus,
        now: i64,
    ) -> Result<Vec<BackgroundTaskSummary>, CoreError> {
        let sql = format!(
            "SELECT {BACKGROUND_TASK_COLUMNS} FROM proj_background_tasks \
             WHERE turn_id = ? AND status = ?"
        );
        let rows = sqlx::query(AssertSqlSafe(sql))
            .bind(turn_id)
            .bind(BackgroundTaskStatus::Running.as_str())
            .fetch_all(&mut **transaction)
            .await?;
        let mut closed = Vec::with_capacity(rows.len());
        for row in rows.iter() {
            let mut task = background_task_from_row(row)?;
            task.status = status;
            task.can_cancel = false;
            task.finished_at = Some(task.finished_at.unwrap_or(now));
            task.updated_at = now;
            Self::upsert_background_task_in_tx(transaction, &task).await?;
            closed.push(task);
        }
        Ok(closed)
    }

    /// Close every running background task of one thread, including tasks left by completed turns.
    pub(crate) async fn close_running_background_tasks_for_thread_in_tx(
        transaction: &mut Transaction<'_, Sqlite>,
        thread_id: &str,
        status: BackgroundTaskStatus,
        now: i64,
    ) -> Result<Vec<BackgroundTaskSummary>, CoreError> {
        let sql = format!(
            "SELECT {BACKGROUND_TASK_COLUMNS} FROM proj_background_tasks \
             WHERE thread_id = ? AND status = ?"
        );
        let rows = sqlx::query(AssertSqlSafe(sql))
            .bind(thread_id)
            .bind(BackgroundTaskStatus::Running.as_str())
            .fetch_all(&mut **transaction)
            .await?;
        let mut closed = Vec::with_capacity(rows.len());
        for row in rows.iter() {
            let mut task = background_task_from_row(row)?;
            task.status = status;
            task.can_cancel = false;
            task.finished_at = Some(task.finished_at.unwrap_or(now));
            task.updated_at = now;
            Self::upsert_background_task_in_tx(transaction, &task).await?;
            closed.push(task);
        }
        Ok(closed)
    }

    /// Close every running armed background task not already handled by a per-turn close.
    pub(crate) async fn close_running_armed_background_tasks_in_tx(
        transaction: &mut Transaction<'_, Sqlite>,
        status: BackgroundTaskStatus,
        now: i64,
    ) -> Result<Vec<BackgroundTaskSummary>, CoreError> {
        let sql = format!(
            "SELECT {BACKGROUND_TASK_COLUMNS} FROM proj_background_tasks \
             WHERE status = ? AND wake_policy = ?"
        );
        let rows = sqlx::query(AssertSqlSafe(sql))
            .bind(BackgroundTaskStatus::Running.as_str())
            .bind(BackgroundTaskWakePolicy::OnCompletion.as_str())
            .fetch_all(&mut **transaction)
            .await?;
        let mut closed = Vec::with_capacity(rows.len());
        for row in rows.iter() {
            let mut task = background_task_from_row(row)?;
            task.status = status;
            task.can_cancel = false;
            task.finished_at = Some(task.finished_at.unwrap_or(now));
            task.updated_at = now;
            Self::upsert_background_task_in_tx(transaction, &task).await?;
            closed.push(task);
        }
        Ok(closed)
    }

    /// Close every waiting turn wait of one turn, recording `status` and `now` as its end.
    pub(crate) async fn close_turn_waits_in_tx(
        transaction: &mut Transaction<'_, Sqlite>,
        turn_id: &str,
        status: &str,
        now: i64,
    ) -> Result<(), CoreError> {
        sqlx::query(
            "UPDATE proj_turn_waits SET status = ?, ended_at = ? \
             WHERE turn_id = ? AND status = 'waiting'",
        )
        .bind(status)
        .bind(now)
        .bind(turn_id)
        .execute(&mut **transaction)
        .await?;
        Ok(())
    }

    /// Start or refresh one background wait on a turn inside `transaction`.
    ///
    /// Any other waiting row of the same turn is closed as `replaced` first, so at most one row
    /// per turn projects onto `Turn.wait`.
    pub(crate) async fn start_turn_wait_in_tx(
        transaction: &mut Transaction<'_, Sqlite>,
        turn_id: &str,
        thread_id: &str,
        start: &TurnWaitStart<'_>,
    ) -> Result<(), CoreError> {
        sqlx::query(
            "UPDATE proj_turn_waits SET status = 'replaced', ended_at = ?, reason = 'replaced' \
             WHERE turn_id = ? AND status = 'waiting' AND wait_id <> ?",
        )
        .bind(start.started_at)
        .bind(turn_id)
        .bind(start.wait_id)
        .execute(&mut **transaction)
        .await?;
        let refs_json = serde_json::to_string(start.references)?;
        sqlx::query(
            "INSERT INTO proj_turn_waits \
             (wait_id, turn_id, thread_id, kind, status, summary, refs_json, started_at, \
              last_activity_at, deadline_at, ended_at, reason) \
             VALUES (?, ?, ?, ?, 'waiting', ?, ?, ?, ?, ?, NULL, NULL) \
             ON CONFLICT(turn_id, wait_id) DO UPDATE SET thread_id = excluded.thread_id, \
             kind = excluded.kind, status = 'waiting', summary = excluded.summary, \
             refs_json = excluded.refs_json, started_at = excluded.started_at, \
             last_activity_at = excluded.last_activity_at, deadline_at = excluded.deadline_at, \
             ended_at = NULL, reason = NULL",
        )
        .bind(start.wait_id)
        .bind(turn_id)
        .bind(thread_id)
        .bind(start.kind.as_str())
        .bind(start.summary)
        .bind(&refs_json)
        .bind(start.started_at)
        .bind(start.started_at)
        .bind(start.deadline_at)
        .execute(&mut **transaction)
        .await?;
        Ok(())
    }

    /// Refresh one waiting turn wait, reporting whether the row was still waiting.
    pub(crate) async fn update_turn_wait_in_tx(
        transaction: &mut Transaction<'_, Sqlite>,
        update: TurnWaitUpdate<'_>,
    ) -> Result<bool, CoreError> {
        let refs_json = serde_json::to_string(update.references)?;
        let affected = sqlx::query(
            "UPDATE proj_turn_waits SET kind = ?, summary = ?, refs_json = ?, \
             last_activity_at = ?, deadline_at = ? \
             WHERE turn_id = ? AND wait_id = ? AND status = 'waiting'",
        )
        .bind(update.kind.as_str())
        .bind(update.summary)
        .bind(&refs_json)
        .bind(update.now)
        .bind(update.deadline_at)
        .bind(update.turn_id)
        .bind(update.wait_id)
        .execute(&mut **transaction)
        .await?
        .rows_affected();
        Ok(affected > 0)
    }

    /// End one waiting turn wait with `outcome`, reporting whether it was still waiting.
    pub(crate) async fn end_turn_wait_in_tx(
        transaction: &mut Transaction<'_, Sqlite>,
        turn_id: &str,
        wait_id: &str,
        outcome: &str,
        now: i64,
    ) -> Result<bool, CoreError> {
        let affected = sqlx::query(
            "UPDATE proj_turn_waits SET status = ?, ended_at = ? \
             WHERE turn_id = ? AND wait_id = ? AND status = 'waiting'",
        )
        .bind(outcome)
        .bind(now)
        .bind(turn_id)
        .bind(wait_id)
        .execute(&mut **transaction)
        .await?
        .rows_affected();
        Ok(affected > 0)
    }

    /// Remove every background task row of one thread.
    pub async fn delete_background_tasks_for_thread(
        &self,
        thread_id: &str,
    ) -> Result<u64, CoreError> {
        let affected = sqlx::query("DELETE FROM proj_background_tasks WHERE thread_id = ?")
            .bind(thread_id)
            .execute(&self.write_pool)
            .await?
            .rows_affected();
        Ok(affected)
    }

    async fn require_project(&self, project_id: &str) -> Result<Project, CoreError> {
        let sql = format!("SELECT {PROJECT_COLUMNS} FROM proj_projects WHERE project_id = ?");
        let rows = self
            .fetch_all_read(sqlx::query(AssertSqlSafe(sql)).bind(project_id))
            .await?;
        rows.first()
            .map(project_from_row)
            .transpose()?
            .ok_or(CoreError::NotFound)
    }

    async fn require_workspace(&self, workspace_id: &str) -> Result<Workspace, CoreError> {
        let sql = format!("SELECT {WORKSPACE_COLUMNS} FROM proj_workspaces WHERE workspace_id = ?");
        let rows = self
            .fetch_all_read(sqlx::query(AssertSqlSafe(sql)).bind(workspace_id))
            .await?;
        rows.first()
            .map(workspace_from_row)
            .transpose()?
            .ok_or(CoreError::NotFound)
    }

    /// Overwrite a turn's durable outputs and terminal state inside `transaction`.
    ///
    /// The hot buffer owns the live deltas; this writes only the terminal snapshot, so it is called
    /// from the same transaction that commits the terminal event and releases the buffer. The
    /// refreshed row is read back inside the transaction and returned so the caller can publish
    /// exactly the persisted turn.
    #[allow(clippy::too_many_arguments)]
    pub async fn update_turn_outputs_in_tx(
        transaction: &mut Transaction<'_, Sqlite>,
        turn_id: &str,
        status: TurnStatus,
        assistant_message: Option<&str>,
        reasoning_summary: Option<&str>,
        assistant_blob_sha256: Option<&str>,
        tool_calls: &[ToolCallProgress],
        items: &[TurnItem],
        usage: Option<&TurnUsage>,
        error_code: Option<&str>,
        first_token_at: Option<i64>,
        finished_at: i64,
    ) -> Result<Turn, CoreError> {
        let tool_calls_json = serde_json::to_string(tool_calls)?;
        let items_json = serde_json::to_string(items)?;
        let usage_json = match usage {
            Some(usage) => Some(serde_json::to_string(usage)?),
            None => None,
        };
        sqlx::query(
            "UPDATE proj_turns SET status = ?, assistant_message = ?, reasoning_summary = ?, \
             assistant_blob_sha256 = ?, tool_calls_json = ?, items_json = ?, usage_json = ?, \
             error_code = ?, first_token_at = COALESCE(first_token_at, ?), finished_at = ? \
             WHERE turn_id = ?",
        )
        .bind(status.as_str())
        .bind(assistant_message)
        .bind(reasoning_summary)
        .bind(assistant_blob_sha256)
        .bind(&tool_calls_json)
        .bind(&items_json)
        .bind(usage_json)
        .bind(error_code)
        .bind(first_token_at)
        .bind(finished_at)
        .bind(turn_id)
        .execute(&mut **transaction)
        .await?;

        let terminal_wait_status = match status {
            TurnStatus::Completed => Some("completed"),
            TurnStatus::Failed => Some("failed"),
            TurnStatus::Cancelled => Some("cancelled"),
            TurnStatus::Interrupted => Some("interrupted"),
            _ => None,
        };
        if let Some(wait_status) = terminal_wait_status {
            Self::close_turn_waits_in_tx(transaction, turn_id, wait_status, finished_at).await?;
        }

        let sql = format!("SELECT {TURN_COLUMNS} FROM proj_turns WHERE turn_id = ?");
        let row = sqlx::query(AssertSqlSafe(sql))
            .bind(turn_id)
            .fetch_one(&mut **transaction)
            .await?;
        turn_from_row(&row)
    }

    /// Record or clear a turn's human-readable failure message inside `transaction`.
    ///
    /// The refreshed row is read back inside the transaction and returned so the caller can
    /// publish exactly the persisted turn.
    pub async fn set_turn_error_message_in_tx(
        transaction: &mut Transaction<'_, Sqlite>,
        turn_id: &str,
        error_message: Option<&str>,
    ) -> Result<Turn, CoreError> {
        sqlx::query("UPDATE proj_turns SET error_message = ?2 WHERE turn_id = ?1")
            .bind(turn_id)
            .bind(error_message)
            .execute(&mut **transaction)
            .await?;

        let sql = format!("SELECT {TURN_COLUMNS} FROM proj_turns WHERE turn_id = ?");
        let row = sqlx::query(AssertSqlSafe(sql))
            .bind(turn_id)
            .fetch_optional(&mut **transaction)
            .await?
            .ok_or(CoreError::NotFound)?;
        turn_from_row(&row)
    }

    /// Persist a thread's latest context-window occupancy inside `transaction`.
    pub(crate) async fn update_thread_context_usage_in_tx(
        transaction: &mut Transaction<'_, Sqlite>,
        thread_id: &str,
        context_usage: Option<&ContextUsage>,
        now: i64,
    ) -> Result<(), CoreError> {
        let context_usage_json = context_usage.map(serde_json::to_string).transpose()?;
        sqlx::query(
            "UPDATE proj_threads SET context_usage_json = ?, updated_at = ? WHERE thread_id = ?",
        )
        .bind(context_usage_json)
        .bind(now)
        .bind(thread_id)
        .execute(&mut **transaction)
        .await?;
        Ok(())
    }

    /// Turns still waiting in a thread's queue, in dequeue order.
    pub async fn list_queued_turns(&self, thread_id: &str) -> Result<Vec<Turn>, CoreError> {
        let sql = format!(
            "SELECT {TURN_COLUMNS} FROM proj_turns WHERE thread_id = ? AND status = 'queued' \
             AND origin != 'background_wake' \
             ORDER BY queue_position IS NULL, queue_position, created_at"
        );
        let rows = self
            .fetch_all_read(sqlx::query(AssertSqlSafe(sql)).bind(thread_id))
            .await?;
        rows.iter().map(turn_from_row).collect()
    }

    /// Approvals of a thread that no client has resolved yet.
    pub async fn list_pending_approvals(
        &self,
        thread_id: &str,
    ) -> Result<Vec<Approval>, CoreError> {
        let sql = format!(
            "SELECT {APPROVAL_COLUMNS} FROM proj_approvals \
             WHERE thread_id = ? AND status = 'pending' ORDER BY created_at, approval_id"
        );
        let rows = self
            .fetch_all_read(sqlx::query(AssertSqlSafe(sql)).bind(thread_id))
            .await?;
        rows.iter().map(approval_from_row).collect()
    }

    /// Highest sequence committed on a thread's event stream, or its persisted watermark.
    ///
    /// The watermark is the greater of the newest stored event sequence and
    /// `proj_threads.last_event_seq`, so pruning every event of a stream can never regress the
    /// cursor to zero.
    pub async fn committed_seq(&self, thread_id: &str) -> Result<i64, CoreError> {
        let rows = self
            .fetch_all_read(
                sqlx::query(
                    "SELECT MAX(\
                         COALESCE((SELECT MAX(seq) FROM events WHERE stream_id = ?), 0), \
                         COALESCE((SELECT last_event_seq FROM proj_threads WHERE thread_id = ?), 0)\
                     )",
                )
                .bind(thread_stream_id(thread_id))
                .bind(thread_id),
            )
            .await?;
        let row = rows.into_iter().next().ok_or(CoreError::NotFound)?;
        Ok(row.try_get::<i64, _>(0)?)
    }

    /// Committed observation events of one project or thread scope, in ascending sequence order.
    ///
    /// Only thread-stream rows that carry a stable
    /// [`crate::runtime::hooks::notification_hook_event_id`] are considered, so streaming noise and
    /// unclassified events never consume the bounded window. `thread_id` narrows to one thread and
    /// takes precedence over `project_id`, which otherwise keeps only threads belonging to that
    /// project. Both `None` returns no rows. With `newest_first` the newest `limit` observable
    /// events are selected (then returned ascending); otherwise the earliest `limit` after
    /// `after_seq` are returned. The boolean reports that more observable events exist beyond the
    /// returned window in the read direction.
    pub async fn list_observation_events(
        &self,
        project_id: Option<&str>,
        thread_id: Option<&str>,
        after_seq: i64,
        newest_first: bool,
        limit: usize,
    ) -> Result<(Vec<ObservationEventRecord>, bool), CoreError> {
        if limit == 0 || (project_id.is_none() && thread_id.is_none()) {
            return Ok((Vec::new(), false));
        }
        let stream_id = thread_id.map(thread_stream_id);
        let batch_size = i64::try_from(limit.saturating_mul(4).clamp(32, 512)).unwrap_or(512);
        let mut collected: Vec<ObservationEventRecord> = Vec::new();
        let mut has_more = false;
        let mut ascending_lower = after_seq;
        let mut descending_upper = i64::MAX;
        loop {
            let mut sql = String::from(
                "SELECT e.seq, e.stream_id, e.payload_json, e.created_at FROM events e \
                 WHERE e.seq > ? AND e.event_type IN ('approval_requested', 'approval_resolved', \
                 'action_approval_requested', 'action_approval_resolved', \
                 'browser_approval_requested', 'browser_approval_resolved', 'auth_required', \
                 'turn_completed', 'turn_updated', 'turn_interrupted', 'background_task_updated', \
                 'agent_team_guardrail_blocked')",
            );
            if newest_first {
                sql.push_str(" AND e.seq < ?");
            }
            if stream_id.is_some() {
                sql.push_str(" AND e.stream_id = ?");
            } else {
                sql.push_str(
                    " AND e.stream_id IN (SELECT 'thread:' || t.thread_id FROM proj_threads t \
                     WHERE t.project_id = ?)",
                );
            }
            sql.push_str(if newest_first {
                " ORDER BY e.seq DESC LIMIT ?"
            } else {
                " ORDER BY e.seq ASC LIMIT ?"
            });
            let mut query = sqlx::query(AssertSqlSafe(sql)).bind(ascending_lower);
            if newest_first {
                query = query.bind(descending_upper);
            }
            query = match (&stream_id, project_id) {
                (Some(stream_id), _) => query.bind(stream_id),
                (None, Some(project_id)) => query.bind(project_id),
                (None, None) => return Ok((Vec::new(), false)),
            };
            let rows = self.fetch_all_read(query.bind(batch_size)).await?;
            if rows.is_empty() {
                break;
            }
            let row_count = rows.len();
            let mut last_seq = 0;
            for row in &rows {
                let seq: i64 = row.try_get("seq")?;
                last_seq = seq;
                let payload_json: String = row.try_get("payload_json")?;
                let stream: String = row.try_get("stream_id")?;
                let created_at: i64 = row.try_get("created_at")?;
                let event = serde_json::from_str::<ServerEvent>(&payload_json)?;
                if let Some(hook_event_id) =
                    crate::runtime::hooks::notification_hook_event_id(&event, seq)
                {
                    collected.push(ObservationEventRecord {
                        seq,
                        thread_id: stream.strip_prefix("thread:").unwrap_or(&stream).to_owned(),
                        event,
                        hook_event_id,
                        created_at,
                    });
                    if collected.len() > limit {
                        has_more = true;
                        break;
                    }
                }
            }
            if collected.len() > limit || row_count < usize::try_from(batch_size).unwrap_or(512) {
                break;
            }
            if newest_first {
                descending_upper = last_seq;
            } else {
                ascending_lower = last_seq;
            }
        }
        if collected.len() > limit {
            collected.truncate(limit);
        }
        if newest_first {
            collected.reverse();
        }
        Ok((collected, has_more))
    }

    /// Committed events of `stream_id` with `after_seq < seq <= upto_seq`.
    pub async fn events_after(
        &self,
        stream_id: &str,
        after_seq: i64,
        upto_seq: i64,
    ) -> Result<Vec<EventEnvelope>, CoreError> {
        let rows = self
            .fetch_all_read(
                sqlx::query(
                    "SELECT seq, stream_id, payload_json FROM events \
                     WHERE stream_id = ? AND seq > ? AND seq <= ? ORDER BY seq",
                )
                .bind(stream_id)
                .bind(after_seq)
                .bind(upto_seq),
            )
            .await?;
        let mut events = Vec::with_capacity(rows.len());
        for row in &rows {
            let payload_json: String = row.try_get("payload_json")?;
            let seq: i64 = row.try_get("seq")?;
            let event = serde_json::from_str::<ServerEvent>(&payload_json)?;
            let hook_event_id = crate::runtime::hooks::notification_hook_event_id(&event, seq);
            events.push(EventEnvelope {
                seq,
                stream_id: row.try_get("stream_id")?,
                event,
                hook_event_id,
            });
        }
        Ok(events)
    }

    /// Timeline cards of a thread, ordered by their committed stream sequence.
    ///
    /// An activity is persisted as an `activity` event row, so reading the thread's stream is the
    /// authoritative activity history a subscription snapshot can merge without a second table.
    pub async fn list_thread_activities(
        &self,
        thread_id: &str,
    ) -> Result<Vec<Activity>, CoreError> {
        let rows = self
            .fetch_all_read(
                sqlx::query(
                    "SELECT payload_json FROM events \
                     WHERE stream_id = ? AND event_type = 'activity' ORDER BY seq",
                )
                .bind(thread_stream_id(thread_id)),
            )
            .await?;
        let mut activities = Vec::with_capacity(rows.len());
        for row in &rows {
            let payload_json: String = row.try_get("payload_json")?;
            if let ServerEvent::Activity { activity } =
                serde_json::from_str::<ServerEvent>(&payload_json)?
            {
                activities.push(activity);
            }
        }
        Ok(activities)
    }

    /// The newest committed events of `stream_id` in `(after_seq, upto_seq]`, up to `limit` rows.
    ///
    /// The rows are read newest first so the bound keeps the events closest to the current state
    /// instead of the oldest ones, then returned in ascending sequence order. The flag reports that
    /// older events were dropped, so a caller can tell a complete replay from a windowed one.
    /// Event types named in `exclude_event_types` are skipped before the bound applies.
    pub async fn events_after_bounded(
        &self,
        stream_id: &str,
        after_seq: i64,
        upto_seq: i64,
        limit: usize,
        exclude_event_types: &[&str],
    ) -> Result<(Vec<EventEnvelope>, bool), CoreError> {
        let mut sql = String::from(
            "SELECT seq, stream_id, payload_json FROM events \
             WHERE stream_id = ? AND seq > ? AND seq <= ?",
        );
        if !exclude_event_types.is_empty() {
            sql.push_str(" AND event_type NOT IN (");
            for index in 0..exclude_event_types.len() {
                if index > 0 {
                    sql.push_str(", ");
                }
                sql.push('?');
            }
            sql.push(')');
        }
        sql.push_str(" ORDER BY seq DESC LIMIT ?");
        let mut query = sqlx::query(AssertSqlSafe(sql))
            .bind(stream_id)
            .bind(after_seq)
            .bind(upto_seq);
        for event_type in exclude_event_types {
            query = query.bind(*event_type);
        }
        let fetch = i64::try_from(limit.saturating_add(1)).unwrap_or(i64::MAX);
        let rows = self.fetch_all_read(query.bind(fetch)).await?;
        let stale_cursor = after_seq > 0 && after_seq < self.min_retained_seq().await?;
        let truncated = rows.len() > limit || stale_cursor;
        let mut events = Vec::with_capacity(rows.len().min(limit));
        for row in rows.iter().take(limit) {
            let payload_json: String = row.try_get("payload_json")?;
            let seq: i64 = row.try_get("seq")?;
            let event = serde_json::from_str::<ServerEvent>(&payload_json)?;
            let hook_event_id = crate::runtime::hooks::notification_hook_event_id(&event, seq);
            events.push(EventEnvelope {
                seq,
                stream_id: row.try_get("stream_id")?,
                event,
                hook_event_id,
            });
        }
        events.reverse();
        Ok((events, truncated))
    }

    /// Read every durable part of one thread subscription inside one explicit read transaction.
    ///
    /// The read-only connection runs `BEGIN` once and performs every query on that connection, so
    /// the returned snapshot is fixed to a single WAL read snapshot instead of stitching
    /// independent auto-commit reads together. The caller must attach its live event receiver
    /// before invoking this read.
    ///
    /// When `turn_limit` is supplied, the newest turns are selected by `ordinal DESC` and returned
    /// ascending; every active turn is unioned back in even when outside that window, and
    /// `turns_truncated` reports omitted turns. `None` keeps the full ordered history. Activities
    /// are always returned in full because timeline cards are permanent and cannot be rebuilt from
    /// turns.
    pub async fn read_thread_subscription_snapshot(
        &self,
        thread_id: &str,
        turn_limit: Option<u32>,
        last_seq: i64,
        max_replay: usize,
        exclude_event_types: &[&str],
    ) -> Result<ThreadSubscriptionSnapshot, CoreError> {
        let deadline = read_deadline(self.config.read_timeout);
        let mut conn = self.read_pool.acquire().await?;
        install_timeout(&mut conn, deadline).await?;
        let result = Self::thread_subscription_snapshot_tx(
            &mut conn,
            thread_id,
            turn_limit,
            last_seq,
            max_replay,
            exclude_event_types,
        )
        .await;
        clear_timeout(&mut conn).await;
        let snapshot = match result {
            Err(CoreError::Storage(error)) => return Err(map_read_error(error)),
            other => other?,
        };
        // Each run's changed files are projected from that run's own `kind = 'tool'` items, the
        // same way `list_subagent_summaries` and the completion event build them.
        let blobs = self.blob_store();
        let mut snapshot = snapshot;
        for summary in &mut snapshot.subagents {
            summary.changed_files = crate::subagent_files::changed_files_for_subagent(
                self,
                &blobs,
                &summary.subagent_id,
            )
            .await?;
        }
        Ok(snapshot)
    }

    async fn thread_subscription_snapshot_tx(
        conn: &mut sqlx::pool::PoolConnection<Sqlite>,
        thread_id: &str,
        turn_limit: Option<u32>,
        last_seq: i64,
        max_replay: usize,
        exclude_event_types: &[&str],
    ) -> Result<ThreadSubscriptionSnapshot, CoreError> {
        sqlx::query("BEGIN").execute(&mut **conn).await?;
        let outcome = Self::thread_subscription_snapshot_queries(
            conn,
            thread_id,
            turn_limit,
            last_seq,
            max_replay,
            exclude_event_types,
        )
        .await;
        match outcome {
            Ok(snapshot) => match sqlx::query("COMMIT").execute(&mut **conn).await {
                Ok(_) => Ok(snapshot),
                Err(error) => {
                    let _ = sqlx::query("ROLLBACK").execute(&mut **conn).await;
                    Err(CoreError::Storage(error))
                }
            },
            Err(error) => {
                let _ = sqlx::query("ROLLBACK").execute(&mut **conn).await;
                Err(error)
            }
        }
    }

    async fn thread_subscription_snapshot_queries(
        conn: &mut SqliteConnection,
        thread_id: &str,
        turn_limit: Option<u32>,
        last_seq: i64,
        max_replay: usize,
        exclude_event_types: &[&str],
    ) -> Result<ThreadSubscriptionSnapshot, CoreError> {
        let thread_sql = format!("SELECT {THREAD_COLUMNS} FROM proj_threads WHERE thread_id = ?");
        let row = sqlx::query(AssertSqlSafe(thread_sql))
            .bind(thread_id)
            .fetch_optional(&mut *conn)
            .await?;
        let thread = row
            .as_ref()
            .map(thread_from_row)
            .transpose()?
            .ok_or(CoreError::NotFound)?;

        let (turns, turns_truncated) = if let Some(limit) = turn_limit {
            let sql = format!(
                "SELECT {TURN_COLUMNS} FROM proj_turns WHERE thread_id = ? \
                 ORDER BY ordinal DESC, created_at DESC LIMIT ?"
            );
            let rows = sqlx::query(AssertSqlSafe(sql))
                .bind(thread_id)
                .bind(i64::from(limit))
                .fetch_all(&mut *conn)
                .await?;
            let mut turns: Vec<Turn> = rows.iter().map(turn_from_row).collect::<Result<_, _>>()?;
            turns.reverse();
            let active_sql = format!(
                "SELECT {TURN_COLUMNS} FROM proj_turns \
                 WHERE thread_id = ? AND status IN ('preparing', 'running', 'waiting_approval') \
                 ORDER BY ordinal, created_at"
            );
            let active_rows = sqlx::query(AssertSqlSafe(active_sql))
                .bind(thread_id)
                .fetch_all(&mut *conn)
                .await?;
            let active_turns: Vec<Turn> = active_rows
                .iter()
                .map(turn_from_row)
                .collect::<Result<_, _>>()?;
            let mut seen: HashSet<String> = turns.iter().map(|turn| turn.turn_id.clone()).collect();
            for active in active_turns {
                if seen.insert(active.turn_id.clone()) {
                    turns.push(active);
                }
            }
            turns.sort_by(|left, right| {
                left.ordinal
                    .cmp(&right.ordinal)
                    .then_with(|| left.created_at.cmp(&right.created_at))
            });
            let total: i64 =
                sqlx::query_scalar("SELECT COUNT(*) FROM proj_turns WHERE thread_id = ?")
                    .bind(thread_id)
                    .fetch_one(&mut *conn)
                    .await?;
            let truncated = total > i64::try_from(turns.len()).unwrap_or(i64::MAX);
            (turns, truncated)
        } else {
            let sql = format!(
                "SELECT {TURN_COLUMNS} FROM proj_turns WHERE thread_id = ? \
                 ORDER BY ordinal, created_at"
            );
            let rows = sqlx::query(AssertSqlSafe(sql))
                .bind(thread_id)
                .fetch_all(&mut *conn)
                .await?;
            let turns: Vec<Turn> = rows.iter().map(turn_from_row).collect::<Result<_, _>>()?;
            (turns, false)
        };
        let oldest_turn_ordinal = turns.first().map(|turn| turn.ordinal);

        let queued_sql = format!(
            "SELECT {TURN_COLUMNS} FROM proj_turns WHERE thread_id = ? AND status = 'queued' \
             AND origin != 'background_wake' \
             ORDER BY queue_position IS NULL, queue_position, created_at"
        );
        let queued_rows = sqlx::query(AssertSqlSafe(queued_sql))
            .bind(thread_id)
            .fetch_all(&mut *conn)
            .await?;
        let queued_turns: Vec<Turn> = queued_rows
            .iter()
            .map(turn_from_row)
            .collect::<Result<_, _>>()?;

        let approvals_sql = format!(
            "SELECT {APPROVAL_COLUMNS} FROM proj_approvals \
             WHERE thread_id = ? ORDER BY created_at, approval_id"
        );
        let approval_rows = sqlx::query(AssertSqlSafe(approvals_sql))
            .bind(thread_id)
            .fetch_all(&mut *conn)
            .await?;
        let approvals: Vec<Approval> = approval_rows
            .iter()
            .map(approval_from_row)
            .collect::<Result<_, _>>()?;

        let actions_sql = format!(
            "SELECT {ACTION_APPROVAL_COLUMNS} FROM proj_action_approvals \
             WHERE workspace_id = ? AND status = 'pending' ORDER BY created_at, approval_id"
        );
        let action_rows = sqlx::query(AssertSqlSafe(actions_sql))
            .bind(&thread.workspace_id)
            .fetch_all(&mut *conn)
            .await?;
        let action_approvals: Vec<ActionApproval> = action_rows
            .iter()
            .map(action_approval_from_row)
            .map(|record| record.and_then(|record| action_approval_to_wire(&record)))
            .collect::<Result<_, _>>()?;

        let attachments_sql = format!(
            "SELECT {ATTACHMENT_COLUMNS} FROM attachments WHERE thread_id = ? \
             ORDER BY created_at, attachment_id"
        );
        let attachment_rows = sqlx::query(AssertSqlSafe(attachments_sql))
            .bind(thread_id)
            .fetch_all(&mut *conn)
            .await?;
        let attachments: Vec<AttachmentInfo> = attachment_rows
            .iter()
            .map(attachment_from_row)
            .map(|record| record.map(|record| attachment_to_wire(&record, thread_id)))
            .collect::<Result<_, _>>()?;

        let subagents_sql = format!(
            "SELECT {SUBAGENT_COLUMNS} FROM proj_subagents WHERE thread_id = ? \
             ORDER BY started_at, subagent_id"
        );
        let subagent_rows = sqlx::query(AssertSqlSafe(subagents_sql))
            .bind(thread_id)
            .fetch_all(&mut *conn)
            .await?;
        let subagents: Vec<SubagentSummary> = subagent_rows
            .iter()
            .map(|row| subagent_from_row(row).map(SubagentSummary::from))
            .collect::<Result<_, _>>()?;

        let tasks_sql = format!(
            "SELECT {BACKGROUND_TASK_COLUMNS} FROM proj_background_tasks WHERE thread_id = ? \
             ORDER BY updated_at DESC, started_at DESC, task_id"
        );
        let task_rows = sqlx::query(AssertSqlSafe(tasks_sql))
            .bind(thread_id)
            .fetch_all(&mut *conn)
            .await?;
        let background_tasks: Vec<BackgroundTaskSummary> = task_rows
            .iter()
            .map(background_task_from_row)
            .collect::<Result<_, _>>()?;

        let activity_rows = sqlx::query(
            "SELECT payload_json FROM events \
             WHERE stream_id = ? AND event_type = 'activity' ORDER BY seq",
        )
        .bind(thread_stream_id(thread_id))
        .fetch_all(&mut *conn)
        .await?;
        let mut activities = Vec::with_capacity(activity_rows.len());
        for row in &activity_rows {
            let payload_json: String = row.try_get("payload_json")?;
            if let ServerEvent::Activity { activity } =
                serde_json::from_str::<ServerEvent>(&payload_json)?
            {
                activities.push(activity);
            }
        }

        let committed_seq: i64 = sqlx::query_scalar(
            "SELECT MAX(\
                 COALESCE((SELECT MAX(seq) FROM events WHERE stream_id = ?), 0), \
                 COALESCE((SELECT last_event_seq FROM proj_threads WHERE thread_id = ?), 0)\
             )",
        )
        .bind(thread_stream_id(thread_id))
        .bind(thread_id)
        .fetch_one(&mut *conn)
        .await?;

        let mut replay_sql = String::from(
            "SELECT seq, stream_id, payload_json FROM events \
             WHERE stream_id = ? AND seq > ? AND seq <= ?",
        );
        if !exclude_event_types.is_empty() {
            replay_sql.push_str(" AND event_type NOT IN (");
            for index in 0..exclude_event_types.len() {
                if index > 0 {
                    replay_sql.push_str(", ");
                }
                replay_sql.push('?');
            }
            replay_sql.push(')');
        }
        replay_sql.push_str(" ORDER BY seq DESC LIMIT ?");
        let mut replay_query = sqlx::query(AssertSqlSafe(replay_sql))
            .bind(thread_stream_id(thread_id))
            .bind(last_seq)
            .bind(committed_seq);
        for event_type in exclude_event_types {
            replay_query = replay_query.bind(*event_type);
        }
        let fetch = i64::try_from(max_replay.saturating_add(1)).unwrap_or(i64::MAX);
        let replay_rows = replay_query.bind(fetch).fetch_all(&mut *conn).await?;
        let min_retained: Option<i64> = sqlx::query_scalar(
            "SELECT value FROM maintenance_state WHERE key = 'min_retained_seq'",
        )
        .fetch_optional(&mut *conn)
        .await?;
        let replay_truncated = replay_rows.len() > max_replay
            || (last_seq > 0 && last_seq < min_retained.unwrap_or_default());
        let mut replay = Vec::with_capacity(replay_rows.len().min(max_replay));
        for row in replay_rows.iter().take(max_replay) {
            let payload_json: String = row.try_get("payload_json")?;
            let seq: i64 = row.try_get("seq")?;
            let event = serde_json::from_str::<ServerEvent>(&payload_json)?;
            let hook_event_id = crate::runtime::hooks::notification_hook_event_id(&event, seq);
            replay.push(EventEnvelope {
                seq,
                stream_id: row.try_get("stream_id")?,
                event,
                hook_event_id,
            });
        }
        replay.reverse();

        let hidden: Option<i64> =
            sqlx::query_scalar("SELECT hidden FROM proj_projects WHERE project_id = ?")
                .bind(&thread.project_id)
                .fetch_optional(&mut *conn)
                .await?;
        let hidden_project = hidden.unwrap_or_default() != 0;

        let workspace_sql =
            format!("SELECT {WORKSPACE_COLUMNS} FROM proj_workspaces WHERE workspace_id = ?");
        let workspace_row = sqlx::query(AssertSqlSafe(workspace_sql))
            .bind(&thread.workspace_id)
            .fetch_optional(&mut *conn)
            .await?;
        let workspace = workspace_row.as_ref().map(workspace_from_row).transpose()?;

        let agent_team_workers_sql = format!(
            "SELECT {} FROM proj_agent_team_workers WHERE parent_thread_id = ? \
             ORDER BY created_at ASC, worker_id ASC",
            agent_team::AGENT_TEAM_WORKER_COLUMNS
        );
        let agent_team_worker_rows = sqlx::query(AssertSqlSafe(agent_team_workers_sql))
            .bind(thread_id)
            .fetch_all(&mut *conn)
            .await?;
        let agent_team_workers: Vec<AgentTeamWorkerSummary> = agent_team_worker_rows
            .iter()
            .map(agent_team::agent_team_worker_from_row)
            .collect::<Result<_, _>>()?;

        let agent_team_policy_sql = format!(
            "SELECT {} FROM agent_team_policy WHERE id = 1",
            agent_team::AGENT_TEAM_POLICY_COLUMNS
        );
        let agent_team_policy_row = sqlx::query(AssertSqlSafe(agent_team_policy_sql))
            .fetch_optional(&mut *conn)
            .await?;
        let agent_team_policy = Some(match agent_team_policy_row.as_ref() {
            Some(row) => agent_team::agent_team_policy_from_row(row)?,
            None => AgentTeamPolicy::default(),
        });

        let playbook_runs_sql = format!(
            "SELECT {} FROM proj_agent_team_playbook_runs WHERE thread_id = ? \
             ORDER BY started_at ASC, playbook_run_id ASC",
            agent_team::AGENT_TEAM_PLAYBOOK_RUN_COLUMNS
        );
        let playbook_run_rows = sqlx::query(AssertSqlSafe(playbook_runs_sql))
            .bind(thread_id)
            .fetch_all(&mut *conn)
            .await?;
        let agent_team_playbook_runs: Vec<AgentTeamPlaybookRun> = playbook_run_rows
            .iter()
            .map(agent_team::agent_team_playbook_run_from_row)
            .collect::<Result<_, _>>()?;

        let artifacts_sql = format!(
            "SELECT {} FROM proj_thread_artifacts WHERE thread_id = ? \
             ORDER BY created_at ASC, artifact_id ASC",
            artifacts::THREAD_ARTIFACT_COLUMNS
        );
        let artifact_rows = sqlx::query(AssertSqlSafe(artifacts_sql))
            .bind(thread_id)
            .fetch_all(&mut *conn)
            .await?;
        let thread_artifacts: Vec<ThreadArtifact> = artifact_rows
            .iter()
            .map(artifacts::thread_artifact_from_row)
            .collect::<Result<_, _>>()?;

        Ok(ThreadSubscriptionSnapshot {
            thread,
            turns,
            turns_truncated,
            oldest_turn_ordinal,
            queued_turns,
            approvals,
            action_approvals,
            attachments,
            subagents,
            background_tasks,
            activities,
            committed_seq,
            replay,
            replay_truncated,
            hidden_project,
            workspace,
            agent_team_workers,
            agent_team_policy,
            agent_team_playbook_runs,
            thread_artifacts,
        })
    }

    /// Result data stored for an already accepted command, if any.
    pub async fn command_receipt(
        &self,
        command_id: &str,
    ) -> Result<Option<serde_json::Value>, CoreError> {
        let rows = self
            .fetch_all_read(
                sqlx::query("SELECT result_json FROM command_receipts WHERE command_id = ?")
                    .bind(command_id),
            )
            .await?;
        let Some(row) = rows.first() else {
            return Ok(None);
        };
        match row.try_get::<Option<String>, _>("result_json")? {
            Some(raw) => Ok(Some(serde_json::from_str(&raw)?)),
            None => Ok(Some(serde_json::Value::Null)),
        }
    }

    /// Effect type of a persisted outbox row.
    pub async fn outbox_effect_type(&self, effect_id: &str) -> Result<Option<String>, CoreError> {
        let rows = self
            .fetch_all_read(
                sqlx::query("SELECT effect_type FROM outbox_effects WHERE effect_id = ?")
                    .bind(effect_id),
            )
            .await?;
        rows.first()
            .map(|row| row.try_get::<String, _>("effect_type"))
            .transpose()
            .map_err(CoreError::from)
    }

    async fn fetch_all_read(
        &self,
        query: Query<'_, Sqlite, SqliteArguments>,
    ) -> Result<Vec<SqliteRow>, CoreError> {
        let deadline = read_deadline(self.config.read_timeout);
        let mut conn = self.read_pool.acquire().await?;
        install_timeout(&mut conn, deadline).await?;
        let result = query.fetch_all(&mut *conn).await;
        clear_timeout(&mut conn).await;
        result.map_err(map_read_error)
    }
}

/// Escape a search term for a SQLite `LIKE ... ESCAPE '\'` pattern.
fn escape_like(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for character in value.chars() {
        match character {
            '\\' => escaped.push_str("\\\\"),
            '%' => escaped.push_str("\\%"),
            '_' => escaped.push_str("\\_"),
            _ => escaped.push(character),
        }
    }
    escaped
}

/// Running token and cost total of one usage group.
struct UsageAccumulator {
    input_tokens: u64,
    output_tokens: u64,
    total_tokens: u64,
    cost_usd: f64,
    reported_cost_usd: f64,
    reported_turns: u64,
    missing_turns: u64,
    turns: u64,
    all_costed: bool,
}

impl Default for UsageAccumulator {
    fn default() -> Self {
        Self {
            input_tokens: 0,
            output_tokens: 0,
            total_tokens: 0,
            cost_usd: 0.0,
            reported_cost_usd: 0.0,
            reported_turns: 0,
            missing_turns: 0,
            turns: 0,
            all_costed: true,
        }
    }
}

impl UsageAccumulator {
    fn add(&mut self, usage: Option<&TurnUsage>) {
        self.turns += 1;
        let Some(usage) = usage else {
            self.all_costed = false;
            self.missing_turns += 1;
            return;
        };
        self.input_tokens = self.input_tokens.saturating_add(usage.input_tokens);
        self.output_tokens = self.output_tokens.saturating_add(usage.output_tokens);
        self.total_tokens = self.total_tokens.saturating_add(usage.total_tokens);
        match usage.cost_usd {
            Some(cost) if cost.is_finite() => {
                self.cost_usd += cost;
                self.reported_cost_usd += cost;
                self.reported_turns += 1;
            }
            _ => {
                self.all_costed = false;
                self.missing_turns += 1;
            }
        }
    }

    fn finish(&self) -> TurnUsage {
        let cost_usd = (self.turns > 0 && self.all_costed && self.cost_usd.is_finite())
            .then_some(self.cost_usd);
        TurnUsage {
            input_tokens: self.input_tokens,
            output_tokens: self.output_tokens,
            total_tokens: self.total_tokens,
            cost_usd,
            generation_ms: None,
        }
    }

    fn cost(&self) -> UsageCost {
        UsageCost {
            reported_usd: if self.reported_cost_usd.is_finite() {
                self.reported_cost_usd
            } else {
                0.0
            },
            reported_turns: self.reported_turns,
            missing_turns: self.missing_turns,
        }
    }

    fn finish_bucket(&self, key: &str) -> UsageBucket {
        UsageBucket {
            key: key.to_owned(),
            usage: self.finish(),
            cost: self.cost(),
        }
    }
}

/// Project grouped accumulators into the wire groups in stable key order.
fn usage_groups(groups: BTreeMap<String, UsageAccumulator>) -> Vec<UsageGroup> {
    groups
        .into_iter()
        .map(|(key, accumulator)| UsageGroup {
            key,
            usage: accumulator.finish(),
            cost: accumulator.cost(),
        })
        .collect()
}

/// Parse a `YYYY-MM-DD` local calendar date key into days since 1970-01-01.
fn parse_date_key(key: &str) -> Option<i64> {
    let mut parts = key.split('-');
    let year: i64 = parts.next()?.parse().ok()?;
    let month: u32 = parts.next()?.parse().ok()?;
    let day: u32 = parts.next()?.parse().ok()?;
    if parts.next().is_some() || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    Some(crate::days_from_civil(year, month, day))
}

/// Proleptic Gregorian civil date of days since 1970-01-01.
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = mp + if mp < 10 { 3 } else { -9 };
    (year + i64::from(month <= 2), month as u32, day as u32)
}

/// Format days since 1970-01-01 as a `YYYY-MM-DD` key.
fn date_key(days: i64) -> String {
    let (year, month, day) = civil_from_days(days);
    format!("{year:04}-{month:02}-{day:02}")
}

/// Monday (Monday = 0) on or before `days`.
fn monday_of_day(days: i64) -> i64 {
    days - (days + 3).rem_euclid(7)
}

/// Monday-start week key of a `YYYY-MM-DD` day key.
fn monday_key(key: &str) -> Option<String> {
    Some(date_key(monday_of_day(parse_date_key(key)?)))
}

/// Deadline in epoch milliseconds used by the per-query progress handler.
fn read_deadline(timeout: Duration) -> i64 {
    crate::now_ms() + timeout.as_millis() as i64
}

/// Install a progress handler that aborts the next statement once `deadline` passes.
///
/// The handler lives on the SQLite handle itself rather than around the future, so the statement
/// is interrupted inside SQLite even while the Tokio task is not being polled.
async fn install_timeout(
    conn: &mut sqlx::pool::PoolConnection<Sqlite>,
    deadline: i64,
) -> Result<(), CoreError> {
    let mut handle = conn.lock_handle().await?;
    handle.set_progress_handler(PROGRESS_INSTRUCTIONS, move || crate::now_ms() <= deadline);
    Ok(())
}

/// Remove the progress handler installed by [`install_timeout`].
///
/// This runs after every query, including failed and interrupted ones, so a pooled connection is
/// never returned with a stale deadline attached.
async fn clear_timeout(conn: &mut sqlx::pool::PoolConnection<Sqlite>) {
    if let Ok(mut handle) = conn.lock_handle().await {
        handle.remove_progress_handler();
    }
}

fn map_read_error(error: sqlx::Error) -> CoreError {
    if let sqlx::Error::Database(database_error) = &error {
        let interrupted = database_error.code().as_deref() == Some("9")
            || database_error
                .message()
                .to_ascii_lowercase()
                .contains("interrupted");
        if interrupted {
            return CoreError::Timeout;
        }
    }
    CoreError::Storage(error)
}

fn decode_wire_enum<T: serde::de::DeserializeOwned>(raw: &str) -> Result<T, CoreError> {
    Ok(serde_json::from_value(serde_json::Value::String(
        raw.to_string(),
    ))?)
}

/// Decode a thread projection row selected with [`THREAD_COLUMNS`].
pub(crate) fn thread_from_row(row: &SqliteRow) -> Result<Thread, CoreError> {
    Ok(Thread {
        thread_id: row.try_get("thread_id")?,
        project_id: row.try_get("project_id")?,
        workspace_id: row.try_get("workspace_id")?,
        title: row.try_get("title")?,
        status: decode_wire_enum::<ThreadStatus>(&row.try_get::<String, _>("status")?)?,
        provider: row.try_get("provider")?,
        provider_session_id: row.try_get("provider_session_id")?,
        model: row.try_get("model")?,
        reasoning_effort: row.try_get("reasoning_effort")?,
        permission_mode: decode_wire_enum::<PermissionMode>(
            &row.try_get::<String, _>("permission_mode")?,
        )?,
        interaction_mode: decode_wire_enum::<InteractionMode>(
            &row.try_get::<String, _>("interaction_mode")?,
        )?,
        queue_held: row.try_get::<i64, _>("queue_held")? != 0,
        last_event_seq: row.try_get("last_event_seq")?,
        updated_at: row.try_get("updated_at")?,
        archived_at: row.try_get("archived_at")?,
        pinned_at: row.try_get("pinned_at")?,
        completed_at: row.try_get("completed_at")?,
        forked_from_thread_id: row.try_get("forked_from_thread_id")?,
        context_usage: row
            .try_get::<Option<String>, _>("context_usage_json")?
            .map(|raw| serde_json::from_str(&raw))
            .transpose()?,
        queued_count: u32::try_from(row.try_get::<i64, _>("queued_count")?).map_err(|_| {
            CoreError::Internal("queued turn count must not be negative".to_owned())
        })?,
        team_mode: decode_wire_enum::<ThreadTeamMode>(&row.try_get::<String, _>("team_mode")?)?,
        promoted_to_orchestrator_after_turn_id: row
            .try_get("promoted_to_orchestrator_after_turn_id")?,
        promoted_discussion_rounds: row
            .try_get::<Option<i64>, _>("promoted_discussion_rounds")?
            .map(|value| {
                u32::try_from(value).map_err(|_| {
                    CoreError::Internal(
                        "stored promoted_discussion_rounds must not be negative".to_owned(),
                    )
                })
            })
            .transpose()?,
    })
}

/// Decode a project projection row selected with [`PROJECT_COLUMNS`].
pub(crate) fn project_from_row(row: &SqliteRow) -> Result<Project, CoreError> {
    Ok(Project {
        project_id: row.try_get("project_id")?,
        name: row.try_get("name")?,
        root_path: row.try_get("root_path")?,
        default_branch: row.try_get("default_branch")?,
        created_at: row.try_get("created_at")?,
        updated_at: row.try_get("updated_at")?,
        auto_worktree: Some(row.try_get::<i64, _>("auto_worktree")? != 0),
    })
}

/// Whether `candidate` is already one of the stored project roots.
///
/// A stored root is compared as written and, when it still resolves, by canonical form, so an
/// alias reached through a symlink still conflicts with the directory itself.
fn root_is_registered(stored_roots: &[String], candidate: &Path) -> bool {
    stored_roots.iter().any(|stored| {
        let stored_path = Path::new(stored);
        stored_path == candidate
            || std::fs::canonicalize(stored_path).is_ok_and(|path| path == candidate)
    })
}

/// Stored roots of every project other than `project_id`, read inside a write transaction.
async fn registered_project_roots_except(
    transaction: &mut Transaction<'_, Sqlite>,
    project_id: &str,
) -> Result<Vec<String>, CoreError> {
    Ok(
        sqlx::query_scalar("SELECT root_path FROM proj_projects WHERE project_id <> ?")
            .bind(project_id)
            .fetch_all(&mut **transaction)
            .await?,
    )
}

/// The hidden "No Project" row, read inside an open write transaction.
async fn no_project_in_tx(
    transaction: &mut Transaction<'_, Sqlite>,
) -> Result<Option<Project>, CoreError> {
    let sql = format!("SELECT {PROJECT_COLUMNS} FROM proj_projects WHERE project_id = ?");
    let row = sqlx::query(AssertSqlSafe(sql))
        .bind(NO_PROJECT_ID)
        .fetch_optional(&mut **transaction)
        .await?;
    row.as_ref().map(project_from_row).transpose()
}

/// Decode a workspace projection row selected with [`WORKSPACE_COLUMNS`].
pub(crate) fn review_note_from_row(row: &SqliteRow) -> Result<ReviewNote, CoreError> {
    let side: String = row.try_get("side")?;
    let status: String = row.try_get("status")?;
    Ok(ReviewNote {
        note_id: row.try_get("note_id")?,
        project_id: row.try_get("project_id")?,
        workspace_id: row.try_get("workspace_id")?,
        path: row.try_get("path")?,
        side: match side.as_str() {
            "old" => ReviewNoteSide::Old,
            _ => ReviewNoteSide::New,
        },
        start_line: row.try_get("start_line")?,
        end_line: row.try_get("end_line")?,
        snippet: row.try_get("snippet")?,
        body: row.try_get("body")?,
        status: match status.as_str() {
            "resolved" => ReviewNoteStatus::Resolved,
            _ => ReviewNoteStatus::Open,
        },
        created_at: row.try_get("created_at")?,
        updated_at: row.try_get("updated_at")?,
    })
}

pub(crate) fn workspace_from_row(row: &SqliteRow) -> Result<Workspace, CoreError> {
    Ok(Workspace {
        workspace_id: row.try_get("workspace_id")?,
        project_id: row.try_get("project_id")?,
        kind: decode_wire_enum(row.try_get::<String, _>("kind")?.as_str())?,
        status: decode_wire_enum(row.try_get::<String, _>("status")?.as_str())?,
        branch_name: row.try_get("branch_name")?,
        worktree_path: row.try_get("worktree_path")?,
        created_at: row.try_get("created_at")?,
        updated_at: row.try_get("updated_at")?,
        base_branch: row.try_get("base_branch")?,
        merge_conflict: match (
            row.try_get::<Option<String>, _>("merge_conflict_target_branch")?,
            row.try_get::<Option<i64>, _>("merge_conflict_at")?,
        ) {
            (Some(target_branch), Some(at)) if !target_branch.is_empty() => {
                Some(MergeConflict { target_branch, at })
            }
            _ => None,
        },
        setup_gate: decode_wire_enum(row.try_get::<String, _>("setup_gate")?.as_str())?,
    })
}

/// Decode a checkpoint row selected with [`CHECKPOINT_COLUMNS`].
pub(crate) fn checkpoint_from_row(row: &SqliteRow) -> Result<CheckpointInfo, CoreError> {
    Ok(CheckpointInfo {
        checkpoint_id: row.try_get("checkpoint_id")?,
        thread_id: row.try_get("thread_id")?,
        turn_id: row.try_get("turn_id")?,
        kind: decode_wire_enum(row.try_get::<String, _>("kind")?.as_str())?,
        git_ref: row.try_get("git_ref")?,
        commit_sha: row.try_get("commit_sha")?,
        skipped_files_json: row.try_get("skipped_files_json")?,
        captured_max_turn_ordinal: row.try_get("captured_max_turn_ordinal")?,
        created_at: row.try_get("created_at")?,
    })
}

/// Collect every string `blob_sha256` field inside a turn's `items_json` array, including values
/// nested inside an item payload.
fn collect_blob_sha256_values_from_json(raw: &str, referenced: &mut HashSet<String>) {
    let Ok(parsed) = serde_json::from_str::<serde_json::Value>(raw) else {
        return;
    };
    collect_blob_sha256_values(&parsed, referenced);
}

fn collect_blob_sha256_values(value: &serde_json::Value, referenced: &mut HashSet<String>) {
    match value {
        serde_json::Value::Array(values) => {
            for value in values {
                collect_blob_sha256_values(value, referenced);
            }
        }
        serde_json::Value::Object(map) => {
            for (key, value) in map {
                if key == "blob_sha256" {
                    if let Some(digest) = value.as_str() {
                        referenced.insert(digest.to_owned());
                    }
                } else {
                    collect_blob_sha256_values(value, referenced);
                }
            }
        }
        _ => {}
    }
}

/// Collect `screenshot_blob_sha256` and `screenshot_blob_sha256s` digests stored inside browser
/// JSON columns so maintenance never collects live browser screenshot blobs.
fn collect_browser_screenshot_sha256s_from_json(raw: &str, referenced: &mut HashSet<String>) {
    let Ok(parsed) = serde_json::from_str::<serde_json::Value>(raw) else {
        return;
    };
    if let Some(digest) = parsed
        .get("screenshot_blob_sha256")
        .and_then(serde_json::Value::as_str)
        && !digest.is_empty()
    {
        referenced.insert(digest.to_owned());
    }
    if let Some(digests) = parsed
        .get("screenshot_blob_sha256s")
        .and_then(serde_json::Value::as_array)
    {
        for digest in digests.iter().filter_map(serde_json::Value::as_str) {
            if !digest.is_empty() {
                referenced.insert(digest.to_owned());
            }
        }
    }
}

/// Whether a blob file was written inside the grace window.
fn blob_modified_within(path: &Path, window_ms: i64) -> bool {
    let Ok(modified) = std::fs::metadata(path).and_then(|metadata| metadata.modified()) else {
        return false;
    };
    match modified.elapsed() {
        Ok(age) => (age.as_millis() as i64) < window_ms,
        // A timestamp ahead of the clock still counts as freshly written.
        Err(_) => true,
    }
}

/// Decode a cached forge analysis row selected with [`FORGE_ANALYSIS_COLUMNS`].
pub(crate) fn forge_analysis_from_row(row: &SqliteRow) -> Result<ForgeAnalysisRecord, CoreError> {
    Ok(ForgeAnalysisRecord {
        project_id: row.try_get("project_id")?,
        kind: row.try_get("kind")?,
        number: row.try_get("number")?,
        fingerprint: row.try_get("fingerprint")?,
        result_json: row.try_get("result_json")?,
        provider_id: row.try_get("provider_id")?,
        created_at: row.try_get("created_at")?,
        updated_at: row.try_get("updated_at")?,
    })
}

/// Decode an attachment row selected with [`ATTACHMENT_COLUMNS`].
pub(crate) fn attachment_from_row(row: &SqliteRow) -> Result<AttachmentRecord, CoreError> {
    Ok(AttachmentRecord {
        attachment_id: row.try_get("attachment_id")?,
        thread_id: row.try_get("thread_id")?,
        sha256: row.try_get("sha256")?,
        filename: row.try_get("filename")?,
        mime_type: row.try_get("mime_type")?,
        size_bytes: row.try_get("size_bytes")?,
        created_at: row.try_get("created_at")?,
    })
}

/// Decode a Quick Action approval row selected with [`ACTION_APPROVAL_COLUMNS`].
fn action_approval_ids(rows: &[SqliteRow]) -> Result<Vec<String>, CoreError> {
    rows.iter()
        .map(|row| {
            row.try_get::<String, _>("approval_id")
                .map_err(CoreError::from)
        })
        .collect()
}

pub(crate) fn action_approval_from_row(row: &SqliteRow) -> Result<ActionApprovalRecord, CoreError> {
    let outcome = match row.try_get::<Option<String>, _>("outcome")? {
        Some(raw) => Some(decode_wire_enum::<ActionApprovalOutcome>(&raw)?),
        None => None,
    };
    Ok(ActionApprovalRecord {
        approval_id: row.try_get("approval_id")?,
        project_id: row.try_get("project_id")?,
        workspace_id: row.try_get("workspace_id")?,
        thread_id: row.try_get("thread_id")?,
        action_id: row.try_get("action_id")?,
        canonical_commands_json: row.try_get("canonical_commands_json")?,
        command_sha256: row.try_get("command_sha256")?,
        status: decode_wire_enum(row.try_get::<String, _>("status")?.as_str())?,
        outcome,
        created_at: row.try_get("created_at")?,
        resolved_at: row.try_get("resolved_at")?,
    })
}

/// Project a persisted approval into the wire shape clients render.
///
/// The stored snapshot is the authority: the wire value carries the same normalized commands the
/// host would replay, never the current contents of `.braid/config.toml`.
pub fn action_approval_to_wire(record: &ActionApprovalRecord) -> Result<ActionApproval, CoreError> {
    let commands: Vec<QuickActionCommand> = serde_json::from_str(&record.canonical_commands_json)?;
    let mut canonical_commands = Vec::with_capacity(commands.len());
    for command in &commands {
        canonical_commands.push(serde_json::to_string(command)?);
    }
    Ok(ActionApproval {
        approval_id: record.approval_id.clone(),
        workspace_id: record.workspace_id.clone(),
        thread_id: record.thread_id.clone(),
        action_id: record.action_id.clone(),
        command_sha256: record.command_sha256.clone(),
        canonical_commands,
        status: record.status,
    })
}

/// Project a persisted attachment into the wire shape, binding it to its owning thread.
pub fn attachment_to_wire(record: &AttachmentRecord, thread_id: &str) -> AttachmentInfo {
    AttachmentInfo {
        attachment_id: record.attachment_id.clone(),
        thread_id: thread_id.to_string(),
        name: record.filename.clone(),
        mime_type: record.mime_type.clone(),
        size_bytes: record.size_bytes.max(0) as u64,
        sha256: record.sha256.clone(),
        created_at: record.created_at,
    }
}

/// Decode a turn projection row selected with [`TURN_COLUMNS`].
///
/// A row written before the output columns existed has no tool-call trace stored, which decodes to
/// an empty list; any other stored value must be valid JSON, so a corrupt array surfaces as a
/// storage error instead of silently dropping the trace.
pub(crate) fn turn_from_row(row: &SqliteRow) -> Result<Turn, CoreError> {
    let usage = match row.try_get::<Option<String>, _>("usage_json")? {
        Some(raw) => Some(serde_json::from_str::<TurnUsage>(&raw)?),
        None => None,
    };
    let tool_calls_json: Option<String> = row.try_get("tool_calls_json")?;
    let tool_calls = match tool_calls_json.as_deref() {
        Some(raw) if !raw.trim().is_empty() => serde_json::from_str::<Vec<ToolCallProgress>>(raw)?,
        _ => Vec::new(),
    };
    let items_json: Option<String> = row.try_get("items_json").ok().flatten();
    let items = match items_json.as_deref() {
        Some(raw) if !raw.trim().is_empty() => {
            let parsed = serde_json::from_str::<Vec<TurnItem>>(raw)?;
            (!parsed.is_empty()).then_some(parsed)
        }
        _ => None,
    };
    let wait = match row.try_get::<Option<String>, _>("wait_id")? {
        Some(wait_id) => Some(TurnWaitSummary {
            wait_id,
            kind: decode_wire_enum::<TurnWaitKind>(&row.try_get::<String, _>("wait_kind")?)?,
            summary: row.try_get("wait_summary")?,
            started_at: row.try_get("wait_started_at")?,
            last_activity_at: row.try_get("wait_last_activity_at")?,
            deadline_at: row.try_get("wait_deadline_at")?,
        }),
        None => None,
    };
    Ok(Turn {
        turn_id: row.try_get("turn_id")?,
        thread_id: row.try_get("thread_id")?,
        ordinal: row.try_get("ordinal")?,
        status: decode_wire_enum::<TurnStatus>(&row.try_get::<String, _>("status")?)?,
        queue_position: row
            .try_get::<Option<i64>, _>("queue_position")?
            .map(|value| value as u32),
        steer_when_ready_turn_id: row.try_get("steer_when_ready_turn_id")?,
        provider: row.try_get("provider")?,
        model: row.try_get("model")?,
        reasoning_effort: row.try_get("reasoning_effort")?,
        user_message: serde_json::from_str::<UserMessage>(
            &row.try_get::<String, _>("user_message_json")?,
        )?,
        origin: Some(decode_wire_enum::<TurnOrigin>(
            &row.try_get::<String, _>("origin")?,
        )?),
        wake_of_turn_id: row.try_get("wake_of_turn_id")?,
        wake_source: match row.try_get::<Option<String>, _>("wake_source")? {
            Some(raw) if !raw.trim().is_empty() => {
                Some(decode_wire_enum::<DirectedWakeSource>(&raw)?)
            }
            _ => None,
        },
        usage,
        error_code: row.try_get("error_code")?,
        error_message: row.try_get("error_message")?,
        wait,
        created_at: row.try_get("created_at")?,
        started_at: row.try_get("started_at")?,
        finished_at: row.try_get("finished_at")?,
        first_token_at: row.try_get("first_token_at")?,
        assistant_message: row.try_get("assistant_message")?,
        reasoning_summary: row.try_get("reasoning_summary")?,
        assistant_blob_sha256: row.try_get("assistant_blob_sha256")?,
        checkpoint_id: row.try_get("checkpoint_id")?,
        tool_calls,
        items,
        rolled_back_at: row.try_get("rolled_back_at")?,
        rolled_back_by_checkpoint_id: row.try_get("rolled_back_by_checkpoint_id")?,
    })
}

/// Decode a subagent run row selected with [`SUBAGENT_COLUMNS`].
pub(crate) fn subagent_from_row(row: &SqliteRow) -> Result<SubagentRun, CoreError> {
    let capabilities_json: String = row.try_get("capabilities_json")?;
    let capabilities = if capabilities_json.trim().is_empty() {
        SubagentCapabilities::default()
    } else {
        serde_json::from_str::<SubagentCapabilities>(&capabilities_json)
            .unwrap_or_else(|_| SubagentCapabilities::default())
    };
    Ok(SubagentRun {
        subagent_id: row.try_get("subagent_id")?,
        thread_id: row.try_get("thread_id")?,
        parent_turn_id: row.try_get("parent_turn_id")?,
        parent_tool_call_id: row.try_get("parent_tool_call_id")?,
        provider: row.try_get("provider")?,
        model: row.try_get("model")?,
        title: row.try_get("title")?,
        prompt: row.try_get("prompt")?,
        status: decode_wire_enum::<SubagentStatus>(&row.try_get::<String, _>("status")?)?,
        progress: row.try_get("progress")?,
        result_preview: row.try_get("result_preview")?,
        error_code: row.try_get("error_code")?,
        started_at: row.try_get("started_at")?,
        finished_at: row.try_get("finished_at")?,
        capabilities,
        item_count: row.try_get("item_count")?,
        last_sequence: row.try_get("last_sequence")?,
        changed_files: Vec::new(),
        browser_session_id: None,
        browser_run_id: None,
        isolated_browser_only: false,
    })
}

/// Decode a subagent item row selected with [`SUBAGENT_ITEM_COLUMNS`].
///
/// The stored text is bounded again on read, so a row written by a newer build with a larger cap
/// still produces a bounded snapshot while keeping its truncation and blob markers.
pub(crate) fn subagent_item_from_row(row: &SqliteRow) -> Result<SubagentItem, CoreError> {
    let stored: String = row.try_get("text")?;
    let stored_truncated = row.try_get::<i64, _>("text_truncated")? != 0;
    let (text, cut_now) = crate::runtime::subagents::bounded_item_text(&stored);
    Ok(SubagentItem {
        item_id: row.try_get("item_id")?,
        ordinal: row.try_get("ordinal")?,
        sequence: row.try_get("sequence")?,
        kind: decode_wire_enum::<SubagentItemKind>(&row.try_get::<String, _>("kind")?)?,
        text,
        text_truncated: stored_truncated || cut_now,
        blob_sha256: row.try_get("blob_sha256")?,
        created_at: row.try_get("created_at")?,
    })
}

/// Decode a background task row selected with [`BACKGROUND_TASK_COLUMNS`].
pub(crate) fn background_task_from_row(
    row: &SqliteRow,
) -> Result<BackgroundTaskSummary, CoreError> {
    Ok(BackgroundTaskSummary {
        task_id: row.try_get("task_id")?,
        thread_id: row.try_get("thread_id")?,
        turn_id: row.try_get("turn_id")?,
        turn_ordinal: row.try_get("turn_ordinal")?,
        kind: decode_wire_enum::<BackgroundTaskKind>(&row.try_get::<String, _>("kind")?)?,
        source: decode_wire_enum::<BackgroundTaskSource>(&row.try_get::<String, _>("source")?)?,
        status: decode_wire_enum::<BackgroundTaskStatus>(&row.try_get::<String, _>("status")?)?,
        title: row.try_get("title")?,
        badge: row.try_get("badge")?,
        command: row.try_get("command")?,
        cwd: row.try_get("cwd")?,
        output_preview: row.try_get("output_preview")?,
        output_blob_sha256: row.try_get("output_blob_sha256")?,
        output_truncated: row.try_get::<i64, _>("output_truncated")? != 0,
        exit_code: row.try_get("exit_code")?,
        returned_to_session: row.try_get::<i64, _>("returned_to_session")? != 0,
        can_cancel: row.try_get::<i64, _>("can_cancel")? != 0,
        class: decode_wire_enum::<BackgroundTaskClass>(&row.try_get::<String, _>("class")?)?,
        wake_policy: decode_wire_enum::<BackgroundTaskWakePolicy>(
            &row.try_get::<String, _>("wake_policy")?,
        )?,
        service_url: row.try_get("service_url")?,
        service_ready: row.try_get::<i64, _>("service_ready")? != 0,
        started_at: row.try_get("started_at")?,
        finished_at: row.try_get("finished_at")?,
        updated_at: row.try_get("updated_at")?,
    })
}

/// Decode an approval projection row selected with [`APPROVAL_COLUMNS`].
pub(crate) fn approval_from_row(row: &SqliteRow) -> Result<Approval, CoreError> {
    let decision = match row.try_get::<Option<String>, _>("decision_json")? {
        Some(raw) => Some(serde_json::from_str::<ApprovalDecision>(&raw)?),
        None => None,
    };
    Ok(Approval {
        approval_id: row.try_get("approval_id")?,
        thread_id: row.try_get("thread_id")?,
        turn_id: row.try_get("turn_id")?,
        subagent_id: row.try_get("subagent_id")?,
        agent_team_worker_id: row.try_get("agent_team_worker_id")?,
        kind: decode_wire_enum::<ApprovalKind>(&row.try_get::<String, _>("kind")?)?,
        status: decode_wire_enum::<ApprovalStatus>(&row.try_get::<String, _>("status")?)?,
        request: serde_json::from_str::<ApprovalRequest>(
            &row.try_get::<String, _>("request_json")?,
        )?,
        decision,
        resolved_by_client: row.try_get("resolved_by_client")?,
        created_at: row.try_get("created_at")?,
        resolved_at: row.try_get("resolved_at")?,
    })
}

/// Subscribe-Before-Snapshot reads served by the durable event log.
#[async_trait]
impl StreamSnapshotReader for Storage {
    async fn committed_seq(&self, thread_id: &str) -> Result<i64, CoreError> {
        Storage::committed_seq(self, thread_id).await
    }

    async fn events_after(
        &self,
        stream_id: &str,
        after_seq: i64,
        upto_seq: i64,
    ) -> Result<Vec<EventEnvelope>, CoreError> {
        Storage::events_after(self, stream_id, after_seq, upto_seq).await
    }

    async fn list_pending_approvals(&self, thread_id: &str) -> Result<Vec<Approval>, CoreError> {
        Storage::list_pending_approvals(self, thread_id).await
    }

    async fn min_retained_seq(&self) -> Result<i64, CoreError> {
        Storage::min_retained_seq(self).await
    }
}

fn ensure_private_dir(path: &Path) -> Result<(), CoreError> {
    std::fs::create_dir_all(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

fn restrict_file_permissions(path: &Path) -> Result<(), CoreError> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    }
    let _ = path;
    Ok(())
}

#[cfg(test)]
mod browser_blob_purge_tests {
    use std::time::{Duration, SystemTime};

    use braid_protocol::browser::{
        BrowserAction, BrowserActionKind, BrowserActionResult, BrowserDisplayMode,
        BrowserHostFacts, BrowserPolicy, BrowserSession, BrowserSessionStatus, BrowserSnapshot,
        BrowserSnapshotFormat, BrowserSpace, BrowserSpaceStatus, BrowserSubagentHostFacts,
        BrowserSubagentRun, BrowserSubagentStatus,
    };

    use super::*;

    fn age_blob_past_grace(store: &BlobStore, digest: &str) {
        let path = store.path_for(digest).expect("valid digest path");
        let past = SystemTime::now() - Duration::from_secs(3600);
        let file = std::fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .expect("open blob for mtime update");
        file.set_modified(past).expect("set old mtime");
    }

    #[tokio::test]
    async fn purge_unreferenced_blobs_retains_browser_screenshots_and_prunes_orphans() {
        let dir = tempfile::tempdir().expect("tempdir");
        let storage = Storage::open(StorageConfig {
            data_dir: dir.path().to_path_buf(),
            ..StorageConfig::default()
        })
        .await
        .expect("storage opens");
        let now = crate::now_ms();

        let space = BrowserSpace {
            space_id: "space-gc".to_owned(),
            project_id: None,
            name: "GC Test".to_owned(),
            profile_dir_name: "gc-profile".to_owned(),
            display_mode: BrowserDisplayMode::Headless,
            policy: BrowserPolicy::default(),
            status: BrowserSpaceStatus::Active,
            browser_version: None,
            pid: None,
            profile_scope: None,
            user_agent_mode: None,
            created_at: now,
            updated_at: now,
        };
        storage
            .upsert_browser_space(&space)
            .await
            .expect("space saved");
        let session = BrowserSession {
            session_id: "session-gc".to_owned(),
            space_id: space.space_id.clone(),
            thread_id: None,
            target_id: None,
            url: "https://example.com".to_owned(),
            title: "GC".to_owned(),
            status: BrowserSessionStatus::Active,
            last_snapshot_id: None,
            created_at: now,
            updated_at: now,
            ..Default::default()
        };
        storage
            .upsert_browser_session(&session)
            .await
            .expect("session saved");

        let blobs = storage.blob_store();
        let action_sha = blobs.put(b"action-screenshot-png").await.expect("put 1");
        let snapshot_sha = blobs.put(b"snapshot-screenshot-png").await.expect("put 2");
        let subagent_sha = blobs.put(b"subagent-screenshot-png").await.expect("put 3");
        let orphan_sha = blobs.put(b"orphan-screenshot-png").await.expect("put 4");

        for sha in [&action_sha, &snapshot_sha, &subagent_sha, &orphan_sha] {
            age_blob_past_grace(&blobs, sha);
        }

        storage
            .insert_browser_action(&BrowserAction {
                action_id: "act-gc".to_owned(),
                session_id: session.session_id.clone(),
                turn_id: None,
                actor: "human".to_owned(),
                tool: "browser.screenshot".to_owned(),
                origin: "https://example.com".to_owned(),
                action_kind: BrowserActionKind::Screenshot,
                input_digest: "sha256:0".to_owned(),
                result_status: BrowserActionResult::Ok,
                host_facts: BrowserHostFacts {
                    screenshot_blob_sha256: Some(action_sha.clone()),
                    ..Default::default()
                },
                approval_id: None,
                trace_id: "trace-gc".to_owned(),
                started_at: now,
                finished_at: Some(now),
            })
            .await
            .expect("action saved");

        storage
            .insert_browser_snapshot(&BrowserSnapshot {
                snapshot_id: "snap-gc".to_owned(),
                session_id: session.session_id.clone(),
                generation: 1,
                url: "https://example.com".to_owned(),
                title: "GC".to_owned(),
                format: BrowserSnapshotFormat::Combined,
                nodes: Vec::new(),
                node_count: 0,
                text_excerpt: String::new(),
                text_truncated: false,
                screenshot_blob_sha256: Some(snapshot_sha.clone()),
                captured_at: now,
                diff: None,
            })
            .await
            .expect("snapshot saved");

        storage
            .insert_browser_subagent_run(&BrowserSubagentRun {
                run_id: "run-gc".to_owned(),
                space_id: space.space_id.clone(),
                session_id: session.session_id.clone(),
                project_id: None,
                thread_id: None,
                parent_turn_id: None,
                actor: "agent".to_owned(),
                task: "inspect".to_owned(),
                status: BrowserSubagentStatus::Completed,
                fencing_token: None,
                isolated_tools_only: true,
                step_count: 1,
                final_url: "https://example.com".to_owned(),
                untrusted_summary: None,
                host_facts: BrowserSubagentHostFacts {
                    screenshot_blob_sha256s: vec![subagent_sha.clone()],
                    ..Default::default()
                },
                screenshot_blob_sha256s: vec![subagent_sha.clone()],
                error: None,
                created_at: now,
                updated_at: now,
                finished_at: Some(now),
            })
            .await
            .expect("subagent run saved");

        let purged = storage
            .purge_unreferenced_blobs()
            .await
            .expect("purge succeeds");
        assert_eq!(
            purged, 1,
            "only the unreferenced orphan blob must be purged"
        );
        assert!(blobs.get(&action_sha).await.is_ok());
        assert!(blobs.get(&snapshot_sha).await.is_ok());
        assert!(blobs.get(&subagent_sha).await.is_ok());
        assert!(matches!(
            blobs.get(&orphan_sha).await,
            Err(CoreError::NotFound)
        ));
    }
}
