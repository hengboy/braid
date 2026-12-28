//! Persistence for browser spaces, sessions, leases, actions, snapshots, downloads and
//! approvals.
//!
//! Every statement binds its values as parameters; JSON columns hold policies, host facts and
//! approval payload summaries. No cookie, token or authorization value is ever stored in the
//! browser tables.

use braid_protocol::browser::{
    BrowserAction, BrowserActionResult, BrowserApproval, BrowserApprovalStatus, BrowserDownload,
    BrowserHandoff, BrowserHandoffStatus, BrowserHostFacts, BrowserSession, BrowserSnapshot,
    BrowserSnapshotFormat, BrowserSpace, BrowserSubagentRun, BrowserSubagentStatus,
    BrowserSubagentStep, BrowserVisitEntry, ControlLease, LeaseOwnerKind, LeaseStatus,
};
use sqlx::Row;
use uuid::Uuid;

use super::{Storage, decode_wire_enum};
use crate::error::CoreError;

const SPACE_COLUMNS: &str = "space_id, project_id, name, profile_dir_name, display_mode, \
     policy_json, status, created_at, updated_at";

const SESSION_COLUMNS: &str = "session_id, space_id, thread_id, target_id, url, title, \
     favicon_url, muted, loading, status, last_snapshot_id, created_at, updated_at";

const VISIT_HISTORY_COLUMNS: &str = "visit_id, space_id, url, title, favicon_url, visit_count, \
     last_visited_at, created_at";

const LEASE_COLUMNS: &str = "session_id, lease_id, owner_kind, owner_id, fencing_token, status, \
     acquired_at, expires_at, updated_at";

const ACTION_COLUMNS: &str = "action_id, session_id, turn_id, actor, tool, origin, action_kind, \
     input_digest, result_status, host_facts_json, approval_id, trace_id, started_at, finished_at";

const SNAPSHOT_COLUMNS: &str = "snapshot_id, session_id, generation, url, node_count, \
     screenshot_blob_sha256, created_at";

const DOWNLOAD_COLUMNS: &str = "download_id, session_id, url, redirect_origin, filename, mime, \
     size_bytes, sandbox_path, status, approval_id, created_at, updated_at";

const APPROVAL_COLUMNS: &str = "approval_id, session_id, thread_id, turn_id, action_kind, \
     target_origin, payload_summary_json, status, decided_by, created_at, decided_at";

const HANDOFF_COLUMNS: &str = "handoff_id, session_id, thread_id, turn_id, reason, next_step, \
     status, requested_by, agent_owner, created_at, updated_at, expires_at, completed_at, \
     completed_by";

const SUBAGENT_RUN_COLUMNS: &str = "run_id, space_id, session_id, project_id, thread_id, \
     parent_turn_id, actor, task, status, fencing_token, isolated_tools_only, step_count, \
     final_url, untrusted_summary, host_facts_json, screenshot_blobs_json, error, created_at, \
     updated_at, finished_at";

const SUBAGENT_STEP_COLUMNS: &str = "step_id, run_id, seq, tool, origin, status, summary, \
     screenshot_blob_sha256, host_facts_json, created_at, duration_ms";

/// Encode one wire enum as its snake_case string value.
fn wire_string<T: serde::Serialize>(value: &T) -> Result<String, CoreError> {
    match serde_json::to_value(value)? {
        serde_json::Value::String(text) => Ok(text),
        other => Err(CoreError::Internal(format!(
            "expected a wire enum string, got {other}"
        ))),
    }
}

/// Narrow a caller-supplied unsigned count into SQLite's signed integer range.
fn to_i64_unsigned(value: u64, field: &str) -> Result<i64, CoreError> {
    i64::try_from(value).map_err(|_| CoreError::InvalidInput(format!("{field} is out of range")))
}

/// Narrow a caller-supplied unsigned count into SQLite's signed integer range.
fn to_i64_u32(value: u32, _field: &str) -> Result<i64, CoreError> {
    Ok(i64::from(value))
}

/// Lift a stored non-negative integer into an unsigned wire count.
fn from_i64_unsigned(value: i64, field: &str) -> Result<u64, CoreError> {
    u64::try_from(value)
        .map_err(|_| CoreError::Internal(format!("stored {field} must not be negative")))
}

/// Lift a stored non-negative integer into a 32-bit unsigned wire count.
fn from_i64_u32(value: i64, field: &str) -> Result<u32, CoreError> {
    u32::try_from(value)
        .map_err(|_| CoreError::Internal(format!("stored {field} must not be negative")))
}

fn space_from_row(row: &sqlx::sqlite::SqliteRow) -> Result<BrowserSpace, CoreError> {
    Ok(BrowserSpace {
        space_id: row.try_get("space_id")?,
        project_id: row.try_get("project_id")?,
        name: row.try_get("name")?,
        profile_dir_name: row.try_get("profile_dir_name")?,
        display_mode: decode_wire_enum(&row.try_get::<String, _>("display_mode")?)?,
        policy: serde_json::from_str(&row.try_get::<String, _>("policy_json")?)?,
        status: decode_wire_enum(&row.try_get::<String, _>("status")?)?,
        profile_scope: None,
        user_agent_mode: None,
        browser_version: None,
        pid: None,
        created_at: row.try_get("created_at")?,
        updated_at: row.try_get("updated_at")?,
    })
}

fn session_from_row(row: &sqlx::sqlite::SqliteRow) -> Result<BrowserSession, CoreError> {
    Ok(BrowserSession {
        session_id: row.try_get("session_id")?,
        space_id: row.try_get("space_id")?,
        thread_id: row.try_get("thread_id")?,
        target_id: row.try_get("target_id")?,
        url: row.try_get("url")?,
        title: row.try_get("title")?,
        favicon_url: row.try_get("favicon_url")?,
        muted: row.try_get::<i64, _>("muted")? != 0,
        loading: row.try_get::<i64, _>("loading")? != 0,
        discarded: None,
        status: decode_wire_enum(&row.try_get::<String, _>("status")?)?,
        last_snapshot_id: row.try_get("last_snapshot_id")?,
        last_error: None,
        handoff: None,
        created_at: row.try_get("created_at")?,
        updated_at: row.try_get("updated_at")?,
    })
}

/// Stored handoff row together with its internal owning agent id (never exposed on the wire).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BrowserHandoffRecord {
    pub handoff: BrowserHandoff,
    pub agent_owner: String,
}

/// Handoff and session after a non-complete terminal transition.
#[derive(Clone, Debug, PartialEq)]
pub struct BrowserHandoffTransition {
    pub handoff: BrowserHandoff,
    pub session: BrowserSession,
}

/// Handoff, session and freshly issued agent lease after an atomic completion.
#[derive(Clone, Debug, PartialEq)]
pub struct BrowserHandoffCompletion {
    pub handoff: BrowserHandoff,
    pub session: BrowserSession,
    pub lease: ControlLease,
}

fn handoff_from_row(row: &sqlx::sqlite::SqliteRow) -> Result<BrowserHandoff, CoreError> {
    Ok(BrowserHandoff {
        handoff_id: row.try_get("handoff_id")?,
        session_id: row.try_get("session_id")?,
        thread_id: row.try_get("thread_id")?,
        turn_id: row.try_get("turn_id")?,
        reason: row.try_get("reason")?,
        next_step: row.try_get("next_step")?,
        status: decode_wire_enum(&row.try_get::<String, _>("status")?)?,
        requested_by: row.try_get("requested_by")?,
        created_at: row.try_get("created_at")?,
        updated_at: row.try_get("updated_at")?,
        expires_at: row.try_get("expires_at")?,
        completed_at: row.try_get("completed_at")?,
        completed_by: row.try_get("completed_by")?,
    })
}

fn handoff_record_from_row(
    row: &sqlx::sqlite::SqliteRow,
) -> Result<BrowserHandoffRecord, CoreError> {
    Ok(BrowserHandoffRecord {
        handoff: handoff_from_row(row)?,
        agent_owner: row.try_get("agent_owner")?,
    })
}

fn visit_from_row(row: &sqlx::sqlite::SqliteRow) -> Result<BrowserVisitEntry, CoreError> {
    Ok(BrowserVisitEntry {
        visit_id: row.try_get("visit_id")?,
        space_id: row.try_get("space_id")?,
        url: row.try_get("url")?,
        title: row.try_get("title")?,
        favicon_url: row.try_get("favicon_url")?,
        visit_count: row.try_get("visit_count")?,
        last_visited_at: row.try_get("last_visited_at")?,
        created_at: row.try_get("created_at")?,
    })
}

fn escape_like_pattern(query: &str) -> String {
    let mut escaped = String::with_capacity(query.len() + 2);
    escaped.push('%');
    for ch in query.chars() {
        match ch {
            '\\' | '%' | '_' => {
                escaped.push('\\');
                escaped.push(ch);
            }
            other => escaped.push(other),
        }
    }
    escaped.push('%');
    escaped
}

fn lease_from_row(row: &sqlx::sqlite::SqliteRow) -> Result<ControlLease, CoreError> {
    Ok(ControlLease {
        session_id: row.try_get("session_id")?,
        lease_id: row.try_get("lease_id")?,
        owner_kind: decode_wire_enum(&row.try_get::<String, _>("owner_kind")?)?,
        owner_id: row.try_get("owner_id")?,
        fencing_token: from_i64_unsigned(row.try_get::<i64, _>("fencing_token")?, "fencing_token")?,
        status: decode_wire_enum(&row.try_get::<String, _>("status")?)?,
        acquired_at: row.try_get("acquired_at")?,
        expires_at: row.try_get("expires_at")?,
        updated_at: row.try_get("updated_at")?,
    })
}

fn action_from_row(row: &sqlx::sqlite::SqliteRow) -> Result<BrowserAction, CoreError> {
    Ok(BrowserAction {
        action_id: row.try_get("action_id")?,
        session_id: row.try_get("session_id")?,
        turn_id: row.try_get("turn_id")?,
        actor: row.try_get("actor")?,
        tool: row.try_get("tool")?,
        origin: row.try_get("origin")?,
        action_kind: decode_wire_enum(&row.try_get::<String, _>("action_kind")?)?,
        input_digest: row.try_get("input_digest")?,
        result_status: decode_wire_enum(&row.try_get::<String, _>("result_status")?)?,
        host_facts: serde_json::from_str(&row.try_get::<String, _>("host_facts_json")?)?,
        approval_id: row.try_get("approval_id")?,
        trace_id: row.try_get("trace_id")?,
        started_at: row.try_get("started_at")?,
        finished_at: row.try_get("finished_at")?,
    })
}

fn snapshot_from_row(row: &sqlx::sqlite::SqliteRow) -> Result<BrowserSnapshot, CoreError> {
    Ok(BrowserSnapshot {
        snapshot_id: row.try_get("snapshot_id")?,
        session_id: row.try_get("session_id")?,
        generation: from_i64_unsigned(row.try_get::<i64, _>("generation")?, "generation")?,
        url: row.try_get("url")?,
        title: String::new(),
        format: BrowserSnapshotFormat::Combined,
        nodes: Vec::new(),
        node_count: u32::try_from(row.try_get::<i64, _>("node_count")?).map_err(|_| {
            CoreError::Internal("stored snapshot node_count must not be negative".to_owned())
        })?,
        text_excerpt: String::new(),
        text_truncated: false,
        screenshot_blob_sha256: row.try_get("screenshot_blob_sha256")?,
        captured_at: row.try_get("created_at")?,
        diff: None,
    })
}

fn download_from_row(row: &sqlx::sqlite::SqliteRow) -> Result<BrowserDownload, CoreError> {
    Ok(BrowserDownload {
        download_id: row.try_get("download_id")?,
        session_id: row.try_get("session_id")?,
        url: row.try_get("url")?,
        redirect_origin: row.try_get("redirect_origin")?,
        filename: row.try_get("filename")?,
        mime: row.try_get("mime")?,
        size_bytes: from_i64_unsigned(row.try_get::<i64, _>("size_bytes")?, "size_bytes")?,
        total_bytes: None,
        received_bytes: None,
        guid: None,
        sandbox_path: row.try_get("sandbox_path")?,
        status: decode_wire_enum(&row.try_get::<String, _>("status")?)?,
        approval_id: row.try_get("approval_id")?,
        created_at: row.try_get("created_at")?,
        updated_at: row.try_get("updated_at")?,
    })
}

fn approval_from_row(row: &sqlx::sqlite::SqliteRow) -> Result<BrowserApproval, CoreError> {
    Ok(BrowserApproval {
        approval_id: row.try_get("approval_id")?,
        session_id: row.try_get("session_id")?,
        thread_id: row.try_get("thread_id")?,
        turn_id: row.try_get("turn_id")?,
        action_kind: decode_wire_enum(&row.try_get::<String, _>("action_kind")?)?,
        target_origin: row.try_get("target_origin")?,
        payload_summary: serde_json::from_str(&row.try_get::<String, _>("payload_summary_json")?)?,
        status: decode_wire_enum(&row.try_get::<String, _>("status")?)?,
        decided_by: row.try_get("decided_by")?,
        created_at: row.try_get("created_at")?,
        decided_at: row.try_get("decided_at")?,
    })
}

fn subagent_run_from_row(row: &sqlx::sqlite::SqliteRow) -> Result<BrowserSubagentRun, CoreError> {
    let fencing_token = row
        .try_get::<Option<i64>, _>("fencing_token")?
        .map(|token| from_i64_unsigned(token, "fencing_token"))
        .transpose()?;
    Ok(BrowserSubagentRun {
        run_id: row.try_get("run_id")?,
        space_id: row.try_get("space_id")?,
        session_id: row.try_get("session_id")?,
        project_id: row.try_get("project_id")?,
        thread_id: row.try_get("thread_id")?,
        parent_turn_id: row.try_get("parent_turn_id")?,
        actor: row.try_get("actor")?,
        task: row.try_get("task")?,
        status: decode_wire_enum(&row.try_get::<String, _>("status")?)?,
        fencing_token,
        isolated_tools_only: row.try_get::<i64, _>("isolated_tools_only")? != 0,
        step_count: from_i64_u32(row.try_get::<i64, _>("step_count")?, "step_count")?,
        final_url: row.try_get("final_url")?,
        untrusted_summary: row.try_get("untrusted_summary")?,
        host_facts: serde_json::from_str(&row.try_get::<String, _>("host_facts_json")?)?,
        screenshot_blob_sha256s: serde_json::from_str(
            &row.try_get::<String, _>("screenshot_blobs_json")?,
        )?,
        error: row.try_get("error")?,
        created_at: row.try_get("created_at")?,
        updated_at: row.try_get("updated_at")?,
        finished_at: row.try_get("finished_at")?,
    })
}

