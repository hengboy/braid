//! SQLite persistence with isolated read and write pools.

use std::path::{Path, PathBuf};
use std::time::Duration;

use async_trait::async_trait;
use braid_protocol::domain::{
    Approval, ApprovalDecision, ApprovalKind, ApprovalRequest, ApprovalStatus, InteractionMode,
    PermissionMode, Project, ServerEvent, Thread, ThreadStatus, ToolCallProgress, Turn, TurnStatus,
    TurnUsage, UserMessage, Workspace, WorkspaceKind, WorkspaceStatus,
};
use braid_protocol::rpc::EventEnvelope;
use sqlx::query::Query;
use sqlx::sqlite::{
    SqliteArguments, SqliteConnectOptions, SqliteJournalMode, SqlitePool, SqlitePoolOptions,
    SqliteRow, SqliteSynchronous,
};
use sqlx::{AssertSqlSafe, Row, Sqlite, Transaction};
use uuid::Uuid;

use crate::error::CoreError;
use crate::runtime::event_bus::{StreamSnapshotReader, thread_stream_id};

/// Selected columns of a persisted project, in the order [`project_from_row`] reads them.
pub(crate) const PROJECT_COLUMNS: &str =
    "project_id, name, root_path, default_branch, created_at, updated_at";

/// Selected columns of a persisted thread, in the order [`thread_from_row`] reads them.
pub(crate) const THREAD_COLUMNS: &str = "thread_id, project_id, workspace_id, title, status, \
     provider, provider_session_id, model, reasoning_effort, permission_mode, interaction_mode, \
     queue_held, last_event_seq, updated_at";

/// Selected columns of a persisted turn, in the order [`turn_from_row`] reads them.
pub(crate) const TURN_COLUMNS: &str = "turn_id, thread_id, ordinal, status, queue_position, \
     steer_when_ready_turn_id, provider, model, reasoning_effort, user_message_json, usage_json, \
     error_code, created_at, started_at, finished_at, checkpoint_id, assistant_message, \
     reasoning_summary, assistant_blob_sha256, tool_calls_json";


/// Selected columns of a persisted approval, in the order [`approval_from_row`] reads them.
pub(crate) const APPROVAL_COLUMNS: &str = "approval_id, thread_id, turn_id, kind, status, \
     request_json, decision_json, resolved_by_client, created_at, resolved_at";

/// How many SQLite virtual-machine instructions may run between timeout checks.
const PROGRESS_INSTRUCTIONS: i32 = 1_000;
/// File name of the database inside the data directory.
const DATABASE_FILE: &str = "braid.db";
/// Connections allowed in the writer pool; a single writer serialises every mutation.
const WRITE_CONNECTIONS: u32 = 1;
/// Connections allowed in the reader pool.
const READ_CONNECTIONS: u32 = 4;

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

/// Outcome of a background maintenance pass.
#[derive(Debug, Clone)]
pub struct MaintenanceReport {
    /// Number of expired command receipts deleted.
    pub receipts_purged: u64,
    /// Whether the passive WAL checkpoint ran in this pass.
    pub checkpoint_ran: bool,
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

    /// Run `sql` on the writer pool and return the number of affected rows.
    pub async fn execute_write(&self, sql: &str) -> Result<u64, CoreError> {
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
        };

