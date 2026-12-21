use super::*;
use crate::storage::{REVIEW_NOTE_COLUMNS, review_note_from_row};
use braid_protocol::domain::{ReviewNote, ReviewNoteSide, ReviewNoteStatus};

const MAX_NOTE_PATH: usize = 4096;
const MAX_NOTE_SNIPPET: usize = 8192;
const MAX_NOTE_BODY: usize = 16384;

fn validate_note_path(value: &str) -> Result<String, String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err("review note path must not be empty".to_owned());
    }
    if trimmed.len() > MAX_NOTE_PATH {
        return Err("review note path is too long".to_owned());
    }
    if trimmed.contains('\0') {
        return Err("review note path must not contain NUL bytes".to_owned());
    }
    Ok(trimmed.to_owned())
}

fn validate_note_body(value: String) -> Result<String, String> {
    let trimmed = value.trim().to_owned();
    if trimmed.is_empty() {
        return Err("review note body must not be empty".to_owned());
    }
    if trimmed.len() > MAX_NOTE_BODY {
        return Err("review note body is too long".to_owned());
    }
    Ok(trimmed)
}

fn validate_note_snippet(value: String) -> Result<String, String> {
    if value.len() > MAX_NOTE_SNIPPET {
        return Err("review note snippet is too long".to_owned());
    }
    Ok(value)
}

fn validate_note_lines(start_line: i64, end_line: i64) -> Result<(), String> {
    if start_line < 1 || end_line < 1 {
        return Err("review note line numbers must be positive".to_owned());
    }
    if end_line < start_line {
        return Err("review note end line must not precede its start line".to_owned());
    }
    Ok(())
}

/// Fields for one new persisted review note.
pub(super) struct ReviewNoteCreate {
    pub(super) workspace_id: String,
    pub(super) path: String,
    pub(super) side: ReviewNoteSide,
    pub(super) start_line: i64,
    pub(super) end_line: i64,
    pub(super) snippet: String,
    pub(super) body: String,
}

/// Partial update fields for one persisted review note.
pub(super) struct ReviewNoteUpdate {
    pub(super) note_id: String,
    pub(super) body: Option<String>,
    pub(super) status: Option<ReviewNoteStatus>,
    pub(super) start_line: Option<i64>,
    pub(super) end_line: Option<i64>,
    pub(super) snippet: Option<String>,
}

