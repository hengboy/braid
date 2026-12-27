//! Persistence for Agent Team role profiles, child runs, trace items and thread policies.
//!
//! All reads execute on the read-only pool with progress-handler deadlines and all mutations execute
//! on the single serial write pool.

use braid_protocol::agent_team::{
    AgentTeamIsolationMode, AgentTeamItemKind, AgentTeamPermissionPolicy, AgentTeamPolicy,
    AgentTeamRoleUpsertInput, AgentTeamRunItem, AgentTeamRunStatus, AgentTeamRunSummary,
    AgentTeamTaskPacket, AgentTeamTriggerSource, AgentTeamVerdict, AgentTeamWorktreeMergeState,
};
use braid_protocol::domain::{MergeConflict, ToolFileChange, TurnUsage};
use sqlx::sqlite::SqliteRow;
use sqlx::{AssertSqlSafe, Row, SqliteConnection};

use super::{Storage, decode_wire_enum};
use crate::error::CoreError;

/// Selected columns of `agent_team_role_profiles`, matching [`agent_team_role_profile_from_row`].
pub(crate) const AGENT_TEAM_ROLE_PROFILE_COLUMNS: &str = "role_id, display_name, provider, \
     model, reasoning_effort, permission_policy, prefer_heterogeneous, system_prompt, updated_at";

/// Selected columns of `agent_team_policy`, matching [`agent_team_policy_from_row`].
pub(crate) const AGENT_TEAM_POLICY_COLUMNS: &str =
    "max_concurrency, auto_merge_if_clean, review_rounds_limit, auto_feedback_to_lead, updated_at";

const BUILTIN_ROLE_IDS: [&str; 4] = ["scout", "implementer", "reviewer", "orchestrator"];

/// Selected columns of `proj_agent_team_runs`, matching [`agent_team_run_from_row`].
pub(crate) const AGENT_TEAM_RUN_COLUMNS: &str = "run_id, parent_thread_id, parent_turn_id, \
     trigger_source, role_id, title, provider, provider_session_id, model, reasoning_effort, \
     permission_policy, isolation_mode, workspace_id, worktree_branch, worktree_merge_state, \
     merge_conflict_json, task_packet_json, status, verdict, result_summary, error_code, \
     error_message, usage_json, changed_files_json, review_round, summarized_to_lead, item_count, \
     last_sequence, created_at, started_at, finished_at, parent_run_id, depth, auto_feedback";

/// Selected columns of `proj_agent_team_items`, matching [`agent_team_item_from_row`].
const AGENT_TEAM_ITEM_COLUMNS: &str = "run_id, sequence, kind, text, tool_name, created_at";

/// Sparse persisted override row for one global Agent Team role.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentTeamRoleProfileRecord {
    pub role_id: String,
    pub display_name: Option<String>,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub reasoning_effort: Option<String>,
    pub permission_policy: Option<AgentTeamPermissionPolicy>,
    pub prefer_heterogeneous: Option<bool>,
    pub system_prompt: Option<String>,
    pub updated_at: i64,
}

/// Individual sparse override column that may be reset on one Agent Team role row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AgentTeamRoleProfileField {
    DisplayName,
    Provider,
    Model,
    ReasoningEffort,
    PermissionPolicy,
    PreferHeterogeneous,
    SystemPrompt,
}

/// Partial update payload applied atomically to one persisted Agent Team child run.
///
/// Outer `None` leaves the stored column unchanged; inner `None` on a nullable field clears it to
/// SQL `NULL`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AgentTeamRunPatch {
    pub title: Option<String>,
    pub provider: Option<String>,
    pub provider_session_id: Option<Option<String>>,
    pub model: Option<String>,
    pub reasoning_effort: Option<Option<String>>,
    pub permission_policy: Option<AgentTeamPermissionPolicy>,
    pub isolation_mode: Option<AgentTeamIsolationMode>,
    pub workspace_id: Option<String>,
    pub worktree_branch: Option<Option<String>>,
    pub worktree_merge_state: Option<AgentTeamWorktreeMergeState>,
    pub merge_conflict: Option<Option<MergeConflict>>,
    pub status: Option<AgentTeamRunStatus>,
    pub verdict: Option<Option<AgentTeamVerdict>>,
    pub result_summary: Option<Option<String>>,
    pub error_code: Option<Option<String>>,
    pub error_message: Option<Option<String>>,
    pub usage: Option<Option<TurnUsage>>,
    pub changed_files: Option<Vec<ToolFileChange>>,
    pub review_round: Option<u32>,
    pub summarized_to_lead: Option<bool>,
    pub started_at: Option<Option<i64>>,
    pub finished_at: Option<Option<i64>>,
}

