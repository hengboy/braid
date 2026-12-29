//! Persistence for Agent Team agent profiles, workers, structured worker turns, legacy trace
//! items, playbook runs and the global team policy.
//!
//! All reads execute on the read-only pool with progress-handler deadlines and all mutations execute
//! on the single serial write pool.

use braid_protocol::agent_team::{
    AgentTeamAgentUpsertInput, AgentTeamIsolationMode, AgentTeamPermissionPolicy,
    AgentTeamPlaybookRun, AgentTeamPlaybookRunStatus, AgentTeamPlaybookStageState, AgentTeamPolicy,
    AgentTeamToolExecutionSummary, AgentTeamTriggerSource, AgentTeamVerdict,
    AgentTeamVerificationResult, AgentTeamWorkerDecision, AgentTeamWorkerDecisionStatus,
    AgentTeamWorkerEvent, AgentTeamWorkerEventKind, AgentTeamWorkerItem, AgentTeamWorkerItemKind,
    AgentTeamWorkerStatus, AgentTeamWorkerSummary, AgentTeamWorkerTurn,
    AgentTeamWorktreeMergeState,
};
use braid_protocol::domain::{
    MergeConflict, ToolCallProgress, ToolFileChange, TurnItem, TurnStatus, TurnUsage, UserMessage,
};
use sqlx::sqlite::SqliteRow;
use sqlx::{AssertSqlSafe, Row, SqliteConnection};

use super::{Storage, decode_wire_enum};
use crate::error::CoreError;

/// Selected columns of `agent_team_agent_profiles`, matching
/// [`agent_team_agent_profile_from_row`].
pub(crate) const AGENT_TEAM_AGENT_PROFILE_COLUMNS: &str = "agent_id, display_name, provider, \
     model, reasoning_effort, permission_policy, prefer_heterogeneous, system_prompt, \
     can_delegate, max_child_depth, updated_at";

/// Selected columns of `agent_team_policy`, matching [`agent_team_policy_from_row`].
pub(crate) const AGENT_TEAM_POLICY_COLUMNS: &str =
    "max_concurrency, auto_merge_if_clean, review_rounds_limit, auto_feedback_to_lead, updated_at";

const BUILTIN_AGENT_IDS: [&str; 4] = ["scout", "implementer", "reviewer", "orchestrator"];

/// Derives the 8-character short id from the random suffix of a worker id.
///
/// UUIDv7 begins with a millisecond timestamp prefix, so two workers created at
/// the same instant share their leading characters. Stripping hyphens and
/// keeping the final eight lowercase hex characters keeps short ids distinct.
pub fn short_id_from_worker_id(worker_id: &str) -> String {
    let compact: Vec<char> = worker_id.chars().filter(|ch| *ch != '-').collect();
    let start = compact.len().saturating_sub(8);
    compact[start..]
        .iter()
        .collect::<String>()
        .to_ascii_lowercase()
}

/// Generate a fresh 128-bit random nonce used to attribute Worker MCP tool calls.
pub fn generate_agent_team_worker_nonce() -> String {
    use rand::RngCore;
    let mut bytes = [0u8; 16];
    rand::rng().fill_bytes(&mut bytes);
    hex::encode(bytes)
}

pub(crate) fn resolved_worker_short_id(worker: &AgentTeamWorkerSummary) -> String {
    let short_id = worker.short_id.trim();
    if short_id.is_empty() {
        short_id_from_worker_id(&worker.worker_id)
    } else {
        short_id.to_owned()
    }
}

/// Selected columns of `proj_agent_team_workers`, matching [`agent_team_worker_from_row`].
pub(crate) const AGENT_TEAM_WORKER_COLUMNS: &str = "worker_id, short_id, parent_thread_id, \
     parent_turn_id, trigger_source, agent_id, title, provider, provider_session_id, model, \
     reasoning_effort, permission_policy, isolation_mode, workspace_id, worktree_branch, \
     worktree_merge_state, merge_conflict_json, task_packet_json, status, verdict, reported_verdict, result_summary, \
     error_code, error_message, usage_json, total_usage_json, changed_files_json, \
     verification_results_json, routing_note, review_round, summarized_to_lead, consumed_by_wait, \
     item_count, turn_count, last_sequence, created_at, started_at, finished_at, \
     parent_worker_id, depth, auto_feedback, playbook_run_id, tool_execution_json, \
     direction, stage_id, latest_progress, latest_progress_percent, progress_updated_at, \
     (SELECT d.decision_id FROM proj_agent_team_worker_decisions d \
      WHERE d.worker_id = proj_agent_team_workers.worker_id AND d.status = 'pending' \
      ORDER BY d.created_at DESC, d.decision_id DESC LIMIT 1) AS pending_decision_id, \
     (SELECT d.question FROM proj_agent_team_worker_decisions d \
      WHERE d.worker_id = proj_agent_team_workers.worker_id AND d.status = 'pending' \
      ORDER BY d.created_at DESC, d.decision_id DESC LIMIT 1) AS pending_decision_question, \
     (SELECT d.options_json FROM proj_agent_team_worker_decisions d \
      WHERE d.worker_id = proj_agent_team_workers.worker_id AND d.status = 'pending' \
      ORDER BY d.created_at DESC, d.decision_id DESC LIMIT 1) AS pending_decision_options_json, \
     (SELECT d.recommended_option FROM proj_agent_team_worker_decisions d \
      WHERE d.worker_id = proj_agent_team_workers.worker_id AND d.status = 'pending' \
      ORDER BY d.created_at DESC, d.decision_id DESC LIMIT 1) AS pending_decision_recommended_option, \
     (SELECT d.impact FROM proj_agent_team_worker_decisions d \
      WHERE d.worker_id = proj_agent_team_workers.worker_id AND d.status = 'pending' \
      ORDER BY d.created_at DESC, d.decision_id DESC LIMIT 1) AS pending_decision_impact, \
     (SELECT d.turn_ordinal FROM proj_agent_team_worker_decisions d \
      WHERE d.worker_id = proj_agent_team_workers.worker_id AND d.status = 'pending' \
      ORDER BY d.created_at DESC, d.decision_id DESC LIMIT 1) AS pending_decision_turn_ordinal, \
     (SELECT d.created_at FROM proj_agent_team_worker_decisions d \
      WHERE d.worker_id = proj_agent_team_workers.worker_id AND d.status = 'pending' \
      ORDER BY d.created_at DESC, d.decision_id DESC LIMIT 1) AS pending_decision_created_at";

/// Selected columns of `proj_agent_team_worker_decisions`, matching
/// [`agent_team_worker_decision_from_row`].
pub(crate) const AGENT_TEAM_WORKER_DECISION_COLUMNS: &str = "decision_id, worker_id, parent_thread_id, \
     turn_ordinal, question, options_json, recommended_option, impact, status, answer_text, \
     answered_by, created_at, resolved_at";

/// Selected columns of `proj_agent_team_worker_events`, matching
/// [`agent_team_worker_event_from_row`].
pub(crate) const AGENT_TEAM_WORKER_EVENT_COLUMNS: &str = "event_id, worker_id, parent_thread_id, kind, \
     summary, percent, payload_json, created_at";

/// Selected columns of `proj_agent_team_items`, matching [`agent_team_worker_item_from_row`].
const AGENT_TEAM_WORKER_ITEM_COLUMNS: &str =
    "worker_id, sequence, kind, text, tool_name, created_at";

/// Selected columns of `proj_agent_team_worker_turns`, matching
/// [`agent_team_worker_turn_from_row`].
pub(crate) const AGENT_TEAM_WORKER_TURN_COLUMNS: &str = "turn_id, worker_id, ordinal, status, \
     user_message_json, items_json, tool_calls_json, usage_json, assistant_message, \
     reasoning_summary, error_code, error_message, auth_required, created_at, started_at, \
     finished_at, first_token_at";

/// Selected columns of `proj_agent_team_playbook_runs`, matching
/// [`agent_team_playbook_run_from_row`].
pub(crate) const AGENT_TEAM_PLAYBOOK_RUN_COLUMNS: &str = "playbook_run_id, thread_id, \
     playbook_id, status, current_stage_index, stages_json, review_round, review_rounds_limit, \
     started_at, updated_at, completed_at";

/// Sparse persisted override row for one global Agent Team agent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentTeamAgentProfileRecord {
    pub agent_id: String,
    pub display_name: Option<String>,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub reasoning_effort: Option<String>,
    pub permission_policy: Option<AgentTeamPermissionPolicy>,
    pub prefer_heterogeneous: Option<bool>,
    pub system_prompt: Option<String>,
    pub can_delegate: Option<bool>,
    pub max_child_depth: Option<u32>,
    pub updated_at: i64,
}

/// Individual sparse override column that may be reset on one Agent Team agent row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AgentTeamAgentProfileField {
    DisplayName,
    Provider,
    Model,
    ReasoningEffort,
    PermissionPolicy,
    PreferHeterogeneous,
    SystemPrompt,
    CanDelegate,
    MaxChildDepth,
}

/// Partial update payload applied atomically to one persisted Agent Team worker.
///
/// Outer `None` leaves the stored column unchanged; inner `None` on a nullable field clears it to
/// SQL `NULL`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AgentTeamWorkerPatch {
    pub agent_id: Option<Option<String>>,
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
    pub status: Option<AgentTeamWorkerStatus>,
    pub verdict: Option<Option<AgentTeamVerdict>>,
    pub reported_verdict: Option<Option<AgentTeamVerdict>>,
    pub result_summary: Option<Option<String>>,
    pub error_code: Option<Option<String>>,
    pub error_message: Option<Option<String>>,
    pub usage: Option<Option<TurnUsage>>,
    pub total_usage: Option<Option<TurnUsage>>,
    pub changed_files: Option<Vec<ToolFileChange>>,
    pub verification_results: Option<Vec<AgentTeamVerificationResult>>,
    pub tool_execution: Option<AgentTeamToolExecutionSummary>,
    pub routing_note: Option<Option<String>>,
    pub review_round: Option<u32>,
    pub summarized_to_lead: Option<bool>,
    pub consumed_by_wait: Option<bool>,
    pub started_at: Option<Option<i64>>,
    pub finished_at: Option<Option<i64>>,
    pub playbook_run_id: Option<Option<String>>,
    pub direction: Option<Option<String>>,
    pub stage_id: Option<Option<String>>,
    pub latest_progress: Option<Option<String>>,
    pub latest_progress_percent: Option<Option<u8>>,
    pub progress_updated_at: Option<Option<i64>>,
}