fn subagent_step_from_row(row: &sqlx::sqlite::SqliteRow) -> Result<BrowserSubagentStep, CoreError> {
    Ok(BrowserSubagentStep {
        step_id: row.try_get("step_id")?,
        run_id: row.try_get("run_id")?,
        seq: from_i64_u32(row.try_get::<i64, _>("seq")?, "seq")?,
        tool: row.try_get("tool")?,
        origin: row.try_get("origin")?,
        status: row.try_get("status")?,
        summary: row.try_get("summary")?,
        console_errors: None,
        screenshot_blob_sha256: row.try_get("screenshot_blob_sha256")?,
        host_facts: serde_json::from_str(&row.try_get::<String, _>("host_facts_json")?)?,
        created_at: row.try_get("created_at")?,
        duration_ms: from_i64_unsigned(row.try_get::<i64, _>("duration_ms")?, "duration_ms")?,
    })
}

impl Storage {
    /// Insert or update a browser space and return the persisted row.
    pub async fn upsert_browser_space(
        &self,
        space: &BrowserSpace,
    ) -> Result<BrowserSpace, CoreError> {
        let sql = format!(
            "INSERT INTO browser_spaces ({SPACE_COLUMNS}) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?) \
             ON CONFLICT(space_id) DO UPDATE SET project_id = excluded.project_id, \
             name = excluded.name, profile_dir_name = excluded.profile_dir_name, \
             display_mode = excluded.display_mode, policy_json = excluded.policy_json, \
             status = excluded.status, created_at = excluded.created_at, \
             updated_at = excluded.updated_at RETURNING {SPACE_COLUMNS}"
        );
        let row = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(&space.space_id)
            .bind(&space.project_id)
            .bind(&space.name)
            .bind(&space.profile_dir_name)
            .bind(wire_string(&space.display_mode)?)
            .bind(serde_json::to_string(&space.policy)?)
            .bind(wire_string(&space.status)?)
            .bind(space.created_at)
            .bind(space.updated_at)
            .fetch_one(self.write_pool())
            .await?;
        space_from_row(&row)
    }

    /// Look up one browser space by identifier.
    pub async fn get_browser_space(
        &self,
        space_id: &str,
    ) -> Result<Option<BrowserSpace>, CoreError> {
        let sql = format!("SELECT {SPACE_COLUMNS} FROM browser_spaces WHERE space_id = ?");
        let rows = self
            .fetch_all_read(sqlx::query(sqlx::AssertSqlSafe(sql)).bind(space_id))
            .await?;
        rows.first().map(space_from_row).transpose()
    }

    /// List every browser space ordered by creation, then identifier.
    pub async fn list_browser_spaces(&self) -> Result<Vec<BrowserSpace>, CoreError> {
        let sql =
            format!("SELECT {SPACE_COLUMNS} FROM browser_spaces ORDER BY created_at, space_id");
        let rows = self
            .fetch_all_read(sqlx::query(sqlx::AssertSqlSafe(sql)))
            .await?;
        rows.iter().map(space_from_row).collect()
    }

    /// List the browser spaces bound to one project, ordered by creation, then identifier.
    pub async fn list_browser_spaces_by_project(
        &self,
        project_id: &str,
    ) -> Result<Vec<BrowserSpace>, CoreError> {
        let sql = format!(
            "SELECT {SPACE_COLUMNS} FROM browser_spaces WHERE project_id = ? \
             ORDER BY created_at, space_id"
        );
        let rows = self
            .fetch_all_read(sqlx::query(sqlx::AssertSqlSafe(sql)).bind(project_id))
            .await?;
        rows.iter().map(space_from_row).collect()
    }

    /// Delete a browser space; its sessions and their child rows cascade. Returns whether a row
    /// was removed.
    pub async fn delete_browser_space(&self, space_id: &str) -> Result<bool, CoreError> {
        let result = sqlx::query("DELETE FROM browser_spaces WHERE space_id = ?")
            .bind(space_id)
            .execute(self.write_pool())
            .await?;
        Ok(result.rows_affected() > 0)
    }

    /// Insert or update a browser session and return the persisted row.
    pub async fn upsert_browser_session(
        &self,
        session: &BrowserSession,
    ) -> Result<BrowserSession, CoreError> {
        let sql = format!(
            "INSERT INTO browser_sessions ({SESSION_COLUMNS}) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?) \
             ON CONFLICT(session_id) DO UPDATE SET space_id = excluded.space_id, \
             thread_id = excluded.thread_id, target_id = excluded.target_id, \
             url = excluded.url, title = excluded.title, favicon_url = excluded.favicon_url, \
             muted = excluded.muted, loading = excluded.loading, status = excluded.status, \
             last_snapshot_id = excluded.last_snapshot_id, created_at = excluded.created_at, \
             updated_at = excluded.updated_at RETURNING {SESSION_COLUMNS}"
        );
        let row = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(&session.session_id)
            .bind(&session.space_id)
            .bind(&session.thread_id)
            .bind(&session.target_id)
            .bind(&session.url)
            .bind(&session.title)
            .bind(&session.favicon_url)
            .bind(i64::from(session.muted))
            .bind(i64::from(session.loading))
            .bind(wire_string(&session.status)?)
            .bind(&session.last_snapshot_id)
            .bind(session.created_at)
            .bind(session.updated_at)
            .fetch_one(self.write_pool())
            .await?;
        session_from_row(&row)
    }

    /// Look up one browser session by identifier.
    pub async fn get_browser_session(
        &self,
        session_id: &str,
    ) -> Result<Option<BrowserSession>, CoreError> {
        let sql = format!("SELECT {SESSION_COLUMNS} FROM browser_sessions WHERE session_id = ?");
        let rows = self
            .fetch_all_read(sqlx::query(sqlx::AssertSqlSafe(sql)).bind(session_id))
            .await?;
        rows.first().map(session_from_row).transpose()
    }

    /// List browser sessions, optionally restricted to one space, oldest first.
    pub async fn list_browser_sessions(
        &self,
        space_id: Option<&str>,
    ) -> Result<Vec<BrowserSession>, CoreError> {
        let rows = match space_id {
            Some(space_id) => {
                let sql = format!(
                    "SELECT {SESSION_COLUMNS} FROM browser_sessions WHERE space_id = ? \
                     ORDER BY created_at, session_id"
                );
                self.fetch_all_read(sqlx::query(sqlx::AssertSqlSafe(sql)).bind(space_id))
                    .await?
            }
            None => {
                let sql = format!(
                    "SELECT {SESSION_COLUMNS} FROM browser_sessions ORDER BY created_at, session_id"
                );
                self.fetch_all_read(sqlx::query(sqlx::AssertSqlSafe(sql)))
                    .await?
            }
        };
        rows.iter().map(session_from_row).collect()
    }

    /// The persisted control lease of a session, when one exists.
    pub async fn get_browser_lease(
        &self,
        session_id: &str,
    ) -> Result<Option<ControlLease>, CoreError> {
        let sql = format!("SELECT {LEASE_COLUMNS} FROM browser_leases WHERE session_id = ?");
        let rows = self
            .fetch_all_read(sqlx::query(sqlx::AssertSqlSafe(sql)).bind(session_id))
            .await?;
        rows.first().map(lease_from_row).transpose()
    }

    /// Claim a session's control lease, atomically advancing its fencing token.
    ///
    /// A first claim starts at token `1`; every re-claim increments the stored token inside the
    /// same statement so two racing owners can never observe the same token.
    pub async fn claim_browser_lease(
        &self,
        session_id: &str,
        owner_kind: LeaseOwnerKind,
        owner_id: &str,
        lease_id: &str,
        ttl_ms: i64,
        now: i64,
    ) -> Result<ControlLease, CoreError> {
        let sql = format!(
            "INSERT INTO browser_leases ({LEASE_COLUMNS}) VALUES (?, ?, ?, ?, 1, 'active', ?, ?, ?) \
             ON CONFLICT(session_id) DO UPDATE SET owner_kind = excluded.owner_kind, \
             owner_id = excluded.owner_id, lease_id = excluded.lease_id, \
             fencing_token = browser_leases.fencing_token + 1, status = 'active', \
             acquired_at = excluded.acquired_at, expires_at = excluded.expires_at, \
             updated_at = excluded.updated_at RETURNING {LEASE_COLUMNS}"
        );
        let row = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(session_id)
            .bind(lease_id)
            .bind(wire_string(&owner_kind)?)
            .bind(owner_id)
            .bind(now)
            .bind(now.saturating_add(ttl_ms))
            .bind(now)
            .fetch_one(self.write_pool())
            .await?;
        lease_from_row(&row)
    }

    /// Validate a session lease against a presented fencing token and the current time.
    pub async fn validate_browser_lease(
        &self,
        session_id: &str,
        fencing_token: u64,
        now: i64,
    ) -> Result<ControlLease, CoreError> {
        let Some(lease) = self.get_browser_lease(session_id).await? else {
            return Err(CoreError::InvalidState(format!(
                "no lease for browser session `{session_id}`"
            )));
        };
        if lease.fencing_token != fencing_token {
            return Err(CoreError::InvalidState(format!(
                "stale fencing token {} for browser session `{session_id}`",
                fencing_token
            )));
        }
        if lease.status != LeaseStatus::Active || lease.expires_at <= now {
            return Err(CoreError::InvalidState(format!(
                "lease is not active for browser session `{session_id}`"
            )));
        }
        Ok(lease)
    }

    /// Extend an active lease deadline without advancing its fencing token.
    pub async fn extend_browser_lease(
        &self,
        session_id: &str,
        fencing_token: u64,
        expires_at: i64,
        now: i64,
    ) -> Result<ControlLease, CoreError> {
        let token = to_i64_unsigned(fencing_token, "fencing_token")?;
        let sql = format!(
            "UPDATE browser_leases SET expires_at = ?, updated_at = ? \
             WHERE session_id = ? AND fencing_token = ? AND status = 'active' AND expires_at > ? \
             RETURNING {LEASE_COLUMNS}"
        );
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(expires_at)
            .bind(now)
            .bind(session_id)
            .bind(token)
            .bind(now)
            .fetch_all(self.write_pool())
            .await?;
        rows.first()
            .map(lease_from_row)
            .transpose()?
            .ok_or_else(|| {
                CoreError::InvalidState(format!(
                    "lease is not active for browser session `{session_id}`"
                ))
            })
    }

    /// Release an active session lease, advancing its fencing token.
    pub async fn release_browser_lease(
        &self,
        session_id: &str,
        now: i64,
    ) -> Result<Option<ControlLease>, CoreError> {
        let sql = format!(
            "UPDATE browser_leases SET status = 'released', \
             fencing_token = fencing_token + 1, updated_at = ? \
             WHERE session_id = ? AND status = 'active' RETURNING {LEASE_COLUMNS}"
        );
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(now)
            .bind(session_id)
            .fetch_all(self.write_pool())
            .await?;
        rows.first().map(lease_from_row).transpose()
    }

    /// Mark an active lease expired when its deadline has passed, advancing its fencing token.
    pub async fn expire_browser_lease_if_due(
        &self,
        session_id: &str,
        now: i64,
    ) -> Result<Option<ControlLease>, CoreError> {
        let sql = format!(
            "UPDATE browser_leases SET status = 'expired', \
             fencing_token = fencing_token + 1, updated_at = ? \
             WHERE session_id = ? AND status = 'active' AND expires_at <= ? \
             RETURNING {LEASE_COLUMNS}"
        );
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(now)
            .bind(session_id)
            .bind(now)
            .fetch_all(self.write_pool())
            .await?;
        rows.first().map(lease_from_row).transpose()
    }

    /// Revoke an active session lease, advancing its fencing token.
    pub async fn revoke_browser_lease(
        &self,
        session_id: &str,
        now: i64,
    ) -> Result<Option<ControlLease>, CoreError> {
        let sql = format!(
            "UPDATE browser_leases SET status = 'revoked', \
             fencing_token = fencing_token + 1, updated_at = ? \
             WHERE session_id = ? AND status = 'active' RETURNING {LEASE_COLUMNS}"
        );
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(now)
            .bind(session_id)
            .fetch_all(self.write_pool())
            .await?;
        rows.first().map(lease_from_row).transpose()
    }

    /// Record one browser action audit row.
    pub async fn insert_browser_action(&self, action: &BrowserAction) -> Result<(), CoreError> {
        let sql = format!(
            "INSERT INTO browser_actions ({ACTION_COLUMNS}) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)"
        );
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(&action.action_id)
            .bind(&action.session_id)
            .bind(&action.turn_id)
            .bind(&action.actor)
            .bind(&action.tool)
            .bind(&action.origin)
            .bind(wire_string(&action.action_kind)?)
            .bind(&action.input_digest)
            .bind(wire_string(&action.result_status)?)
            .bind(serde_json::to_string(&action.host_facts)?)
            .bind(&action.approval_id)
            .bind(&action.trace_id)
            .bind(action.started_at)
            .bind(action.finished_at)
            .execute(self.write_pool())
            .await?;
        Ok(())
    }

    /// Update an action's result status, host facts and completion time.
    pub async fn update_browser_action_result(
        &self,
        action_id: &str,
        result_status: BrowserActionResult,
        host_facts: &BrowserHostFacts,
        finished_at: Option<i64>,
    ) -> Result<Option<BrowserAction>, CoreError> {
        let sql = format!(
            "UPDATE browser_actions SET result_status = ?, host_facts_json = ?, finished_at = ? \
             WHERE action_id = ? RETURNING {ACTION_COLUMNS}"
        );
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(wire_string(&result_status)?)
            .bind(serde_json::to_string(host_facts)?)
            .bind(finished_at)
            .bind(action_id)
            .fetch_all(self.write_pool())
            .await?;
        rows.first().map(action_from_row).transpose()
    }