impl Storage {
    /// List sparse global Agent Team role profile overrides ordered by role identifier.
    pub async fn list_agent_team_role_profiles(
        &self,
    ) -> Result<Vec<AgentTeamRoleProfileRecord>, CoreError> {
        let sql = format!(
            "SELECT {AGENT_TEAM_ROLE_PROFILE_COLUMNS} FROM agent_team_role_profiles \
             ORDER BY role_id"
        );
        let rows = self.fetch_all_read(sqlx::query(AssertSqlSafe(sql))).await?;
        rows.iter().map(agent_team_role_profile_from_row).collect()
    }

    /// Insert or sparsely update one global Agent Team role profile.
    ///
    /// Unspecified (`None`) override fields preserve previously stored values for an existing row;
    /// use [`Storage::reset_agent_team_role_field_or_row`] to clear individual fields back to `NULL`.
    pub async fn upsert_agent_team_role_profile(
        &self,
        input: &AgentTeamRoleUpsertInput,
        updated_at: i64,
    ) -> Result<AgentTeamRoleProfileRecord, CoreError> {
        let role_id = input.role_id.trim();
        if role_id.is_empty() {
            return Err(CoreError::InvalidInput(
                "agent_team role_id must not be empty".to_owned(),
            ));
        }
        let builtin = BUILTIN_ROLE_IDS.contains(&role_id);
        let display_name = if builtin {
            None
        } else {
            input.display_name.as_deref()
        };
        let permission_policy = if builtin {
            None
        } else {
            input.permission_policy.map(|policy| policy.as_str())
        };
        let system_prompt = if builtin {
            None
        } else {
            input.system_prompt.as_deref()
        };
        let prefer_heterogeneous = input.prefer_heterogeneous.map(i64::from);

        let mut transaction = self.begin_write().await?;
        sqlx::query(
            "INSERT INTO agent_team_role_profiles \
             (role_id, display_name, provider, model, reasoning_effort, \
              permission_policy, prefer_heterogeneous, system_prompt, updated_at) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?) \
             ON CONFLICT(role_id) DO UPDATE SET \
             display_name = COALESCE(excluded.display_name, agent_team_role_profiles.display_name), \
             provider = COALESCE(excluded.provider, agent_team_role_profiles.provider), \
             model = COALESCE(excluded.model, agent_team_role_profiles.model), \
             reasoning_effort = COALESCE(excluded.reasoning_effort, agent_team_role_profiles.reasoning_effort), \
             permission_policy = COALESCE(excluded.permission_policy, agent_team_role_profiles.permission_policy), \
             prefer_heterogeneous = COALESCE(excluded.prefer_heterogeneous, agent_team_role_profiles.prefer_heterogeneous), \
             system_prompt = COALESCE(excluded.system_prompt, agent_team_role_profiles.system_prompt), \
             updated_at = excluded.updated_at",
        )
        .bind(role_id)
        .bind(display_name)
        .bind(input.provider.as_deref())
        .bind(input.model.as_deref())
        .bind(input.reasoning_effort.as_deref())
        .bind(permission_policy)
        .bind(prefer_heterogeneous)
        .bind(system_prompt)
        .bind(updated_at)
        .execute(&mut *transaction)
        .await?;

        let select_sql = format!(
            "SELECT {AGENT_TEAM_ROLE_PROFILE_COLUMNS} FROM agent_team_role_profiles \
             WHERE role_id = ?"
        );
        let row = sqlx::query(AssertSqlSafe(select_sql))
            .bind(role_id)
            .fetch_one(&mut *transaction)
            .await?;
        let record = agent_team_role_profile_from_row(&row)?;
        transaction.commit().await?;
        Ok(record)
    }

    /// Delete one global Agent Team role profile row, returning whether a row was removed.
    pub async fn delete_agent_team_role_profile(&self, role_id: &str) -> Result<bool, CoreError> {
        crate::metrics::global().record_persist_tx();
        let affected = sqlx::query("DELETE FROM agent_team_role_profiles WHERE role_id = ?")
            .bind(role_id.trim())
            .execute(&self.write_pool)
            .await?
            .rows_affected();
        Ok(affected > 0)
    }