impl Actor {
    pub(super) async fn plan_review_note_create(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        create: ReviewNoteCreate,
        now: i64,
    ) -> Result<Outcome, CoreError> {
        let ReviewNoteCreate {
            workspace_id,
            path,
            side,
            start_line,
            end_line,
            snippet,
            body,
        } = create;
        let project_id: Option<String> =
            sqlx::query_scalar("SELECT project_id FROM proj_workspaces WHERE workspace_id = ?")
                .bind(&workspace_id)
                .fetch_optional(&mut **transaction)
                .await?;
        let Some(project_id) = project_id else {
            return Ok(Outcome::rejected_with(
                &workspace_id,
                ErrorCode::NotFound,
                format!("workspace `{workspace_id}` does not exist"),
            ));
        };
        if matches!(side, ReviewNoteSide::Unknown) {
            return Ok(Outcome::rejected_with(
                &workspace_id,
                ErrorCode::ValidationFailed,
                "review note side must be `old` or `new`",
            ));
        }
        let path = match validate_note_path(&path) {
            Ok(path) => path,
            Err(message) => {
                return Ok(Outcome::rejected_with(
                    &workspace_id,
                    ErrorCode::ValidationFailed,
                    message,
                ));
            }
        };
        if let Err(message) = validate_note_lines(start_line, end_line) {
            return Ok(Outcome::rejected_with(
                &workspace_id,
                ErrorCode::ValidationFailed,
                message,
            ));
        }
        let body = match validate_note_body(body) {
            Ok(body) => body,
            Err(message) => {
                return Ok(Outcome::rejected_with(
                    &workspace_id,
                    ErrorCode::ValidationFailed,
                    message,
                ));
            }
        };
        let snippet = match validate_note_snippet(snippet) {
            Ok(snippet) => snippet,
            Err(message) => {
                return Ok(Outcome::rejected_with(
                    &workspace_id,
                    ErrorCode::ValidationFailed,
                    message,
                ));
            }
        };
        let note = ReviewNote {
            note_id: uuid::Uuid::now_v7().to_string(),
            project_id,
            workspace_id: workspace_id.clone(),
            path,
            side,
            start_line,
            end_line,
            snippet,
            body,
            status: ReviewNoteStatus::Open,
            created_at: now,
            updated_at: now,
        };
        sqlx::query(
            "INSERT INTO proj_review_notes \
             (note_id, project_id, workspace_id, path, side, start_line, end_line, snippet, body, \
              status, created_at, updated_at) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&note.note_id)
        .bind(&note.project_id)
        .bind(&note.workspace_id)
        .bind(&note.path)
        .bind(note.side.as_str())
        .bind(note.start_line)
        .bind(note.end_line)
        .bind(&note.snippet)
        .bind(&note.body)
        .bind(note.status.as_str())
        .bind(note.created_at)
        .bind(note.updated_at)
        .execute(&mut **transaction)
        .await?;
        let mut outcome = Outcome::accepted(note.note_id.clone());
        outcome.data = serde_json::to_value(&note)?;
        Ok(outcome)
    }

    pub(super) async fn plan_review_note_update(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        update: ReviewNoteUpdate,
        now: i64,
    ) -> Result<Outcome, CoreError> {
        let ReviewNoteUpdate {
            note_id,
            body,
            status,
            start_line,
            end_line,
            snippet,
        } = update;
        let sql = format!("SELECT {REVIEW_NOTE_COLUMNS} FROM proj_review_notes WHERE note_id = ?");
        let rows = sqlx::query(AssertSqlSafe(sql))
            .bind(&note_id)
            .fetch_all(&mut **transaction)
            .await?;
        let Some(row) = rows.first() else {
            return Ok(Outcome::rejected_with(
                &note_id,
                ErrorCode::NotFound,
                format!("review note `{note_id}` does not exist"),
            ));
        };
        let mut note = review_note_from_row(row)?;
        if let Some(body) = body {
            match validate_note_body(body) {
                Ok(body) => note.body = body,
                Err(message) => {
                    return Ok(Outcome::rejected_with(
                        &note_id,
                        ErrorCode::ValidationFailed,
                        message,
                    ));
                }
            }
        }
        if let Some(status) = status {
            if matches!(status, ReviewNoteStatus::Unknown) {
                return Ok(Outcome::rejected_with(
                    &note_id,
                    ErrorCode::ValidationFailed,
                    "review note status must be `open` or `resolved`",
                ));
            }
            note.status = status;
        }
        if let Some(start_line) = start_line {
            note.start_line = start_line;
        }
        if let Some(end_line) = end_line {
            note.end_line = end_line;
        }
        if let Err(message) = validate_note_lines(note.start_line, note.end_line) {
            return Ok(Outcome::rejected_with(
                &note_id,
                ErrorCode::ValidationFailed,
                message,
            ));
        }
        if let Some(snippet) = snippet {
            match validate_note_snippet(snippet) {
                Ok(snippet) => note.snippet = snippet,
                Err(message) => {
                    return Ok(Outcome::rejected_with(
                        &note_id,
                        ErrorCode::ValidationFailed,
                        message,
                    ));
                }
            }
        }
        note.updated_at = now;
        sqlx::query(
            "UPDATE proj_review_notes SET start_line = ?, end_line = ?, snippet = ?, body = ?, \
             status = ?, updated_at = ? WHERE note_id = ?",
        )
        .bind(note.start_line)
        .bind(note.end_line)
        .bind(&note.snippet)
        .bind(&note.body)
        .bind(note.status.as_str())
        .bind(note.updated_at)
        .bind(&note.note_id)
        .execute(&mut **transaction)
        .await?;
        let mut outcome = Outcome::accepted(note.note_id.clone());
        outcome.data = serde_json::to_value(&note)?;
        Ok(outcome)
    }

    pub(super) async fn plan_review_note_delete(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        note_id: String,
    ) -> Result<Outcome, CoreError> {
        let result = sqlx::query("DELETE FROM proj_review_notes WHERE note_id = ?")
            .bind(&note_id)
            .execute(&mut **transaction)
            .await?;
        if result.rows_affected() == 0 {
            return Ok(Outcome::rejected_with(
                &note_id,
                ErrorCode::NotFound,
                format!("review note `{note_id}` does not exist"),
            ));
        }
        let mut outcome = Outcome::accepted(note_id.clone());
        outcome.data = json!({ "note_id": note_id, "deleted": true });
        Ok(outcome)
    }
}