    /// Look up one browser action by identifier.
    pub async fn get_browser_action(
        &self,
        action_id: &str,
    ) -> Result<Option<BrowserAction>, CoreError> {
        let sql = format!("SELECT {ACTION_COLUMNS} FROM browser_actions WHERE action_id = ?");
        let rows = self
            .fetch_all_read(sqlx::query(sqlx::AssertSqlSafe(sql)).bind(action_id))
            .await?;
        rows.first().map(action_from_row).transpose()
    }

    /// List the newest actions of a session first.
    pub async fn list_browser_actions(
        &self,
        session_id: &str,
        limit: i64,
    ) -> Result<Vec<BrowserAction>, CoreError> {
        let sql = format!(
            "SELECT {ACTION_COLUMNS} FROM browser_actions WHERE session_id = ? \
             ORDER BY started_at DESC, action_id DESC LIMIT ?"
        );
        let rows = self
            .fetch_all_read(
                sqlx::query(sqlx::AssertSqlSafe(sql))
                    .bind(session_id)
                    .bind(limit),
            )
            .await?;
        rows.iter().map(action_from_row).collect()
    }

    /// Record the metadata row of one browser snapshot.
    pub async fn insert_browser_snapshot(
        &self,
        snapshot: &BrowserSnapshot,
    ) -> Result<(), CoreError> {
        sqlx::query(
            "INSERT INTO browser_snapshots \
             (snapshot_id, session_id, generation, url, node_count, screenshot_blob_sha256, \
              created_at) VALUES (?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&snapshot.snapshot_id)
        .bind(&snapshot.session_id)
        .bind(to_i64_unsigned(snapshot.generation, "generation")?)
        .bind(&snapshot.url)
        .bind(i64::from(snapshot.node_count))
        .bind(&snapshot.screenshot_blob_sha256)
        .bind(snapshot.captured_at)
        .execute(self.write_pool())
        .await?;
        Ok(())
    }

    /// Load one snapshot's persisted metadata; node payloads are not stored in the row.
    pub async fn get_browser_snapshot(
        &self,
        snapshot_id: &str,
    ) -> Result<Option<BrowserSnapshot>, CoreError> {
        let sql = format!("SELECT {SNAPSHOT_COLUMNS} FROM browser_snapshots WHERE snapshot_id = ?");
        let rows = self
            .fetch_all_read(sqlx::query(sqlx::AssertSqlSafe(sql)).bind(snapshot_id))
            .await?;
        rows.first().map(snapshot_from_row).transpose()
    }

    /// List a session's snapshots, newest generation first.
    pub async fn list_browser_snapshots(
        &self,
        session_id: &str,
        limit: i64,
    ) -> Result<Vec<BrowserSnapshot>, CoreError> {
        let sql = format!(
            "SELECT {SNAPSHOT_COLUMNS} FROM browser_snapshots WHERE session_id = ? \
             ORDER BY generation DESC, snapshot_id DESC LIMIT ?"
        );
        let rows = self
            .fetch_all_read(
                sqlx::query(sqlx::AssertSqlSafe(sql))
                    .bind(session_id)
                    .bind(limit),
            )
            .await?;
        rows.iter().map(snapshot_from_row).collect()
    }

    /// Record one browser download row.
    pub async fn insert_browser_download(
        &self,
        download: &BrowserDownload,
    ) -> Result<(), CoreError> {
        let sql = format!(
            "INSERT INTO browser_downloads ({DOWNLOAD_COLUMNS}) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)"
        );
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(&download.download_id)
            .bind(&download.session_id)
            .bind(&download.url)
            .bind(&download.redirect_origin)
            .bind(&download.filename)
            .bind(&download.mime)
            .bind(to_i64_unsigned(download.size_bytes, "size_bytes")?)
            .bind(&download.sandbox_path)
            .bind(wire_string(&download.status)?)
            .bind(&download.approval_id)
            .bind(download.created_at)
            .bind(download.updated_at)
            .execute(self.write_pool())
            .await?;
        Ok(())
    }

    /// Update a download's mutable columns and return the persisted row.
    pub async fn update_browser_download(
        &self,
        download: &BrowserDownload,
    ) -> Result<BrowserDownload, CoreError> {
        let sql = format!(
            "UPDATE browser_downloads SET url = ?, redirect_origin = ?, filename = ?, mime = ?, \
             size_bytes = ?, sandbox_path = ?, status = ?, approval_id = ?, updated_at = ? \
             WHERE download_id = ? RETURNING {DOWNLOAD_COLUMNS}"
        );
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(&download.url)
            .bind(&download.redirect_origin)
            .bind(&download.filename)
            .bind(&download.mime)
            .bind(to_i64_unsigned(download.size_bytes, "size_bytes")?)
            .bind(&download.sandbox_path)
            .bind(wire_string(&download.status)?)
            .bind(&download.approval_id)
            .bind(download.updated_at)
            .bind(&download.download_id)
            .fetch_all(self.write_pool())
            .await?;
        let row = rows.first().ok_or(CoreError::NotFound)?;
        download_from_row(row)
    }

    /// Look up one browser download by identifier.
    pub async fn get_browser_download(
        &self,
        download_id: &str,
    ) -> Result<Option<BrowserDownload>, CoreError> {
        let sql = format!("SELECT {DOWNLOAD_COLUMNS} FROM browser_downloads WHERE download_id = ?");
        let rows = self
            .fetch_all_read(sqlx::query(sqlx::AssertSqlSafe(sql)).bind(download_id))
            .await?;
        rows.first().map(download_from_row).transpose()
    }

    /// List a session's downloads, newest first.
    pub async fn list_browser_downloads(
        &self,
        session_id: &str,
        limit: i64,
    ) -> Result<Vec<BrowserDownload>, CoreError> {
        let sql = format!(
            "SELECT {DOWNLOAD_COLUMNS} FROM browser_downloads WHERE session_id = ? \
             ORDER BY created_at DESC, download_id DESC LIMIT ?"
        );
        let rows = self
            .fetch_all_read(
                sqlx::query(sqlx::AssertSqlSafe(sql))
                    .bind(session_id)
                    .bind(limit),
            )
            .await?;
        rows.iter().map(download_from_row).collect()
    }

    /// Record one browser approval request.
    pub async fn insert_browser_approval(
        &self,
        approval: &BrowserApproval,
    ) -> Result<(), CoreError> {
        let sql = format!(
            "INSERT INTO browser_approvals ({APPROVAL_COLUMNS}) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)"
        );
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(&approval.approval_id)
            .bind(&approval.session_id)
            .bind(&approval.thread_id)
            .bind(&approval.turn_id)
            .bind(wire_string(&approval.action_kind)?)
            .bind(&approval.target_origin)
            .bind(serde_json::to_string(&approval.payload_summary)?)
            .bind(wire_string(&approval.status)?)
            .bind(&approval.decided_by)
            .bind(approval.created_at)
            .bind(approval.decided_at)
            .execute(self.write_pool())
            .await?;
        Ok(())
    }

    /// Look up one browser approval by identifier.
    pub async fn get_browser_approval(
        &self,
        approval_id: &str,
    ) -> Result<Option<BrowserApproval>, CoreError> {
        let sql = format!("SELECT {APPROVAL_COLUMNS} FROM browser_approvals WHERE approval_id = ?");
        let rows = self
            .fetch_all_read(sqlx::query(sqlx::AssertSqlSafe(sql)).bind(approval_id))
            .await?;
        rows.first().map(approval_from_row).transpose()
    }

    /// List browser approvals, optionally filtered by session and status, oldest first.
    pub async fn list_browser_approvals(
        &self,
        session_id: Option<&str>,
        status: Option<BrowserApprovalStatus>,
    ) -> Result<Vec<BrowserApproval>, CoreError> {
        let status = status.map(|status| wire_string(&status)).transpose()?;
        let mut sql = format!("SELECT {APPROVAL_COLUMNS} FROM browser_approvals WHERE 1 = 1");
        if session_id.is_some() {
            sql.push_str(" AND session_id = ?");
        }
        if status.is_some() {
            sql.push_str(" AND status = ?");
        }
        sql.push_str(" ORDER BY created_at, approval_id");
        let mut query = sqlx::query(sqlx::AssertSqlSafe(sql));
        if let Some(session_id) = session_id {
            query = query.bind(session_id);
        }
        if let Some(status) = status {
            query = query.bind(status);
        }
        let rows = self.fetch_all_read(query).await?;
        rows.iter().map(approval_from_row).collect()
    }

    /// List every browser approval still pending, oldest first.
    pub async fn list_pending_browser_approvals(&self) -> Result<Vec<BrowserApproval>, CoreError> {
        let sql = format!(
            "SELECT {APPROVAL_COLUMNS} FROM browser_approvals WHERE status = 'pending' \
             ORDER BY created_at, approval_id"
        );
        let rows = self
            .fetch_all_read(sqlx::query(sqlx::AssertSqlSafe(sql)))
            .await?;
        rows.iter().map(approval_from_row).collect()
    }

    /// Resolve a pending browser approval to an approved, denied or expired status.
    ///
    /// The conditional update requires the row to still be pending, so a second resolution of the
    /// same approval fails with [`CoreError::InvalidState`] instead of overwriting the decision.
    pub async fn resolve_browser_approval(
        &self,
        approval_id: &str,
        status: BrowserApprovalStatus,
        decided_by: Option<&str>,
        decided_at: i64,
    ) -> Result<BrowserApproval, CoreError> {
        if !matches!(
            status,
            BrowserApprovalStatus::Approved
                | BrowserApprovalStatus::Denied
                | BrowserApprovalStatus::Expired
        ) {
            return Err(CoreError::InvalidState(format!(
                "cannot transition browser approval `{approval_id}` to {}",
                serde_json::to_value(status)?
            )));
        }
        let sql = format!(
            "UPDATE browser_approvals SET status = ?, decided_by = ?, decided_at = ? \
             WHERE approval_id = ? AND status = 'pending' RETURNING {APPROVAL_COLUMNS}"
        );
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(wire_string(&status)?)
            .bind(decided_by)
            .bind(decided_at)
            .bind(approval_id)
            .fetch_all(self.write_pool())
            .await?;
        if let Some(row) = rows.first() {
            return approval_from_row(row);
        }
        if self.get_browser_approval(approval_id).await?.is_none() {
            return Err(CoreError::NotFound);
        }
        Err(CoreError::InvalidState(format!(
            "cannot transition browser approval `{approval_id}` from its current status"
        )))
    }

    /// Create one human handoff row and mark its session as waiting for the human atomically.
    pub async fn create_browser_handoff(
        &self,
        handoff: &BrowserHandoff,
        agent_owner: &str,
    ) -> Result<BrowserHandoffTransition, CoreError> {
        let mut transaction = self.begin_write().await?;
        let insert_sql = format!(
            "INSERT INTO browser_handoffs ({HANDOFF_COLUMNS}) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)"
        );
        sqlx::query(sqlx::AssertSqlSafe(insert_sql))
            .bind(&handoff.handoff_id)
            .bind(&handoff.session_id)
            .bind(&handoff.thread_id)
            .bind(&handoff.turn_id)
            .bind(&handoff.reason)
            .bind(&handoff.next_step)
            .bind(wire_string(&handoff.status)?)
            .bind(&handoff.requested_by)
            .bind(agent_owner)
            .bind(handoff.created_at)
            .bind(handoff.updated_at)
            .bind(handoff.expires_at)
            .bind(handoff.completed_at)
            .bind(&handoff.completed_by)
            .execute(&mut *transaction)
            .await?;
        let session_sql = format!(
            "UPDATE browser_sessions SET status = 'waiting_human', updated_at = ? \
             WHERE session_id = ? RETURNING {SESSION_COLUMNS}"
        );
        let rows = sqlx::query(sqlx::AssertSqlSafe(session_sql))
            .bind(handoff.updated_at)
            .bind(&handoff.session_id)
            .fetch_all(&mut *transaction)
            .await?;
        let Some(row) = rows.first() else {
            return Err(CoreError::NotFound);
        };
        let session = session_from_row(row)?;
        transaction.commit().await?;
        Ok(BrowserHandoffTransition {
            handoff: handoff.clone(),
            session,
        })
    }

    /// Look up one browser handoff together with its internal owning agent id.
    pub async fn get_browser_handoff_record(
        &self,
        handoff_id: &str,
    ) -> Result<Option<BrowserHandoffRecord>, CoreError> {
        let sql = format!("SELECT {HANDOFF_COLUMNS} FROM browser_handoffs WHERE handoff_id = ?");
        let rows = self
            .fetch_all_read(sqlx::query(sqlx::AssertSqlSafe(sql)).bind(handoff_id))
            .await?;
        rows.first().map(handoff_record_from_row).transpose()
    }

    /// Look up one browser handoff by identifier.
    pub async fn get_browser_handoff(
        &self,
        handoff_id: &str,
    ) -> Result<Option<BrowserHandoff>, CoreError> {
        Ok(self
            .get_browser_handoff_record(handoff_id)
            .await?
            .map(|record| record.handoff))
    }

    /// Latest browser handoff of one session, regardless of status.
    pub async fn get_latest_browser_handoff_record(
        &self,
        session_id: &str,
    ) -> Result<Option<BrowserHandoffRecord>, CoreError> {
        let sql = format!(
            "SELECT {HANDOFF_COLUMNS} FROM browser_handoffs WHERE session_id = ? \
             ORDER BY created_at DESC, handoff_id DESC LIMIT 1"
        );
        let rows = self
            .fetch_all_read(sqlx::query(sqlx::AssertSqlSafe(sql)).bind(session_id))
            .await?;
        rows.first().map(handoff_record_from_row).transpose()
    }

    /// Latest browser handoff of one session, regardless of status.
    pub async fn get_latest_browser_handoff(
        &self,
        session_id: &str,
    ) -> Result<Option<BrowserHandoff>, CoreError> {
        Ok(self
            .get_latest_browser_handoff_record(session_id)
            .await?
            .map(|record| record.handoff))
    }

    /// Active (waiting or human-processing) handoff of one session, if any.
    pub async fn get_active_browser_handoff_record(
        &self,
        session_id: &str,
    ) -> Result<Option<BrowserHandoffRecord>, CoreError> {
        let sql = format!(
            "SELECT {HANDOFF_COLUMNS} FROM browser_handoffs \
             WHERE session_id = ? AND status IN ('waiting', 'human_processing') \
             ORDER BY created_at DESC, handoff_id DESC LIMIT 1"
        );
        let rows = self
            .fetch_all_read(sqlx::query(sqlx::AssertSqlSafe(sql)).bind(session_id))
            .await?;
        rows.first().map(handoff_record_from_row).transpose()
    }

    /// Move a waiting handoff to human processing after a human takeover.
    pub async fn mark_browser_handoff_human_processing(
        &self,
        handoff_id: &str,
        now: i64,
    ) -> Result<BrowserHandoff, CoreError> {
        let sql = format!(
            "UPDATE browser_handoffs SET status = 'human_processing', updated_at = ? \
             WHERE handoff_id = ? AND status = 'waiting' RETURNING {HANDOFF_COLUMNS}"
        );
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(now)
            .bind(handoff_id)
            .fetch_all(self.write_pool())
            .await?;
        if let Some(row) = rows.first() {
            return handoff_from_row(row);
        }
        if self.get_browser_handoff(handoff_id).await?.is_none() {
            return Err(CoreError::NotFound);
        }
        Err(CoreError::InvalidState(format!(
            "cannot move browser handoff `{handoff_id}` to human_processing from its current status"
        )))
    }

    /// Extend the deadline of an active handoff without changing its status.
    pub async fn extend_browser_handoff(
        &self,
        handoff_id: &str,
        expires_at: i64,
        now: i64,
    ) -> Result<BrowserHandoff, CoreError> {
        let sql = format!(
            "UPDATE browser_handoffs SET expires_at = ?, updated_at = ? \
             WHERE handoff_id = ? AND status IN ('waiting', 'human_processing') \
             RETURNING {HANDOFF_COLUMNS}"
        );
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(expires_at)
            .bind(now)
            .bind(handoff_id)
            .fetch_all(self.write_pool())
            .await?;
        if let Some(row) = rows.first() {
            return handoff_from_row(row);
        }
        if self.get_browser_handoff(handoff_id).await?.is_none() {
            return Err(CoreError::NotFound);
        }
        Err(CoreError::InvalidState(format!(
            "browser handoff `{handoff_id}` is no longer active"
        )))
    }

    /// Finish an active handoff as cancelled or expired, restoring a waiting session to active.
    ///
    /// This never issues an agent lease; the caller must not promote queued owners.
    pub async fn finish_browser_handoff_without_agent_lease(
        &self,
        handoff_id: &str,
        status: BrowserHandoffStatus,
        decided_by: Option<&str>,
        now: i64,
    ) -> Result<BrowserHandoffTransition, CoreError> {
        if !matches!(
            status,
            BrowserHandoffStatus::Cancelled | BrowserHandoffStatus::Expired
        ) {
            return Err(CoreError::InvalidState(format!(
                "cannot finish browser handoff `{handoff_id}` with this status"
            )));
        }
        let mut transaction = self.begin_write().await?;
        let handoff_sql = format!(
            "UPDATE browser_handoffs SET status = ?, completed_by = ?, completed_at = ?, \
             updated_at = ? WHERE handoff_id = ? AND status IN ('waiting', 'human_processing') \
             RETURNING {HANDOFF_COLUMNS}"
        );
        let rows = sqlx::query(sqlx::AssertSqlSafe(handoff_sql))
            .bind(wire_string(&status)?)
            .bind(decided_by)
            .bind(now)
            .bind(now)
            .bind(handoff_id)
            .fetch_all(&mut *transaction)
            .await?;
        let Some(row) = rows.first() else {
            return Err(CoreError::InvalidState(format!(
                "browser handoff `{handoff_id}` is no longer active"
            )));
        };
        let handoff = handoff_from_row(row)?;
        let session_sql = format!(
            "UPDATE browser_sessions SET \
             status = CASE WHEN status = 'waiting_human' THEN 'active' ELSE status END, \
             updated_at = ? WHERE session_id = ? RETURNING {SESSION_COLUMNS}"
        );
        let session_rows = sqlx::query(sqlx::AssertSqlSafe(session_sql))
            .bind(now)
            .bind(&handoff.session_id)
            .fetch_all(&mut *transaction)
            .await?;
        let Some(session_row) = session_rows.first() else {
            return Err(CoreError::NotFound);
        };
        let session = session_from_row(session_row)?;
        transaction.commit().await?;
        Ok(BrowserHandoffTransition { handoff, session })
    }

    /// Complete an active handoff, restore its session, and issue a fresh agent lease atomically.
    ///
    /// The conditional handoff update, session restore and fencing-token-advancing lease claim all
    /// commit in one transaction, so a failure leaves no misleading completed state and duplicate
    /// calls can never rotate the token twice.
    pub async fn complete_browser_handoff_atomic(
        &self,
        handoff_id: &str,
        lease_id: &str,
        ttl_ms: i64,
        completed_by: Option<&str>,
        now: i64,
    ) -> Result<BrowserHandoffCompletion, CoreError> {
        let mut transaction = self.begin_write().await?;
        let select_sql =
            format!("SELECT {HANDOFF_COLUMNS} FROM browser_handoffs WHERE handoff_id = ?");
        let record_rows = sqlx::query(sqlx::AssertSqlSafe(select_sql))
            .bind(handoff_id)
            .fetch_all(&mut *transaction)
            .await?;
        let Some(record_row) = record_rows.first() else {
            return Err(CoreError::NotFound);
        };
        let record = handoff_record_from_row(record_row)?;
        if !matches!(
            record.handoff.status,
            BrowserHandoffStatus::Waiting | BrowserHandoffStatus::HumanProcessing
        ) {
            return Err(CoreError::InvalidState(format!(
                "browser handoff `{handoff_id}` is not active"
            )));
        }
        let handoff_sql = format!(
            "UPDATE browser_handoffs SET status = 'completed', completed_by = ?, completed_at = ?, \
             updated_at = ? WHERE handoff_id = ? AND status IN ('waiting', 'human_processing') \
             RETURNING {HANDOFF_COLUMNS}"
        );
        let handoff_rows = sqlx::query(sqlx::AssertSqlSafe(handoff_sql))
            .bind(completed_by)
            .bind(now)
            .bind(now)
            .bind(handoff_id)
            .fetch_all(&mut *transaction)
            .await?;
        let Some(handoff_row) = handoff_rows.first() else {
            return Err(CoreError::InvalidState(format!(
                "browser handoff `{handoff_id}` is no longer active"
            )));
        };
        let handoff = handoff_from_row(handoff_row)?;
        let session_sql = format!(
            "UPDATE browser_sessions SET status = 'active', updated_at = ? \
             WHERE session_id = ? RETURNING {SESSION_COLUMNS}"
        );
        let session_rows = sqlx::query(sqlx::AssertSqlSafe(session_sql))
            .bind(now)
            .bind(&handoff.session_id)
            .fetch_all(&mut *transaction)
            .await?;
        let Some(session_row) = session_rows.first() else {
            return Err(CoreError::NotFound);
        };
        let session = session_from_row(session_row)?;
        let lease_sql = format!(
            "INSERT INTO browser_leases ({LEASE_COLUMNS}) VALUES (?, ?, ?, ?, 1, 'active', ?, ?, ?) \
             ON CONFLICT(session_id) DO UPDATE SET owner_kind = excluded.owner_kind, \
             owner_id = excluded.owner_id, lease_id = excluded.lease_id, \
             fencing_token = browser_leases.fencing_token + 1, status = 'active', \
             acquired_at = excluded.acquired_at, expires_at = excluded.expires_at, \
             updated_at = excluded.updated_at RETURNING {LEASE_COLUMNS}"
        );
        let owner_agent = if record.agent_owner.trim().is_empty() {
            handoff.requested_by.clone()
        } else {
            record.agent_owner.clone()
        };
        let lease_rows = sqlx::query(sqlx::AssertSqlSafe(lease_sql))
            .bind(&handoff.session_id)
            .bind(lease_id)
            .bind(wire_string(&LeaseOwnerKind::Agent)?)
            .bind(owner_agent)
            .bind(now)
            .bind(now.saturating_add(ttl_ms))
            .bind(now)
            .fetch_all(&mut *transaction)
            .await?;
        let Some(lease_row) = lease_rows.first() else {
            return Err(CoreError::Internal(
                "completing browser handoff returned no lease".to_owned(),
            ));
        };
        let lease = lease_from_row(lease_row)?;
        transaction.commit().await?;
        Ok(BrowserHandoffCompletion {
            handoff,
            session,
            lease,
        })
    }

    /// Record one isolated browser subagent run row.
    pub async fn insert_browser_subagent_run(
        &self,
        run: &BrowserSubagentRun,
    ) -> Result<(), CoreError> {
        let sql = format!(
            "INSERT INTO browser_subagent_runs ({SUBAGENT_RUN_COLUMNS}) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)"
        );
        let fencing_token = run
            .fencing_token
            .map(|token| to_i64_unsigned(token, "fencing_token"))
            .transpose()?;
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(&run.run_id)
            .bind(&run.space_id)
            .bind(&run.session_id)
            .bind(&run.project_id)
            .bind(&run.thread_id)
            .bind(&run.parent_turn_id)
            .bind(&run.actor)
            .bind(&run.task)
            .bind(wire_string(&run.status)?)
            .bind(fencing_token)
            .bind(i64::from(run.isolated_tools_only))
            .bind(to_i64_u32(run.step_count, "step_count")?)
            .bind(&run.final_url)
            .bind(&run.untrusted_summary)
            .bind(serde_json::to_string(&run.host_facts)?)
            .bind(serde_json::to_string(&run.screenshot_blob_sha256s)?)
            .bind(&run.error)
            .bind(run.created_at)
            .bind(run.updated_at)
            .bind(run.finished_at)
            .execute(self.write_pool())
            .await?;
        Ok(())
    }

    /// Update one browser subagent run's mutable columns and return the persisted row.
    pub async fn update_browser_subagent_run(
        &self,
        run: &BrowserSubagentRun,
    ) -> Result<BrowserSubagentRun, CoreError> {
        let sql = format!(
            "UPDATE browser_subagent_runs SET space_id = ?, session_id = ?, project_id = ?, \
             thread_id = ?, parent_turn_id = ?, actor = ?, task = ?, status = ?, \
             fencing_token = ?, isolated_tools_only = ?, step_count = ?, final_url = ?, \
             untrusted_summary = ?, host_facts_json = ?, screenshot_blobs_json = ?, error = ?, \
             updated_at = ?, finished_at = ? WHERE run_id = ? RETURNING {SUBAGENT_RUN_COLUMNS}"
        );
        let fencing_token = run
            .fencing_token
            .map(|token| to_i64_unsigned(token, "fencing_token"))
            .transpose()?;
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(&run.space_id)
            .bind(&run.session_id)
            .bind(&run.project_id)
            .bind(&run.thread_id)
            .bind(&run.parent_turn_id)
            .bind(&run.actor)
            .bind(&run.task)
            .bind(wire_string(&run.status)?)
            .bind(fencing_token)
            .bind(i64::from(run.isolated_tools_only))
            .bind(to_i64_u32(run.step_count, "step_count")?)
            .bind(&run.final_url)
            .bind(&run.untrusted_summary)
            .bind(serde_json::to_string(&run.host_facts)?)
            .bind(serde_json::to_string(&run.screenshot_blob_sha256s)?)
            .bind(&run.error)
            .bind(run.updated_at)
            .bind(run.finished_at)
            .bind(&run.run_id)
            .fetch_all(self.write_pool())
            .await?;
        let row = rows.first().ok_or(CoreError::NotFound)?;
        subagent_run_from_row(row)
    }

    /// Update one browser subagent run's progress columns without touching lifecycle state.
    pub async fn update_browser_subagent_run_progress(
        &self,
        run: &BrowserSubagentRun,
    ) -> Result<BrowserSubagentRun, CoreError> {
        let sql = format!(
            "UPDATE browser_subagent_runs SET fencing_token = ?, step_count = ?, final_url = ?, \
             untrusted_summary = ?, host_facts_json = ?, screenshot_blobs_json = ?, updated_at = ? \
             WHERE run_id = ? RETURNING {SUBAGENT_RUN_COLUMNS}"
        );
        let fencing_token = run
            .fencing_token
            .map(|token| to_i64_unsigned(token, "fencing_token"))
            .transpose()?;
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(fencing_token)
            .bind(to_i64_u32(run.step_count, "step_count")?)
            .bind(&run.final_url)
            .bind(&run.untrusted_summary)
            .bind(serde_json::to_string(&run.host_facts)?)
            .bind(serde_json::to_string(&run.screenshot_blob_sha256s)?)
            .bind(run.updated_at)
            .bind(&run.run_id)
            .fetch_all(self.write_pool())
            .await?;
        let row = rows.first().ok_or(CoreError::NotFound)?;
        subagent_run_from_row(row)
    }

    /// Atomically mark a nonterminal browser subagent run as waiting for a human.
    pub async fn set_browser_subagent_run_waiting(
        &self,
        run_id: &str,
        updated_at: i64,
    ) -> Result<Option<BrowserSubagentRun>, CoreError> {
        let sql = format!(
            "UPDATE browser_subagent_runs SET status = 'waiting_human', updated_at = ? \
             WHERE run_id = ? AND status NOT IN ('cancelled', 'completed', 'failed') \
             RETURNING {SUBAGENT_RUN_COLUMNS}"
        );
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(updated_at)
            .bind(run_id)
            .fetch_all(self.write_pool())
            .await?;
        rows.first().map(subagent_run_from_row).transpose()
    }

    /// Atomically transition one browser subagent run to running when it is still wakeable.
    pub async fn set_browser_subagent_run_running(
        &self,
        run_id: &str,
        fencing_token: Option<u64>,
        updated_at: i64,
    ) -> Result<Option<BrowserSubagentRun>, CoreError> {
        let sql = format!(
            "UPDATE browser_subagent_runs SET status = 'running', error = NULL, \
             finished_at = NULL, fencing_token = ?, updated_at = ? \
             WHERE run_id = ? AND status IN ('idle', 'waiting_human') \
             RETURNING {SUBAGENT_RUN_COLUMNS}"
        );
        let fencing_token = fencing_token
            .map(|token| to_i64_unsigned(token, "fencing_token"))
            .transpose()?;
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(fencing_token)
            .bind(updated_at)
            .bind(run_id)
            .fetch_all(self.write_pool())
            .await?;
        rows.first().map(subagent_run_from_row).transpose()
    }

    /// Atomically finalize a subagent run, never overwriting a cancelled or taken-over state.
    pub async fn finalize_browser_subagent_run(
        &self,
        run_id: &str,
        status: BrowserSubagentStatus,
        error: Option<&str>,
        finished_at: Option<i64>,
        updated_at: i64,
    ) -> Result<Option<BrowserSubagentRun>, CoreError> {
        let guard = match status {
            BrowserSubagentStatus::Idle => "AND status NOT IN ('cancelled', 'waiting_human')",
            _ => "AND status != 'cancelled'",
        };
        let sql = format!(
            "UPDATE browser_subagent_runs SET status = ?, error = ?, finished_at = ?, \
             updated_at = ? WHERE run_id = ? {guard} RETURNING {SUBAGENT_RUN_COLUMNS}"
        );
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(wire_string(&status)?)
            .bind(error)
            .bind(finished_at)
            .bind(updated_at)
            .bind(run_id)
            .fetch_all(self.write_pool())
            .await?;
        rows.first().map(subagent_run_from_row).transpose()
    }

    /// Atomically cancel a nonterminal browser subagent run.
    pub async fn cancel_browser_subagent_run(
        &self,
        run_id: &str,
        now: i64,
    ) -> Result<Option<BrowserSubagentRun>, CoreError> {
        let sql = format!(
            "UPDATE browser_subagent_runs SET status = 'cancelled', updated_at = ?, \
             finished_at = ? WHERE run_id = ? \
             AND status NOT IN ('completed', 'failed', 'cancelled') \
             RETURNING {SUBAGENT_RUN_COLUMNS}"
        );
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(now)
            .bind(now)
            .bind(run_id)
            .fetch_all(self.write_pool())
            .await?;
        rows.first().map(subagent_run_from_row).transpose()
    }

    /// Atomically move every running subagent on a human-taken-over tab to `WaitingHuman`.
    pub async fn transition_browser_subagent_runs_on_takeover(
        &self,
        session_id: &str,
        updated_at: i64,
    ) -> Result<Vec<BrowserSubagentRun>, CoreError> {
        let sql = format!(
            "UPDATE browser_subagent_runs SET status = 'waiting_human', updated_at = ? \
             WHERE session_id = ? AND status = 'running' \
             RETURNING {SUBAGENT_RUN_COLUMNS}"
        );
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(updated_at)
            .bind(session_id)
            .fetch_all(self.write_pool())
            .await?;
        rows.iter().map(subagent_run_from_row).collect()
    }

    /// Look up one browser subagent run by identifier.
    pub async fn get_browser_subagent_run(
        &self,
        run_id: &str,
    ) -> Result<Option<BrowserSubagentRun>, CoreError> {
        let sql =
            format!("SELECT {SUBAGENT_RUN_COLUMNS} FROM browser_subagent_runs WHERE run_id = ?");
        let rows = self
            .fetch_all_read(sqlx::query(sqlx::AssertSqlSafe(sql)).bind(run_id))
            .await?;
        rows.first().map(subagent_run_from_row).transpose()
    }

    /// List browser subagent runs, optionally filtered by project, session and thread.
    pub async fn list_browser_subagent_runs(
        &self,
        project_id: Option<&str>,
        session_id: Option<&str>,
        thread_id: Option<&str>,
    ) -> Result<Vec<BrowserSubagentRun>, CoreError> {
        let mut sql =
            format!("SELECT {SUBAGENT_RUN_COLUMNS} FROM browser_subagent_runs WHERE 1 = 1");
        if project_id.is_some() {
            sql.push_str(" AND project_id = ?");
        }
        if session_id.is_some() {
            sql.push_str(" AND session_id = ?");
        }
        if thread_id.is_some() {
            sql.push_str(" AND thread_id = ?");
        }
        sql.push_str(" ORDER BY created_at DESC, run_id DESC");
        let mut query = sqlx::query(sqlx::AssertSqlSafe(sql));
        if let Some(project_id) = project_id {
            query = query.bind(project_id);
        }
        if let Some(session_id) = session_id {
            query = query.bind(session_id);
        }
        if let Some(thread_id) = thread_id {
            query = query.bind(thread_id);
        }
        let rows = self.fetch_all_read(query).await?;
        rows.iter().map(subagent_run_from_row).collect()
    }

    /// Record one step of a browser subagent run.
    pub async fn insert_browser_subagent_step(
        &self,
        step: &BrowserSubagentStep,
    ) -> Result<(), CoreError> {
        let sql = format!(
            "INSERT INTO browser_subagent_steps ({SUBAGENT_STEP_COLUMNS}) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)"
        );
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(&step.step_id)
            .bind(&step.run_id)
            .bind(to_i64_u32(step.seq, "seq")?)
            .bind(&step.tool)
            .bind(&step.origin)
            .bind(&step.status)
            .bind(&step.summary)
            .bind(&step.screenshot_blob_sha256)
            .bind(serde_json::to_string(&step.host_facts)?)
            .bind(step.created_at)
            .bind(to_i64_unsigned(step.duration_ms, "duration_ms")?)
            .execute(self.write_pool())
            .await?;
        Ok(())
    }

    /// List the recorded steps of a browser subagent run, ordered by sequence.
    pub async fn list_browser_subagent_steps(
        &self,
        run_id: &str,
    ) -> Result<Vec<BrowserSubagentStep>, CoreError> {
        let sql = format!(
            "SELECT {SUBAGENT_STEP_COLUMNS} FROM browser_subagent_steps WHERE run_id = ? \
             ORDER BY seq ASC, step_id ASC"
        );
        let rows = self
            .fetch_all_read(sqlx::query(sqlx::AssertSqlSafe(sql)).bind(run_id))
            .await?;
        rows.iter().map(subagent_step_from_row).collect()
    }

    /// Record a sanitized page visit for one browser space, incrementing `visit_count` on
    /// repeated visits to the same `(space_id, url)`.
    pub async fn record_browser_visit(
        &self,
        space_id: &str,
        url: &str,
        title: &str,
        favicon_url: Option<&str>,
        now_ms: i64,
    ) -> Result<BrowserVisitEntry, CoreError> {
        let visit_id = Uuid::now_v7().to_string();
        let sql = format!(
            "INSERT INTO browser_visit_history ({VISIT_HISTORY_COLUMNS}) \
             VALUES (?, ?, ?, ?, ?, 1, ?, ?) \
             ON CONFLICT(space_id, url) DO UPDATE SET \
             title = CASE WHEN excluded.title != '' THEN excluded.title \
                          ELSE browser_visit_history.title END, \
             favicon_url = COALESCE(excluded.favicon_url, browser_visit_history.favicon_url), \
             visit_count = browser_visit_history.visit_count + 1, \
             last_visited_at = MAX(browser_visit_history.last_visited_at, excluded.last_visited_at) \
             RETURNING {VISIT_HISTORY_COLUMNS}"
        );
        let row = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(&visit_id)
            .bind(space_id)
            .bind(url)
            .bind(title)
            .bind(favicon_url)
            .bind(now_ms)
            .bind(now_ms)
            .fetch_one(self.write_pool())
            .await?;
        visit_from_row(&row)
    }

    /// Refresh title/favicon metadata on an existing visit row without incrementing `visit_count`.
    pub async fn update_browser_visit_metadata(
        &self,
        space_id: &str,
        url: &str,
        title: &str,
        favicon_url: Option<&str>,
    ) -> Result<Option<BrowserVisitEntry>, CoreError> {
        let sql = format!(
            "UPDATE browser_visit_history SET \
             title = CASE WHEN ? != '' THEN ? ELSE title END, \
             favicon_url = COALESCE(?, favicon_url) \
             WHERE space_id = ? AND url = ? RETURNING {VISIT_HISTORY_COLUMNS}"
        );
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(title)
            .bind(title)
            .bind(favicon_url)
            .bind(space_id)
            .bind(url)
            .fetch_all(self.write_pool())
            .await?;
        rows.first().map(visit_from_row).transpose()
    }

    /// List persisted visit history for one space, optionally filtered by a case-insensitive
    /// substring query on URL or title, ordered by recency (or frecency when queried).
    pub async fn list_browser_visits(
        &self,
        space_id: &str,
        query: Option<&str>,
        limit: i64,
    ) -> Result<Vec<BrowserVisitEntry>, CoreError> {
        let limit = limit.clamp(1, 200);
        let trimmed = query.map(str::trim).filter(|value| !value.is_empty());
        let rows = match trimmed {
            Some(term) => {
                let pattern = escape_like_pattern(&term.to_lowercase());
                let sql = format!(
                    "SELECT {VISIT_HISTORY_COLUMNS} FROM browser_visit_history \
                     WHERE space_id = ? AND (LOWER(url) LIKE ? ESCAPE '\\' \
                     OR LOWER(title) LIKE ? ESCAPE '\\') \
                     ORDER BY (last_visited_at + MIN(visit_count, 50) * 3600000) DESC, \
                              visit_count DESC, last_visited_at DESC, visit_id DESC \
                     LIMIT ?"
                );
                self.fetch_all_read(
                    sqlx::query(sqlx::AssertSqlSafe(sql))
                        .bind(space_id)
                        .bind(&pattern)
                        .bind(&pattern)
                        .bind(limit),
                )
                .await?
            }
            None => {
                let sql = format!(
                    "SELECT {VISIT_HISTORY_COLUMNS} FROM browser_visit_history \
                     WHERE space_id = ? \
                     ORDER BY last_visited_at DESC, visit_count DESC, visit_id DESC \
                     LIMIT ?"
                );
                self.fetch_all_read(
                    sqlx::query(sqlx::AssertSqlSafe(sql))
                        .bind(space_id)
                        .bind(limit),
                )
                .await?
            }
        };
        rows.iter().map(visit_from_row).collect()
    }

    /// Delete one visit row in a space and return the removed entry, when present.
    pub async fn delete_browser_visit(
        &self,
        space_id: &str,
        visit_id: &str,
    ) -> Result<Option<BrowserVisitEntry>, CoreError> {
        let sql = format!(
            "DELETE FROM browser_visit_history WHERE space_id = ? AND visit_id = ? \
             RETURNING {VISIT_HISTORY_COLUMNS}"
        );
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(space_id)
            .bind(visit_id)
            .fetch_all(self.write_pool())
            .await?;
        rows.first().map(visit_from_row).transpose()
    }

    /// Clear visit history for one space (all rows when `since_ms` is `None`, or rows with
    /// `last_visited_at >= since_ms`) and return the removed entries for Undo.
    pub async fn clear_browser_visits(
        &self,
        space_id: &str,
        since_ms: Option<i64>,
    ) -> Result<Vec<BrowserVisitEntry>, CoreError> {
        let rows = match since_ms {
            Some(ts) => {
                let sql = format!(
                    "DELETE FROM browser_visit_history \
                     WHERE space_id = ? AND last_visited_at >= ? \
                     RETURNING {VISIT_HISTORY_COLUMNS}"
                );
                sqlx::query(sqlx::AssertSqlSafe(sql))
                    .bind(space_id)
                    .bind(ts)
                    .fetch_all(self.write_pool())
                    .await?
            }
            None => {
                let sql = format!(
                    "DELETE FROM browser_visit_history WHERE space_id = ? \
                     RETURNING {VISIT_HISTORY_COLUMNS}"
                );
                sqlx::query(sqlx::AssertSqlSafe(sql))
                    .bind(space_id)
                    .fetch_all(self.write_pool())
                    .await?
            }
        };
        let mut removed: Vec<BrowserVisitEntry> =
            rows.iter().map(visit_from_row).collect::<Result<_, _>>()?;
        removed.sort_by(|left, right| {
            right
                .last_visited_at
                .cmp(&left.last_visited_at)
                .then_with(|| right.visit_id.cmp(&left.visit_id))
        });
        Ok(removed)
    }

    /// Restore previously cleared visit history rows into one space (e.g. Undo).
    pub async fn restore_browser_visits(
        &self,
        space_id: &str,
        visits: &[BrowserVisitEntry],
    ) -> Result<Vec<BrowserVisitEntry>, CoreError> {
        let mut tx = self.write_pool().begin().await?;
        let sql = format!(
            "INSERT INTO browser_visit_history ({VISIT_HISTORY_COLUMNS}) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?) \
             ON CONFLICT(space_id, url) DO UPDATE SET \
             title = CASE WHEN excluded.title != '' THEN excluded.title \
                          ELSE browser_visit_history.title END, \
             favicon_url = COALESCE(excluded.favicon_url, browser_visit_history.favicon_url), \
             visit_count = MAX(browser_visit_history.visit_count, excluded.visit_count), \
             last_visited_at = MAX(browser_visit_history.last_visited_at, excluded.last_visited_at), \
             created_at = MIN(browser_visit_history.created_at, excluded.created_at) \
             RETURNING {VISIT_HISTORY_COLUMNS}"
        );
        let mut restored = Vec::with_capacity(visits.len());
        for visit in visits {
            if visit.url.trim().is_empty() {
                continue;
            }
            let visit_id = if visit.visit_id.trim().is_empty() {
                Uuid::now_v7().to_string()
            } else {
                visit.visit_id.clone()
            };
            let row = sqlx::query(sqlx::AssertSqlSafe(sql.clone()))
                .bind(&visit_id)
                .bind(space_id)
                .bind(&visit.url)
                .bind(&visit.title)
                .bind(&visit.favicon_url)
                .bind(visit.visit_count.max(1))
                .bind(visit.last_visited_at)
                .bind(visit.created_at)
                .fetch_one(&mut *tx)
                .await?;
            restored.push(visit_from_row(&row)?);
        }
        tx.commit().await?;
        Ok(restored)
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use braid_protocol::browser::{
        BrowserAction, BrowserActionResult, BrowserApproval, BrowserApprovalStatus,
        BrowserDownload, BrowserHostFacts, BrowserSession, BrowserSnapshot, BrowserSnapshotFormat,
        BrowserSpace, BrowserSubagentHostFacts, BrowserSubagentRun, BrowserSubagentStatus,
        BrowserSubagentStep, ControlLease, LeaseOwnerKind, LeaseStatus,
    };
    use serde_json::json;

    use crate::error::CoreError;
    use crate::storage::{Storage, StorageConfig};

    async fn open_storage(dir: &Path) -> Storage {
        Storage::open(StorageConfig {
            data_dir: dir.to_path_buf(),
            ..Default::default()
        })
        .await
        .expect("storage should open")
    }

    fn from_json<T: serde::de::DeserializeOwned>(value: serde_json::Value) -> T {
        serde_json::from_value(value).expect("fixture should decode")
    }

    fn space_fixture(space_id: &str, project_id: Option<&str>, now: i64) -> BrowserSpace {
        from_json(json!({
            "space_id": space_id,
            "project_id": project_id,
            "name": format!("Space {space_id}"),
            "profile_dir_name": format!("profile-{space_id}"),
            "display_mode": "headful",
            "policy": {
                "default_read": "allow",
                "default_execute": "ask",
                "default_download": "ask",
                "default_upload": "ask",
                "allow_script_evaluation": false,
                "trusted_dev_origins": ["http://localhost:5173"],
                "allowed_origins": [],
                "blocked_origins": [],
                "allowed_localhost_ports": [5173],
                "rules": [],
                "updated_at": now
            },
            "status": "idle",
            "browser_version": null,
            "pid": null,
            "created_at": now,
            "updated_at": now
        }))
    }

    fn session_fixture(session_id: &str, space_id: &str, now: i64) -> BrowserSession {
        from_json(json!({
            "session_id": session_id,
            "space_id": space_id,
            "thread_id": "thread-1",
            "target_id": null,
            "url": "https://example.test/",
            "title": "Example",
            "status": "active",
            "last_snapshot_id": null,
            "created_at": now,
            "updated_at": now
        }))
    }

    fn owner_kind(raw: &str) -> LeaseOwnerKind {
        from_json(json!(raw))
    }

    #[tokio::test]
    async fn migration_creates_browser_tables_indexes_and_no_secret_columns() {
        let dir = tempfile::tempdir().expect("temp dir");
        let storage = open_storage(dir.path()).await;

        let tables = storage
            .read_string_column("SELECT name FROM sqlite_master WHERE type='table' ORDER BY name")
            .await
            .expect("table list");
        for table in [
            "browser_spaces",
            "browser_sessions",
            "browser_leases",
            "browser_actions",
            "browser_snapshots",
            "browser_downloads",
            "browser_approvals",
            "browser_handoffs",
            "browser_subagent_runs",
            "browser_subagent_steps",
            "browser_visit_history",
        ] {
            assert!(
                tables.iter().any(|name| name == table),
                "missing table {table}"
            );
        }

        let indexes = storage
            .read_string_column("SELECT name FROM sqlite_master WHERE type='index'")
            .await
            .expect("index list");
        for index in [
            "idx_browser_spaces_project",
            "idx_browser_sessions_space",
            "idx_browser_sessions_thread",
            "idx_browser_sessions_status",
            "idx_browser_leases_expiry",
            "idx_browser_actions_session",
            "idx_browser_actions_trace",
            "idx_browser_snapshots_session",
            "idx_browser_downloads_session",
            "idx_browser_approvals_pending",
            "idx_browser_approvals_session",
            "idx_browser_handoffs_session",
            "idx_browser_handoffs_status",
            "idx_browser_subagent_runs_session",
            "idx_browser_subagent_runs_project",
            "idx_browser_subagent_runs_thread",
            "idx_browser_subagent_steps_run",
            "idx_browser_visit_history_space_recent",
        ] {
            assert!(
                indexes.iter().any(|name| name == index),
                "missing index {index}"
            );
        }

        for table in [
            "browser_spaces",
            "browser_sessions",
            "browser_leases",
            "browser_actions",
            "browser_snapshots",
            "browser_downloads",
            "browser_approvals",
            "browser_handoffs",
            "browser_subagent_runs",
            "browser_subagent_steps",
            "browser_visit_history",
        ] {
            let columns = storage
                .read_string_column(&format!("SELECT name FROM pragma_table_info('{table}')"))
                .await
                .expect("column list");
            for column in columns {
                let lowered = column.to_ascii_lowercase();
                for forbidden in ["cookie", "authorization", "secret", "credential"] {
                    assert!(
                        !lowered.contains(forbidden),
                        "{table}.{column} must not store secrets"
                    );
                }
                assert!(
                    !lowered.contains("token") || lowered == "fencing_token",
                    "{table}.{column} must not store credential tokens"
                );
            }
        }

        let session_columns = storage
            .read_string_column("SELECT name FROM pragma_table_info('browser_sessions')")
            .await
            .expect("session columns");
        for column in ["favicon_url", "muted", "loading"] {
            assert!(
                session_columns.iter().any(|name| name == column),
                "missing browser_sessions.{column}"
            );
        }
    }

    #[tokio::test]
    async fn visit_history_upsert_search_delete_clear_and_restore() {
        let dir = tempfile::tempdir().expect("temp dir");
        let storage = open_storage(dir.path()).await;
        let base = 1_700_000_000_000i64;

        let first = storage
            .record_browser_visit(
                "space-1",
                "https://docs.rs/tokio",
                "Tokio Docs",
                Some("https://docs.rs/favicon.ico"),
                base,
            )
            .await
            .expect("record first visit");
        assert_eq!(first.visit_count, 1);
        assert_eq!(first.title, "Tokio Docs");
        assert_eq!(
            first.favicon_url.as_deref(),
            Some("https://docs.rs/favicon.ico")
        );
        assert_eq!(first.created_at, base);
        assert_eq!(first.last_visited_at, base);

        // Same (space_id, url) upserts, increments visit_count and preserves created_at.
        let bumped = storage
            .record_browser_visit(
                "space-1",
                "https://docs.rs/tokio",
                "Tokio Runtime Docs",
                None,
                base + 5_000,
            )
            .await
            .expect("upsert repeat visit");
        assert_eq!(bumped.visit_id, first.visit_id);
        assert_eq!(bumped.visit_count, 2);
        assert_eq!(bumped.title, "Tokio Runtime Docs");
        assert_eq!(
            bumped.favicon_url.as_deref(),
            Some("https://docs.rs/favicon.ico"),
            "existing favicon should be preserved when update has None"
        );
        assert_eq!(bumped.created_at, base);
        assert_eq!(bumped.last_visited_at, base + 5_000);

        // Metadata refresh updates title/favicon without bumping visit_count.
        let refreshed = storage
            .update_browser_visit_metadata(
                "space-1",
                "https://docs.rs/tokio",
                "Tokio API",
                Some("https://docs.rs/icon2.png"),
            )
            .await
            .expect("refresh metadata")
            .expect("visit exists");
        assert_eq!(refreshed.visit_count, 2);
        assert_eq!(refreshed.title, "Tokio API");
        assert_eq!(
            refreshed.favicon_url.as_deref(),
            Some("https://docs.rs/icon2.png")
        );

        let second = storage
            .record_browser_visit(
                "space-1",
                "https://rust-lang.org/",
                "Rust Programming Language",
                None,
                base + 10_000,
            )
            .await
            .expect("record second visit");
        let third = storage
            .record_browser_visit(
                "space-1",
                "https://example.com/guide",
                "Guide 100%",
                None,
                base + 20_000,
            )
            .await
            .expect("record third visit");
        // Another space stays isolated.
        let other_space = storage
            .record_browser_visit(
                "space-2",
                "https://docs.rs/tokio",
                "Other Space Docs",
                None,
                base + 30_000,
            )
            .await
            .expect("record other space visit");
        assert_ne!(other_space.visit_id, first.visit_id);

        // Listing without query returns newest first.
        let recent = storage
            .list_browser_visits("space-1", None, 10)
            .await
            .expect("list recent");
        assert_eq!(
            recent
                .iter()
                .map(|entry| entry.url.as_str())
                .collect::<Vec<_>>(),
            vec![
                "https://example.com/guide",
                "https://rust-lang.org/",
                "https://docs.rs/tokio",
            ]
        );

        // Fuzzy search matches URL or title case-insensitively and escapes LIKE wildcards.
        let by_title = storage
            .list_browser_visits("space-1", Some("100%"), 10)
            .await
            .expect("search literal percent");
        assert_eq!(by_title.len(), 1);
        assert_eq!(by_title[0].visit_id, third.visit_id);

        let by_url = storage
            .list_browser_visits("space-1", Some("TOKIO"), 10)
            .await
            .expect("search tokio");
        assert_eq!(by_url.len(), 1);
        assert_eq!(by_url[0].visit_id, first.visit_id);

        // Delete one visit and verify space isolation on delete.
        assert!(
            storage
                .delete_browser_visit("space-2", &second.visit_id)
                .await
                .expect("wrong space delete")
                .is_none()
        );
        let deleted = storage
            .delete_browser_visit("space-1", &second.visit_id)
            .await
            .expect("delete visit")
            .expect("deleted entry returned");
        assert_eq!(deleted.visit_id, second.visit_id);

        // Partial clear since_ms removes only recent rows and returns them for Undo.
        let cleared_recent = storage
            .clear_browser_visits("space-1", Some(base + 15_000))
            .await
            .expect("clear since");
        assert_eq!(cleared_recent.len(), 1);
        assert_eq!(cleared_recent[0].visit_id, third.visit_id);
        let remaining = storage
            .list_browser_visits("space-1", None, 10)
            .await
            .expect("remaining after partial clear");
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].visit_id, first.visit_id);

        // Full clear removes everything in space-1 without touching space-2.
        let cleared_all = storage
            .clear_browser_visits("space-1", None)
            .await
            .expect("clear all");
        assert_eq!(cleared_all.len(), 1);
        assert_eq!(cleared_all[0].visit_id, first.visit_id);
        assert!(
            storage
                .list_browser_visits("space-1", None, 10)
                .await
                .expect("empty after clear")
                .is_empty()
        );
        assert_eq!(
            storage
                .list_browser_visits("space-2", None, 10)
                .await
                .expect("space-2 untouched")
                .len(),
            1
        );

        // Restore cleared entries (Undo) brings back count and timestamps.
        let mut to_restore = cleared_recent;
        to_restore.extend(cleared_all);
        let restored = storage
            .restore_browser_visits("space-1", &to_restore)
            .await
            .expect("restore visits");
        assert_eq!(restored.len(), 2);
        let listed_after_restore = storage
            .list_browser_visits("space-1", None, 10)
            .await
            .expect("list after restore");
        assert_eq!(listed_after_restore.len(), 2);
        let restored_tokio = listed_after_restore
            .iter()
            .find(|entry| entry.url == "https://docs.rs/tokio")
            .expect("tokio restored");
        assert_eq!(restored_tokio.visit_count, 2);
        assert_eq!(restored_tokio.created_at, base);
    }