    /// Reset either one sparse field of a role row, one complete role row, or every built-in role
    /// row.
    ///
    /// When resetting an individual field leaves every sparse override column `NULL`, the empty
    /// row is automatically deleted.
    pub async fn reset_agent_team_role_field_or_row(
        &self,
        role_id: Option<&str>,
        field: Option<AgentTeamRoleProfileField>,
        updated_at: i64,
    ) -> Result<u64, CoreError> {
        let mut transaction = self.begin_write().await?;

        let affected = match (role_id, field) {
            (None, _) => sqlx::query(
                "DELETE FROM agent_team_role_profiles \
                 WHERE role_id IN (?, ?, ?, ?)",
            )
            .bind(BUILTIN_ROLE_IDS[0])
            .bind(BUILTIN_ROLE_IDS[1])
            .bind(BUILTIN_ROLE_IDS[2])
            .bind(BUILTIN_ROLE_IDS[3])
            .execute(&mut *transaction)
            .await?
            .rows_affected(),
            (Some(role_id), None) => {
                sqlx::query("DELETE FROM agent_team_role_profiles WHERE role_id = ?")
                    .bind(role_id.trim())
                    .execute(&mut *transaction)
                    .await?
                    .rows_affected()
            }
            (Some(role_id), Some(field)) => {
                let role_id = role_id.trim();
                let update_sql = match field {
                    AgentTeamRoleProfileField::DisplayName => {
                        "UPDATE agent_team_role_profiles SET display_name = NULL, updated_at = ? \
                         WHERE role_id = ?"
                    }
                    AgentTeamRoleProfileField::Provider => {
                        "UPDATE agent_team_role_profiles SET provider = NULL, updated_at = ? \
                         WHERE role_id = ?"
                    }
                    AgentTeamRoleProfileField::Model => {
                        "UPDATE agent_team_role_profiles SET model = NULL, updated_at = ? \
                         WHERE role_id = ?"
                    }
                    AgentTeamRoleProfileField::ReasoningEffort => {
                        "UPDATE agent_team_role_profiles SET reasoning_effort = NULL, updated_at = ? \
                         WHERE role_id = ?"
                    }
                    AgentTeamRoleProfileField::PermissionPolicy => {
                        "UPDATE agent_team_role_profiles SET permission_policy = NULL, updated_at = ? \
                         WHERE role_id = ?"
                    }
                    AgentTeamRoleProfileField::PreferHeterogeneous => {
                        "UPDATE agent_team_role_profiles \
                         SET prefer_heterogeneous = NULL, updated_at = ? \
                         WHERE role_id = ?"
                    }
                    AgentTeamRoleProfileField::SystemPrompt => {
                        "UPDATE agent_team_role_profiles SET system_prompt = NULL, updated_at = ? \
                         WHERE role_id = ?"
                    }
                };
                let updated = sqlx::query(update_sql)
                    .bind(updated_at)
                    .bind(role_id)
                    .execute(&mut *transaction)
                    .await?
                    .rows_affected();
                if updated > 0 {
                    sqlx::query(
                        "DELETE FROM agent_team_role_profiles \
                         WHERE role_id = ? \
                           AND display_name IS NULL \
                           AND provider IS NULL \
                           AND model IS NULL \
                           AND reasoning_effort IS NULL \
                           AND permission_policy IS NULL \
                           AND prefer_heterogeneous IS NULL \
                           AND system_prompt IS NULL",
                    )
                    .bind(role_id)
                    .execute(&mut *transaction)
                    .await?;
                }
                updated
            }
        };

        transaction.commit().await?;
        Ok(affected)
    }

    /// Persist a new Agent Team child run attached to a parent thread.
    pub async fn insert_agent_team_run(&self, run: &AgentTeamRunSummary) -> Result<(), CoreError> {
        crate::metrics::global().record_persist_tx();
        let mut connection = self.write_pool.acquire().await?;
        insert_agent_team_run_on(&mut connection, run).await
    }

    /// Look up one Agent Team child run by identifier.
    pub async fn get_agent_team_run(
        &self,
        run_id: &str,
    ) -> Result<Option<AgentTeamRunSummary>, CoreError> {
        let sql =
            format!("SELECT {AGENT_TEAM_RUN_COLUMNS} FROM proj_agent_team_runs WHERE run_id = ?");
        let rows = self
            .fetch_all_read(sqlx::query(AssertSqlSafe(sql)).bind(run_id))
            .await?;
        rows.first().map(agent_team_run_from_row).transpose()
    }

    /// List every Agent Team child run of one parent thread, oldest first.
    pub async fn list_agent_team_runs(
        &self,
        parent_thread_id: &str,
    ) -> Result<Vec<AgentTeamRunSummary>, CoreError> {
        let sql = format!(
            "SELECT {AGENT_TEAM_RUN_COLUMNS} FROM proj_agent_team_runs \
             WHERE parent_thread_id = ? ORDER BY created_at ASC, run_id ASC"
        );
        let rows = self
            .fetch_all_read(sqlx::query(AssertSqlSafe(sql)).bind(parent_thread_id))
            .await?;
        rows.iter().map(agent_team_run_from_row).collect()
    }