impl Storage {
    /// List sparse global Agent Team agent profile overrides ordered by agent identifier.
    pub async fn list_agent_team_agent_profiles(
        &self,
    ) -> Result<Vec<AgentTeamAgentProfileRecord>, CoreError> {
        let sql = format!(
            "SELECT {AGENT_TEAM_AGENT_PROFILE_COLUMNS} FROM agent_team_agent_profiles \
             ORDER BY agent_id"
        );
        let rows = self.fetch_all_read(sqlx::query(AssertSqlSafe(sql))).await?;
        rows.iter().map(agent_team_agent_profile_from_row).collect()
    }

    /// Insert or sparsely update one global Agent Team agent profile.
    ///
    /// Unspecified (`None`) override fields preserve previously stored values for an existing row;
    /// use [`Storage::reset_agent_team_agent_field_or_row`] to clear individual fields back to
    /// `NULL`.
    pub async fn upsert_agent_team_agent_profile(
        &self,
        input: &AgentTeamAgentUpsertInput,
        updated_at: i64,
    ) -> Result<AgentTeamAgentProfileRecord, CoreError> {
        let agent_id = input.agent_id.trim();
        if agent_id.is_empty() {
            return Err(CoreError::InvalidInput(
                "agent_team agent_id must not be empty".to_owned(),
            ));
        }
        let builtin = BUILTIN_AGENT_IDS.contains(&agent_id);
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
            "INSERT INTO agent_team_agent_profiles \
             (agent_id, display_name, provider, model, reasoning_effort, \
              permission_policy, prefer_heterogeneous, system_prompt, updated_at) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?) \
             ON CONFLICT(agent_id) DO UPDATE SET \
             display_name = COALESCE(excluded.display_name, agent_team_agent_profiles.display_name), \
             provider = COALESCE(excluded.provider, agent_team_agent_profiles.provider), \
             model = COALESCE(excluded.model, agent_team_agent_profiles.model), \
             reasoning_effort = COALESCE(excluded.reasoning_effort, agent_team_agent_profiles.reasoning_effort), \
             permission_policy = COALESCE(excluded.permission_policy, agent_team_agent_profiles.permission_policy), \
             prefer_heterogeneous = COALESCE(excluded.prefer_heterogeneous, agent_team_agent_profiles.prefer_heterogeneous), \
             system_prompt = COALESCE(excluded.system_prompt, agent_team_agent_profiles.system_prompt), \
             updated_at = excluded.updated_at",
        )
        .bind(agent_id)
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
            "SELECT {AGENT_TEAM_AGENT_PROFILE_COLUMNS} FROM agent_team_agent_profiles \
             WHERE agent_id = ?"
        );
        let row = sqlx::query(AssertSqlSafe(select_sql))
            .bind(agent_id)
            .fetch_one(&mut *transaction)
            .await?;
        let record = agent_team_agent_profile_from_row(&row)?;
        transaction.commit().await?;
        Ok(record)
    }

    /// Delete one global Agent Team agent profile row, returning whether a row was removed.
    pub async fn delete_agent_team_agent_profile(&self, agent_id: &str) -> Result<bool, CoreError> {
        crate::metrics::global().record_persist_tx();
        let affected = sqlx::query("DELETE FROM agent_team_agent_profiles WHERE agent_id = ?")
            .bind(agent_id.trim())
            .execute(&self.write_pool)
            .await?
            .rows_affected();
        Ok(affected > 0)
    }

    /// Reset either one sparse field of an agent row, one complete agent row, or every built-in
    /// agent row.
    ///
    /// When resetting an individual field leaves every sparse override column `NULL`, the empty
    /// row is automatically deleted.
    pub async fn reset_agent_team_agent_field_or_row(
        &self,
        agent_id: Option<&str>,
        field: Option<AgentTeamAgentProfileField>,
        updated_at: i64,
    ) -> Result<u64, CoreError> {
        let mut transaction = self.begin_write().await?;

        let affected = match (agent_id, field) {
            (None, _) => sqlx::query(
                "DELETE FROM agent_team_agent_profiles \
                 WHERE agent_id IN (?, ?, ?, ?)",
            )
            .bind(BUILTIN_AGENT_IDS[0])
            .bind(BUILTIN_AGENT_IDS[1])
            .bind(BUILTIN_AGENT_IDS[2])
            .bind(BUILTIN_AGENT_IDS[3])
            .execute(&mut *transaction)
            .await?
            .rows_affected(),
            (Some(agent_id), None) => {
                sqlx::query("DELETE FROM agent_team_agent_profiles WHERE agent_id = ?")
                    .bind(agent_id.trim())
                    .execute(&mut *transaction)
                    .await?
                    .rows_affected()
            }
            (Some(agent_id), Some(field)) => {
                let agent_id = agent_id.trim();
                let update_sql = match field {
                    AgentTeamAgentProfileField::DisplayName => {
                        "UPDATE agent_team_agent_profiles SET display_name = NULL, updated_at = ? \
                         WHERE agent_id = ?"
                    }
                    AgentTeamAgentProfileField::Provider => {
                        "UPDATE agent_team_agent_profiles SET provider = NULL, updated_at = ? \
                         WHERE agent_id = ?"
                    }
                    AgentTeamAgentProfileField::Model => {
                        "UPDATE agent_team_agent_profiles SET model = NULL, updated_at = ? \
                         WHERE agent_id = ?"
                    }
                    AgentTeamAgentProfileField::ReasoningEffort => {
                        "UPDATE agent_team_agent_profiles \
                         SET reasoning_effort = NULL, updated_at = ? \
                         WHERE agent_id = ?"
                    }
                    AgentTeamAgentProfileField::PermissionPolicy => {
                        "UPDATE agent_team_agent_profiles \
                         SET permission_policy = NULL, updated_at = ? \
                         WHERE agent_id = ?"
                    }
                    AgentTeamAgentProfileField::PreferHeterogeneous => {
                        "UPDATE agent_team_agent_profiles \
                         SET prefer_heterogeneous = NULL, updated_at = ? \
                         WHERE agent_id = ?"
                    }
                    AgentTeamAgentProfileField::SystemPrompt => {
                        "UPDATE agent_team_agent_profiles SET system_prompt = NULL, updated_at = ? \
                         WHERE agent_id = ?"
                    }
                    AgentTeamAgentProfileField::CanDelegate => {
                        "UPDATE agent_team_agent_profiles SET can_delegate = NULL, updated_at = ? \
                         WHERE agent_id = ?"
                    }
                    AgentTeamAgentProfileField::MaxChildDepth => {
                        "UPDATE agent_team_agent_profiles \
                         SET max_child_depth = NULL, updated_at = ? \
                         WHERE agent_id = ?"
                    }
                };
                let updated = sqlx::query(update_sql)
                    .bind(updated_at)
                    .bind(agent_id)
                    .execute(&mut *transaction)
                    .await?
                    .rows_affected();
                if updated > 0 {
                    sqlx::query(
                        "DELETE FROM agent_team_agent_profiles \
                         WHERE agent_id = ? \
                           AND display_name IS NULL \
                           AND provider IS NULL \
                           AND model IS NULL \
                           AND reasoning_effort IS NULL \
                           AND permission_policy IS NULL \
                           AND prefer_heterogeneous IS NULL \
                           AND system_prompt IS NULL \
                           AND can_delegate IS NULL \
                           AND max_child_depth IS NULL",
                    )
                    .bind(agent_id)
                    .execute(&mut *transaction)
                    .await?;
                }
                updated
            }
        };

        transaction.commit().await?;
        Ok(affected)
    }

    /// Persist a new Agent Team worker attached to a parent thread.
    pub async fn insert_agent_team_worker(
        &self,
        worker: &AgentTeamWorkerSummary,
    ) -> Result<(), CoreError> {
        crate::metrics::global().record_persist_tx();
        let mut connection = self.write_pool.acquire().await?;
        insert_agent_team_worker_on(&mut connection, worker).await
    }

    /// Look up one Agent Team worker by identifier.
    pub async fn get_agent_team_worker(
        &self,
        worker_id: &str,
    ) -> Result<Option<AgentTeamWorkerSummary>, CoreError> {
        let sql = format!(
            "SELECT {AGENT_TEAM_WORKER_COLUMNS} FROM proj_agent_team_workers WHERE worker_id = ?"
        );
        let rows = self
            .fetch_all_read(sqlx::query(AssertSqlSafe(sql)).bind(worker_id))
            .await?;
        rows.first().map(agent_team_worker_from_row).transpose()
    }

    /// List every Agent Team worker of one parent thread, oldest first.
    pub async fn list_agent_team_workers(
        &self,
        parent_thread_id: &str,
    ) -> Result<Vec<AgentTeamWorkerSummary>, CoreError> {
        let sql = format!(
            "SELECT {AGENT_TEAM_WORKER_COLUMNS} FROM proj_agent_team_workers \
             WHERE parent_thread_id = ? ORDER BY created_at ASC, worker_id ASC"
        );
        let rows = self
            .fetch_all_read(sqlx::query(AssertSqlSafe(sql)).bind(parent_thread_id))
            .await?;
        rows.iter().map(agent_team_worker_from_row).collect()
    }

    /// List every Agent Team worker across all parent threads, oldest first.
    pub async fn list_all_agent_team_workers(
        &self,
    ) -> Result<Vec<AgentTeamWorkerSummary>, CoreError> {
        let sql = format!(
            "SELECT {AGENT_TEAM_WORKER_COLUMNS} FROM proj_agent_team_workers \
             ORDER BY parent_thread_id ASC, created_at ASC, worker_id ASC"
        );
        let rows = self.fetch_all_read(sqlx::query(AssertSqlSafe(sql))).await?;
        rows.iter().map(agent_team_worker_from_row).collect()
    }

    /// List every direct child Agent Team worker spawned by one delegating worker, oldest first.
    pub async fn list_agent_team_child_workers(
        &self,
        parent_thread_id: &str,
        parent_worker_id: &str,
    ) -> Result<Vec<AgentTeamWorkerSummary>, CoreError> {
        let sql = format!(
            "SELECT {AGENT_TEAM_WORKER_COLUMNS} FROM proj_agent_team_workers \
             WHERE parent_thread_id = ? AND parent_worker_id = ? \
             ORDER BY created_at ASC, worker_id ASC"
        );
        let rows = self
            .fetch_all_read(
                sqlx::query(AssertSqlSafe(sql))
                    .bind(parent_thread_id)
                    .bind(parent_worker_id),
            )
            .await?;
        rows.iter().map(agent_team_worker_from_row).collect()
    }

    /// List currently active Agent Team workers of one parent thread, oldest first.
    pub async fn list_active_agent_team_workers(
        &self,
        parent_thread_id: &str,
    ) -> Result<Vec<AgentTeamWorkerSummary>, CoreError> {
        let sql = format!(
            "SELECT {AGENT_TEAM_WORKER_COLUMNS} FROM proj_agent_team_workers \
             WHERE parent_thread_id = ? \
               AND status IN ('preparing', 'running', 'waiting_approval') \
             ORDER BY created_at ASC, worker_id ASC"
        );
        let rows = self
            .fetch_all_read(sqlx::query(AssertSqlSafe(sql)).bind(parent_thread_id))
            .await?;
        rows.iter().map(agent_team_worker_from_row).collect()
    }

    /// List queued Agent Team workers of one parent thread in FIFO order.
    pub async fn list_queued_agent_team_workers(
        &self,
        parent_thread_id: &str,
    ) -> Result<Vec<AgentTeamWorkerSummary>, CoreError> {
        let sql = format!(
            "SELECT {AGENT_TEAM_WORKER_COLUMNS} FROM proj_agent_team_workers \
             WHERE parent_thread_id = ? AND status = 'queued' \
             ORDER BY created_at ASC, worker_id ASC"
        );
        let rows = self
            .fetch_all_read(sqlx::query(AssertSqlSafe(sql)).bind(parent_thread_id))
            .await?;
        rows.iter().map(agent_team_worker_from_row).collect()
    }

    /// Atomically apply a partial patch to one Agent Team worker and return the updated row.
    pub async fn update_agent_team_worker(
        &self,
        worker_id: &str,
        patch: &AgentTeamWorkerPatch,
    ) -> Result<Option<AgentTeamWorkerSummary>, CoreError> {
        let mut transaction = self.begin_write().await?;
        let select_sql = format!(
            "SELECT {AGENT_TEAM_WORKER_COLUMNS} FROM proj_agent_team_workers \
             WHERE worker_id = ?"
        );
        let Some(row) = sqlx::query(AssertSqlSafe(select_sql))
            .bind(worker_id)
            .fetch_optional(&mut *transaction)
            .await?
        else {
            transaction.commit().await?;
            return Ok(None);
        };
        let mut worker = agent_team_worker_from_row(&row)?;
        apply_agent_team_worker_patch(&mut worker, patch);

        let merge_conflict_json = match &worker.merge_conflict {
            Some(conflict) => Some(serde_json::to_string(conflict)?),
            None => None,
        };
        let usage_json = match &worker.usage {
            Some(usage) => Some(serde_json::to_string(usage)?),
            None => None,
        };
        let total_usage_json = match &worker.total_usage {
            Some(usage) => Some(serde_json::to_string(usage)?),
            None => None,
        };
        let changed_files_json = serde_json::to_string(&worker.changed_files)?;
        let verification_results_json = serde_json::to_string(&worker.verification_results)?;
        let tool_execution_json = serde_json::to_string(&worker.tool_execution)?;

        sqlx::query(
            "UPDATE proj_agent_team_workers SET \
             agent_id = ?, title = ?, provider = ?, provider_session_id = ?, model = ?, \
             reasoning_effort = ?, permission_policy = ?, isolation_mode = ?, workspace_id = ?, \
             worktree_branch = ?, worktree_merge_state = ?, merge_conflict_json = ?, status = ?, \
             verdict = ?, reported_verdict = ?, result_summary = ?, error_code = ?, error_message = ?, \
             usage_json = ?, \
             total_usage_json = ?, changed_files_json = ?, verification_results_json = ?, \
             tool_execution_json = ?, routing_note = ?, review_round = ?, summarized_to_lead = ?, \
             consumed_by_wait = ?, started_at = ?, finished_at = ?, playbook_run_id = ?, \
             direction = ?, stage_id = ?, latest_progress = ?, latest_progress_percent = ?, \
             progress_updated_at = ? \
             WHERE worker_id = ?",
        )
        .bind(worker.agent_id.as_deref())
        .bind(&worker.title)
        .bind(&worker.provider)
        .bind(worker.provider_session_id.as_deref())
        .bind(&worker.model)
        .bind(worker.reasoning_effort.as_deref())
        .bind(worker.permission_policy.as_str())
        .bind(worker.isolation_mode.as_str())
        .bind(&worker.workspace_id)
        .bind(worker.worktree_branch.as_deref())
        .bind(worker.worktree_merge_state.as_str())
        .bind(merge_conflict_json.as_deref())
        .bind(worker.status.as_str())
        .bind(worker.verdict.map(|verdict| verdict.as_str()))
        .bind(worker.reported_verdict.map(|verdict| verdict.as_str()))
        .bind(worker.result_summary.as_deref())
        .bind(worker.error_code.as_deref())
        .bind(worker.error_message.as_deref())
        .bind(usage_json.as_deref())
        .bind(total_usage_json.as_deref())
        .bind(&changed_files_json)
        .bind(&verification_results_json)
        .bind(&tool_execution_json)
        .bind(worker.routing_note.as_deref())
        .bind(i64::from(worker.review_round))
        .bind(i64::from(worker.summarized_to_lead))
        .bind(i64::from(worker.consumed_by_wait))
        .bind(worker.started_at)
        .bind(worker.finished_at)
        .bind(worker.playbook_run_id.as_deref())
        .bind(worker.direction.as_deref())
        .bind(worker.stage_id.as_deref())
        .bind(worker.latest_progress.as_deref())
        .bind(worker.latest_progress_percent.map(i64::from))
        .bind(worker.progress_updated_at)
        .bind(worker_id)
        .execute(&mut *transaction)
        .await?;

        transaction.commit().await?;
        Ok(Some(worker))
    }

    /// Mark one worker result as consumed by an `agent_team_wait` caller.
    pub async fn mark_agent_team_worker_consumed_by_wait(
        &self,
        worker_id: &str,
    ) -> Result<Option<AgentTeamWorkerSummary>, CoreError> {
        self.update_agent_team_worker(
            worker_id,
            &AgentTeamWorkerPatch {
                consumed_by_wait: Some(true),
                ..AgentTeamWorkerPatch::default()
            },
        )
        .await
    }

    /// Append one ordered legacy trace item to an Agent Team worker and atomically advance its
    /// `item_count` and `last_sequence` counters in the same transaction.
    pub async fn append_agent_team_worker_item(
        &self,
        worker_id: &str,
        kind: AgentTeamWorkerItemKind,
        text: &str,
        tool_name: Option<&str>,
        created_at: i64,
    ) -> Result<AgentTeamWorkerItem, CoreError> {
        let mut transaction = self.begin_write().await?;
        let item = insert_agent_team_worker_item_on(
            &mut transaction,
            worker_id,
            kind,
            text,
            tool_name,
            created_at,
        )
        .await?;
        transaction.commit().await?;
        Ok(item)
    }

    /// Read one page of legacy trace items for an Agent Team worker strictly after
    /// `after_sequence`.
    ///
    /// Returns `(items, has_more)` ordered by ascending `sequence`.
    pub async fn list_agent_team_worker_items(
        &self,
        worker_id: &str,
        after_sequence: i64,
        limit: u32,
    ) -> Result<(Vec<AgentTeamWorkerItem>, bool), CoreError> {
        let fetch_limit = i64::from(limit).saturating_add(1);
        let sql = format!(
            "SELECT {AGENT_TEAM_WORKER_ITEM_COLUMNS} FROM proj_agent_team_items \
             WHERE worker_id = ? AND sequence > ? ORDER BY sequence ASC LIMIT ?"
        );
        let rows = self
            .fetch_all_read(
                sqlx::query(AssertSqlSafe(sql))
                    .bind(worker_id)
                    .bind(after_sequence)
                    .bind(fetch_limit),
            )
            .await?;
        let page_size = limit as usize;
        let has_more = rows.len() > page_size;
        let items = rows
            .iter()
            .take(page_size)
            .map(agent_team_worker_item_from_row)
            .collect::<Result<Vec<_>, _>>()?;
        Ok((items, has_more))
    }

    /// Insert a new structured worker turn, rejecting a duplicate turn identifier.
    ///
    /// Follow-up turns use distinct turn identifiers so earlier turns stay untouched.
    pub async fn insert_agent_team_worker_turn(
        &self,
        turn: &AgentTeamWorkerTurn,
    ) -> Result<AgentTeamWorkerTurn, CoreError> {
        let mut transaction = self.begin_write().await?;
        let persisted = write_agent_team_worker_turn_on(&mut transaction, turn, false).await?;
        transaction.commit().await?;
        Ok(persisted)
    }

    /// Insert a new structured worker turn or update an existing row with the same turn_id.
    pub async fn upsert_agent_team_worker_turn(
        &self,
        turn: &AgentTeamWorkerTurn,
    ) -> Result<AgentTeamWorkerTurn, CoreError> {
        let mut transaction = self.begin_write().await?;
        let persisted = write_agent_team_worker_turn_on(&mut transaction, turn, true).await?;
        transaction.commit().await?;
        Ok(persisted)
    }

    /// Update an existing structured worker turn, returning `None` when it does not exist.
    pub async fn update_agent_team_worker_turn(
        &self,
        turn: &AgentTeamWorkerTurn,
    ) -> Result<Option<AgentTeamWorkerTurn>, CoreError> {
        let mut transaction = self.begin_write().await?;
        let existing: Option<String> = sqlx::query_scalar(
            "SELECT worker_id FROM proj_agent_team_worker_turns WHERE turn_id = ?",
        )
        .bind(&turn.turn_id)
        .fetch_optional(&mut *transaction)
        .await?;
        let Some(existing_worker_id) = existing else {
            transaction.commit().await?;
            return Ok(None);
        };
        if existing_worker_id != turn.worker_id {
            return Err(CoreError::InvalidInput(format!(
                "worker turn `{}` belongs to worker `{existing_worker_id}`",
                turn.turn_id
            )));
        }
        let persisted = write_agent_team_worker_turn_on(&mut transaction, turn, true).await?;
        transaction.commit().await?;
        Ok(Some(persisted))
    }

    /// Look up one structured worker turn by worker and turn identifier.
    pub async fn get_agent_team_worker_turn(
        &self,
        worker_id: &str,
        turn_id: &str,
    ) -> Result<Option<AgentTeamWorkerTurn>, CoreError> {
        let sql = format!(
            "SELECT {AGENT_TEAM_WORKER_TURN_COLUMNS} FROM proj_agent_team_worker_turns \
             WHERE worker_id = ? AND turn_id = ?"
        );
        let rows = self
            .fetch_all_read(
                sqlx::query(AssertSqlSafe(sql))
                    .bind(worker_id)
                    .bind(turn_id),
            )
            .await?;
        rows.first()
            .map(agent_team_worker_turn_from_row)
            .transpose()
    }

    /// List every structured turn of one Agent Team worker in ordinal order.
    pub async fn list_agent_team_worker_turns(
        &self,
        worker_id: &str,
    ) -> Result<Vec<AgentTeamWorkerTurn>, CoreError> {
        let sql = format!(
            "SELECT {AGENT_TEAM_WORKER_TURN_COLUMNS} FROM proj_agent_team_worker_turns \
             WHERE worker_id = ? ORDER BY ordinal ASC, created_at ASC, turn_id ASC"
        );
        let rows = self
            .fetch_all_read(sqlx::query(AssertSqlSafe(sql)).bind(worker_id))
            .await?;
        rows.iter().map(agent_team_worker_turn_from_row).collect()
    }

    /// Persist a new Agent Team playbook run attached to a thread.
    pub async fn insert_agent_team_playbook_run(
        &self,
        run: &AgentTeamPlaybookRun,
    ) -> Result<(), CoreError> {
        crate::metrics::global().record_persist_tx();
        let mut connection = self.write_pool.acquire().await?;
        insert_agent_team_playbook_run_on(&mut connection, run).await
    }

    /// Look up one Agent Team playbook run by identifier.
    pub async fn get_agent_team_playbook_run(
        &self,
        playbook_run_id: &str,
    ) -> Result<Option<AgentTeamPlaybookRun>, CoreError> {
        let sql = format!(
            "SELECT {AGENT_TEAM_PLAYBOOK_RUN_COLUMNS} FROM proj_agent_team_playbook_runs \
             WHERE playbook_run_id = ?"
        );
        let rows = self
            .fetch_all_read(sqlx::query(AssertSqlSafe(sql)).bind(playbook_run_id))
            .await?;
        rows.first()
            .map(agent_team_playbook_run_from_row)
            .transpose()
    }

    /// List every Agent Team playbook run attached to one thread, oldest first.
    pub async fn list_agent_team_playbook_runs(
        &self,
        thread_id: &str,
    ) -> Result<Vec<AgentTeamPlaybookRun>, CoreError> {
        let sql = format!(
            "SELECT {AGENT_TEAM_PLAYBOOK_RUN_COLUMNS} FROM proj_agent_team_playbook_runs \
             WHERE thread_id = ? ORDER BY started_at ASC, playbook_run_id ASC"
        );
        let rows = self
            .fetch_all_read(sqlx::query(AssertSqlSafe(sql)).bind(thread_id))
            .await?;
        rows.iter().map(agent_team_playbook_run_from_row).collect()
    }

    /// Replace the mutable state of one persisted Agent Team playbook run.
    pub async fn update_agent_team_playbook_run(
        &self,
        run: &AgentTeamPlaybookRun,
    ) -> Result<Option<AgentTeamPlaybookRun>, CoreError> {
        let mut transaction = self.begin_write().await?;
        let updated = update_agent_team_playbook_run_on(&mut transaction, run).await?;
        transaction.commit().await?;
        Ok(updated)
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

    /// Read the secret nonce stamped onto one Agent Team worker, if any.
    pub async fn get_agent_team_worker_nonce(
        &self,
        worker_id: &str,
    ) -> Result<Option<String>, CoreError> {
        let rows = self
            .fetch_all_read(
                sqlx::query("SELECT worker_nonce FROM proj_agent_team_workers WHERE worker_id = ?")
                    .bind(worker_id),
            )
            .await?;
        let row = rows.first().ok_or(CoreError::NotFound)?;
        Ok(row.try_get("worker_nonce")?)
    }

    /// Persist or clear the secret nonce of one Agent Team worker.
    pub async fn set_agent_team_worker_nonce(
        &self,
        worker_id: &str,
        nonce: Option<&str>,
    ) -> Result<(), CoreError> {
        crate::metrics::global().record_persist_tx();
        let affected =
            sqlx::query("UPDATE proj_agent_team_workers SET worker_nonce = ? WHERE worker_id = ?")
                .bind(nonce)
                .bind(worker_id)
                .execute(&self.write_pool)
                .await?
                .rows_affected();
        if affected == 0 {
            return Err(CoreError::NotFound);
        }
        Ok(())
    }

    /// Return the worker's existing nonce, generating and persisting one when it is missing.
    pub async fn ensure_agent_team_worker_nonce(
        &self,
        worker_id: &str,
    ) -> Result<String, CoreError> {
        if let Some(existing) = self.get_agent_team_worker_nonce(worker_id).await?
            && !existing.trim().is_empty()
        {
            return Ok(existing);
        }
        let nonce = generate_agent_team_worker_nonce();
        self.set_agent_team_worker_nonce(worker_id, Some(&nonce))
            .await?;
        Ok(nonce)
    }

    /// Look up one Agent Team worker by its secret communication nonce.
    pub async fn find_agent_team_worker_by_nonce(
        &self,
        worker_nonce: &str,
    ) -> Result<Option<AgentTeamWorkerSummary>, CoreError> {
        let worker_nonce = worker_nonce.trim();
        if worker_nonce.is_empty() {
            return Ok(None);
        }
        let sql = format!(
            "SELECT {AGENT_TEAM_WORKER_COLUMNS} FROM proj_agent_team_workers \
             WHERE worker_nonce = ? LIMIT 1"
        );
        let rows = self
            .fetch_all_read(sqlx::query(AssertSqlSafe(sql)).bind(worker_nonce))
            .await?;
        rows.first().map(agent_team_worker_from_row).transpose()
    }

    /// Persist a new escalation decision requested by one Agent Team worker.
    pub async fn insert_agent_team_worker_decision(
        &self,
        decision: &AgentTeamWorkerDecision,
    ) -> Result<AgentTeamWorkerDecision, CoreError> {
        let mut transaction = self.begin_write().await?;
        let worker_exists: Option<i64> =
            sqlx::query_scalar("SELECT 1 FROM proj_agent_team_workers WHERE worker_id = ?")
                .bind(&decision.worker_id)
                .fetch_optional(&mut *transaction)
                .await?;
        if worker_exists.is_none() {
            return Err(CoreError::NotFound);
        }
        let existing: Option<String> = sqlx::query_scalar(
            "SELECT decision_id FROM proj_agent_team_worker_decisions WHERE decision_id = ?",
        )
        .bind(&decision.decision_id)
        .fetch_optional(&mut *transaction)
        .await?;
        if existing.is_some() {
            return Err(CoreError::InvalidState(format!(
                "worker decision `{}` already exists",
                decision.decision_id
            )));
        }
        let options_json = serde_json::to_string(&decision.options)?;
        sqlx::query(
            "INSERT INTO proj_agent_team_worker_decisions \
             (decision_id, worker_id, parent_thread_id, turn_ordinal, question, options_json, \
              recommended_option, impact, status, answer_text, answered_by, created_at, resolved_at) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&decision.decision_id)
        .bind(&decision.worker_id)
        .bind(&decision.parent_thread_id)
        .bind(decision.turn_ordinal)
        .bind(&decision.question)
        .bind(&options_json)
        .bind(decision.recommended_option.as_deref())
        .bind(decision.impact.as_deref())
        .bind(decision.status.as_str())
        .bind(decision.answer_text.as_deref())
        .bind(decision.answered_by.as_deref())
        .bind(decision.created_at)
        .bind(decision.resolved_at)
        .execute(&mut *transaction)
        .await?;
        let sql = format!(
            "SELECT {AGENT_TEAM_WORKER_DECISION_COLUMNS} FROM proj_agent_team_worker_decisions \
             WHERE decision_id = ?"
        );
        let row = sqlx::query(AssertSqlSafe(sql))
            .bind(&decision.decision_id)
            .fetch_one(&mut *transaction)
            .await?;
        let persisted = agent_team_worker_decision_from_row(&row)?;
        transaction.commit().await?;
        Ok(persisted)
    }

    /// Look up one Agent Team worker decision by identifier.
    pub async fn get_agent_team_worker_decision(
        &self,
        decision_id: &str,
    ) -> Result<Option<AgentTeamWorkerDecision>, CoreError> {
        let sql = format!(
            "SELECT {AGENT_TEAM_WORKER_DECISION_COLUMNS} FROM proj_agent_team_worker_decisions \
             WHERE decision_id = ?"
        );
        let rows = self
            .fetch_all_read(sqlx::query(AssertSqlSafe(sql)).bind(decision_id))
            .await?;
        rows.first()
            .map(agent_team_worker_decision_from_row)
            .transpose()
    }

    /// List every decision of one Agent Team worker, oldest first.
    pub async fn list_agent_team_worker_decisions(
        &self,
        worker_id: &str,
    ) -> Result<Vec<AgentTeamWorkerDecision>, CoreError> {
        let sql = format!(
            "SELECT {AGENT_TEAM_WORKER_DECISION_COLUMNS} FROM proj_agent_team_worker_decisions \
             WHERE worker_id = ? ORDER BY created_at ASC, decision_id ASC"
        );
        let rows = self
            .fetch_all_read(sqlx::query(AssertSqlSafe(sql)).bind(worker_id))
            .await?;
        rows.iter()
            .map(agent_team_worker_decision_from_row)
            .collect()
    }

    /// List every decision requested by any Agent Team worker of one parent thread, oldest first.
    pub async fn list_agent_team_thread_worker_decisions(
        &self,
        parent_thread_id: &str,
    ) -> Result<Vec<AgentTeamWorkerDecision>, CoreError> {
        let sql = format!(
            "SELECT {AGENT_TEAM_WORKER_DECISION_COLUMNS} FROM proj_agent_team_worker_decisions \
             WHERE parent_thread_id = ? ORDER BY created_at ASC, decision_id ASC"
        );
        let rows = self
            .fetch_all_read(sqlx::query(AssertSqlSafe(sql)).bind(parent_thread_id))
            .await?;
        rows.iter()
            .map(agent_team_worker_decision_from_row)
            .collect()
    }

    /// List only still-pending decisions of one Agent Team worker, oldest first.
    pub async fn list_agent_team_pending_worker_decisions(
        &self,
        worker_id: &str,
    ) -> Result<Vec<AgentTeamWorkerDecision>, CoreError> {
        let sql = format!(
            "SELECT {AGENT_TEAM_WORKER_DECISION_COLUMNS} FROM proj_agent_team_worker_decisions \
             WHERE worker_id = ? AND status = 'pending' \
             ORDER BY created_at ASC, decision_id ASC"
        );
        let rows = self
            .fetch_all_read(sqlx::query(AssertSqlSafe(sql)).bind(worker_id))
            .await?;
        rows.iter()
            .map(agent_team_worker_decision_from_row)
            .collect()
    }

    /// Resolve one Agent Team worker decision, returning `None` when the decision is missing.
    pub async fn resolve_agent_team_worker_decision(
        &self,
        decision_id: &str,
        status: AgentTeamWorkerDecisionStatus,
        answer_text: Option<&str>,
        answered_by: Option<&str>,
        resolved_at: i64,
    ) -> Result<Option<AgentTeamWorkerDecision>, CoreError> {
        let mut transaction = self.begin_write().await?;
        let affected = sqlx::query(
            "UPDATE proj_agent_team_worker_decisions \
             SET status = ?, answer_text = ?, answered_by = ?, resolved_at = ? \
             WHERE decision_id = ?",
        )
        .bind(status.as_str())
        .bind(answer_text)
        .bind(answered_by)
        .bind(resolved_at)
        .bind(decision_id)
        .execute(&mut *transaction)
        .await?
        .rows_affected();
        if affected == 0 {
            transaction.commit().await?;
            return Ok(None);
        }
        let sql = format!(
            "SELECT {AGENT_TEAM_WORKER_DECISION_COLUMNS} FROM proj_agent_team_worker_decisions \
             WHERE decision_id = ?"
        );
        let row = sqlx::query(AssertSqlSafe(sql))
            .bind(decision_id)
            .fetch_optional(&mut *transaction)
            .await?;
        let resolved = row
            .as_ref()
            .map(agent_team_worker_decision_from_row)
            .transpose()?;
        transaction.commit().await?;
        Ok(resolved)
    }

    /// Persist a new progress, decision or leader-reply event for one Agent Team worker.
    pub async fn insert_agent_team_worker_event(
        &self,
        event: &AgentTeamWorkerEvent,
    ) -> Result<AgentTeamWorkerEvent, CoreError> {
        let mut transaction = self.begin_write().await?;
        let worker_exists: Option<i64> =
            sqlx::query_scalar("SELECT 1 FROM proj_agent_team_workers WHERE worker_id = ?")
                .bind(&event.worker_id)
                .fetch_optional(&mut *transaction)
                .await?;
        if worker_exists.is_none() {
            return Err(CoreError::NotFound);
        }
        let existing: Option<String> = sqlx::query_scalar(
            "SELECT event_id FROM proj_agent_team_worker_events WHERE event_id = ?",
        )
        .bind(&event.event_id)
        .fetch_optional(&mut *transaction)
        .await?;
        if existing.is_some() {
            return Err(CoreError::InvalidState(format!(
                "worker event `{}` already exists",
                event.event_id
            )));
        }
        let payload_json = match &event.payload {
            Some(payload) => serde_json::to_string(payload)?,
            None => "{}".to_owned(),
        };
        sqlx::query(
            "INSERT INTO proj_agent_team_worker_events \
             (event_id, worker_id, parent_thread_id, kind, summary, percent, payload_json, created_at) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&event.event_id)
        .bind(&event.worker_id)
        .bind(&event.parent_thread_id)
        .bind(event.kind.as_str())
        .bind(&event.summary)
        .bind(event.percent.map(i64::from))
        .bind(&payload_json)
        .bind(event.created_at)
        .execute(&mut *transaction)
        .await?;
        let sql = format!(
            "SELECT {AGENT_TEAM_WORKER_EVENT_COLUMNS} FROM proj_agent_team_worker_events \
             WHERE event_id = ?"
        );
        let row = sqlx::query(AssertSqlSafe(sql))
            .bind(&event.event_id)
            .fetch_one(&mut *transaction)
            .await?;
        let persisted = agent_team_worker_event_from_row(&row)?;
        transaction.commit().await?;
        Ok(persisted)
    }

    /// List every event of one Agent Team worker, oldest first.
    pub async fn list_agent_team_worker_events(
        &self,
        worker_id: &str,
    ) -> Result<Vec<AgentTeamWorkerEvent>, CoreError> {
        let sql = format!(
            "SELECT {AGENT_TEAM_WORKER_EVENT_COLUMNS} FROM proj_agent_team_worker_events \
             WHERE worker_id = ? ORDER BY created_at ASC, event_id ASC"
        );
        let rows = self
            .fetch_all_read(sqlx::query(AssertSqlSafe(sql)).bind(worker_id))
            .await?;
        rows.iter().map(agent_team_worker_event_from_row).collect()
    }

    /// List every event emitted by any Agent Team worker of one parent thread, oldest first.
    pub async fn list_agent_team_thread_worker_events(
        &self,
        parent_thread_id: &str,
    ) -> Result<Vec<AgentTeamWorkerEvent>, CoreError> {
        let sql = format!(
            "SELECT {AGENT_TEAM_WORKER_EVENT_COLUMNS} FROM proj_agent_team_worker_events \
             WHERE parent_thread_id = ? ORDER BY created_at ASC, event_id ASC"
        );
        let rows = self
            .fetch_all_read(sqlx::query(AssertSqlSafe(sql)).bind(parent_thread_id))
            .await?;
        rows.iter().map(agent_team_worker_event_from_row).collect()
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

fn parse_optional_json<T: serde::de::DeserializeOwned>(
    raw: Option<String>,
) -> Result<Option<T>, CoreError> {
    match raw {
        Some(raw) if !raw.trim().is_empty() => Ok(Some(serde_json::from_str::<T>(&raw)?)),
        _ => Ok(None),
    }
}

fn parse_json_vec<T: serde::de::DeserializeOwned>(
    raw: Option<String>,
) -> Result<Vec<T>, CoreError> {
    match raw {
        Some(raw) if !raw.trim().is_empty() => Ok(serde_json::from_str::<Vec<T>>(&raw)?),
        _ => Ok(Vec::new()),
    }
}

/// Decode one row of `proj_agent_team_workers` selected with [`AGENT_TEAM_WORKER_COLUMNS`].
pub(crate) fn agent_team_worker_from_row(
    row: &SqliteRow,
) -> Result<AgentTeamWorkerSummary, CoreError> {
    let merge_conflict = parse_optional_json::<MergeConflict>(row.try_get("merge_conflict_json")?)?;
    let task_packet = serde_json::from_str::<braid_protocol::agent_team::AgentTeamTaskPacket>(
        &row.try_get::<String, _>("task_packet_json")?,
    )?;
    let verdict = match row.try_get::<Option<String>, _>("verdict")? {
        Some(raw) if !raw.trim().is_empty() => Some(decode_wire_enum::<AgentTeamVerdict>(&raw)?),
        _ => None,
    };
    let reported_verdict = match row.try_get::<Option<String>, _>("reported_verdict")? {
        Some(raw) if !raw.trim().is_empty() => Some(decode_wire_enum::<AgentTeamVerdict>(&raw)?),
        _ => None,
    };
    let usage = parse_optional_json::<TurnUsage>(row.try_get("usage_json")?)?;
    let total_usage = parse_optional_json::<TurnUsage>(row.try_get("total_usage_json")?)?;
    let changed_files = parse_json_vec::<ToolFileChange>(row.try_get("changed_files_json")?)?;
    let verification_results =
        parse_json_vec::<AgentTeamVerificationResult>(row.try_get("verification_results_json")?)?;
    let tool_execution =
        parse_optional_json::<AgentTeamToolExecutionSummary>(row.try_get("tool_execution_json")?)?
            .unwrap_or_default();
    let review_round = u32::try_from(row.try_get::<i64, _>("review_round")?)
        .map_err(|_| CoreError::Internal("stored review_round must not be negative".to_owned()))?;
    let depth = u32::try_from(row.try_get::<i64, _>("depth")?)
        .map_err(|_| CoreError::Internal("stored depth must not be negative".to_owned()))?;
    let latest_progress_percent = match row.try_get::<Option<i64>, _>("latest_progress_percent")? {
        Some(value) => {
            let percent = u8::try_from(value).ok();
            if !matches!(percent, Some(0..=100)) {
                return Err(CoreError::Internal(
                    "stored latest_progress_percent must be between 0 and 100".to_owned(),
                ));
            }
            percent
        }
        None => None,
    };
    let pending_decision = match row.try_get::<Option<String>, _>("pending_decision_id")? {
        Some(decision_id) => Some(AgentTeamWorkerDecision {
            decision_id,
            worker_id: row.try_get("worker_id")?,
            parent_thread_id: row.try_get("parent_thread_id")?,
            turn_ordinal: row
                .try_get::<Option<i64>, _>("pending_decision_turn_ordinal")?
                .unwrap_or(0),
            question: row
                .try_get::<Option<String>, _>("pending_decision_question")?
                .unwrap_or_default(),
            options: parse_json_vec::<String>(row.try_get("pending_decision_options_json")?)?,
            recommended_option: row.try_get("pending_decision_recommended_option")?,
            impact: row.try_get("pending_decision_impact")?,
            status: AgentTeamWorkerDecisionStatus::Pending,
            answer_text: None,
            answered_by: None,
            created_at: row
                .try_get::<Option<i64>, _>("pending_decision_created_at")?
                .unwrap_or(0),
            resolved_at: None,
        }),
        None => None,
    };

    Ok(AgentTeamWorkerSummary {
        worker_id: row.try_get("worker_id")?,
        short_id: row.try_get("short_id")?,
        parent_thread_id: row.try_get("parent_thread_id")?,
        parent_turn_id: row.try_get("parent_turn_id")?,
        trigger_source: decode_wire_enum::<AgentTeamTriggerSource>(
            &row.try_get::<String, _>("trigger_source")?,
        )?,
        agent_id: row.try_get("agent_id")?,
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
        status: decode_wire_enum::<AgentTeamWorkerStatus>(&row.try_get::<String, _>("status")?)?,
        verdict,
        reported_verdict,
        result_summary: row.try_get("result_summary")?,
        error_code: row.try_get("error_code")?,
        error_message: row.try_get("error_message")?,
        usage,
        total_usage,
        changed_files,
        verification_results,
        tool_execution,
        routing_note: row.try_get("routing_note")?,
        review_round,
        summarized_to_lead: row.try_get::<i64, _>("summarized_to_lead")? != 0,
        consumed_by_wait: row.try_get::<i64, _>("consumed_by_wait")? != 0,
        item_count: row.try_get("item_count")?,
        turn_count: row.try_get("turn_count")?,
        last_sequence: row.try_get("last_sequence")?,
        created_at: row.try_get("created_at")?,
        started_at: row.try_get("started_at")?,
        finished_at: row.try_get("finished_at")?,
        parent_worker_id: row.try_get("parent_worker_id")?,
        depth,
        auto_feedback: row.try_get::<i64, _>("auto_feedback")? != 0,
        playbook_run_id: row.try_get("playbook_run_id")?,
        direction: row.try_get("direction")?,
        stage_id: row.try_get("stage_id")?,
        latest_progress: row.try_get("latest_progress")?,
        latest_progress_percent,
        progress_updated_at: row.try_get("progress_updated_at")?,
        pending_decision,
    })
}

/// Decode one row of `proj_agent_team_worker_decisions` selected with
/// [`AGENT_TEAM_WORKER_DECISION_COLUMNS`].
pub(crate) fn agent_team_worker_decision_from_row(
    row: &SqliteRow,
) -> Result<AgentTeamWorkerDecision, CoreError> {
    Ok(AgentTeamWorkerDecision {
        decision_id: row.try_get("decision_id")?,
        worker_id: row.try_get("worker_id")?,
        parent_thread_id: row.try_get("parent_thread_id")?,
        turn_ordinal: row.try_get("turn_ordinal")?,
        question: row.try_get("question")?,
        options: parse_json_vec::<String>(row.try_get("options_json")?)?,
        recommended_option: row.try_get("recommended_option")?,
        impact: row.try_get("impact")?,
        status: decode_wire_enum::<AgentTeamWorkerDecisionStatus>(
            &row.try_get::<String, _>("status")?,
        )?,
        answer_text: row.try_get("answer_text")?,
        answered_by: row.try_get("answered_by")?,
        created_at: row.try_get("created_at")?,
        resolved_at: row.try_get("resolved_at")?,
    })
}

/// Decode one row of `proj_agent_team_worker_events` selected with
/// [`AGENT_TEAM_WORKER_EVENT_COLUMNS`].
pub(crate) fn agent_team_worker_event_from_row(
    row: &SqliteRow,
) -> Result<AgentTeamWorkerEvent, CoreError> {
    let percent = row
        .try_get::<Option<i64>, _>("percent")?
        .map(|value| {
            u32::try_from(value).map_err(|_| {
                CoreError::Internal("stored worker event percent must not be negative".to_owned())
            })
        })
        .transpose()?;
    let payload = match row.try_get::<Option<String>, _>("payload_json")? {
        Some(raw) if !raw.trim().is_empty() => Some(serde_json::from_str(&raw)?),
        _ => None,
    };
    Ok(AgentTeamWorkerEvent {
        event_id: row.try_get("event_id")?,
        worker_id: row.try_get("worker_id")?,
        parent_thread_id: row.try_get("parent_thread_id")?,
        kind: decode_wire_enum::<AgentTeamWorkerEventKind>(&row.try_get::<String, _>("kind")?)?,
        summary: row.try_get("summary")?,
        percent,
        payload,
        created_at: row.try_get("created_at")?,
    })
}

/// Decode one row of `agent_team_agent_profiles` selected with
/// [`AGENT_TEAM_AGENT_PROFILE_COLUMNS`].
pub(crate) fn agent_team_agent_profile_from_row(
    row: &SqliteRow,
) -> Result<AgentTeamAgentProfileRecord, CoreError> {
    let permission_policy = match row.try_get::<Option<String>, _>("permission_policy")? {
        Some(raw) if !raw.trim().is_empty() => {
            Some(decode_wire_enum::<AgentTeamPermissionPolicy>(&raw)?)
        }
        _ => None,
    };
    let prefer_heterogeneous = row
        .try_get::<Option<i64>, _>("prefer_heterogeneous")?
        .map(|flag| flag != 0);
    let can_delegate = row
        .try_get::<Option<i64>, _>("can_delegate")?
        .map(|flag| flag != 0);
    let max_child_depth = row
        .try_get::<Option<i64>, _>("max_child_depth")?
        .map(|value| {
            u32::try_from(value).map_err(|_| {
                CoreError::Internal("stored max_child_depth must not be negative".to_owned())
            })
        })
        .transpose()?;

    Ok(AgentTeamAgentProfileRecord {
        agent_id: row.try_get("agent_id")?,
        display_name: row.try_get("display_name")?,
        provider: row.try_get("provider")?,
        model: row.try_get("model")?,
        reasoning_effort: row.try_get("reasoning_effort")?,
        permission_policy,
        prefer_heterogeneous,
        system_prompt: row.try_get("system_prompt")?,
        can_delegate,
        max_child_depth,
        updated_at: row.try_get("updated_at")?,
    })
}

fn agent_team_worker_item_from_row(row: &SqliteRow) -> Result<AgentTeamWorkerItem, CoreError> {
    Ok(AgentTeamWorkerItem {
        worker_id: row.try_get("worker_id")?,
        sequence: row.try_get("sequence")?,
        kind: decode_wire_enum::<AgentTeamWorkerItemKind>(&row.try_get::<String, _>("kind")?)?,
        text: row.try_get("text")?,
        tool_name: row.try_get("tool_name")?,
        created_at: row.try_get("created_at")?,
    })
}

/// Decode one row of `proj_agent_team_worker_turns` selected with
/// [`AGENT_TEAM_WORKER_TURN_COLUMNS`].
pub(crate) fn agent_team_worker_turn_from_row(
    row: &SqliteRow,
) -> Result<AgentTeamWorkerTurn, CoreError> {
    let user_message =
        serde_json::from_str::<UserMessage>(&row.try_get::<String, _>("user_message_json")?)?;
    let items = parse_json_vec::<TurnItem>(row.try_get("items_json")?)?;
    let tool_calls = parse_json_vec::<ToolCallProgress>(row.try_get("tool_calls_json")?)?;
    let usage = parse_optional_json::<TurnUsage>(row.try_get("usage_json")?)?;
    Ok(AgentTeamWorkerTurn {
        turn_id: row.try_get("turn_id")?,
        worker_id: row.try_get("worker_id")?,
        ordinal: row.try_get("ordinal")?,
        status: decode_wire_enum::<TurnStatus>(&row.try_get::<String, _>("status")?)?,
        user_message,
        items,
        tool_calls,
        usage,
        assistant_message: row.try_get("assistant_message")?,
        reasoning_summary: row.try_get("reasoning_summary")?,
        error_code: row.try_get("error_code")?,
        error_message: row.try_get("error_message")?,
        auth_required: row.try_get::<i64, _>("auth_required")? != 0,
        created_at: row.try_get("created_at")?,
        started_at: row.try_get("started_at")?,
        finished_at: row.try_get("finished_at")?,
        first_token_at: row.try_get("first_token_at")?,
    })
}

/// Decode one row of `proj_agent_team_playbook_runs` selected with
/// [`AGENT_TEAM_PLAYBOOK_RUN_COLUMNS`].
pub(crate) fn agent_team_playbook_run_from_row(
    row: &SqliteRow,
) -> Result<AgentTeamPlaybookRun, CoreError> {
    let current_stage_index = u32::try_from(row.try_get::<i64, _>("current_stage_index")?)
        .map_err(|_| {
            CoreError::Internal("stored current_stage_index must not be negative".to_owned())
        })?;
    let review_round = u32::try_from(row.try_get::<i64, _>("review_round")?)
        .map_err(|_| CoreError::Internal("stored review_round must not be negative".to_owned()))?;
    let review_rounds_limit = u32::try_from(row.try_get::<i64, _>("review_rounds_limit")?)
        .map_err(|_| {
            CoreError::Internal("stored review_rounds_limit must not be negative".to_owned())
        })?;
    let stages = parse_json_vec::<AgentTeamPlaybookStageState>(row.try_get("stages_json")?)?;
    Ok(AgentTeamPlaybookRun {
        playbook_run_id: row.try_get("playbook_run_id")?,
        thread_id: row.try_get("thread_id")?,
        playbook_id: row.try_get("playbook_id")?,
        status: decode_wire_enum::<AgentTeamPlaybookRunStatus>(
            &row.try_get::<String, _>("status")?,
        )?,
        current_stage_index,
        stages,
        review_round,
        review_rounds_limit,
        started_at: row.try_get("started_at")?,
        updated_at: row.try_get("updated_at")?,
        completed_at: row.try_get("completed_at")?,
    })
}

fn apply_agent_team_worker_patch(
    worker: &mut AgentTeamWorkerSummary,
    patch: &AgentTeamWorkerPatch,
) {
    if let Some(agent_id) = &patch.agent_id {
        worker.agent_id = agent_id.clone();
    }
    if let Some(title) = &patch.title {
        worker.title = title.clone();
    }
    if let Some(provider) = &patch.provider {
        worker.provider = provider.clone();
    }
    if let Some(provider_session_id) = &patch.provider_session_id {
        worker.provider_session_id = provider_session_id.clone();
    }
    if let Some(model) = &patch.model {
        worker.model = model.clone();
    }
    if let Some(reasoning_effort) = &patch.reasoning_effort {
        worker.reasoning_effort = reasoning_effort.clone();
    }
    if let Some(permission_policy) = patch.permission_policy {
        worker.permission_policy = permission_policy;
    }
    if let Some(isolation_mode) = patch.isolation_mode {
        worker.isolation_mode = isolation_mode;
    }
    if let Some(workspace_id) = &patch.workspace_id {
        worker.workspace_id = workspace_id.clone();
    }
    if let Some(worktree_branch) = &patch.worktree_branch {
        worker.worktree_branch = worktree_branch.clone();
    }
    if let Some(worktree_merge_state) = patch.worktree_merge_state {
        worker.worktree_merge_state = worktree_merge_state;
    }
    if let Some(merge_conflict) = &patch.merge_conflict {
        worker.merge_conflict = merge_conflict.clone();
    }
    if let Some(status) = patch.status {
        worker.status = status;
    }
    if let Some(verdict) = patch.verdict {
        worker.verdict = verdict;
    }
    if let Some(reported_verdict) = patch.reported_verdict {
        worker.reported_verdict = reported_verdict;
    }
    if let Some(result_summary) = &patch.result_summary {
        worker.result_summary = result_summary.clone();
    }
    if let Some(error_code) = &patch.error_code {
        worker.error_code = error_code.clone();
    }
    if let Some(error_message) = &patch.error_message {
        worker.error_message = error_message.clone();
    }
    if let Some(usage) = &patch.usage {
        worker.usage = usage.clone();
    }
    if let Some(total_usage) = &patch.total_usage {
        worker.total_usage = total_usage.clone();
    }
    if let Some(changed_files) = &patch.changed_files {
        worker.changed_files = changed_files.clone();
    }
    if let Some(verification_results) = &patch.verification_results {
        worker.verification_results = verification_results.clone();
    }
    if let Some(tool_execution) = &patch.tool_execution {
        worker.tool_execution = tool_execution.clone();
    }
    if let Some(routing_note) = &patch.routing_note {
        worker.routing_note = routing_note.clone();
    }
    if let Some(review_round) = patch.review_round {
        worker.review_round = review_round;
    }
    if let Some(summarized_to_lead) = patch.summarized_to_lead {
        worker.summarized_to_lead = summarized_to_lead;
    }
    if let Some(consumed_by_wait) = patch.consumed_by_wait {
        worker.consumed_by_wait = consumed_by_wait;
    }
    if let Some(started_at) = patch.started_at {
        worker.started_at = started_at;
    }
    if let Some(finished_at) = patch.finished_at {
        worker.finished_at = finished_at;
    }
    if let Some(playbook_run_id) = &patch.playbook_run_id {
        worker.playbook_run_id = playbook_run_id.clone();
    }
    if let Some(direction) = &patch.direction {
        worker.direction = direction.clone();
    }
    if let Some(stage_id) = &patch.stage_id {
        worker.stage_id = stage_id.clone();
    }
    if let Some(latest_progress) = &patch.latest_progress {
        worker.latest_progress = latest_progress.clone();
    }
    if let Some(latest_progress_percent) = patch.latest_progress_percent {
        worker.latest_progress_percent = latest_progress_percent;
    }
    if let Some(progress_updated_at) = patch.progress_updated_at {
        worker.progress_updated_at = progress_updated_at;
    }
}

/// Persist a new Agent Team worker on a caller-provided connection.
pub(crate) async fn insert_agent_team_worker_on(
    connection: &mut SqliteConnection,
    worker: &AgentTeamWorkerSummary,
) -> Result<(), CoreError> {
    let merge_conflict_json = match &worker.merge_conflict {
        Some(conflict) => Some(serde_json::to_string(conflict)?),
        None => None,
    };
    let task_packet_json = serde_json::to_string(&worker.task_packet)?;
    let usage_json = match &worker.usage {
        Some(usage) => Some(serde_json::to_string(usage)?),
        None => None,
    };
    let total_usage_json = match &worker.total_usage {
        Some(usage) => Some(serde_json::to_string(usage)?),
        None => None,
    };
    let changed_files_json = serde_json::to_string(&worker.changed_files)?;
    let verification_results_json = serde_json::to_string(&worker.verification_results)?;
    let tool_execution_json = serde_json::to_string(&worker.tool_execution)?;
    let short_id = resolved_worker_short_id(worker);

    sqlx::query(
        "INSERT INTO proj_agent_team_workers \
         (worker_id, short_id, parent_thread_id, parent_turn_id, trigger_source, agent_id, title, \
          provider, provider_session_id, model, reasoning_effort, permission_policy, \
          isolation_mode, workspace_id, worktree_branch, worktree_merge_state, \
          merge_conflict_json, task_packet_json, status, verdict, reported_verdict, result_summary, error_code, \
          error_message, usage_json, total_usage_json, changed_files_json, \
          verification_results_json, tool_execution_json, routing_note, review_round, summarized_to_lead, \
          consumed_by_wait, item_count, turn_count, last_sequence, created_at, started_at, \
          finished_at, parent_worker_id, depth, auto_feedback, playbook_run_id, \
          direction, stage_id, latest_progress, latest_progress_percent, progress_updated_at) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&worker.worker_id)
    .bind(&short_id)
    .bind(&worker.parent_thread_id)
    .bind(worker.parent_turn_id.as_deref())
    .bind(worker.trigger_source.as_str())
    .bind(worker.agent_id.as_deref())
    .bind(&worker.title)
    .bind(&worker.provider)
    .bind(worker.provider_session_id.as_deref())
    .bind(&worker.model)
    .bind(worker.reasoning_effort.as_deref())
    .bind(worker.permission_policy.as_str())
    .bind(worker.isolation_mode.as_str())
    .bind(&worker.workspace_id)
    .bind(worker.worktree_branch.as_deref())
    .bind(worker.worktree_merge_state.as_str())
    .bind(merge_conflict_json.as_deref())
    .bind(&task_packet_json)
    .bind(worker.status.as_str())
    .bind(worker.verdict.map(|verdict| verdict.as_str()))
    .bind(worker.reported_verdict.map(|verdict| verdict.as_str()))
    .bind(worker.result_summary.as_deref())
    .bind(worker.error_code.as_deref())
    .bind(worker.error_message.as_deref())
    .bind(usage_json.as_deref())
    .bind(total_usage_json.as_deref())
    .bind(&changed_files_json)
    .bind(&verification_results_json)
    .bind(&tool_execution_json)
    .bind(worker.routing_note.as_deref())
    .bind(i64::from(worker.review_round))
    .bind(i64::from(worker.summarized_to_lead))
    .bind(i64::from(worker.consumed_by_wait))
    .bind(worker.item_count)
    .bind(worker.turn_count)
    .bind(worker.last_sequence)
    .bind(worker.created_at)
    .bind(worker.started_at)
    .bind(worker.finished_at)
    .bind(worker.parent_worker_id.as_deref())
    .bind(i64::from(worker.depth))
    .bind(i64::from(worker.auto_feedback))
    .bind(worker.playbook_run_id.as_deref())
    .bind(worker.direction.as_deref())
    .bind(worker.stage_id.as_deref())
    .bind(worker.latest_progress.as_deref())
    .bind(worker.latest_progress_percent.map(i64::from))
    .bind(worker.progress_updated_at)
    .execute(&mut *connection)
    .await?;
    Ok(())
}

/// Append one ordered trace item on a caller-provided connection without committing.
pub(crate) async fn insert_agent_team_worker_item_on(
    connection: &mut SqliteConnection,
    worker_id: &str,
    kind: AgentTeamWorkerItemKind,
    text: &str,
    tool_name: Option<&str>,
    created_at: i64,
) -> Result<AgentTeamWorkerItem, CoreError> {
    let last_sequence: Option<i64> =
        sqlx::query_scalar("SELECT last_sequence FROM proj_agent_team_workers WHERE worker_id = ?")
            .bind(worker_id)
            .fetch_optional(&mut *connection)
            .await?;
    let Some(last_sequence) = last_sequence else {
        return Err(CoreError::NotFound);
    };
    let next_sequence = last_sequence.saturating_add(1);
    sqlx::query(
        "INSERT INTO proj_agent_team_items \
         (worker_id, sequence, kind, text, tool_name, created_at) \
         VALUES (?, ?, ?, ?, ?, ?)",
    )
    .bind(worker_id)
    .bind(next_sequence)
    .bind(kind.as_str())
    .bind(text)
    .bind(tool_name)
    .bind(created_at)
    .execute(&mut *connection)
    .await?;
    sqlx::query(
        "UPDATE proj_agent_team_workers SET item_count = item_count + 1, last_sequence = ? \
         WHERE worker_id = ?",
    )
    .bind(next_sequence)
    .bind(worker_id)
    .execute(&mut *connection)
    .await?;
    Ok(AgentTeamWorkerItem {
        worker_id: worker_id.to_owned(),
        sequence: next_sequence,
        kind,
        text: text.to_owned(),
        tool_name: tool_name.map(str::to_owned),
        created_at,
    })
}

/// Insert or update one structured worker turn on a caller-provided connection.
///
/// A newly inserted turn advances the owning worker's `turn_count`; updating a row with the same
/// `turn_id` leaves earlier turns and the count untouched.
pub(crate) async fn write_agent_team_worker_turn_on(
    connection: &mut SqliteConnection,
    turn: &AgentTeamWorkerTurn,
    overwrite: bool,
) -> Result<AgentTeamWorkerTurn, CoreError> {
    let worker_exists: Option<i64> =
        sqlx::query_scalar("SELECT 1 FROM proj_agent_team_workers WHERE worker_id = ?")
            .bind(&turn.worker_id)
            .fetch_optional(&mut *connection)
            .await?;
    if worker_exists.is_none() {
        return Err(CoreError::NotFound);
    }

    let existing_worker: Option<String> =
        sqlx::query_scalar("SELECT worker_id FROM proj_agent_team_worker_turns WHERE turn_id = ?")
            .bind(&turn.turn_id)
            .fetch_optional(&mut *connection)
            .await?;

    let user_message_json = serde_json::to_string(&turn.user_message)?;
    let items_json = serde_json::to_string(&turn.items)?;
    let tool_calls_json = serde_json::to_string(&turn.tool_calls)?;
    let usage_json = match &turn.usage {
        Some(usage) => Some(serde_json::to_string(usage)?),
        None => None,
    };

    if let Some(existing_worker_id) = existing_worker {
        if existing_worker_id != turn.worker_id {
            return Err(CoreError::InvalidInput(format!(
                "worker turn `{}` belongs to worker `{existing_worker_id}`",
                turn.turn_id
            )));
        }
        if !overwrite {
            return Err(CoreError::InvalidState(format!(
                "worker turn `{}` already exists",
                turn.turn_id
            )));
        }
        sqlx::query(
            "UPDATE proj_agent_team_worker_turns SET \
             ordinal = ?, status = ?, user_message_json = ?, items_json = ?, \
             tool_calls_json = ?, usage_json = ?, assistant_message = ?, \
             reasoning_summary = ?, error_code = ?, error_message = ?, auth_required = ?, \
             created_at = ?, started_at = ?, finished_at = ?, first_token_at = ? \
             WHERE turn_id = ? AND worker_id = ?",
        )
        .bind(turn.ordinal)
        .bind(turn.status.as_str())
        .bind(&user_message_json)
        .bind(&items_json)
        .bind(&tool_calls_json)
        .bind(usage_json.as_deref())
        .bind(turn.assistant_message.as_deref())
        .bind(turn.reasoning_summary.as_deref())
        .bind(turn.error_code.as_deref())
        .bind(turn.error_message.as_deref())
        .bind(i64::from(turn.auth_required))
        .bind(turn.created_at)
        .bind(turn.started_at)
        .bind(turn.finished_at)
        .bind(turn.first_token_at)
        .bind(&turn.turn_id)
        .bind(&turn.worker_id)
        .execute(&mut *connection)
        .await?;
    } else {
        sqlx::query(
            "INSERT INTO proj_agent_team_worker_turns \
             (turn_id, worker_id, ordinal, status, user_message_json, items_json, \
              tool_calls_json, usage_json, assistant_message, reasoning_summary, error_code, \
              error_message, auth_required, created_at, started_at, finished_at, first_token_at) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&turn.turn_id)
        .bind(&turn.worker_id)
        .bind(turn.ordinal)
        .bind(turn.status.as_str())
        .bind(&user_message_json)
        .bind(&items_json)
        .bind(&tool_calls_json)
        .bind(usage_json.as_deref())
        .bind(turn.assistant_message.as_deref())
        .bind(turn.reasoning_summary.as_deref())
        .bind(turn.error_code.as_deref())
        .bind(turn.error_message.as_deref())
        .bind(i64::from(turn.auth_required))
        .bind(turn.created_at)
        .bind(turn.started_at)
        .bind(turn.finished_at)
        .bind(turn.first_token_at)
        .execute(&mut *connection)
        .await?;
        sqlx::query(
            "UPDATE proj_agent_team_workers SET turn_count = turn_count + 1 WHERE worker_id = ?",
        )
        .bind(&turn.worker_id)
        .execute(&mut *connection)
        .await?;
    }

    let sql = format!(
        "SELECT {AGENT_TEAM_WORKER_TURN_COLUMNS} FROM proj_agent_team_worker_turns \
         WHERE turn_id = ?"
    );
    let row = sqlx::query(AssertSqlSafe(sql))
        .bind(&turn.turn_id)
        .fetch_one(&mut *connection)
        .await?;
    agent_team_worker_turn_from_row(&row)
}

/// Persist a new playbook run on a caller-provided connection.
pub(crate) async fn insert_agent_team_playbook_run_on(
    connection: &mut SqliteConnection,
    run: &AgentTeamPlaybookRun,
) -> Result<(), CoreError> {
    let stages_json = serde_json::to_string(&run.stages)?;
    sqlx::query(
        "INSERT INTO proj_agent_team_playbook_runs \
         (playbook_run_id, thread_id, playbook_id, status, current_stage_index, stages_json, \
          review_round, review_rounds_limit, started_at, updated_at, completed_at) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&run.playbook_run_id)
    .bind(&run.thread_id)
    .bind(&run.playbook_id)
    .bind(run.status.as_str())
    .bind(i64::from(run.current_stage_index))
    .bind(&stages_json)
    .bind(i64::from(run.review_round))
    .bind(i64::from(run.review_rounds_limit))
    .bind(run.started_at)
    .bind(run.updated_at)
    .bind(run.completed_at)
    .execute(&mut *connection)
    .await?;
    Ok(())
}

/// Replace one playbook run's mutable state on a caller-provided connection and read it back.
pub(crate) async fn update_agent_team_playbook_run_on(
    connection: &mut SqliteConnection,
    run: &AgentTeamPlaybookRun,
) -> Result<Option<AgentTeamPlaybookRun>, CoreError> {
    let stages_json = serde_json::to_string(&run.stages)?;
    let affected = sqlx::query(
        "UPDATE proj_agent_team_playbook_runs SET \
         playbook_id = ?, status = ?, current_stage_index = ?, stages_json = ?, \
         review_round = ?, review_rounds_limit = ?, updated_at = ?, completed_at = ? \
         WHERE playbook_run_id = ? AND thread_id = ?",
    )
    .bind(&run.playbook_id)
    .bind(run.status.as_str())
    .bind(i64::from(run.current_stage_index))
    .bind(&stages_json)
    .bind(i64::from(run.review_round))
    .bind(i64::from(run.review_rounds_limit))
    .bind(run.updated_at)
    .bind(run.completed_at)
    .bind(&run.playbook_run_id)
    .bind(&run.thread_id)
    .execute(&mut *connection)
    .await?
    .rows_affected();
    if affected == 0 {
        return Ok(None);
    }
    let sql = format!(
        "SELECT {AGENT_TEAM_PLAYBOOK_RUN_COLUMNS} FROM proj_agent_team_playbook_runs \
         WHERE playbook_run_id = ?"
    );
    let row = sqlx::query(AssertSqlSafe(sql))
        .bind(&run.playbook_run_id)
        .fetch_optional(&mut *connection)
        .await?;
    row.as_ref()
        .map(agent_team_playbook_run_from_row)
        .transpose()
}