        let mut transaction = self.write_pool.begin().await?;
        sqlx::query(
            "INSERT INTO proj_projects \
             (project_id, name, root_path, default_branch, created_at, updated_at) \
             VALUES (?, ?, ?, ?, ?, ?)",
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

    /// List the workspaces of a project ordered by creation.
    pub async fn list_workspaces(&self, project_id: &str) -> Result<Vec<Workspace>, CoreError> {
        let rows = self
            .fetch_all_read(
                sqlx::query(
                    "SELECT workspace_id, project_id, kind, status, branch_name, worktree_path, \
                     created_at, updated_at FROM proj_workspaces WHERE project_id = ? \
                     ORDER BY created_at, workspace_id",
                )
                .bind(project_id),
            )
            .await?;

        let mut workspaces = Vec::with_capacity(rows.len());
        for row in &rows {
            workspaces.push(Workspace {
                workspace_id: row.try_get("workspace_id")?,
                project_id: row.try_get("project_id")?,
                kind: decode_wire_enum(row.try_get::<String, _>("kind")?.as_str())?,
                status: decode_wire_enum(row.try_get::<String, _>("status")?.as_str())?,
                branch_name: row.try_get("branch_name")?,
                worktree_path: row.try_get("worktree_path")?,
                created_at: row.try_get("created_at")?,
                updated_at: row.try_get("updated_at")?,
            });
        }
        Ok(workspaces)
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

    /// Checkpoint the WAL and prune expired receipts.
    pub async fn maintenance(&self) -> Result<MaintenanceReport, CoreError> {
        self.wal_checkpoint_passive().await?;
        let receipts_purged = self.purge_expired_receipts(crate::now_ms()).await?;
        Ok(MaintenanceReport {
            receipts_purged,
            checkpoint_ran: true,
        })
    }

    /// List every registered project ordered by creation, then by identifier.
    pub async fn list_projects(&self) -> Result<Vec<Project>, CoreError> {
        let sql = format!(
            "SELECT {PROJECT_COLUMNS} FROM proj_projects ORDER BY created_at, project_id"
        );
        let rows = self
            .fetch_all_read(sqlx::query(AssertSqlSafe(sql)))
            .await?;
        rows.iter().map(project_from_row).collect()
    }

    /// List the threads of a project, most recently updated first.
    pub async fn list_threads(&self, project_id: &str) -> Result<Vec<Thread>, CoreError> {
        let sql = format!(
            "SELECT {THREAD_COLUMNS} FROM proj_threads WHERE project_id = ? \
             ORDER BY updated_at DESC, thread_id"
        );
        let rows = self
            .fetch_all_read(sqlx::query(AssertSqlSafe(sql)).bind(project_id))
            .await?;
        rows.iter().map(thread_from_row).collect()
    }

    /// Look up one thread by identifier.

    pub async fn get_thread(&self, thread_id: &str) -> Result<Option<Thread>, CoreError> {
        let sql = format!("SELECT {THREAD_COLUMNS} FROM proj_threads WHERE thread_id = ?");
        let rows = self
            .fetch_all_read(sqlx::query(AssertSqlSafe(sql)).bind(thread_id))
            .await?;
        rows.first().map(thread_from_row).transpose()
    }

    /// Look up one turn by identifier.
    pub async fn get_turn(&self, turn_id: &str) -> Result<Option<Turn>, CoreError> {
        let sql = format!("SELECT {TURN_COLUMNS} FROM proj_turns WHERE turn_id = ?");
        let rows = self
            .fetch_all_read(sqlx::query(AssertSqlSafe(sql)).bind(turn_id))
            .await?;
        rows.first().map(turn_from_row).transpose()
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
        usage: Option<&TurnUsage>,
        error_code: Option<&str>,
        finished_at: i64,
    ) -> Result<Turn, CoreError> {
        let tool_calls_json = serde_json::to_string(tool_calls)?;
        let usage_json = match usage {
            Some(usage) => Some(serde_json::to_string(usage)?),
            None => None,
        };
        sqlx::query(
            "UPDATE proj_turns SET status = ?, assistant_message = ?, reasoning_summary = ?, \
             assistant_blob_sha256 = ?, tool_calls_json = ?, usage_json = ?, error_code = ?, \
             finished_at = ? WHERE turn_id = ?",
        )
        .bind(status.as_str())
        .bind(assistant_message)
        .bind(reasoning_summary)
        .bind(assistant_blob_sha256)
        .bind(&tool_calls_json)
        .bind(usage_json)
        .bind(error_code)
        .bind(finished_at)
        .bind(turn_id)
        .execute(&mut **transaction)
        .await?;

        let sql = format!("SELECT {TURN_COLUMNS} FROM proj_turns WHERE turn_id = ?");
        let row = sqlx::query(AssertSqlSafe(sql))
            .bind(turn_id)
            .fetch_one(&mut **transaction)
            .await?;
        turn_from_row(&row)
    }

    /// Turns still waiting in a thread's queue, in dequeue order.
    pub async fn list_queued_turns(&self, thread_id: &str) -> Result<Vec<Turn>, CoreError> {
        let sql = format!(
            "SELECT {TURN_COLUMNS} FROM proj_turns WHERE thread_id = ? AND status = 'queued' \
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

    /// Highest sequence committed on a thread's event stream, or `0` when it has none.
    pub async fn committed_seq(&self, thread_id: &str) -> Result<i64, CoreError> {
        let rows = self
            .fetch_all_read(
                sqlx::query("SELECT COALESCE(MAX(seq), 0) FROM events WHERE stream_id = ?")
                    .bind(thread_stream_id(thread_id)),
            )
            .await?;
        let row = rows.into_iter().next().ok_or(CoreError::NotFound)?;
        Ok(row.try_get::<i64, _>(0)?)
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
            events.push(EventEnvelope {
                seq: row.try_get("seq")?,
                stream_id: row.try_get("stream_id")?,
                event: serde_json::from_str::<ServerEvent>(&payload_json)?,
            });
        }
        Ok(events)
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
    })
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
        usage,
        error_code: row.try_get("error_code")?,
        created_at: row.try_get("created_at")?,
        started_at: row.try_get("started_at")?,
        finished_at: row.try_get("finished_at")?,
        assistant_message: row.try_get("assistant_message")?,
        reasoning_summary: row.try_get("reasoning_summary")?,
        assistant_blob_sha256: row.try_get("assistant_blob_sha256")?,
        checkpoint_id: row.try_get("checkpoint_id")?,
        tool_calls,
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