    /// List every direct child Agent Team run spawned by one delegating run, oldest first.
    pub async fn list_agent_team_child_runs(
        &self,
        parent_thread_id: &str,
        parent_run_id: &str,
    ) -> Result<Vec<AgentTeamRunSummary>, CoreError> {
        let sql = format!(
            "SELECT {AGENT_TEAM_RUN_COLUMNS} FROM proj_agent_team_runs \
             WHERE parent_thread_id = ? AND parent_run_id = ? \
             ORDER BY created_at ASC, run_id ASC"
        );
        let rows = self
            .fetch_all_read(
                sqlx::query(AssertSqlSafe(sql))
                    .bind(parent_thread_id)
                    .bind(parent_run_id),
            )
            .await?;
        rows.iter().map(agent_team_run_from_row).collect()
    }

    /// List currently active Agent Team child runs of one parent thread, oldest first.
    pub async fn list_active_agent_team_runs(
        &self,
        parent_thread_id: &str,
    ) -> Result<Vec<AgentTeamRunSummary>, CoreError> {
        let sql = format!(
            "SELECT {AGENT_TEAM_RUN_COLUMNS} FROM proj_agent_team_runs \
             WHERE parent_thread_id = ? \
               AND status IN ('preparing', 'running', 'waiting_approval') \
             ORDER BY created_at ASC, run_id ASC"
        );
        let rows = self
            .fetch_all_read(sqlx::query(AssertSqlSafe(sql)).bind(parent_thread_id))
            .await?;
        rows.iter().map(agent_team_run_from_row).collect()
    }

    /// List queued Agent Team child runs of one parent thread in FIFO order.
    pub async fn list_queued_agent_team_runs(
        &self,
        parent_thread_id: &str,
    ) -> Result<Vec<AgentTeamRunSummary>, CoreError> {
        let sql = format!(
            "SELECT {AGENT_TEAM_RUN_COLUMNS} FROM proj_agent_team_runs \
             WHERE parent_thread_id = ? AND status = 'queued' \
             ORDER BY created_at ASC, run_id ASC"
        );
        let rows = self
            .fetch_all_read(sqlx::query(AssertSqlSafe(sql)).bind(parent_thread_id))
            .await?;
        rows.iter().map(agent_team_run_from_row).collect()
    }

    /// Atomically apply a partial patch to one Agent Team child run and return the updated row.
    pub async fn update_agent_team_run(
        &self,
        run_id: &str,
        patch: &AgentTeamRunPatch,
    ) -> Result<Option<AgentTeamRunSummary>, CoreError> {
        let mut transaction = self.begin_write().await?;
        let select_sql =
            format!("SELECT {AGENT_TEAM_RUN_COLUMNS} FROM proj_agent_team_runs WHERE run_id = ?");
        let Some(row) = sqlx::query(AssertSqlSafe(select_sql))
            .bind(run_id)
            .fetch_optional(&mut *transaction)
            .await?
        else {
            transaction.commit().await?;
            return Ok(None);
        };
        let mut run = agent_team_run_from_row(&row)?;
        apply_agent_team_run_patch(&mut run, patch);

        let merge_conflict_json = match &run.merge_conflict {
            Some(conflict) => Some(serde_json::to_string(conflict)?),
            None => None,
        };
        let usage_json = match &run.usage {
            Some(usage) => Some(serde_json::to_string(usage)?),
            None => None,
        };
        let changed_files_json = serde_json::to_string(&run.changed_files)?;

        sqlx::query(
            "UPDATE proj_agent_team_runs SET \
             title = ?, provider = ?, provider_session_id = ?, model = ?, reasoning_effort = ?, \
             permission_policy = ?, isolation_mode = ?, workspace_id = ?, worktree_branch = ?, \
             worktree_merge_state = ?, merge_conflict_json = ?, status = ?, verdict = ?, \
             result_summary = ?, error_code = ?, error_message = ?, usage_json = ?, \
             changed_files_json = ?, review_round = ?, summarized_to_lead = ?, started_at = ?, \
             finished_at = ? \
             WHERE run_id = ?",
        )
        .bind(&run.title)
        .bind(&run.provider)
        .bind(run.provider_session_id.as_deref())
        .bind(&run.model)
        .bind(run.reasoning_effort.as_deref())
        .bind(run.permission_policy.as_str())
        .bind(run.isolation_mode.as_str())
        .bind(&run.workspace_id)
        .bind(run.worktree_branch.as_deref())
        .bind(run.worktree_merge_state.as_str())
        .bind(merge_conflict_json.as_deref())
        .bind(run.status.as_str())
        .bind(run.verdict.map(|verdict| verdict.as_str()))
        .bind(run.result_summary.as_deref())
        .bind(run.error_code.as_deref())
        .bind(run.error_message.as_deref())
        .bind(usage_json.as_deref())
        .bind(&changed_files_json)
        .bind(i64::from(run.review_round))
        .bind(i64::from(run.summarized_to_lead))
        .bind(run.started_at)
        .bind(run.finished_at)
        .bind(run_id)
        .execute(&mut *transaction)
        .await?;

        transaction.commit().await?;
        Ok(Some(run))
    }