    #[tokio::test]
    async fn spaces_and_sessions_round_trip_and_cascade_on_delete() {
        let dir = tempfile::tempdir().expect("temp dir");
        let storage = open_storage(dir.path()).await;
        let now = 1_700_000_000_000i64;

        let space = space_fixture("space-1", Some("project-1"), now);
        let saved = storage
            .upsert_browser_space(&space)
            .await
            .expect("upsert space");
        assert_eq!(saved.space_id, "space-1");
        assert_eq!(saved.name, space.name);
        assert_eq!(saved.policy, space.policy);
        assert_eq!(saved.project_id.as_deref(), Some("project-1"));

        let mut updated = space.clone();
        updated.name = "Renamed".to_string();
        updated.updated_at = now + 10;
        let saved = storage
            .upsert_browser_space(&updated)
            .await
            .expect("update space");
        assert_eq!(saved.name, "Renamed");
        assert_eq!(saved.updated_at, now + 10);

        let other = space_fixture("space-2", None, now + 1);
        storage
            .upsert_browser_space(&other)
            .await
            .expect("upsert other");

        let listed = storage.list_browser_spaces().await.expect("list spaces");
        let ids: Vec<&str> = listed.iter().map(|space| space.space_id.as_str()).collect();
        assert_eq!(ids, vec!["space-1", "space-2"]);
        let by_project = storage
            .list_browser_spaces_by_project("project-1")
            .await
            .expect("list by project");
        assert_eq!(by_project.len(), 1);
        assert_eq!(by_project[0].space_id, "space-1");

        let mut session = session_fixture("session-1", "space-1", now);
        session.favicon_url = Some("https://example.test/favicon.ico".to_owned());
        session.muted = true;
        session.loading = true;
        let saved_session = storage
            .upsert_browser_session(&session)
            .await
            .expect("upsert session");
        assert_eq!(saved_session.session_id, "session-1");
        assert_eq!(saved_session.space_id, "space-1");
        assert_eq!(saved_session.thread_id.as_deref(), Some("thread-1"));
        assert_eq!(saved_session.url, "https://example.test/");
        assert_eq!(
            saved_session.favicon_url.as_deref(),
            Some("https://example.test/favicon.ico")
        );
        assert!(saved_session.muted);
        assert!(saved_session.loading);

        let fetched = storage
            .get_browser_session("session-1")
            .await
            .expect("get session")
            .expect("session exists");
        assert_eq!(fetched, saved_session);
        let sessions = storage
            .list_browser_sessions(Some("space-1"))
            .await
            .expect("list sessions");
        assert_eq!(sessions.len(), 1);
        assert!(
            storage
                .list_browser_sessions(Some("space-2"))
                .await
                .expect("list other space")
                .is_empty()
        );

        assert!(
            storage
                .delete_browser_space("space-1")
                .await
                .expect("delete space")
        );
        assert!(
            storage
                .get_browser_space("space-1")
                .await
                .expect("get deleted space")
                .is_none()
        );
        assert!(
            storage
                .get_browser_session("session-1")
                .await
                .expect("get cascaded session")
                .is_none(),
            "deleting a space must cascade to its sessions"
        );
        assert!(
            !storage
                .delete_browser_space("space-1")
                .await
                .expect("delete missing")
        );
    }

