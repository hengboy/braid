//! Persistence for generic host thread artifacts.
//!
//! Thread artifacts belong to the generic thread/session model rather than the Agent Team plugin:
//! they stay available while the plugin is disabled and can be pinned as default handoff context.

use braid_protocol::agent_team::{ThreadArtifact, ThreadArtifactKind, ThreadArtifactSource};
use sqlx::sqlite::SqliteRow;
use sqlx::{AssertSqlSafe, Row, SqliteConnection};
use uuid::Uuid;

use super::{Storage, decode_wire_enum};
use crate::error::CoreError;

/// Selected columns of `proj_thread_artifacts`, matching [`thread_artifact_from_row`].
pub(crate) const THREAD_ARTIFACT_COLUMNS: &str = "artifact_id, thread_id, path, title, kind, \
     source, source_worker_id, pinned, created_at, updated_at";

/// Create-or-update payload for one persisted thread artifact.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ThreadArtifactUpsert<'a> {
    pub artifact_id: Option<&'a str>,
    pub path: &'a str,
    pub title: &'a str,
    pub kind: ThreadArtifactKind,
    pub source: ThreadArtifactSource,
    pub source_worker_id: Option<&'a str>,
    pub pinned: bool,
}

impl Storage {
    /// List every persisted artifact of one thread, oldest first.
    pub async fn list_thread_artifacts(
        &self,
        thread_id: &str,
    ) -> Result<Vec<ThreadArtifact>, CoreError> {
        let sql = format!(
            "SELECT {THREAD_ARTIFACT_COLUMNS} FROM proj_thread_artifacts \
             WHERE thread_id = ? ORDER BY created_at ASC, artifact_id ASC"
        );
        let rows = self
            .fetch_all_read(sqlx::query(AssertSqlSafe(sql)).bind(thread_id))
            .await?;
        rows.iter().map(thread_artifact_from_row).collect()
    }

    /// List only pinned persisted artifacts of one thread, oldest first.
    pub async fn list_pinned_thread_artifacts(
        &self,
        thread_id: &str,
    ) -> Result<Vec<ThreadArtifact>, CoreError> {
        let sql = format!(
            "SELECT {THREAD_ARTIFACT_COLUMNS} FROM proj_thread_artifacts \
             WHERE thread_id = ? AND pinned = 1 ORDER BY created_at ASC, artifact_id ASC"
        );
        let rows = self
            .fetch_all_read(sqlx::query(AssertSqlSafe(sql)).bind(thread_id))
            .await?;
        rows.iter().map(thread_artifact_from_row).collect()
    }

    /// Look up one persisted thread artifact by identifier.
    pub async fn get_thread_artifact(
        &self,
        artifact_id: &str,
    ) -> Result<Option<ThreadArtifact>, CoreError> {
        let sql = format!(
            "SELECT {THREAD_ARTIFACT_COLUMNS} FROM proj_thread_artifacts WHERE artifact_id = ?"
        );
        let rows = self
            .fetch_all_read(sqlx::query(AssertSqlSafe(sql)).bind(artifact_id))
            .await?;
        rows.first().map(thread_artifact_from_row).transpose()
    }

    /// Create or update one persisted thread artifact.
    ///
    /// When `artifact_id` supplies an existing row of this thread it is updated; otherwise the row
    /// matching `path` in this thread is updated so automatic collection does not duplicate rows;
    /// a new artifact id is generated when neither matches.
    pub async fn upsert_thread_artifact(
        &self,
        thread_id: &str,
        input: &ThreadArtifactUpsert<'_>,
        now: i64,
    ) -> Result<ThreadArtifact, CoreError> {
        let mut transaction = self.begin_write().await?;
        let artifact = upsert_thread_artifact_on(&mut transaction, thread_id, input, now).await?;
        transaction.commit().await?;
        Ok(artifact)
    }

    /// Change the pinned flag of one persisted thread artifact belonging to `thread_id`.
    pub async fn set_thread_artifact_pinned(
        &self,
        thread_id: &str,
        artifact_id: &str,
        pinned: bool,
        now: i64,
    ) -> Result<Option<ThreadArtifact>, CoreError> {
        let mut transaction = self.begin_write().await?;
        sqlx::query(
            "UPDATE proj_thread_artifacts SET pinned = ?, updated_at = ? \
             WHERE artifact_id = ? AND thread_id = ?",
        )
        .bind(i64::from(pinned))
        .bind(now)
        .bind(artifact_id)
        .bind(thread_id)
        .execute(&mut *transaction)
        .await?;
        let sql = format!(
            "SELECT {THREAD_ARTIFACT_COLUMNS} FROM proj_thread_artifacts \
             WHERE artifact_id = ? AND thread_id = ?"
        );
        let row = sqlx::query(AssertSqlSafe(sql))
            .bind(artifact_id)
            .bind(thread_id)
            .fetch_optional(&mut *transaction)
            .await?;
        let artifact = row.as_ref().map(thread_artifact_from_row).transpose()?;
        transaction.commit().await?;
        Ok(artifact)
    }