    /// Append one ordered trace item to an Agent Team child run and atomically advance its
    /// `item_count` and `last_sequence` counters in the same transaction.
    pub async fn append_agent_team_item(
        &self,
        run_id: &str,
        kind: AgentTeamItemKind,
        text: &str,
        tool_name: Option<&str>,
        created_at: i64,
    ) -> Result<AgentTeamRunItem, CoreError> {
        let mut transaction = self.begin_write().await?;
        let item =
            insert_agent_team_item_on(&mut transaction, run_id, kind, text, tool_name, created_at)
                .await?;
        transaction.commit().await?;
        Ok(item)
    }

    /// Read one page of trace items for an Agent Team child run strictly after `after_sequence`.
    ///
    /// Returns `(items, has_more)` ordered by ascending `sequence`.
    pub async fn list_agent_team_items(
        &self,
        run_id: &str,
        after_sequence: i64,
        limit: u32,
    ) -> Result<(Vec<AgentTeamRunItem>, bool), CoreError> {
        let fetch_limit = i64::from(limit).saturating_add(1);
        let sql = format!(
            "SELECT {AGENT_TEAM_ITEM_COLUMNS} FROM proj_agent_team_items \
             WHERE run_id = ? AND sequence > ? ORDER BY sequence ASC LIMIT ?"
        );
        let rows = self
            .fetch_all_read(
                sqlx::query(AssertSqlSafe(sql))
                    .bind(run_id)
                    .bind(after_sequence)
                    .bind(fetch_limit),
            )
            .await?;
        let page_size = limit as usize;
        let has_more = rows.len() > page_size;
        let items = rows
            .iter()
            .take(page_size)
            .map(agent_team_item_from_row)
            .collect::<Result<Vec<_>, _>>()?;
        Ok((items, has_more))
    }

    /// Read the persisted global Agent Team policy, defaulting when the row is missing.
    pub async fn get_agent_team_policy(&self) -> Result<AgentTeamPolicy, CoreError> {
        let sql = format!("SELECT {AGENT_TEAM_POLICY_COLUMNS} FROM agent_team_policy WHERE id = 1");
        let rows = self.fetch_all_read(sqlx::query(AssertSqlSafe(sql))).await?;
        match rows.first() {
            Some(row) => agent_team_policy_from_row(row),
            None => Ok(AgentTeamPolicy::default()),
        }
    }

    /// Persist the single global Agent Team policy row.
    pub async fn set_agent_team_policy(
        &self,
        policy: &AgentTeamPolicy,
        updated_at: i64,
    ) -> Result<(), CoreError> {
        crate::metrics::global().record_persist_tx();
        sqlx::query(
            "INSERT INTO agent_team_policy \
             (id, max_concurrency, auto_merge_if_clean, review_rounds_limit, \
              auto_feedback_to_lead, updated_at) \
             VALUES (1, ?, ?, ?, ?, ?) \
             ON CONFLICT(id) DO UPDATE SET \
             max_concurrency = excluded.max_concurrency, \
             auto_merge_if_clean = excluded.auto_merge_if_clean, \
             review_rounds_limit = excluded.review_rounds_limit, \
             auto_feedback_to_lead = excluded.auto_feedback_to_lead, \
             updated_at = excluded.updated_at",
        )
        .bind(i64::from(policy.max_concurrency))
        .bind(i64::from(policy.auto_merge_if_clean))
        .bind(i64::from(policy.review_rounds_limit))
        .bind(i64::from(policy.auto_feedback_to_lead))
        .bind(updated_at)
        .execute(&self.write_pool)
        .await?;
        Ok(())
    }

    /// Read how many review rounds a thread has already consumed.
    pub async fn get_thread_agent_team_review_rounds_used(
        &self,
        thread_id: &str,
    ) -> Result<u32, CoreError> {
        let rows = self
            .fetch_all_read(
                sqlx::query(
                    "SELECT agent_team_review_rounds_used FROM proj_threads WHERE thread_id = ?",
                )
                .bind(thread_id),
            )
            .await?;
        let row = rows.first().ok_or(CoreError::NotFound)?;
        let used: i64 = row.try_get("agent_team_review_rounds_used")?;
        u32::try_from(used).map_err(|_| {
            CoreError::Internal("stored review rounds must not be negative".to_owned())
        })
    }