    #[tokio::test]
    async fn lease_claim_increments_fencing_token_and_state_transitions_bump_it() {
        let dir = tempfile::tempdir().expect("temp dir");
        let storage = open_storage(dir.path()).await;
        let now = 10_000i64;

        storage
            .upsert_browser_space(&space_fixture("space-1", None, now))
            .await
            .expect("space");
        storage
            .upsert_browser_session(&session_fixture("session-1", "space-1", now))
            .await
            .expect("session");

        assert!(
            storage
                .get_browser_lease("session-1")
                .await
                .expect("get lease")
                .is_none()
        );

        let first = storage
            .claim_browser_lease(
                "session-1",
                owner_kind("agent"),
                "agent-1",
                "lease-1",
                1_000,
                now,
            )
            .await
            .expect("first claim");
        assert_eq!(first.fencing_token, 1);
        assert_eq!(first.owner_id, "agent-1");
        assert_eq!(first.lease_id, "lease-1");
        assert_eq!(first.status, from_json::<LeaseStatus>(json!("active")));
        assert_eq!(first.expires_at, now + 1_000);

        let second = storage
            .claim_browser_lease(
                "session-1",
                owner_kind("human"),
                "human-1",
                "lease-2",
                1_000,
                now + 100,
            )
            .await
            .expect("second claim");
        assert_eq!(second.fencing_token, 2, "re-claim must increment the token");
        assert_eq!(second.owner_id, "human-1");
        assert_eq!(second.acquired_at, now + 100);

        let validated = storage
            .validate_browser_lease("session-1", 2, now + 200)
            .await
            .expect("current token must validate");
        assert_eq!(validated.fencing_token, 2);

        let stale = storage
            .validate_browser_lease("session-1", 1, now + 200)
            .await
            .expect_err("stale token must be rejected");
        assert!(
            matches!(stale, CoreError::InvalidState(_)),
            "stale token must be InvalidState, got {stale:?}"
        );

        let expired_validation = storage
            .validate_browser_lease("session-1", 2, second.expires_at)
            .await
            .expect_err("expired lease must be rejected");
        assert!(
            matches!(expired_validation, CoreError::InvalidState(_)),
            "expired lease must be InvalidState"
        );

        let released = storage
            .release_browser_lease("session-1", now + 300)
            .await
            .expect("release")
            .expect("active lease released");
        assert_eq!(released.fencing_token, 3);
        assert_eq!(released.status, from_json::<LeaseStatus>(json!("released")));
        assert!(
            storage
                .release_browser_lease("session-1", now + 400)
                .await
                .expect("second release")
                .is_none()
        );

        let reclaimed = storage
            .claim_browser_lease(
                "session-1",
                owner_kind("agent"),
                "agent-2",
                "lease-3",
                1_000,
                now + 500,
            )
            .await
            .expect("reclaim");
        assert_eq!(reclaimed.fencing_token, 4);

        let due = storage
            .expire_browser_lease_if_due("session-1", reclaimed.expires_at)
            .await
            .expect("expire due")
            .expect("lease is due");
        assert_eq!(due.fencing_token, 5);
        assert_eq!(due.status, from_json::<LeaseStatus>(json!("expired")));
        assert!(
            storage
                .expire_browser_lease_if_due("session-1", reclaimed.expires_at + 1)
                .await
                .expect("expire again")
                .is_none()
        );

        let reclaimed_again = storage
            .claim_browser_lease(
                "session-1",
                owner_kind("agent"),
                "agent-3",
                "lease-4",
                1_000,
                now + 600,
            )
            .await
            .expect("reclaim after expiry");
        assert_eq!(reclaimed_again.fencing_token, 6);
        let revoked = storage
            .revoke_browser_lease("session-1", now + 700)
            .await
            .expect("revoke")
            .expect("active lease revoked");
        assert_eq!(revoked.fencing_token, 7);
        assert_eq!(revoked.status, from_json::<LeaseStatus>(json!("revoked")));
        assert!(
            storage
                .revoke_browser_lease("session-1", now + 800)
                .await
                .expect("revoke again")
                .is_none()
        );

        let missing = storage
            .validate_browser_lease("missing", 1, now)
            .await
            .expect_err("missing lease");
        assert!(matches!(missing, CoreError::InvalidState(_)));
        assert!(
            storage
                .claim_browser_lease(
                    "missing",
                    owner_kind("agent"),
                    "agent",
                    "lease-x",
                    1_000,
                    now,
                )
                .await
                .is_err(),
            "claiming a lease for an unknown session must fail on the foreign key"
        );
    }