    /// Delete one persisted thread artifact belonging to `thread_id`.
    pub async fn delete_thread_artifact(
        &self,
        thread_id: &str,
        artifact_id: &str,
    ) -> Result<bool, CoreError> {
        crate::metrics::global().record_persist_tx();
        let affected = sqlx::query(
            "DELETE FROM proj_thread_artifacts WHERE artifact_id = ? AND thread_id = ?",
        )
        .bind(artifact_id)
        .bind(thread_id)
        .execute(&self.write_pool)
        .await?
        .rows_affected();
        Ok(affected > 0)
    }
}

/// Create or update one thread artifact on a caller-provided connection.
pub(crate) async fn upsert_thread_artifact_on(
    connection: &mut SqliteConnection,
    thread_id: &str,
    input: &ThreadArtifactUpsert<'_>,
    now: i64,
) -> Result<ThreadArtifact, CoreError> {
    let path = input.path.trim();
    if path.is_empty() {
        return Err(CoreError::InvalidInput(
            "thread artifact path must not be empty".to_owned(),
        ));
    }
    let title = input.title.trim();
    if title.is_empty() {
        return Err(CoreError::InvalidInput(
            "thread artifact title must not be empty".to_owned(),
        ));
    }
    let thread_exists: Option<i64> =
        sqlx::query_scalar("SELECT 1 FROM proj_threads WHERE thread_id = ?")
            .bind(thread_id)
            .fetch_optional(&mut *connection)
            .await?;
    if thread_exists.is_none() {
        return Err(CoreError::NotFound);
    }

    let explicit_id = input.artifact_id.map(str::trim).filter(|id| !id.is_empty());

    let existing_id: Option<String> = if let Some(artifact_id) = explicit_id {
        let owner: Option<String> =
            sqlx::query_scalar("SELECT thread_id FROM proj_thread_artifacts WHERE artifact_id = ?")
                .bind(artifact_id)
                .fetch_optional(&mut *connection)
                .await?;
        match owner {
            Some(owner_thread_id) if owner_thread_id != thread_id => {
                return Err(CoreError::InvalidInput(format!(
                    "thread artifact `{artifact_id}` belongs to another thread"
                )));
            }
            Some(_) => Some(artifact_id.to_owned()),
            None => None,
        }
    } else {
        sqlx::query_scalar(
            "SELECT artifact_id FROM proj_thread_artifacts \
             WHERE thread_id = ? AND path = ?",
        )
        .bind(thread_id)
        .bind(path)
        .fetch_optional(&mut *connection)
        .await?
    };

    let artifact_id = if let Some(existing_id) = existing_id {
        sqlx::query(
            "UPDATE proj_thread_artifacts SET \
             path = ?, title = ?, kind = ?, source = ?, source_worker_id = ?, \
             pinned = ?, updated_at = ? \
             WHERE artifact_id = ? AND thread_id = ?",
        )
        .bind(path)
        .bind(title)
        .bind(input.kind.as_str())
        .bind(input.source.as_str())
        .bind(input.source_worker_id)
        .bind(i64::from(input.pinned))
        .bind(now)
        .bind(&existing_id)
        .bind(thread_id)
        .execute(&mut *connection)
        .await?;
        existing_id
    } else {
        let artifact_id = explicit_id
            .map(str::to_owned)
            .unwrap_or_else(|| format!("artifact-{}", Uuid::now_v7()));
        sqlx::query(
            "INSERT INTO proj_thread_artifacts \
             (artifact_id, thread_id, path, title, kind, source, source_worker_id, pinned, \
              created_at, updated_at) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&artifact_id)
        .bind(thread_id)
        .bind(path)
        .bind(title)
        .bind(input.kind.as_str())
        .bind(input.source.as_str())
        .bind(input.source_worker_id)
        .bind(i64::from(input.pinned))
        .bind(now)
        .bind(now)
        .execute(&mut *connection)
        .await?;
        artifact_id
    };

    let sql = format!(
        "SELECT {THREAD_ARTIFACT_COLUMNS} FROM proj_thread_artifacts WHERE artifact_id = ?"
    );
    let row = sqlx::query(AssertSqlSafe(sql))
        .bind(&artifact_id)
        .fetch_one(&mut *connection)
        .await?;
    thread_artifact_from_row(&row)
}

/// Decode one row of `proj_thread_artifacts` selected with [`THREAD_ARTIFACT_COLUMNS`].
pub(crate) fn thread_artifact_from_row(row: &SqliteRow) -> Result<ThreadArtifact, CoreError> {
    Ok(ThreadArtifact {
        artifact_id: row.try_get("artifact_id")?,
        thread_id: row.try_get("thread_id")?,
        path: row.try_get("path")?,
        title: row.try_get("title")?,
        kind: decode_wire_enum::<ThreadArtifactKind>(&row.try_get::<String, _>("kind")?)?,
        source: decode_wire_enum::<ThreadArtifactSource>(&row.try_get::<String, _>("source")?)?,
        source_worker_id: row.try_get("source_worker_id")?,
        pinned: row.try_get::<i64, _>("pinned")? != 0,
        created_at: row.try_get("created_at")?,
        updated_at: row.try_get("updated_at")?,
    })
}