    /// Persist how many review rounds a thread has consumed.
    pub async fn set_thread_agent_team_review_rounds_used(
        &self,
        thread_id: &str,
        used: u32,
    ) -> Result<(), CoreError> {
        crate::metrics::global().record_persist_tx();
        let affected = sqlx::query(
            "UPDATE proj_threads SET agent_team_review_rounds_used = ? WHERE thread_id = ?",
        )
        .bind(i64::from(used))
        .bind(thread_id)
        .execute(&self.write_pool)
        .await?
        .rows_affected();
        if affected == 0 {
            return Err(CoreError::NotFound);
        }
        Ok(())
    }
}

/// Decode one row of `agent_team_policy` selected with [`AGENT_TEAM_POLICY_COLUMNS`].
pub(crate) fn agent_team_policy_from_row(row: &SqliteRow) -> Result<AgentTeamPolicy, CoreError> {
    let max_concurrency: i64 = row.try_get("max_concurrency")?;
    let review_rounds_limit: i64 = row.try_get("review_rounds_limit")?;
    Ok(AgentTeamPolicy {
        max_concurrency: u32::try_from(max_concurrency).map_err(|_| {
            CoreError::Internal("stored max_concurrency must not be negative".to_owned())
        })?,
        auto_merge_if_clean: row.try_get::<i64, _>("auto_merge_if_clean")? != 0,
        review_rounds_limit: u32::try_from(review_rounds_limit).map_err(|_| {
            CoreError::Internal("stored review_rounds_limit must not be negative".to_owned())
        })?,
        auto_feedback_to_lead: row.try_get::<i64, _>("auto_feedback_to_lead")? != 0,
    })
}

/// Decode one row of `proj_agent_team_runs` selected with [`AGENT_TEAM_RUN_COLUMNS`].
pub(crate) fn agent_team_run_from_row(row: &SqliteRow) -> Result<AgentTeamRunSummary, CoreError> {
    let merge_conflict = match row.try_get::<Option<String>, _>("merge_conflict_json")? {
        Some(raw) if !raw.trim().is_empty() => Some(serde_json::from_str::<MergeConflict>(&raw)?),
        _ => None,
    };
    let task_packet = serde_json::from_str::<AgentTeamTaskPacket>(
        &row.try_get::<String, _>("task_packet_json")?,
    )?;
    let verdict = match row.try_get::<Option<String>, _>("verdict")? {
        Some(raw) if !raw.trim().is_empty() => Some(decode_wire_enum::<AgentTeamVerdict>(&raw)?),
        _ => None,
    };
    let usage = match row.try_get::<Option<String>, _>("usage_json")? {
        Some(raw) if !raw.trim().is_empty() => Some(serde_json::from_str::<TurnUsage>(&raw)?),
        _ => None,
    };
    let changed_files_raw: String = row.try_get("changed_files_json")?;
    let changed_files = if changed_files_raw.trim().is_empty() {
        Vec::new()
    } else {
        serde_json::from_str::<Vec<ToolFileChange>>(&changed_files_raw)?
    };
    let review_round = u32::try_from(row.try_get::<i64, _>("review_round")?)
        .map_err(|_| CoreError::Internal("stored review_round must not be negative".to_owned()))?;
    let depth = u32::try_from(row.try_get::<i64, _>("depth")?)
        .map_err(|_| CoreError::Internal("stored depth must not be negative".to_owned()))?;

    Ok(AgentTeamRunSummary {
        run_id: row.try_get("run_id")?,
        parent_thread_id: row.try_get("parent_thread_id")?,
        parent_turn_id: row.try_get("parent_turn_id")?,
        trigger_source: decode_wire_enum::<AgentTeamTriggerSource>(
            &row.try_get::<String, _>("trigger_source")?,
        )?,
        role_id: row.try_get("role_id")?,
        title: row.try_get("title")?,
        provider: row.try_get("provider")?,
        provider_session_id: row.try_get("provider_session_id")?,
        model: row.try_get("model")?,
        reasoning_effort: row.try_get("reasoning_effort")?,
        permission_policy: decode_wire_enum::<AgentTeamPermissionPolicy>(
            &row.try_get::<String, _>("permission_policy")?,
        )?,
        isolation_mode: decode_wire_enum::<AgentTeamIsolationMode>(
            &row.try_get::<String, _>("isolation_mode")?,
        )?,
        workspace_id: row.try_get("workspace_id")?,
        worktree_branch: row.try_get("worktree_branch")?,
        worktree_merge_state: decode_wire_enum::<AgentTeamWorktreeMergeState>(
            &row.try_get::<String, _>("worktree_merge_state")?,
        )?,
        merge_conflict,
        task_packet,
        status: decode_wire_enum::<AgentTeamRunStatus>(&row.try_get::<String, _>("status")?)?,
        verdict,
        result_summary: row.try_get("result_summary")?,
        error_code: row.try_get("error_code")?,
        error_message: row.try_get("error_message")?,
        usage,
        changed_files,
        review_round,
        summarized_to_lead: row.try_get::<i64, _>("summarized_to_lead")? != 0,
        item_count: row.try_get("item_count")?,
        last_sequence: row.try_get("last_sequence")?,
        created_at: row.try_get("created_at")?,
        started_at: row.try_get("started_at")?,
        finished_at: row.try_get("finished_at")?,
        parent_run_id: row.try_get("parent_run_id")?,
        depth,
        auto_feedback: row.try_get::<i64, _>("auto_feedback")? != 0,
    })
}