    #[tokio::test]
    async fn actions_insert_update_and_list_newest_first() {
        let dir = tempfile::tempdir().expect("temp dir");
        let storage = open_storage(dir.path()).await;
        let now = 20_000i64;
        storage
            .upsert_browser_space(&space_fixture("space-1", None, now))
            .await
            .expect("space");
        storage
            .upsert_browser_session(&session_fixture("session-1", "space-1", now))
            .await
            .expect("session");

        let action: BrowserAction = from_json(json!({
            "action_id": "action-1",
            "session_id": "session-1",
            "turn_id": "turn-1",
            "actor": "agent",
            "tool": "browser.navigate",
            "origin": "https://example.test",
            "action_kind": "navigate",
            "input_digest": "sha256:abc",
            "result_status": "ok",
            "host_facts": {},
            "approval_id": null,
            "trace_id": "trace-1",
            "started_at": now,
            "finished_at": null
        }));
        storage
            .insert_browser_action(&action)
            .await
            .expect("insert action");

        let mut second = action.clone();
        second.action_id = "action-2".to_string();
        second.started_at = now + 1_000;
        storage
            .insert_browser_action(&second)
            .await
            .expect("insert second");

        let listed = storage
            .list_browser_actions("session-1", 10)
            .await
            .expect("list actions");
        let ids: Vec<&str> = listed
            .iter()
            .map(|action| action.action_id.as_str())
            .collect();
        assert_eq!(ids, vec!["action-2", "action-1"]);
        assert_eq!(
            storage
                .list_browser_actions("session-1", 1)
                .await
                .expect("limited actions")
                .len(),
            1
        );

        let facts: BrowserHostFacts = from_json(json!({
            "facts": [],
            "final_url": "https://example.test/final",
            "origin": "https://example.test",
            "navigation_hops": [],
            "blocked_redirect_count": 0,
            "uploads_cleared": false,
            "download_path": null,
            "screenshot_blob_sha256": null
        }));
        let completed: BrowserActionResult = from_json(json!("ok"));
        let updated = storage
            .update_browser_action_result("action-1", completed, &facts, Some(now + 500))
            .await
            .expect("update action")
            .expect("action exists");
        assert_eq!(updated.action_id, "action-1");
        assert_eq!(updated.finished_at, Some(now + 500));
        assert_eq!(updated.host_facts, facts);
        assert_eq!(completed, BrowserActionResult::Ok);

        let fetched = storage
            .get_browser_action("action-1")
            .await
            .expect("get action")
            .expect("action exists");
        assert_eq!(fetched, updated);
        assert_eq!(fetched.turn_id.as_deref(), Some("turn-1"));
        assert_eq!(fetched.action_kind, action.action_kind);
        assert_eq!(fetched.result_status, completed);
        assert_eq!(fetched.trace_id, "trace-1");
        assert!(
            storage
                .update_browser_action_result("missing", completed, &facts, None)
                .await
                .expect("update missing")
                .is_none()
        );
    }