pub(crate) fn agent_team_role_profile_from_row(
    row: &SqliteRow,
) -> Result<AgentTeamRoleProfileRecord, CoreError> {
    let permission_policy = match row.try_get::<Option<String>, _>("permission_policy")? {
        Some(raw) if !raw.trim().is_empty() => {
            Some(decode_wire_enum::<AgentTeamPermissionPolicy>(&raw)?)
        }
        _ => None,
    };
    let prefer_heterogeneous = row
        .try_get::<Option<i64>, _>("prefer_heterogeneous")?
        .map(|flag| flag != 0);

    Ok(AgentTeamRoleProfileRecord {
        role_id: row.try_get("role_id")?,
        display_name: row.try_get("display_name")?,
        provider: row.try_get("provider")?,
        model: row.try_get("model")?,
        reasoning_effort: row.try_get("reasoning_effort")?,
        permission_policy,
        prefer_heterogeneous,
        system_prompt: row.try_get("system_prompt")?,
        updated_at: row.try_get("updated_at")?,
    })
}

fn agent_team_item_from_row(row: &SqliteRow) -> Result<AgentTeamRunItem, CoreError> {
    Ok(AgentTeamRunItem {
        run_id: row.try_get("run_id")?,
        sequence: row.try_get("sequence")?,
        kind: decode_wire_enum::<AgentTeamItemKind>(&row.try_get::<String, _>("kind")?)?,
        text: row.try_get("text")?,
        tool_name: row.try_get("tool_name")?,
        created_at: row.try_get("created_at")?,
    })
}

fn apply_agent_team_run_patch(run: &mut AgentTeamRunSummary, patch: &AgentTeamRunPatch) {
    if let Some(title) = &patch.title {
        run.title = title.clone();
    }
    if let Some(provider) = &patch.provider {
        run.provider = provider.clone();
    }
    if let Some(provider_session_id) = &patch.provider_session_id {
        run.provider_session_id = provider_session_id.clone();
    }
    if let Some(model) = &patch.model {
        run.model = model.clone();
    }
    if let Some(reasoning_effort) = &patch.reasoning_effort {
        run.reasoning_effort = reasoning_effort.clone();
    }
    if let Some(permission_policy) = patch.permission_policy {
        run.permission_policy = permission_policy;
    }
    if let Some(isolation_mode) = patch.isolation_mode {
        run.isolation_mode = isolation_mode;
    }
    if let Some(workspace_id) = &patch.workspace_id {
        run.workspace_id = workspace_id.clone();
    }
    if let Some(worktree_branch) = &patch.worktree_branch {
        run.worktree_branch = worktree_branch.clone();
    }
    if let Some(worktree_merge_state) = patch.worktree_merge_state {
        run.worktree_merge_state = worktree_merge_state;
    }
    if let Some(merge_conflict) = &patch.merge_conflict {
        run.merge_conflict = merge_conflict.clone();
    }
    if let Some(status) = patch.status {
        run.status = status;
    }
    if let Some(verdict) = patch.verdict {
        run.verdict = verdict;
    }
    if let Some(result_summary) = &patch.result_summary {
        run.result_summary = result_summary.clone();
    }
    if let Some(error_code) = &patch.error_code {
        run.error_code = error_code.clone();
    }
    if let Some(error_message) = &patch.error_message {
        run.error_message = error_message.clone();
    }
    if let Some(usage) = &patch.usage {
        run.usage = usage.clone();
    }
    if let Some(changed_files) = &patch.changed_files {
        run.changed_files = changed_files.clone();
    }
    if let Some(review_round) = patch.review_round {
        run.review_round = review_round;
    }
    if let Some(summarized_to_lead) = patch.summarized_to_lead {
        run.summarized_to_lead = summarized_to_lead;
    }
    if let Some(started_at) = patch.started_at {
        run.started_at = started_at;
    }
    if let Some(finished_at) = patch.finished_at {
        run.finished_at = finished_at;
    }
}