    #[tokio::test]
    async fn snapshots_store_metadata_and_list_newest_generation_first() {
        let dir = tempfile::tempdir().expect("temp dir");
        let storage = open_storage(dir.path()).await;
        let now = 30_000i64;
        storage
            .upsert_browser_space(&space_fixture("space-1", None, now))
            .await
            .expect("space");
        storage
            .upsert_browser_session(&session_fixture("session-1", "space-1", now))
            .await
            .expect("session");

        let first: BrowserSnapshot = from_json(json!({
            "snapshot_id": "snap-1",
            "session_id": "session-1",
            "generation": 1,
            "url": "https://example.test/one",
            "title": "One",
            "format": "combined",
            "nodes": [],
            "node_count": 3,
            "text_excerpt": "hello",
            "text_truncated": false,
            "screenshot_blob_sha256": "a".repeat(64),
            "captured_at": now,
            "diff": null
        }));
        storage
            .insert_browser_snapshot(&first)
            .await
            .expect("insert snapshot");
        let mut second = first.clone();
        second.snapshot_id = "snap-2".to_string();
        second.generation = 2;
        second.url = "https://example.test/two".to_string();
        second.node_count = 5;
        second.screenshot_blob_sha256 = None;
        second.captured_at = now + 1_000;
        storage
            .insert_browser_snapshot(&second)
            .await
            .expect("insert second snapshot");

        let fetched = storage
            .get_browser_snapshot("snap-1")
            .await
            .expect("get snapshot")
            .expect("snapshot exists");
        assert_eq!(fetched.snapshot_id, "snap-1");
        assert_eq!(fetched.session_id, "session-1");
        assert_eq!(fetched.generation, 1);
        assert_eq!(fetched.url, "https://example.test/one");
        assert_eq!(fetched.node_count, 3);
        assert_eq!(fetched.screenshot_blob_sha256, first.screenshot_blob_sha256);
        assert_eq!(fetched.captured_at, now);
        assert_eq!(fetched.format, BrowserSnapshotFormat::Combined);
        assert!(fetched.nodes.is_empty());
        assert_eq!(fetched.title, "");
        assert_eq!(fetched.text_excerpt, "");
        assert!(!fetched.text_truncated);
        assert!(fetched.diff.is_none());

        let listed = storage
            .list_browser_snapshots("session-1", 10)
            .await
            .expect("list snapshots");
        let ids: Vec<&str> = listed
            .iter()
            .map(|snapshot| snapshot.snapshot_id.as_str())
            .collect();
        assert_eq!(ids, vec!["snap-2", "snap-1"]);
        assert!(listed[0].screenshot_blob_sha256.is_none());
        assert_eq!(
            storage
                .list_browser_snapshots("session-1", 1)
                .await
                .expect("limited snapshots")
                .len(),
            1
        );
    }

    #[tokio::test]
    async fn downloads_insert_update_list_and_missing_update_is_not_found() {
        let dir = tempfile::tempdir().expect("temp dir");
        let storage = open_storage(dir.path()).await;
        let now = 40_000i64;
        storage
            .upsert_browser_space(&space_fixture("space-1", None, now))
            .await
            .expect("space");
        storage
            .upsert_browser_session(&session_fixture("session-1", "space-1", now))
            .await
            .expect("session");

        let download: BrowserDownload = from_json(json!({
            "download_id": "download-1",
            "session_id": "session-1",
            "url": "https://example.test/file.bin",
            "redirect_origin": null,
            "filename": "file.bin",
            "mime": "application/octet-stream",
            "size_bytes": 0,
            "sandbox_path": "/tmp/sandbox/file.bin",
            "status": "pending",
            "approval_id": null,
            "created_at": now,
            "updated_at": now
        }));
        storage
            .insert_browser_download(&download)
            .await
            .expect("insert download");

        let mut second = download.clone();
        second.download_id = "download-2".to_string();
        second.created_at = now + 1_000;
        second.updated_at = now + 1_000;
        storage
            .insert_browser_download(&second)
            .await
            .expect("insert second download");

        let mut updated = download.clone();
        updated.filename = "renamed.bin".to_string();
        updated.mime = "application/pdf".to_string();
        updated.size_bytes = 4_096;
        updated.redirect_origin = Some("https://cdn.example.test".to_string());
        updated.status = from_json(json!("completed"));
        updated.approval_id = Some("approval-1".to_string());
        updated.updated_at = now + 500;
        let saved = storage
            .update_browser_download(&updated)
            .await
            .expect("update download");
        assert_eq!(saved.filename, "renamed.bin");
        assert_eq!(saved.size_bytes, 4_096);
        assert_eq!(
            saved.redirect_origin.as_deref(),
            Some("https://cdn.example.test")
        );
        assert_eq!(saved.approval_id.as_deref(), Some("approval-1"));
        assert_eq!(saved.status, updated.status);
        assert_eq!(saved.updated_at, now + 500);

        let fetched = storage
            .get_browser_download("download-1")
            .await
            .expect("get download")
            .expect("download exists");
        assert_eq!(fetched, saved);

        let listed = storage
            .list_browser_downloads("session-1", 10)
            .await
            .expect("list downloads");
        let ids: Vec<&str> = listed
            .iter()
            .map(|download| download.download_id.as_str())
            .collect();
        assert_eq!(ids, vec!["download-2", "download-1"]);

        let mut missing = updated.clone();
        missing.download_id = "missing".to_string();
        let err = storage
            .update_browser_download(&missing)
            .await
            .expect_err("missing update must fail");
        assert!(matches!(err, CoreError::NotFound), "got {err:?}");
    }