/// Persist a new Agent Team child run on a caller-provided connection.
pub(crate) async fn insert_agent_team_run_on(
    connection: &mut SqliteConnection,
    run: &AgentTeamRunSummary,
) -> Result<(), CoreError> {
    let merge_conflict_json = match &run.merge_conflict {
        Some(conflict) => Some(serde_json::to_string(conflict)?),
        None => None,
    };
    let task_packet_json = serde_json::to_string(&run.task_packet)?;
    let usage_json = match &run.usage {
        Some(usage) => Some(serde_json::to_string(usage)?),
        None => None,
    };
    let changed_files_json = serde_json::to_string(&run.changed_files)?;

    sqlx::query(
        "INSERT INTO proj_agent_team_runs \
         (run_id, parent_thread_id, parent_turn_id, trigger_source, role_id, title, provider, \
          provider_session_id, model, reasoning_effort, permission_policy, isolation_mode, \
          workspace_id, worktree_branch, worktree_merge_state, merge_conflict_json, \
          task_packet_json, status, verdict, result_summary, error_code, error_message, \
          usage_json, changed_files_json, review_round, summarized_to_lead, item_count, \
          last_sequence, created_at, started_at, finished_at, parent_run_id, depth, auto_feedback) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&run.run_id)
    .bind(&run.parent_thread_id)
    .bind(run.parent_turn_id.as_deref())
    .bind(run.trigger_source.as_str())
    .bind(run.role_id.as_deref())
    .bind(&run.title)
    .bind(&run.provider)
    .bind(run.provider_session_id.as_deref())
    .bind(&run.model)
    .bind(run.reasoning_effort.as_deref())
    .bind(run.permission_policy.as_str())
    .bind(run.isolation_mode.as_str())
    .bind(&run.workspace_id)
    .bind(run.worktree_branch.as_deref())
    .bind(run.worktree_merge_state.as_str())
    .bind(merge_conflict_json.as_deref())
    .bind(&task_packet_json)
    .bind(run.status.as_str())
    .bind(run.verdict.map(|verdict| verdict.as_str()))
    .bind(run.result_summary.as_deref())
    .bind(run.error_code.as_deref())
    .bind(run.error_message.as_deref())
    .bind(usage_json.as_deref())
    .bind(&changed_files_json)
    .bind(i64::from(run.review_round))
    .bind(i64::from(run.summarized_to_lead))
    .bind(run.item_count)
    .bind(run.last_sequence)
    .bind(run.created_at)
    .bind(run.started_at)
    .bind(run.finished_at)
    .bind(run.parent_run_id.as_deref())
    .bind(i64::from(run.depth))
    .bind(i64::from(run.auto_feedback))
    .execute(&mut *connection)
    .await?;
    Ok(())
}

/// Append one ordered trace item on a caller-provided connection without committing.
pub(crate) async fn insert_agent_team_item_on(
    connection: &mut SqliteConnection,
    run_id: &str,
    kind: AgentTeamItemKind,
    text: &str,
    tool_name: Option<&str>,
    created_at: i64,
) -> Result<AgentTeamRunItem, CoreError> {
    let last_sequence: Option<i64> =
        sqlx::query_scalar("SELECT last_sequence FROM proj_agent_team_runs WHERE run_id = ?")
            .bind(run_id)
            .fetch_optional(&mut *connection)
            .await?;
    let Some(last_sequence) = last_sequence else {
        return Err(CoreError::NotFound);
    };
    let next_sequence = last_sequence.saturating_add(1);
    sqlx::query(
        "INSERT INTO proj_agent_team_items \
         (run_id, sequence, kind, text, tool_name, created_at) \
         VALUES (?, ?, ?, ?, ?, ?)",
    )
    .bind(run_id)
    .bind(next_sequence)
    .bind(kind.as_str())
    .bind(text)
    .bind(tool_name)
    .bind(created_at)
    .execute(&mut *connection)
    .await?;
    sqlx::query(
        "UPDATE proj_agent_team_runs SET item_count = item_count + 1, last_sequence = ? \
         WHERE run_id = ?",
    )
    .bind(next_sequence)
    .bind(run_id)
    .execute(&mut *connection)
    .await?;
    Ok(AgentTeamRunItem {
        run_id: run_id.to_owned(),
        sequence: next_sequence,
        kind,
        text: text.to_owned(),
        tool_name: tool_name.map(str::to_owned),
        created_at,
    })
}