    #[tokio::test]
    async fn approvals_list_pending_resolve_once_and_decode_unknown_status() {
        let dir = tempfile::tempdir().expect("temp dir");
        let storage = open_storage(dir.path()).await;
        let now = 50_000i64;
        storage
            .upsert_browser_space(&space_fixture("space-1", None, now))
            .await
            .expect("space");
        storage
            .upsert_browser_session(&session_fixture("session-1", "space-1", now))
            .await
            .expect("session");
        let mut second_session = session_fixture("session-2", "space-1", now);
        second_session.session_id = "session-2".to_string();
        storage
            .upsert_browser_session(&second_session)
            .await
            .expect("second session");

        let approval: BrowserApproval = from_json(json!({
            "approval_id": "approval-1",
            "session_id": "session-1",
            "thread_id": "thread-1",
            "turn_id": "turn-1",
            "action_kind": "execute",
            "target_origin": "https://example.test",
            "payload_summary": {"action": "click", "selector": "#go"},
            "status": "pending",
            "decided_by": null,
            "created_at": now,
            "decided_at": null
        }));
        storage
            .insert_browser_approval(&approval)
            .await
            .expect("insert approval");
        let mut other = approval.clone();
        other.approval_id = "approval-2".to_string();
        other.session_id = "session-2".to_string();
        other.created_at = now + 1;
        storage
            .insert_browser_approval(&other)
            .await
            .expect("insert second approval");

        let pending = storage
            .list_pending_browser_approvals()
            .await
            .expect("list pending");
        let ids: Vec<&str> = pending
            .iter()
            .map(|approval| approval.approval_id.as_str())
            .collect();
        assert_eq!(ids, vec!["approval-1", "approval-2"]);
        assert_eq!(pending[0].payload_summary, approval.payload_summary);

        let filtered = storage
            .list_browser_approvals(Some("session-1"), Some(from_json(json!("pending"))))
            .await
            .expect("filtered approvals");
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].approval_id, "approval-1");
        assert_eq!(
            storage
                .list_browser_approvals(None, Some(from_json(json!("approved"))))
                .await
                .expect("approved approvals")
                .len(),
            0
        );

        let approved_status: BrowserApprovalStatus = from_json(json!("approved"));
        let resolved = storage
            .resolve_browser_approval("approval-1", approved_status, Some("operator"), now + 100)
            .await
            .expect("resolve approval");
        assert_eq!(
            resolved.status,
            from_json::<BrowserApprovalStatus>(json!("approved"))
        );
        assert_eq!(resolved.decided_by.as_deref(), Some("operator"));
        assert_eq!(resolved.decided_at, Some(now + 100));
        assert_eq!(
            storage
                .list_pending_browser_approvals()
                .await
                .expect("pending after resolve")
                .len(),
            1
        );

        let again = storage
            .resolve_browser_approval(
                "approval-1",
                from_json(json!("denied")),
                Some("operator"),
                now + 200,
            )
            .await
            .expect_err("second resolve must fail");
        assert!(
            matches!(again, CoreError::InvalidState(_)),
            "second resolve must be InvalidState, got {again:?}"
        );

        let invalid_target = storage
            .resolve_browser_approval("approval-2", from_json(json!("pending")), None, now + 300)
            .await
            .expect_err("pending target must be rejected");
        assert!(matches!(invalid_target, CoreError::InvalidState(_)));

        let missing = storage
            .resolve_browser_approval("missing", from_json(json!("approved")), None, now + 400)
            .await
            .expect_err("missing approval");
        assert!(matches!(missing, CoreError::NotFound));

        storage
            .execute_write(
                "UPDATE browser_approvals SET status = 'mystery' WHERE approval_id = 'approval-2'",
            )
            .await
            .expect("store unknown status");
        let unknown = storage
            .get_browser_approval("approval-2")
            .await
            .expect("get unknown status")
            .expect("approval exists");
        assert_eq!(
            serde_json::to_value(unknown.status).expect("encode status"),
            json!("unknown")
        );
    }

    #[tokio::test]
    async fn lease_rows_round_trip_owner_kind() {
        let dir = tempfile::tempdir().expect("temp dir");
        let storage = open_storage(dir.path()).await;
        let now = 60_000i64;
        storage
            .upsert_browser_space(&space_fixture("space-1", None, now))
            .await
            .expect("space");
        storage
            .upsert_browser_session(&session_fixture("session-1", "space-1", now))
            .await
            .expect("session");

        let claimed: ControlLease = storage
            .claim_browser_lease(
                "session-1",
                owner_kind("human"),
                "human-1",
                "lease-1",
                5_000,
                now,
            )
            .await
            .expect("claim");
        let stored = storage
            .get_browser_lease("session-1")
            .await
            .expect("get lease")
            .expect("lease exists");
        assert_eq!(stored, claimed);
        assert_eq!(stored.owner_kind, owner_kind("human"));
    }

    #[tokio::test]
    async fn subagent_runs_and_steps_round_trip_filter_and_cascade() {
        let dir = tempfile::tempdir().expect("temp dir");
        let storage = open_storage(dir.path()).await;
        let now = 70_000i64;
        for (space_id, session_id) in [("space-1", "session-1"), ("space-2", "session-2")] {
            storage
                .upsert_browser_space(&space_fixture(space_id, None, now))
                .await
                .expect("space");
            storage
                .upsert_browser_session(&session_fixture(session_id, space_id, now))
                .await
                .expect("session");
        }

        let run: BrowserSubagentRun = from_json(json!({
            "run_id": "run-1",
            "space_id": "space-1",
            "session_id": "session-1",
            "project_id": "project-1",
            "thread_id": "thread-1",
            "parent_turn_id": "turn-1",
            "actor": "agent",
            "task": "open example",
            "status": "running",
            "fencing_token": 3,
            "isolated_tools_only": true,
            "step_count": 0,
            "final_url": "",
            "untrusted_summary": null,
            "host_facts": {
                "visited_origins": ["https://example.test"],
                "blocked_origins": [],
                "denied_approvals": 0,
                "masked_pages": 0,
                "uploads_cleared": 0,
                "action_count": 0,
                "final_url": "",
                "screenshot_blob_sha256s": []
            },
            "screenshot_blob_sha256s": [],
            "error": null,
            "created_at": now,
            "updated_at": now,
            "finished_at": null
        }));
        storage
            .insert_browser_subagent_run(&run)
            .await
            .expect("insert run");
        let fetched = storage
            .get_browser_subagent_run("run-1")
            .await
            .expect("get run")
            .expect("run exists");
        assert_eq!(fetched, run);
        assert_eq!(fetched.status, BrowserSubagentStatus::Running);
        assert!(fetched.isolated_tools_only);
        assert_eq!(fetched.fencing_token, Some(3));

        let mut second = run.clone();
        second.run_id = "run-2".to_string();
        second.space_id = "space-2".to_string();
        second.session_id = "session-2".to_string();
        second.project_id = Some("project-2".to_string());
        second.thread_id = Some("thread-2".to_string());
        second.created_at = now + 1_000;
        second.updated_at = now + 1_000;
        storage
            .insert_browser_subagent_run(&second)
            .await
            .expect("insert second run");

        let facts: BrowserSubagentHostFacts = from_json(json!({
            "visited_origins": ["https://example.test", "https://example.test/next"],
            "blocked_origins": ["https://blocked.example.test"],
            "denied_approvals": 1,
            "masked_pages": 2,
            "uploads_cleared": 1,
            "action_count": 4,
            "final_url": "https://example.test/final",
            "screenshot_blob_sha256s": ["a".repeat(64)]
        }));
        let mut updated = run.clone();
        updated.status = from_json::<BrowserSubagentStatus>(json!("completed"));
        updated.step_count = 2;
        updated.final_url = "https://example.test/final".to_string();
        updated.untrusted_summary = Some("untrusted page summary".to_string());
        updated.host_facts = facts.clone();
        updated.screenshot_blob_sha256s = vec!["a".repeat(64), "b".repeat(64)];
        updated.error = Some("timed out".to_string());
        updated.fencing_token = Some(7);
        updated.updated_at = now + 500;
        updated.finished_at = Some(now + 500);
        let saved = storage
            .update_browser_subagent_run(&updated)
            .await
            .expect("update run");
        assert_eq!(saved, updated);
        let fetched = storage
            .get_browser_subagent_run("run-1")
            .await
            .expect("get updated run")
            .expect("run exists");
        assert_eq!(fetched, updated);
        assert_eq!(fetched.status, BrowserSubagentStatus::Completed);
        assert_eq!(fetched.step_count, 2);
        assert_eq!(fetched.final_url, "https://example.test/final");
        assert_eq!(
            fetched.untrusted_summary.as_deref(),
            Some("untrusted page summary")
        );
        assert_eq!(fetched.host_facts, facts);
        assert_eq!(
            fetched.screenshot_blob_sha256s,
            vec!["a".repeat(64), "b".repeat(64)]
        );
        assert_eq!(fetched.fencing_token, Some(7));
        assert_eq!(fetched.finished_at, Some(now + 500));

        let mut missing = updated.clone();
        missing.run_id = "missing".to_string();
        let err = storage
            .update_browser_subagent_run(&missing)
            .await
            .expect_err("missing run update must fail");
        assert!(matches!(err, CoreError::NotFound), "got {err:?}");

        let all = storage
            .list_browser_subagent_runs(None, None, None)
            .await
            .expect("list all runs");
        let ids: Vec<&str> = all.iter().map(|run| run.run_id.as_str()).collect();
        assert_eq!(ids, vec!["run-2", "run-1"]);

        for (project, session, thread, expected) in [
            (Some("project-1"), None, None, "run-1"),
            (None, Some("session-1"), None, "run-1"),
            (None, None, Some("thread-1"), "run-1"),
            (
                Some("project-2"),
                Some("session-2"),
                Some("thread-2"),
                "run-2",
            ),
        ] {
            let listed = storage
                .list_browser_subagent_runs(project, session, thread)
                .await
                .expect("filtered runs");
            let listed_ids: Vec<&str> = listed.iter().map(|run| run.run_id.as_str()).collect();
            assert_eq!(listed_ids, vec![expected]);
        }
        assert!(
            storage
                .list_browser_subagent_runs(Some("missing"), None, None)
                .await
                .expect("no matching project")
                .is_empty()
        );
        assert!(
            storage
                .list_browser_subagent_runs(None, Some("missing"), None)
                .await
                .expect("no matching session")
                .is_empty()
        );
        assert!(
            storage
                .list_browser_subagent_runs(None, None, Some("missing"))
                .await
                .expect("no matching thread")
                .is_empty()
        );

        let step_two: BrowserSubagentStep = from_json(json!({
            "step_id": "step-2",
            "run_id": "run-1",
            "seq": 2,
            "tool": "browser.click",
            "origin": "https://example.test",
            "status": "ok",
            "summary": "clicked the link",
            "screenshot_blob_sha256": "b".repeat(64),
            "host_facts": {
                "facts": ["clicked"],
                "final_url": "https://example.test/final",
                "origin": "https://example.test",
                "navigation_hops": [],
                "blocked_redirect_count": 0,
                "uploads_cleared": false,
                "masked": false,
                "download_path": null,
                "screenshot_blob_sha256": "b".repeat(64)
            },
            "created_at": now + 200,
            "duration_ms": 150
        }));
        storage
            .insert_browser_subagent_step(&step_two)
            .await
            .expect("insert step two");
        let step_one: BrowserSubagentStep = from_json(json!({
            "step_id": "step-1",
            "run_id": "run-1",
            "seq": 1,
            "tool": "browser.navigate",
            "origin": "https://example.test",
            "status": "ok",
            "summary": "opened the page",
            "screenshot_blob_sha256": null,
            "host_facts": {
                "facts": ["navigated"],
                "final_url": "https://example.test",
                "origin": "https://example.test",
                "navigation_hops": ["https://example.test"],
                "blocked_redirect_count": 0,
                "uploads_cleared": false,
                "masked": false,
                "download_path": null,
                "screenshot_blob_sha256": null
            },
            "created_at": now + 100,
            "duration_ms": 1_500
        }));
        storage
            .insert_browser_subagent_step(&step_one)
            .await
            .expect("insert step one");

        let steps = storage
            .list_browser_subagent_steps("run-1")
            .await
            .expect("list steps");
        assert_eq!(steps, vec![step_one.clone(), step_two.clone()]);
        assert_eq!(steps[0].seq, 1);
        assert_eq!(steps[1].seq, 2);
        assert_eq!(steps[0].duration_ms, 1_500);
        assert_eq!(steps[0].host_facts, step_one.host_facts);
        assert_eq!(steps[1].screenshot_blob_sha256, Some("b".repeat(64)));
        assert!(
            storage
                .list_browser_subagent_steps("run-2")
                .await
                .expect("steps of other run")
                .is_empty()
        );

        storage
            .execute_write("DELETE FROM browser_subagent_runs WHERE run_id = 'run-1'")
            .await
            .expect("delete run");
        assert!(
            storage
                .get_browser_subagent_run("run-1")
                .await
                .expect("get deleted run")
                .is_none()
        );
        assert!(
            storage
                .list_browser_subagent_steps("run-1")
                .await
                .expect("steps after run delete")
                .is_empty(),
            "deleting a run must cascade to its steps"
        );
    }

    #[tokio::test]
    async fn subagent_progress_finalize_and_takeover_transitions_never_clobber_cancel() {
        let dir = tempfile::tempdir().expect("temp dir");
        let storage = open_storage(dir.path()).await;
        let now = 80_000i64;
        storage
            .upsert_browser_space(&space_fixture("space-1", None, now))
            .await
            .expect("space");
        storage
            .upsert_browser_session(&session_fixture("session-1", "space-1", now))
            .await
            .expect("session");
        let mut run: BrowserSubagentRun = from_json(json!({
            "run_id": "run-1",
            "space_id": "space-1",
            "session_id": "session-1",
            "actor": "agent",
            "task": "open example",
            "status": "running",
            "created_at": now,
            "updated_at": now
        }));
        storage
            .insert_browser_subagent_run(&run)
            .await
            .expect("insert");

        let cancelled = storage
            .cancel_browser_subagent_run("run-1", now + 10)
            .await
            .expect("cancel")
            .expect("cancelled run");
        assert_eq!(cancelled.status, BrowserSubagentStatus::Cancelled);
        assert_eq!(cancelled.finished_at, Some(now + 10));

        // A stale in-flight progress write must keep the terminal Cancelled state.
        run.step_count = 2;
        run.updated_at = now + 20;
        let progressed = storage
            .update_browser_subagent_run_progress(&run)
            .await
            .expect("progress");
        assert_eq!(progressed.status, BrowserSubagentStatus::Cancelled);
        assert_eq!(progressed.step_count, 2);
        assert_eq!(
            storage
                .finalize_browser_subagent_run(
                    "run-1",
                    BrowserSubagentStatus::Idle,
                    None,
                    None,
                    now + 30,
                )
                .await
                .expect("finalize"),
            None
        );
        assert!(
            storage
                .set_browser_subagent_run_running("run-1", Some(9), now + 40)
                .await
                .expect("set running")
                .is_none(),
            "a cancelled subagent cannot be revived"
        );

        let mut second = run.clone();
        second.run_id = "run-2".to_owned();
        second.step_count = 0;
        storage
            .insert_browser_subagent_run(&second)
            .await
            .expect("insert second");
        let transitioned = storage
            .transition_browser_subagent_runs_on_takeover("session-1", now + 50)
            .await
            .expect("takeover transition");
        assert_eq!(transitioned.len(), 1);
        assert_eq!(transitioned[0].run_id, "run-2");
        assert_eq!(transitioned[0].status, BrowserSubagentStatus::WaitingHuman);
        assert_eq!(
            storage
                .finalize_browser_subagent_run(
                    "run-2",
                    BrowserSubagentStatus::Idle,
                    None,
                    None,
                    now + 60,
                )
                .await
                .expect("stale finalize"),
            None,
            "a taken-over run must not be overwritten as idle"
        );
        assert_eq!(
            storage
                .get_browser_subagent_run("run-2")
                .await
                .expect("get")
                .expect("exists")
                .status,
            BrowserSubagentStatus::WaitingHuman
        );
        assert!(
            storage
                .set_browser_subagent_run_running("run-2", Some(4), now + 70)
                .await
                .expect("resume")
                .is_some()
        );
    }
}
