//! Serial command handlers for Agent Team role profiles and per-thread agent-team policies.

use braid_protocol::agent_team::{
    AgentTeamIsolationMode, AgentTeamItemKind, AgentTeamPermissionPolicy, AgentTeamPolicy,
    AgentTeamRoleProfile, AgentTeamRoleScopeKind, AgentTeamRunItem, AgentTeamRunStatus,
    AgentTeamRunSummary, AgentTeamTaskPacket, AgentTeamTriggerSource, AgentTeamVerdict,
    AgentTeamWorktreeMergeState,
};
use braid_protocol::domain::{
    Approval, ApprovalDecision, ApprovalKind, ApprovalOutcome, ApprovalRequest, ApprovalStatus,
    DeliveryIntent, DispatchMode, MergeConflict, PermissionMode, ServerEvent, ToolCallCategory,
    UserMessage,
};
use braid_protocol::rpc::{
    AgentTeamPolicyUpdateParams, AgentTeamRoleDeleteParams, AgentTeamRoleListParams,
    AgentTeamRoleListResult, AgentTeamRolePreviewPromptParams, AgentTeamRoleResetParams,
    AgentTeamRoleResetResult, AgentTeamRoleUpsertParams, AgentTeamRoleUpsertResult,
    AgentTeamRunCancelParams, AgentTeamRunFollowupParams, AgentTeamRunHandoffParams,
    AgentTeamRunHistoryParams, AgentTeamRunHistoryResult, AgentTeamRunRetryParams,
    AgentTeamRunSpawnParams, AgentTeamRunSpawnResult, AgentTeamRunSpawnTarget,
    AgentTeamRunSteerParams, AgentTeamWorktreeDiscardParams, AgentTeamWorktreeMergeParams,
    AgentTeamWorktreeMergeResult, MessageSubmitParams,
};

use super::*;
use crate::runtime::agent_team_roles::{
    self, BUILTIN_ROLE_IMPLEMENTER, BUILTIN_ROLE_ORCHESTRATOR, BUILTIN_ROLE_REVIEWER,
    BUILTIN_ROLE_SCOUT, LAYER_GLOBAL, LAYER_PROJECT, LAYER_THREAD,
};
use crate::runtime::supervisor::AgentTeamWorkerLaunch;
use crate::runtime::tool_activity;
use crate::storage::AgentTeamRoleProfileRecord;
use crate::storage::agent_team::{
    AGENT_TEAM_ROLE_PROFILE_COLUMNS, AGENT_TEAM_RUN_COLUMNS, agent_team_role_profile_from_row,
    agent_team_run_from_row, parse_agent_team_policy_json,
};

/// Explicit rejection message returned when the Agent Team plugin is inactive.
pub(super) const PLUGIN_DISABLED_MESSAGE: &str =
    "plugin_disabled: Agent Team plugin is disabled or not installed";

const MIN_AGENT_TEAM_MAX_CONCURRENCY: u32 = 1;
const MAX_AGENT_TEAM_MAX_CONCURRENCY: u32 = 16;
const MIN_AGENT_TEAM_REVIEW_ROUNDS_LIMIT: u32 = 1;
const MAX_AGENT_TEAM_REVIEW_ROUNDS_LIMIT: u32 = 10;

/// Child runs inherit the session's current permission mode instead of carrying
/// a separately configured role permission policy.
fn agent_team_policy_for_permission_mode(mode: PermissionMode) -> AgentTeamPermissionPolicy {
    match mode {
        PermissionMode::Supervised | PermissionMode::Unknown => AgentTeamPermissionPolicy::ReadOnly,
        PermissionMode::AutoAcceptEdits => AgentTeamPermissionPolicy::IsolatedWrite,
        PermissionMode::Auto => AgentTeamPermissionPolicy::AutoWrite,
        PermissionMode::FullAccess => AgentTeamPermissionPolicy::FullAccess,
    }
}

struct ResolvedWriteScope {
    scope_kind: AgentTeamRoleScopeKind,
    normalized_scope_id: String,
    project_id: Option<String>,
    thread_id: Option<String>,
}

fn rejected_response(
    command_id: String,
    code: ErrorCode,
    message: impl Into<String>,
) -> CommandResponse {
    CommandResponse {
        command_id,
        status: CommandStatus::Rejected,
        data: Value::Null,
        error: Some(ErrorBody {
            code,
            message: message.into(),
            detail: None,
        }),
    }
}

fn validate_optional_non_empty<'a>(
    field_name: &str,
    value: Option<&'a str>,
) -> Result<Option<&'a str>, String> {
    match value {
        None => Ok(None),
        Some(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                Err(format!("{field_name} must not be empty"))
            } else {
                Ok(Some(trimmed))
            }
        }
    }
}

async fn list_role_records_in_tx(
    transaction: &mut Transaction<'_, Sqlite>,
) -> Result<Vec<AgentTeamRoleProfileRecord>, CoreError> {
    let sql = format!(
        "SELECT {AGENT_TEAM_ROLE_PROFILE_COLUMNS} FROM agent_team_role_profiles \
         ORDER BY scope_kind, scope_id, role_id"
    );
    let rows = sqlx::query(AssertSqlSafe(sql))
        .fetch_all(&mut **transaction)
        .await?;
    rows.iter().map(agent_team_role_profile_from_row).collect()
}

async fn resolve_write_scope_in_tx(
    transaction: &mut Transaction<'_, Sqlite>,
    scope_kind: AgentTeamRoleScopeKind,
    scope_id: Option<&str>,
) -> Result<Result<ResolvedWriteScope, Outcome>, CoreError> {
    let trimmed_scope_id = scope_id.map(str::trim).unwrap_or_default();
    match scope_kind {
        AgentTeamRoleScopeKind::Global => {
            if !trimmed_scope_id.is_empty() {
                return Ok(Err(Outcome::rejected(
                    "",
                    "scope_id must be omitted or empty for global agent_team role scope",
                )));
            }
            Ok(Ok(ResolvedWriteScope {
                scope_kind,
                normalized_scope_id: String::new(),
                project_id: None,
                thread_id: None,
            }))
        }
        AgentTeamRoleScopeKind::Project => {
            if trimmed_scope_id.is_empty() {
                return Ok(Err(Outcome::rejected(
                    "",
                    "scope_id is required for project agent_team role scope",
                )));
            }
            let exists: Option<i64> =
                sqlx::query_scalar("SELECT 1 FROM proj_projects WHERE project_id = ?")
                    .bind(trimmed_scope_id)
                    .fetch_optional(&mut **transaction)
                    .await?;
            if exists.is_none() {
                return Ok(Err(Outcome::rejected_with(
                    "",
                    ErrorCode::NotFound,
                    format!("project `{trimmed_scope_id}` does not exist"),
                )));
            }
            Ok(Ok(ResolvedWriteScope {
                scope_kind,
                normalized_scope_id: trimmed_scope_id.to_owned(),
                project_id: Some(trimmed_scope_id.to_owned()),
                thread_id: None,
            }))
        }
        AgentTeamRoleScopeKind::Thread => {
            if trimmed_scope_id.is_empty() {
                return Ok(Err(Outcome::rejected(
                    "",
                    "scope_id is required for thread agent_team role scope",
                )));
            }
            let Some(thread) = load_thread(transaction, trimmed_scope_id).await? else {
                return Ok(Err(thread_not_found(trimmed_scope_id)));
            };
            Ok(Ok(ResolvedWriteScope {
                scope_kind,
                normalized_scope_id: thread.thread_id.clone(),
                project_id: Some(thread.project_id),
                thread_id: Some(thread.thread_id),
            }))
        }
        AgentTeamRoleScopeKind::Unknown => Ok(Err(Outcome::rejected(
            "",
            "unknown agent_team role scope_kind",
        ))),
    }
}

impl Actor {
    pub(super) async fn handle_agent_team_role_list(
        &self,
        command_id: String,
        params: AgentTeamRoleListParams,
    ) -> Result<CommandResponse, CoreError> {
        match agent_team_roles::load_effective_roles(
            &self.storage,
            self.providers.as_ref(),
            params.project_id.as_deref(),
            params.thread_id.as_deref(),
        )
        .await
        {
            Ok(roles) => Ok(CommandResponse {
                command_id,
                status: CommandStatus::Accepted,
                data: serde_json::to_value(AgentTeamRoleListResult { roles })?,
                error: None,
            }),
            Err(CoreError::NotFound) => Ok(rejected_response(
                command_id,
                ErrorCode::NotFound,
                "requested project or thread scope does not exist",
            )),
            Err(CoreError::InvalidInput(message)) => Ok(rejected_response(
                command_id,
                ErrorCode::InvalidRequest,
                message,
            )),
            Err(error) => Err(error),
        }
    }

    pub(super) async fn handle_agent_team_role_preview_prompt(
        &self,
        command_id: String,
        params: AgentTeamRolePreviewPromptParams,
    ) -> Result<CommandResponse, CoreError> {
        if let Err(CoreError::InvalidInput(message)) =
            agent_team_roles::validate_role_id(&params.role_id)
        {
            return Ok(rejected_response(
                command_id,
                ErrorCode::InvalidRequest,
                message,
            ));
        }
        if matches!(
            params.permission_policy_override,
            Some(AgentTeamPermissionPolicy::Unknown)
        ) {
            return Ok(rejected_response(
                command_id,
                ErrorCode::InvalidRequest,
                "unknown permission_policy_override",
            ));
        }

        let (project_id, thread_id) = match agent_team_roles::resolve_read_scope(
            &self.storage,
            params.project_id.as_deref(),
            params.thread_id.as_deref(),
        )
        .await
        {
            Ok(scope) => scope,
            Err(CoreError::NotFound) => {
                return Ok(rejected_response(
                    command_id,
                    ErrorCode::NotFound,
                    "requested project or thread scope does not exist",
                ));
            }
            Err(CoreError::InvalidInput(message)) => {
                return Ok(rejected_response(
                    command_id,
                    ErrorCode::InvalidRequest,
                    message,
                ));
            }
            Err(error) => return Err(error),
        };

        let records = self
            .storage
            .list_agent_team_role_profiles(None, None)
            .await?;
        let summaries = self.providers.summaries();
        let Some(mut profile) = agent_team_roles::resolve_effective_role(
            &params.role_id,
            &records,
            project_id.as_deref(),
            thread_id.as_deref(),
            &summaries,
        ) else {
            return Ok(rejected_response(
                command_id,
                ErrorCode::NotFound,
                format!("agent_team role `{}` does not exist", params.role_id),
            ));
        };

        if let Some(override_prompt) = params.system_prompt_override {
            profile.system_prompt = override_prompt;
            profile.prompt_source = if thread_id.is_some() {
                LAYER_THREAD.to_owned()
            } else if project_id.is_some() {
                LAYER_PROJECT.to_owned()
            } else {
                LAYER_GLOBAL.to_owned()
            };
        }
        let session_policy = if let Some(thread_id) = thread_id.as_deref() {
            self.storage
                .get_thread(thread_id)
                .await?
                .map(|thread| agent_team_policy_for_permission_mode(thread.permission_mode))
                .unwrap_or(AgentTeamPermissionPolicy::ReadOnly)
        } else {
            AgentTeamPermissionPolicy::ReadOnly
        };
        profile.permission_policy = params.permission_policy_override.unwrap_or(session_policy);

        let preview = agent_team_roles::preview_role_prompt(&profile);
        Ok(CommandResponse {
            command_id,
            status: CommandStatus::Accepted,
            data: serde_json::to_value(preview)?,
            error: None,
        })
    }

    pub(super) async fn plan_agent_team_role_upsert(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        params: AgentTeamRoleUpsertParams,
        now: i64,
    ) -> Result<Outcome, CoreError> {
        let input = params.input;
        if let Err(CoreError::InvalidInput(message)) =
            agent_team_roles::validate_role_id(&input.role_id)
        {
            return Ok(Outcome::rejected("", message));
        }

        let scope = match resolve_write_scope_in_tx(
            transaction,
            input.scope_kind,
            input.scope_id.as_deref(),
        )
        .await?
        {
            Ok(scope) => scope,
            Err(outcome) => return Ok(outcome),
        };

        let display_name =
            match validate_optional_non_empty("display_name", input.display_name.as_deref()) {
                Ok(value) => value,
                Err(message) => return Ok(Outcome::rejected("", message)),
            };
        let provider = match validate_optional_non_empty("provider", input.provider.as_deref()) {
            Ok(value) => value,
            Err(message) => return Ok(Outcome::rejected("", message)),
        };
        let model = match validate_optional_non_empty("model", input.model.as_deref()) {
            Ok(value) => value,
            Err(message) => return Ok(Outcome::rejected("", message)),
        };
        let reasoning_effort = match validate_optional_non_empty(
            "reasoning_effort",
            input.reasoning_effort.as_deref(),
        ) {
            Ok(value) => value,
            Err(message) => return Ok(Outcome::rejected("", message)),
        };
        if matches!(
            input.permission_policy,
            Some(AgentTeamPermissionPolicy::Unknown)
        ) {
            return Ok(Outcome::rejected(
                "",
                "unknown agent_team permission_policy",
            ));
        }

        let permission_policy = input.permission_policy.map(|policy| policy.as_str());
        let prefer_heterogeneous = input.prefer_heterogeneous.map(i64::from);

        sqlx::query(
            "INSERT INTO agent_team_role_profiles \
             (scope_kind, scope_id, role_id, display_name, provider, model, reasoning_effort, \
              permission_policy, prefer_heterogeneous, system_prompt, updated_at) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?) \
             ON CONFLICT(scope_kind, scope_id, role_id) DO UPDATE SET \
             display_name = COALESCE(excluded.display_name, agent_team_role_profiles.display_name), \
             provider = COALESCE(excluded.provider, agent_team_role_profiles.provider), \
             model = COALESCE(excluded.model, agent_team_role_profiles.model), \
             reasoning_effort = COALESCE(excluded.reasoning_effort, agent_team_role_profiles.reasoning_effort), \
             permission_policy = COALESCE(excluded.permission_policy, agent_team_role_profiles.permission_policy), \
             prefer_heterogeneous = COALESCE(excluded.prefer_heterogeneous, agent_team_role_profiles.prefer_heterogeneous), \
             system_prompt = COALESCE(excluded.system_prompt, agent_team_role_profiles.system_prompt), \
             updated_at = excluded.updated_at",
        )
        .bind(scope.scope_kind.as_str())
        .bind(&scope.normalized_scope_id)
        .bind(&input.role_id)
        .bind(display_name)
        .bind(provider)
        .bind(model)
        .bind(reasoning_effort)
        .bind(permission_policy)
        .bind(prefer_heterogeneous)
        .bind(input.system_prompt.as_deref())
        .bind(now)
        .execute(&mut **transaction)
        .await?;

        let records = list_role_records_in_tx(transaction).await?;
        let summaries = self.providers.summaries();
        let role = agent_team_roles::resolve_effective_role(
            &input.role_id,
            &records,
            scope.project_id.as_deref(),
            scope.thread_id.as_deref(),
            &summaries,
        )
        .ok_or_else(|| {
            CoreError::Internal(format!(
                "upserted agent_team role `{}` could not be resolved",
                input.role_id
            ))
        })?;

        let mut outcome = Outcome::accepted(scope.thread_id.unwrap_or_default());
        outcome.data = serde_json::to_value(AgentTeamRoleUpsertResult { role })?;
        Ok(outcome)
    }

    pub(super) async fn plan_agent_team_role_reset(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        params: AgentTeamRoleResetParams,
    ) -> Result<Outcome, CoreError> {
        let scope = match resolve_write_scope_in_tx(
            transaction,
            params.scope_kind,
            params.scope_id.as_deref(),
        )
        .await?
        {
            Ok(scope) => scope,
            Err(outcome) => return Ok(outcome),
        };

        if let Some(role_id) = params.role_id.as_deref() {
            if let Err(CoreError::InvalidInput(message)) =
                agent_team_roles::validate_role_id(role_id)
            {
                return Ok(Outcome::rejected("", message));
            }
            sqlx::query(
                "DELETE FROM agent_team_role_profiles \
                 WHERE scope_kind = ? AND scope_id = ? AND role_id = ?",
            )
            .bind(scope.scope_kind.as_str())
            .bind(&scope.normalized_scope_id)
            .bind(role_id)
            .execute(&mut **transaction)
            .await?;
        } else {
            match scope.scope_kind {
                AgentTeamRoleScopeKind::Global => {
                    sqlx::query(
                        "DELETE FROM agent_team_role_profiles \
                         WHERE scope_kind = ? AND scope_id = ? AND role_id IN (?, ?, ?, ?)",
                    )
                    .bind(scope.scope_kind.as_str())
                    .bind(&scope.normalized_scope_id)
                    .bind(BUILTIN_ROLE_SCOUT)
                    .bind(BUILTIN_ROLE_IMPLEMENTER)
                    .bind(BUILTIN_ROLE_REVIEWER)
                    .bind(BUILTIN_ROLE_ORCHESTRATOR)
                    .execute(&mut **transaction)
                    .await?;
                }
                AgentTeamRoleScopeKind::Project | AgentTeamRoleScopeKind::Thread => {
                    sqlx::query(
                        "DELETE FROM agent_team_role_profiles WHERE scope_kind = ? AND scope_id = ?",
                    )
                    .bind(scope.scope_kind.as_str())
                    .bind(&scope.normalized_scope_id)
                    .execute(&mut **transaction)
                    .await?;
                }
                AgentTeamRoleScopeKind::Unknown => {}
            }
        }

        let records = list_role_records_in_tx(transaction).await?;
        let summaries = self.providers.summaries();
        let roles = agent_team_roles::resolve_effective_roles(
            &records,
            scope.project_id.as_deref(),
            scope.thread_id.as_deref(),
            &summaries,
        );

        let mut outcome = Outcome::accepted(scope.thread_id.unwrap_or_default());
        outcome.data = serde_json::to_value(AgentTeamRoleResetResult { roles })?;
        Ok(outcome)
    }

    pub(super) async fn plan_agent_team_role_delete(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        params: AgentTeamRoleDeleteParams,
    ) -> Result<Outcome, CoreError> {
        if let Err(CoreError::InvalidInput(message)) =
            agent_team_roles::validate_role_id(&params.role_id)
        {
            return Ok(Outcome::rejected("", message));
        }
        if agent_team_roles::is_builtin_role(&params.role_id) {
            return Ok(Outcome::rejected(
                "",
                format!(
                    "built-in agent_team role `{}` cannot be deleted",
                    params.role_id
                ),
            ));
        }

        let scope = match resolve_write_scope_in_tx(
            transaction,
            params.scope_kind,
            params.scope_id.as_deref(),
        )
        .await?
        {
            Ok(scope) => scope,
            Err(outcome) => return Ok(outcome),
        };

        let affected = sqlx::query("DELETE FROM agent_team_role_profiles WHERE role_id = ?")
            .bind(&params.role_id)
            .execute(&mut **transaction)
            .await?
            .rows_affected();

        if affected == 0 {
            return Ok(Outcome::rejected_with(
                scope.thread_id.as_deref().unwrap_or_default(),
                ErrorCode::NotFound,
                format!("custom agent_team role `{}` does not exist", params.role_id),
            ));
        }

        let mut outcome = Outcome::accepted(scope.thread_id.unwrap_or_default());
        outcome.data = json!({
            "role_id": params.role_id,
            "deleted": true,
            "deleted_count": affected,
        });
        Ok(outcome)
    }

    pub(super) async fn plan_agent_team_policy_update(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        params: AgentTeamPolicyUpdateParams,
        now: i64,
    ) -> Result<Outcome, CoreError> {
        let Some(_) = load_thread(transaction, &params.thread_id).await? else {
            return Ok(thread_not_found(&params.thread_id));
        };

        if let Some(max_concurrency) = params.max_concurrency
            && !(MIN_AGENT_TEAM_MAX_CONCURRENCY..=MAX_AGENT_TEAM_MAX_CONCURRENCY)
                .contains(&max_concurrency)
        {
            return Ok(Outcome::rejected(
                &params.thread_id,
                format!(
                    "max_concurrency must be between {MIN_AGENT_TEAM_MAX_CONCURRENCY} and {MAX_AGENT_TEAM_MAX_CONCURRENCY}"
                ),
            ));
        }

        if let Some(review_rounds_limit) = params.review_rounds_limit
            && !(MIN_AGENT_TEAM_REVIEW_ROUNDS_LIMIT..=MAX_AGENT_TEAM_REVIEW_ROUNDS_LIMIT)
                .contains(&review_rounds_limit)
        {
            return Ok(Outcome::rejected(
                &params.thread_id,
                format!(
                    "review_rounds_limit must be between {MIN_AGENT_TEAM_REVIEW_ROUNDS_LIMIT} and {MAX_AGENT_TEAM_REVIEW_ROUNDS_LIMIT}"
                ),
            ));
        }

        let raw_policy: Option<String> = sqlx::query_scalar(
            "SELECT agent_team_policy_json FROM proj_threads WHERE thread_id = ?",
        )
        .bind(&params.thread_id)
        .fetch_one(&mut **transaction)
        .await?;
        let mut policy = parse_agent_team_policy_json(raw_policy)?.unwrap_or_default();

        if let Some(max_concurrency) = params.max_concurrency {
            policy.max_concurrency = max_concurrency;
        }
        if let Some(auto_merge_if_clean) = params.auto_merge_if_clean {
            policy.auto_merge_if_clean = auto_merge_if_clean;
        }
        if let Some(review_rounds_limit) = params.review_rounds_limit {
            policy.review_rounds_limit = review_rounds_limit;
        }
        if let Some(auto_feedback_to_lead) = params.auto_feedback_to_lead {
            policy.auto_feedback_to_lead = auto_feedback_to_lead;
        }

        let policy_json = serde_json::to_string(&policy)?;
        sqlx::query(
            "UPDATE proj_threads SET agent_team_policy_json = ?, updated_at = ? WHERE thread_id = ?",
        )
        .bind(&policy_json)
        .bind(now)
        .bind(&params.thread_id)
        .execute(&mut **transaction)
        .await?;

        let mut outcome = Outcome::accepted(params.thread_id.clone());
        outcome.events.push((
            "agent_team_policy_updated",
            ServerEvent::AgentTeamPolicyUpdated {
                thread_id: params.thread_id.clone(),
                policy: policy.clone(),
            },
        ));
        outcome.actions.push(Action::DrainAgentTeamQueue {
            thread_id: params.thread_id.clone(),
        });
        outcome.data = json!({
            "thread_id": params.thread_id,
            "policy": policy,
        });
        Ok(outcome)
    }
}

/// Load one Agent Team child run inside the actor's write transaction.
pub(super) async fn load_agent_team_run_in_tx(
    transaction: &mut Transaction<'_, Sqlite>,
    run_id: &str,
) -> Result<Option<AgentTeamRunSummary>, CoreError> {
    let sql = format!("SELECT {AGENT_TEAM_RUN_COLUMNS} FROM proj_agent_team_runs WHERE run_id = ?");
    let row = sqlx::query(AssertSqlSafe(sql))
        .bind(run_id)
        .fetch_optional(&mut **transaction)
        .await?;
    row.as_ref().map(agent_team_run_from_row).transpose()
}

async fn list_agent_team_runs_by_status_in_tx(
    transaction: &mut Transaction<'_, Sqlite>,
    parent_thread_id: &str,
) -> Result<Vec<AgentTeamRunSummary>, CoreError> {
    let sql = format!(
        "SELECT {AGENT_TEAM_RUN_COLUMNS} FROM proj_agent_team_runs \
         WHERE parent_thread_id = ? AND status IN \
         ('preparing', 'running', 'waiting_approval') \
         ORDER BY created_at ASC, run_id ASC"
    );
    let rows = sqlx::query(AssertSqlSafe(sql))
        .bind(parent_thread_id)
        .fetch_all(&mut **transaction)
        .await?;
    rows.iter().map(agent_team_run_from_row).collect()
}

async fn list_queued_agent_team_runs_in_tx(
    transaction: &mut Transaction<'_, Sqlite>,
    parent_thread_id: &str,
) -> Result<Vec<AgentTeamRunSummary>, CoreError> {
    let sql = format!(
        "SELECT {AGENT_TEAM_RUN_COLUMNS} FROM proj_agent_team_runs \
         WHERE parent_thread_id = ? AND status = 'queued' \
         ORDER BY created_at ASC, run_id ASC"
    );
    let rows = sqlx::query(AssertSqlSafe(sql))
        .bind(parent_thread_id)
        .fetch_all(&mut **transaction)
        .await?;
    rows.iter().map(agent_team_run_from_row).collect()
}

async fn load_agent_team_policy_in_tx(
    transaction: &mut Transaction<'_, Sqlite>,
    thread_id: &str,
) -> Result<AgentTeamPolicy, CoreError> {
    let raw: Option<String> =
        sqlx::query_scalar("SELECT agent_team_policy_json FROM proj_threads WHERE thread_id = ?")
            .bind(thread_id)
            .fetch_optional(&mut **transaction)
            .await?
            .flatten();
    Ok(parse_agent_team_policy_json(raw)?.unwrap_or_default())
}

async fn insert_agent_team_run_in_tx(
    transaction: &mut Transaction<'_, Sqlite>,
    run: &AgentTeamRunSummary,
) -> Result<(), CoreError> {
    let merge_conflict_json = match &run.merge_conflict {
        Some(conflict) => Some(serde_json::to_string(conflict)?),
        None => None,
    };
    let usage_json = match &run.usage {
        Some(usage) => Some(serde_json::to_string(usage)?),
        None => None,
    };
    let task_packet_json = serde_json::to_string(&run.task_packet)?;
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
    .execute(&mut **transaction)
    .await?;
    Ok(())
}

async fn insert_agent_team_item_in_tx(
    transaction: &mut Transaction<'_, Sqlite>,
    run_id: &str,
    kind: AgentTeamItemKind,
    text: &str,
    tool_name: Option<&str>,
    created_at: i64,
) -> Result<AgentTeamRunItem, CoreError> {
    let last_sequence: Option<i64> =
        sqlx::query_scalar("SELECT last_sequence FROM proj_agent_team_runs WHERE run_id = ?")
            .bind(run_id)
            .fetch_optional(&mut **transaction)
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
    .execute(&mut **transaction)
    .await?;
    sqlx::query(
        "UPDATE proj_agent_team_runs SET item_count = item_count + 1, last_sequence = ? \
         WHERE run_id = ?",
    )
    .bind(next_sequence)
    .bind(run_id)
    .execute(&mut **transaction)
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

async fn cancel_agent_team_pending_approvals_in_tx(
    transaction: &mut Transaction<'_, Sqlite>,
    run_id: &str,
    now: i64,
) -> Result<Vec<Approval>, CoreError> {
    let sql = format!(
        "SELECT {APPROVAL_COLUMNS} FROM proj_approvals \
         WHERE agent_team_run_id = ? AND status = 'pending' \
         ORDER BY created_at, approval_id"
    );
    let rows = sqlx::query(AssertSqlSafe(sql))
        .bind(run_id)
        .fetch_all(&mut **transaction)
        .await?;
    let decision = ApprovalDecision {
        outcome: ApprovalOutcome::Cancelled,
        modified_input: None,
        answer: None,
        answers: None,
        answers_grouped: None,
    };
    let decision_json = serde_json::to_string(&decision)?;
    let mut cancelled = Vec::with_capacity(rows.len());
    for row in &rows {
        let mut approval = approval_from_row(row)?;
        sqlx::query(
            "UPDATE proj_approvals SET status = 'cancelled', decision_json = ?, resolved_at = ? \
             WHERE approval_id = ?",
        )
        .bind(&decision_json)
        .bind(now)
        .bind(&approval.approval_id)
        .execute(&mut **transaction)
        .await?;
        approval.status = ApprovalStatus::Cancelled;
        approval.decision = Some(decision.clone());
        approval.resolved_at = Some(now);
        cancelled.push(approval);
    }
    Ok(cancelled)
}

/// Cancel every active or queued Agent Team child run of a thread inside a caller transaction.
pub(super) async fn cancel_agent_team_runs_for_thread_in_tx(
    transaction: &mut Transaction<'_, Sqlite>,
    parent_thread_id: &str,
    now: i64,
) -> Result<(Vec<AgentTeamRunSummary>, Vec<Approval>), CoreError> {
    let sql = format!(
        "SELECT {AGENT_TEAM_RUN_COLUMNS} FROM proj_agent_team_runs \
         WHERE parent_thread_id = ? AND status IN \
         ('queued', 'preparing', 'running', 'waiting_approval') \
         ORDER BY created_at ASC, run_id ASC"
    );
    let rows = sqlx::query(AssertSqlSafe(sql))
        .bind(parent_thread_id)
        .fetch_all(&mut **transaction)
        .await?;
    let mut runs = Vec::with_capacity(rows.len());
    let mut approvals = Vec::new();
    for row in &rows {
        let mut run = agent_team_run_from_row(row)?;
        let cancelled = sqlx::query(
            "UPDATE proj_agent_team_runs SET status = 'cancelled', finished_at = ? \
             WHERE run_id = ? AND status NOT IN \
             ('completed', 'failed', 'cancelled', 'interrupted')",
        )
        .bind(now)
        .bind(&run.run_id)
        .execute(&mut **transaction)
        .await?;
        if cancelled.rows_affected() == 0 {
            continue;
        }
        run.status = AgentTeamRunStatus::Cancelled;
        run.finished_at = Some(now);
        approvals.extend(
            cancel_agent_team_pending_approvals_in_tx(transaction, &run.run_id, now).await?,
        );
        runs.push(run);
    }
    Ok((runs, approvals))
}

struct ResolvedAgentTeamTarget {
    role_id: Option<String>,
    role_display_name: Option<String>,
    title: Option<String>,
    provider: String,
    model: String,
    reasoning_effort: Option<String>,
    permission_policy: AgentTeamPermissionPolicy,
    task_packet: AgentTeamTaskPacket,
    is_review: bool,
    auto_feedback: Option<bool>,
}

/// Clamp a child run's permission policy to what its delegating parent may grant.
///
/// A read-only parent can never dispatch a writing child, an isolated-write parent keeps write
/// children inside their own worktree, and an auto-write parent cannot widen a child to full
/// access. Only a full-access parent may grant the requested full-access policy.
fn clamp_child_permission(
    parent: AgentTeamPermissionPolicy,
    child: AgentTeamPermissionPolicy,
) -> AgentTeamPermissionPolicy {
    let child = match child {
        AgentTeamPermissionPolicy::Unknown => AgentTeamPermissionPolicy::ReadOnly,
        other => other,
    };
    match parent {
        AgentTeamPermissionPolicy::ReadOnly | AgentTeamPermissionPolicy::Unknown => {
            AgentTeamPermissionPolicy::ReadOnly
        }
        AgentTeamPermissionPolicy::IsolatedWrite => match child {
            AgentTeamPermissionPolicy::AutoWrite
            | AgentTeamPermissionPolicy::IsolatedWrite
            | AgentTeamPermissionPolicy::FullAccess => AgentTeamPermissionPolicy::IsolatedWrite,
            _ => AgentTeamPermissionPolicy::ReadOnly,
        },
        AgentTeamPermissionPolicy::AutoWrite => match child {
            AgentTeamPermissionPolicy::FullAccess => AgentTeamPermissionPolicy::AutoWrite,
            other => other,
        },
        AgentTeamPermissionPolicy::FullAccess => child,
    }
}

/// Whether a run targeted by a caller is inside that caller's direct child subtree.
fn agent_team_run_in_caller_scope(run: &AgentTeamRunSummary, caller_run_id: Option<&str>) -> bool {
    match caller_run_id {
        Some(parent_run_id) => run.parent_run_id.as_deref() == Some(parent_run_id),
        None => true,
    }
}

fn non_empty_trimmed(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|value| !value.is_empty())
}

fn default_model_for_provider(
    summaries: &[braid_protocol::host::ProviderSummary],
    provider: &str,
) -> Option<String> {
    summaries
        .iter()
        .find(|summary| summary.provider_id.eq_ignore_ascii_case(provider))
        .and_then(|summary| summary.models.first())
        .map(|model| model.model_id.trim().to_owned())
        .filter(|model| !model.is_empty())
}

fn default_title_for_target(
    role_display_name: Option<&str>,
    provider: &str,
    task_packet: &AgentTeamTaskPacket,
) -> String {
    let goal = task_packet
        .goal
        .trim()
        .lines()
        .next()
        .unwrap_or_default()
        .trim();
    if !goal.is_empty() {
        let mut end = goal.len().min(80);
        while end > 0 && !goal.is_char_boundary(end) {
            end -= 1;
        }
        return goal[..end].to_owned();
    }
    if let Some(display) = role_display_name.filter(|name| !name.trim().is_empty()) {
        return format!("{} run", display.trim());
    }
    format!("{provider} run")
}

fn synthetic_agent_team_profile(run: &AgentTeamRunSummary) -> AgentTeamRoleProfile {
    AgentTeamRoleProfile {
        role_id: run.role_id.clone().unwrap_or_else(|| "custom".to_owned()),
        display_name: run.title.clone(),
        builtin: false,
        provider: run.provider.clone(),
        model: run.model.clone(),
        reasoning_effort: run.reasoning_effort.clone(),
        permission_policy: run.permission_policy,
        prefer_heterogeneous: false,
        system_prompt: String::new(),
        prompt_source: agent_team_roles::LAYER_BUILTIN.to_owned(),
        inherited_from: agent_team_roles::LAYER_BUILTIN.to_owned(),
        updated_at: run.created_at,
        can_delegate: false,
        max_child_depth: 0,
    }
}

fn parse_verdict(expected: Option<&str>) -> AgentTeamVerdict {
    match expected
        .map(str::trim)
        .unwrap_or_default()
        .to_ascii_lowercase()
        .replace(['-', ' '], "_")
        .as_str()
    {
        "blocked" => AgentTeamVerdict::Blocked,
        "gap" => AgentTeamVerdict::Gap,
        "approved" => AgentTeamVerdict::Approved,
        "changes_requested" => AgentTeamVerdict::ChangesRequested,
        _ => AgentTeamVerdict::Done,
    }
}

fn normalized_tool_name(name: &str) -> String {
    name.chars()
        .filter(|character| character.is_ascii_alphanumeric())
        .map(|character| character.to_ascii_lowercase())
        .collect()
}

fn payload_command(payload: &serde_json::Value) -> Option<String> {
    for key in ["command", "CommandLine", "cmd", "script"] {
        match payload.get(key) {
            Some(serde_json::Value::String(text)) if !text.trim().is_empty() => {
                return Some(text.clone());
            }
            Some(serde_json::Value::Array(parts)) => {
                let joined = parts
                    .iter()
                    .filter_map(serde_json::Value::as_str)
                    .collect::<Vec<_>>()
                    .join(" ");
                if !joined.trim().is_empty() {
                    return Some(joined);
                }
            }
            _ => {}
        }
    }
    None
}

/// Detect a `sed` script that writes to disk or executes a shell command.
fn sed_script_is_unsafe(script: &str) -> bool {
    for clause in script.split([';', '\n']) {
        let mut rest = clause.trim();
        loop {
            rest = rest.trim_start();
            if rest.is_empty() {
                break;
            }
            if let Some(after) = rest.strip_prefix('$') {
                rest = after;
            } else if let Some(after) = rest.strip_prefix('/') {
                let bytes = after.as_bytes();
                let mut index = 0;
                let mut escaped = false;
                while index < bytes.len() {
                    let byte = bytes[index];
                    if escaped {
                        escaped = false;
                    } else if byte == b'\\' {
                        escaped = true;
                    } else if byte == b'/' {
                        break;
                    }
                    index += 1;
                }
                if index >= bytes.len() {
                    break;
                }
                rest = &after[index + 1..];
            } else if rest.starts_with('\\') {
                if rest.len() >= 4 {
                    rest = &rest[4..];
                } else {
                    break;
                }
            } else if rest
                .chars()
                .next()
                .is_some_and(|character| character.is_ascii_digit())
            {
                rest = rest.trim_start_matches(|character: char| character.is_ascii_digit());
            } else {
                break;
            }
            rest = rest.trim_start();
            if let Some(after) = rest.strip_prefix('~') {
                rest = after.trim_start_matches(|character: char| character.is_ascii_digit());
            }
            if let Some(after) = rest.strip_prefix(',') {
                rest = after;
                continue;
            }
            if let Some(after) = rest.strip_prefix('!') {
                rest = after;
                continue;
            }
            break;
        }
        rest = rest.trim_start();
        let mut characters = rest.chars();
        let Some(command) = characters.next() else {
            continue;
        };
        if matches!(command, 'w' | 'W' | 'e') {
            return true;
        }
        if matches!(command, 's' | 'y') {
            let after_command = characters.as_str();
            if let Some(delimiter) = after_command.chars().next()
                && delimiter != '\\'
                && delimiter != '\n'
            {
                let mut delimiters = 0usize;
                let mut escaped = false;
                let mut tail = "";
                for (index, character) in after_command.char_indices().skip(1) {
                    if escaped {
                        escaped = false;
                    } else if character == '\\' {
                        escaped = true;
                    } else if character == delimiter {
                        delimiters += 1;
                        if delimiters == 2 {
                            tail = &after_command[index + character.len_utf8()..];
                            break;
                        }
                    }
                }
                let flags = tail.split_whitespace().next().unwrap_or("");
                if flags.contains('w') || flags.contains('W') || flags.contains('e') {
                    return true;
                }
            }
        }
    }
    false
}

/// A read-only `sed` invocation: no in-place writes, no external script files, no `w`/`e`.
fn sed_command_is_read_only(args: &[&str]) -> bool {
    let mut script_follows = false;
    for arg in args {
        if script_follows {
            script_follows = false;
            if sed_script_is_unsafe(arg) {
                return false;
            }
            continue;
        }
        if let Some(value) = arg.strip_prefix("--expression=") {
            if sed_script_is_unsafe(value) {
                return false;
            }
            continue;
        }
        if *arg == "--expression" || *arg == "-e" {
            script_follows = true;
            continue;
        }
        if *arg == "--in-place"
            || arg.starts_with("--in-place=")
            || *arg == "--file"
            || arg.starts_with("--file=")
        {
            return false;
        }
        if let Some(flags) = arg.strip_prefix('-')
            && !arg.starts_with("--")
        {
            if flags.contains('i') || flags.contains('f') {
                return false;
            }
            if flags.contains('e') {
                script_follows = true;
            }
            continue;
        }
        if sed_script_is_unsafe(arg) {
            return false;
        }
    }
    true
}

/// A read-only `git` invocation from the strict whitelist.
fn git_command_is_read_only(args: &[&str]) -> bool {
    let Some(&subcommand) = args.first() else {
        return false;
    };
    let rest = &args[1..];
    if rest
        .iter()
        .any(|arg| *arg == "--output" || arg.starts_with("--output="))
    {
        return false;
    }
    match subcommand {
        "status" | "log" | "show" | "rev-parse" | "ls-files" | "blame" | "describe"
        | "shortlog" => true,
        "diff" => !rest.contains(&"--ext-diff"),
        "branch" => rest.iter().all(|arg| {
            matches!(
                *arg,
                "--list"
                    | "-l"
                    | "-a"
                    | "-r"
                    | "-v"
                    | "-vv"
                    | "--show-current"
                    | "--all"
                    | "--remotes"
                    | "--verbose"
                    | "--no-color"
                    | "--color"
                    | "--color=never"
                    | "--no-column"
            )
        }),
        _ => false,
    }
}

/// Split one shell-like command segment into words while honouring quotes.
fn command_tokens(segment: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut has_token = false;
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for character in segment.chars() {
        if escaped {
            current.push(character);
            escaped = false;
            has_token = true;
            continue;
        }
        if character == '\\' && quote != Some('\'') {
            escaped = true;
            continue;
        }
        if let Some(active) = quote {
            if character == active {
                quote = None;
            } else {
                current.push(character);
            }
            has_token = true;
            continue;
        }
        if character == '\'' || character == '"' {
            quote = Some(character);
            has_token = true;
            continue;
        }
        if character.is_whitespace() {
            if has_token {
                tokens.push(std::mem::take(&mut current));
                has_token = false;
            }
            continue;
        }
        current.push(character);
        has_token = true;
    }
    if escaped {
        current.push('\\');
        has_token = true;
    }
    if has_token {
        tokens.push(current);
    }
    tokens
}

/// Fail-closed read-only command classification for the read-only agent_team guardrail.
fn command_is_mutating(command: &str) -> bool {
    let trimmed = command.trim();
    if trimmed.is_empty() {
        return false;
    }
    if trimmed.contains('>')
        || trimmed.contains("<<")
        || trimmed.contains("$(")
        || trimmed.contains('`')
    {
        return true;
    }
    for segment in trimmed.split([';', '\n', '|', '&']) {
        let segment = segment.trim();
        if segment.is_empty() {
            continue;
        }
        let mut tokens = command_tokens(segment);
        while let Some(first) = tokens.first() {
            if first.contains('=') && !first.starts_with('-') {
                tokens.remove(0);
                continue;
            }
            if matches!(
                first.as_str(),
                "sudo" | "command" | "builtin" | "exec" | "env"
            ) {
                tokens.remove(0);
                continue;
            }
            break;
        }
        let Some(program) = tokens.first() else {
            continue;
        };
        let program = program
            .rsplit('/')
            .next()
            .unwrap_or(program)
            .to_ascii_lowercase();
        let args: Vec<&str> = tokens.iter().skip(1).map(String::as_str).collect();
        let read_only = match program.as_str() {
            "rg" | "grep" | "ls" | "cat" | "head" | "tail" | "wc" | "stat" | "pwd" | "which"
            | "tree" | "file" | "nl" => true,
            "sed" => sed_command_is_read_only(&args),
            "find" => !args.iter().any(|arg| {
                matches!(*arg, "-delete" | "-exec" | "-execdir" | "-ok" | "-okdir")
                    || arg.starts_with("-fprint")
                    || arg.starts_with("-fprintf")
                    || arg.starts_with("-fls")
            }),
            "git" => git_command_is_read_only(&args),
            _ => false,
        };
        if !read_only {
            return true;
        }
    }
    false
}

fn approval_request_is_mutating(request: &ApprovalRequest) -> bool {
    let tool_name = request.tool_name.as_deref().unwrap_or_default();
    let normalized = normalized_tool_name(tool_name);
    let category = tool_activity::classify(tool_name, &request.payload).category;
    if matches!(
        category,
        ToolCallCategory::FileChange | ToolCallCategory::Subagent
    ) {
        return true;
    }
    if let Some(command) = request
        .command
        .as_deref()
        .map(str::trim)
        .filter(|command| !command.is_empty())
        .map(str::to_owned)
        .or_else(|| payload_command(&request.payload))
        && command_is_mutating(&command)
    {
        return true;
    }
    if matches!(
        category,
        ToolCallCategory::FileRead
            | ToolCallCategory::FileSearch
            | ToolCallCategory::WebSearch
            | ToolCallCategory::WebFetch
            | ToolCallCategory::TodoList
            | ToolCallCategory::ContextCompaction
            | ToolCallCategory::Skill
    ) {
        return false;
    }
    if matches!(category, ToolCallCategory::Command) {
        return request
            .command
            .as_deref()
            .map(str::trim)
            .filter(|command| !command.is_empty())
            .map(command_is_mutating)
            .or_else(|| {
                payload_command(&request.payload).map(|command| command_is_mutating(&command))
            })
            .unwrap_or(true);
    }
    normalized.contains("write")
        || normalized.contains("edit")
        || normalized.contains("delete")
        || normalized.contains("remove")
        || normalized.contains("patch")
        || normalized.contains("create")
        || normalized.contains("rename")
        || normalized.contains("move")
        || normalized.contains("mkdir")
        || normalized.contains("chmod")
        || normalized.contains("shell")
        || normalized.contains("exec")
        || normalized.contains("bash")
        || matches!(
            category,
            ToolCallCategory::Unknown | ToolCallCategory::Dynamic
        )
}

fn agent_team_guardrail_violation(
    permission_policy: AgentTeamPermissionPolicy,
    kind: ApprovalKind,
    request: &ApprovalRequest,
) -> Option<(String, String)> {
    if !matches!(
        permission_policy,
        AgentTeamPermissionPolicy::ReadOnly | AgentTeamPermissionPolicy::Unknown
    ) {
        return None;
    }
    if kind != ApprovalKind::ToolApproval || !approval_request_is_mutating(request) {
        return None;
    }
    let tool = request
        .tool_name
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .unwrap_or("tool");
    let detail = match request
        .command
        .as_deref()
        .map(str::trim)
        .filter(|command| !command.is_empty())
        .map(str::to_owned)
        .or_else(|| payload_command(&request.payload))
    {
        Some(command) => format!("`{tool}` requested a mutating command: {command}"),
        None => format!("`{tool}` requested a mutating or non-read-only action"),
    };
    Some(("read_only_guardrail".to_owned(), detail))
}

/// Wake turn planned for the lead session when a root Agent Team run finishes.
struct AgentTeamFeedbackDispatch {
    thread: Thread,
    turn: Turn,
    cwd: PathBuf,
}

/// Outcome of planning the automatic lead feedback of one finished Agent Team run.
#[derive(Default)]
struct PlannedAgentTeamFeedback {
    /// Whether the run row was marked as summarized to the lead.
    marked_summarized: bool,
    /// Turn lifecycle events to append to the completion transaction.
    events: Vec<(&'static str, ServerEvent)>,
    /// Dispatch to run after the transaction commits when the lead thread was idle.
    dispatch: Option<AgentTeamFeedbackDispatch>,
}

/// Build the structured lead feedback message for one finished Agent Team run.
fn agent_team_feedback_message(run: &AgentTeamRunSummary) -> String {
    let mut message = format!(
        "[Agent Team feedback: {} ({})]\nRole: {}\nProvider: {} / {}\nStatus: {}\n",
        run.title,
        run.run_id,
        run.role_id.as_deref().unwrap_or("direct"),
        run.provider,
        run.model,
        run.status.as_str(),
    );
    if let Some(verdict) = run.verdict {
        message.push_str(&format!("Verdict: {}\n", verdict.as_str()));
    }
    if let Some(goal) = non_empty_trimmed(Some(run.task_packet.goal.as_str())) {
        message.push_str(&format!("Goal: {goal}\n"));
    }
    if let Some(error_code) = non_empty_trimmed(run.error_code.as_deref()) {
        message.push_str(&format!("Error code: {error_code}\n"));
    }
    if let Some(error_message) = non_empty_trimmed(run.error_message.as_deref()) {
        message.push_str(&format!("Error message: {error_message}\n"));
    }
    if let Some(summary) = non_empty_trimmed(run.result_summary.as_deref()) {
        message.push_str("\nResult:\n");
        for line in summary.lines() {
            message.push_str("> ");
            message.push_str(line);
            message.push('\n');
        }
    }
    message
        .push_str("\nReview this Agent Team result and continue processing the parent thread.\n");
    message
}

impl Actor {
    async fn release_agent_team_approval_waiters(&self, thread_id: &str, approvals: &[Approval]) {
        for approval in approvals {
            let request_id = approval
                .approval_id
                .split_once(':')
                .map(|(_, request)| request)
                .unwrap_or(&approval.approval_id);
            self.router.cancel(request_id);
        }
        let ids: Vec<String> = approvals
            .iter()
            .map(|approval| approval.approval_id.clone())
            .collect();
        if !ids.is_empty() {
            self.bus.remove_pending_approvals(thread_id, &ids);
        }
    }

    pub(super) async fn handle_agent_team_run_history(
        &self,
        command_id: String,
        params: AgentTeamRunHistoryParams,
        caller_run_id: Option<&str>,
    ) -> Result<CommandResponse, CoreError> {
        let run = match self.storage.get_agent_team_run(&params.run_id).await? {
            Some(run)
                if run.parent_thread_id == params.thread_id
                    && agent_team_run_in_caller_scope(&run, caller_run_id) =>
            {
                run
            }
            _ => {
                return Ok(rejected_response(
                    command_id,
                    ErrorCode::NotFound,
                    format!("agent_team run `{}` not found", params.run_id),
                ));
            }
        };
        let limit = params.limit.unwrap_or(100).clamp(1, 500);
        let after_sequence = params.after_sequence.max(0);
        let (items, has_more) = self
            .storage
            .list_agent_team_items(&run.run_id, after_sequence, limit)
            .await?;
        let next_after_sequence = items
            .last()
            .map(|item| item.sequence)
            .unwrap_or(after_sequence);
        Ok(CommandResponse {
            command_id,
            status: CommandStatus::Accepted,
            data: serde_json::to_value(AgentTeamRunHistoryResult {
                run_id: run.run_id,
                items,
                has_more,
                next_after_sequence,
            })?,
            error: None,
        })
    }

    pub(super) async fn plan_agent_team_run_spawn(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        params: AgentTeamRunSpawnParams,
        now: i64,
        caller_run_id: Option<String>,
    ) -> Result<Outcome, CoreError> {
        let Some(mut thread) = load_thread(transaction, &params.thread_id).await? else {
            return Ok(thread_not_found(&params.thread_id));
        };
        if thread.archived_at.is_some() {
            return Ok(Outcome::rejected_with(
                &params.thread_id,
                ErrorCode::InvalidState,
                "an archived thread cannot spawn Agent Team runs",
            ));
        }
        if params.targets.is_empty() {
            return Ok(Outcome::rejected_with(
                &params.thread_id,
                ErrorCode::ValidationFailed,
                "at least one Agent Team run target is required",
            ));
        }
        let permission_mode_changed = match params.permission_mode {
            Some(mode) if mode != thread.permission_mode => {
                sqlx::query(
                    "UPDATE proj_threads SET permission_mode = ?, updated_at = ? WHERE thread_id = ?",
                )
                .bind(mode.as_str())
                .bind(now)
                .bind(&thread.thread_id)
                .execute(&mut **transaction)
                .await?;
                thread.permission_mode = mode;
                thread.updated_at = now;
                true
            }
            _ => false,
        };
        let summaries = self.providers.summaries();
        let records = list_role_records_in_tx(transaction).await?;
        let caller_parent = match caller_run_id.as_deref() {
            Some(parent_run_id) => {
                let Some(parent) = load_agent_team_run_in_tx(transaction, parent_run_id).await?
                else {
                    return Ok(Outcome::rejected_with(
                        &params.thread_id,
                        ErrorCode::NotFound,
                        format!("parent agent_team run `{parent_run_id}` not found"),
                    ));
                };
                if parent.parent_thread_id != params.thread_id {
                    return Ok(Outcome::rejected_with(
                        &params.thread_id,
                        ErrorCode::InvalidState,
                        format!(
                            "parent agent_team run `{parent_run_id}` belongs to another thread"
                        ),
                    ));
                }
                if !matches!(
                    parent.status,
                    AgentTeamRunStatus::Preparing
                        | AgentTeamRunStatus::Running
                        | AgentTeamRunStatus::WaitingApproval
                ) {
                    return Ok(Outcome::rejected_with(
                        &params.thread_id,
                        ErrorCode::InvalidState,
                        format!(
                            "parent agent_team run `{parent_run_id}` is not active for delegation"
                        ),
                    ));
                }
                let Some(parent_profile) = parent.role_id.as_deref().and_then(|role_id| {
                    agent_team_roles::resolve_effective_role(
                        role_id,
                        &records,
                        Some(&thread.project_id),
                        Some(&thread.thread_id),
                        &summaries,
                    )
                }) else {
                    return Ok(Outcome::rejected_with(
                        &params.thread_id,
                        ErrorCode::InvalidState,
                        format!(
                            "parent agent_team run `{parent_run_id}` has no delegating role profile"
                        ),
                    ));
                };
                if !parent_profile.can_delegate {
                    return Ok(Outcome::rejected_with(
                        &params.thread_id,
                        ErrorCode::InvalidState,
                        format!(
                            "parent agent_team run `{parent_run_id}` with role `{}` cannot delegate child runs",
                            parent_profile.role_id
                        ),
                    ));
                }
                if parent.depth >= parent_profile.max_child_depth {
                    return Ok(Outcome::rejected_with(
                        &params.thread_id,
                        ErrorCode::InvalidState,
                        format!(
                            "parent agent_team run `{parent_run_id}` reached max child depth {}",
                            parent_profile.max_child_depth
                        ),
                    ));
                }
                Some(parent)
            }
            None => None,
        };
        let inherited_policy = match &caller_parent {
            Some(parent) => parent.permission_policy,
            None => agent_team_policy_for_permission_mode(thread.permission_mode),
        };
        let mut resolved = Vec::with_capacity(params.targets.len());
        for target in &params.targets {
            let AgentTeamRunSpawnTarget {
                role_id,
                provider,
                model,
                reasoning_effort,
                permission_policy,
                title,
                auto_feedback,
                task_packet,
            } = target.clone();
            let explicit_permission = permission_policy;
            if matches!(
                explicit_permission,
                Some(AgentTeamPermissionPolicy::Unknown)
            ) {
                return Ok(Outcome::rejected_with(
                    &params.thread_id,
                    ErrorCode::ValidationFailed,
                    "unknown agent_team permission_policy",
                ));
            }
            let requested_role = non_empty_trimmed(role_id.as_deref()).map(str::to_owned);
            let explicit_provider = non_empty_trimmed(provider.as_deref()).map(str::to_owned);
            let explicit_model = non_empty_trimmed(model.as_deref()).map(str::to_owned);
            let explicit_effort = non_empty_trimmed(reasoning_effort.as_deref()).map(str::to_owned);
            let (resolved_role_id, display_name, provider_id, model_id, effort, policy) =
                if let Some(role_id) = requested_role {
                    if let Err(CoreError::InvalidInput(message)) =
                        agent_team_roles::validate_role_id(&role_id)
                    {
                        return Ok(Outcome::rejected_with(
                            &params.thread_id,
                            ErrorCode::ValidationFailed,
                            message,
                        ));
                    }
                    let Some(profile) = agent_team_roles::resolve_effective_role(
                        &role_id,
                        &records,
                        Some(&thread.project_id),
                        Some(&thread.thread_id),
                        &summaries,
                    ) else {
                        return Ok(Outcome::rejected_with(
                            &params.thread_id,
                            ErrorCode::NotFound,
                            format!("agent_team role `{role_id}` does not exist"),
                        ));
                    };
                    let (provider_id, model_id, effort) = if let Some(explicit_provider) =
                        explicit_provider
                    {
                        let model_id = explicit_model
                            .clone()
                            .or_else(|| {
                                provider_equals(&explicit_provider, &profile.provider)
                                    .then(|| profile.model.clone())
                            })
                            .or_else(|| default_model_for_provider(&summaries, &explicit_provider))
                            .unwrap_or_else(|| "default".to_owned());
                        let effort = explicit_effort.clone().or_else(|| {
                            provider_equals(&explicit_provider, &profile.provider)
                                .then(|| profile.reasoning_effort.clone())
                                .flatten()
                        });
                        (explicit_provider, model_id, effort)
                    } else if profile.prefer_heterogeneous {
                        let avoid = vec![thread.provider.clone()];
                        let choice = agent_team_roles::select_heterogeneous_provider(
                            &profile.provider,
                            &profile.model,
                            profile.reasoning_effort.as_deref(),
                            true,
                            &avoid,
                            &summaries,
                        );
                        let model_id = explicit_model
                            .clone()
                            .unwrap_or_else(|| choice.model.clone());
                        let effort = explicit_effort
                            .clone()
                            .or_else(|| choice.reasoning_effort.clone());
                        (choice.provider, model_id, effort)
                    } else {
                        let model_id = explicit_model
                            .clone()
                            .unwrap_or_else(|| profile.model.clone());
                        let effort = explicit_effort
                            .clone()
                            .or_else(|| profile.reasoning_effort.clone());
                        (profile.provider.clone(), model_id, effort)
                    };
                    let policy = explicit_permission.unwrap_or(inherited_policy);
                    let policy = if policy == AgentTeamPermissionPolicy::Unknown {
                        AgentTeamPermissionPolicy::ReadOnly
                    } else {
                        policy
                    };
                    (
                        Some(role_id),
                        Some(profile.display_name.clone()),
                        provider_id,
                        model_id,
                        effort,
                        policy,
                    )
                } else {
                    let Some(provider_id) = explicit_provider else {
                        return Ok(Outcome::rejected_with(
                            &params.thread_id,
                            ErrorCode::ValidationFailed,
                            "each agent_team target needs a role_id or an explicit provider",
                        ));
                    };
                    let model_id = explicit_model
                        .clone()
                        .or_else(|| default_model_for_provider(&summaries, &provider_id))
                        .unwrap_or_else(|| "default".to_owned());
                    let policy = explicit_permission.unwrap_or(inherited_policy);
                    let policy = if policy == AgentTeamPermissionPolicy::Unknown {
                        AgentTeamPermissionPolicy::ReadOnly
                    } else {
                        policy
                    };
                    (
                        None,
                        None,
                        provider_id,
                        model_id,
                        explicit_effort.clone(),
                        policy,
                    )
                };
            let is_review = resolved_role_id.as_deref() == Some(BUILTIN_ROLE_REVIEWER)
                || params.trigger_source == AgentTeamTriggerSource::CrossReview;
            let policy = match &caller_parent {
                Some(parent) => clamp_child_permission(parent.permission_policy, policy),
                None => policy,
            };
            resolved.push(ResolvedAgentTeamTarget {
                role_id: resolved_role_id,
                role_display_name: display_name,
                title: non_empty_trimmed(title.as_deref()).map(str::to_owned),
                provider: provider_id,
                model: model_id,
                reasoning_effort: effort,
                permission_policy: policy,
                task_packet,
                is_review,
                auto_feedback,
            });
        }

        let mut policy = load_agent_team_policy_in_tx(transaction, &thread.thread_id).await?;
        let review_count = resolved.iter().filter(|target| target.is_review).count() as u32;
        if review_count > 0
            && policy.review_rounds_used.saturating_add(review_count) > policy.review_rounds_limit
        {
            return Ok(Outcome {
                thread_id: params.thread_id.clone(),
                events: Vec::new(),
                notices: Vec::new(),
                host_events: Vec::new(),
                data: json!({ "error_code": "review_budget_exhausted" }),
                actions: Vec::new(),
                status: CommandStatus::Rejected,
                error: Some(ErrorBody {
                    code: ErrorCode::QuotaExceeded,
                    message: format!(
                        "review_budget_exhausted: used {} of {} review rounds",
                        policy.review_rounds_used, policy.review_rounds_limit
                    ),
                    detail: None,
                }),
                terminal_cleanup: None,
            });
        }

        let active_runs =
            list_agent_team_runs_by_status_in_tx(transaction, &thread.thread_id).await?;
        let queued_runs = list_queued_agent_team_runs_in_tx(transaction, &thread.thread_id).await?;
        let active_main_turns: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM proj_turns \
             WHERE thread_id = ? AND status IN ('preparing', 'running', 'waiting_approval')",
        )
        .bind(&thread.thread_id)
        .fetch_one(&mut **transaction)
        .await?;
        let has_active_main_turn = active_main_turns > 0;
        let has_active_write_child = active_runs.iter().chain(queued_runs.iter()).any(|run| {
            matches!(
                run.permission_policy,
                AgentTeamPermissionPolicy::AutoWrite
                    | AgentTeamPermissionPolicy::IsolatedWrite
                    | AgentTeamPermissionPolicy::FullAccess
            )
        });
        let batch_write_count = resolved
            .iter()
            .filter(|target| {
                matches!(
                    target.permission_policy,
                    AgentTeamPermissionPolicy::AutoWrite
                        | AgentTeamPermissionPolicy::IsolatedWrite
                        | AgentTeamPermissionPolicy::FullAccess
                )
            })
            .count();
        let max_concurrency = policy.max_concurrency.max(1) as usize;
        let mut active_slots = active_runs.len();
        let mut runs = Vec::with_capacity(resolved.len());
        let mut actions = Vec::new();
        let mut events: Vec<(&'static str, ServerEvent)> = Vec::new();
        if permission_mode_changed {
            events.push((
                "thread_updated",
                ServerEvent::ThreadUpdated {
                    thread: thread.clone(),
                },
            ));
        }
        let mut next_review_round = policy.review_rounds_used;

        for target in resolved {
            let isolation_mode = match target.permission_policy {
                AgentTeamPermissionPolicy::ReadOnly | AgentTeamPermissionPolicy::Unknown => {
                    AgentTeamIsolationMode::SharedRead
                }
                AgentTeamPermissionPolicy::IsolatedWrite => {
                    AgentTeamIsolationMode::IsolatedWorktree
                }
                AgentTeamPermissionPolicy::AutoWrite | AgentTeamPermissionPolicy::FullAccess => {
                    if has_active_main_turn || has_active_write_child || batch_write_count >= 2 {
                        AgentTeamIsolationMode::IsolatedWorktree
                    } else {
                        AgentTeamIsolationMode::SharedWrite
                    }
                }
            };
            let worktree_merge_state = if isolation_mode == AgentTeamIsolationMode::IsolatedWorktree
            {
                AgentTeamWorktreeMergeState::Pending
            } else {
                AgentTeamWorktreeMergeState::None
            };
            let workspace_id = if isolation_mode == AgentTeamIsolationMode::IsolatedWorktree {
                uuid::Uuid::now_v7().to_string()
            } else {
                thread.workspace_id.clone()
            };
            let status = if active_slots < max_concurrency {
                active_slots += 1;
                AgentTeamRunStatus::Preparing
            } else {
                AgentTeamRunStatus::Queued
            };
            let review_round = if target.is_review {
                next_review_round += 1;
                next_review_round
            } else {
                0
            };
            let run_id = uuid::Uuid::now_v7().to_string();
            let title = target.title.unwrap_or_else(|| {
                default_title_for_target(
                    target.role_display_name.as_deref(),
                    &target.provider,
                    &target.task_packet,
                )
            });
            let (parent_run_id, depth, auto_feedback) = match &caller_parent {
                Some(parent) => (Some(parent.run_id.clone()), parent.depth + 1, false),
                None => (None, 0, target.auto_feedback.unwrap_or(true)),
            };
            let run = AgentTeamRunSummary {
                run_id: run_id.clone(),
                parent_thread_id: thread.thread_id.clone(),
                parent_turn_id: params.parent_turn_id.clone(),
                trigger_source: params.trigger_source,
                role_id: target.role_id,
                title,
                provider: target.provider,
                provider_session_id: None,
                model: target.model,
                reasoning_effort: target.reasoning_effort,
                permission_policy: target.permission_policy,
                isolation_mode,
                workspace_id,
                worktree_branch: None,
                worktree_merge_state,
                merge_conflict: None,
                task_packet: target.task_packet,
                status,
                verdict: None,
                result_summary: None,
                error_code: None,
                error_message: None,
                usage: None,
                changed_files: Vec::new(),
                review_round,
                summarized_to_lead: false,
                item_count: 0,
                last_sequence: 0,
                created_at: now,
                started_at: None,
                finished_at: None,
                parent_run_id,
                depth,
                auto_feedback,
            };
            insert_agent_team_run_in_tx(transaction, &run).await?;
            events.push((
                "agent_team_run_updated",
                ServerEvent::AgentTeamRunUpdated { run: run.clone() },
            ));
            if status == AgentTeamRunStatus::Preparing {
                actions.push(Action::AgentTeamDispatch {
                    run_id: run_id.clone(),
                });
            }
            runs.push(run);
        }

        if review_count > 0 {
            policy.review_rounds_used = next_review_round;
            let policy_json = serde_json::to_string(&policy)?;
            sqlx::query(
                "UPDATE proj_threads SET agent_team_policy_json = ?, updated_at = ? \
                 WHERE thread_id = ?",
            )
            .bind(policy_json)
            .bind(now)
            .bind(&thread.thread_id)
            .execute(&mut **transaction)
            .await?;
            events.push((
                "agent_team_policy_updated",
                ServerEvent::AgentTeamPolicyUpdated {
                    thread_id: thread.thread_id.clone(),
                    policy,
                },
            ));
        }

        let mut outcome = Outcome::accepted(&params.thread_id);
        outcome.events = events;
        outcome.actions = actions;
        outcome.data = serde_json::to_value(AgentTeamRunSpawnResult { runs: runs.clone() })?;
        Ok(outcome)
    }

    pub(super) async fn plan_agent_team_run_steer(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        params: AgentTeamRunSteerParams,
        now: i64,
        caller_run_id: Option<&str>,
    ) -> Result<Outcome, CoreError> {
        let Some(run) = load_agent_team_run_in_tx(transaction, &params.run_id).await? else {
            return Ok(Outcome::rejected_with(
                &params.thread_id,
                ErrorCode::NotFound,
                format!("agent_team run `{}` not found", params.run_id),
            ));
        };
        if run.parent_thread_id != params.thread_id
            || !agent_team_run_in_caller_scope(&run, caller_run_id)
        {
            return Ok(Outcome::rejected_with(
                &params.thread_id,
                ErrorCode::NotFound,
                format!("agent_team run `{}` not found", params.run_id),
            ));
        }
        if !matches!(
            run.status,
            AgentTeamRunStatus::Preparing
                | AgentTeamRunStatus::Running
                | AgentTeamRunStatus::WaitingApproval
        ) {
            return Ok(Outcome::rejected_with(
                &params.thread_id,
                ErrorCode::InvalidState,
                format!("agent_team run `{}` is not active", params.run_id),
            ));
        }
        let text = params.text.trim();
        if text.is_empty() {
            return Ok(Outcome::rejected_with(
                &params.thread_id,
                ErrorCode::ValidationFailed,
                "steer text must not be empty",
            ));
        }
        let item = insert_agent_team_item_in_tx(
            transaction,
            &run.run_id,
            AgentTeamItemKind::UserSteer,
            text,
            None,
            now,
        )
        .await?;
        let updated = load_agent_team_run_in_tx(transaction, &run.run_id)
            .await?
            .ok_or(CoreError::NotFound)?;
        let mut outcome = Outcome::accepted(&params.thread_id);
        outcome.events.push((
            "agent_team_run_item_appended",
            ServerEvent::AgentTeamRunItemAppended { item },
        ));
        outcome.events.push((
            "agent_team_run_updated",
            ServerEvent::AgentTeamRunUpdated {
                run: updated.clone(),
            },
        ));
        outcome.actions.push(Action::AgentTeamSteer {
            run_id: run.run_id,
            text: text.to_owned(),
        });
        outcome.data = serde_json::to_value(updated)?;
        Ok(outcome)
    }

    pub(super) async fn plan_agent_team_run_followup(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        params: AgentTeamRunFollowupParams,
        now: i64,
        caller_run_id: Option<&str>,
    ) -> Result<Outcome, CoreError> {
        if self.reservation_held(&Self::agent_team_merge_operation_key(&params.run_id)) {
            return Err(CoreError::InvalidRequest(
                "agent_team worktree merge in progress".to_owned(),
            ));
        }
        let Some(thread) = load_thread(transaction, &params.thread_id).await? else {
            return Ok(thread_not_found(&params.thread_id));
        };
        if thread.archived_at.is_some() {
            return Err(CoreError::InvalidRequest(
                "cannot resume agent_team run on archived thread".to_owned(),
            ));
        }
        let Some(run) = load_agent_team_run_in_tx(transaction, &params.run_id).await? else {
            return Ok(Outcome::rejected_with(
                &params.thread_id,
                ErrorCode::NotFound,
                format!("agent_team run `{}` not found", params.run_id),
            ));
        };
        if run.parent_thread_id != params.thread_id
            || !agent_team_run_in_caller_scope(&run, caller_run_id)
        {
            return Ok(Outcome::rejected_with(
                &params.thread_id,
                ErrorCode::NotFound,
                format!("agent_team run `{}` not found", params.run_id),
            ));
        }
        if !agent_team_run_is_terminal(run.status) {
            return Ok(Outcome::rejected_with(
                &params.thread_id,
                ErrorCode::InvalidState,
                format!(
                    "agent_team run `{}` must be terminal before a follow-up",
                    params.run_id
                ),
            ));
        }
        let text = params.text.trim();
        if text.is_empty() {
            return Ok(Outcome::rejected_with(
                &params.thread_id,
                ErrorCode::ValidationFailed,
                "follow-up text must not be empty",
            ));
        }
        let item = insert_agent_team_item_in_tx(
            transaction,
            &run.run_id,
            AgentTeamItemKind::UserFollowup,
            text,
            None,
            now,
        )
        .await?;
        let policy = load_agent_team_policy_in_tx(transaction, &params.thread_id).await?;
        let max_concurrency = policy.max_concurrency.max(1) as usize;
        let active_count = list_agent_team_runs_by_status_in_tx(transaction, &params.thread_id)
            .await?
            .len();
        let status = if active_count < max_concurrency {
            AgentTeamRunStatus::Preparing
        } else {
            AgentTeamRunStatus::Queued
        };
        let worktree_merge_state = if run.isolation_mode == AgentTeamIsolationMode::IsolatedWorktree
        {
            AgentTeamWorktreeMergeState::Pending
        } else {
            AgentTeamWorktreeMergeState::None
        };
        sqlx::query(
            "UPDATE proj_agent_team_runs SET status = ?, finished_at = NULL, started_at = NULL, \
             verdict = NULL, result_summary = NULL, error_code = NULL, error_message = NULL, \
             usage_json = NULL, worktree_merge_state = ?, merge_conflict_json = NULL, \
             summarized_to_lead = 0 WHERE run_id = ?",
        )
        .bind(status.as_str())
        .bind(worktree_merge_state.as_str())
        .bind(&run.run_id)
        .execute(&mut **transaction)
        .await?;
        let updated = load_agent_team_run_in_tx(transaction, &run.run_id)
            .await?
            .ok_or(CoreError::NotFound)?;
        let mut outcome = Outcome::accepted(&params.thread_id);
        outcome.events.push((
            "agent_team_run_item_appended",
            ServerEvent::AgentTeamRunItemAppended { item },
        ));
        outcome.events.push((
            "agent_team_run_updated",
            ServerEvent::AgentTeamRunUpdated {
                run: updated.clone(),
            },
        ));
        if status == AgentTeamRunStatus::Preparing {
            outcome.actions.push(Action::AgentTeamDispatch {
                run_id: run.run_id.clone(),
            });
        }
        outcome.data = serde_json::to_value(updated)?;
        Ok(outcome)
    }

    pub(super) async fn plan_agent_team_run_cancel(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        params: AgentTeamRunCancelParams,
        now: i64,
        caller_run_id: Option<&str>,
    ) -> Result<Outcome, CoreError> {
        let Some(run) = load_agent_team_run_in_tx(transaction, &params.run_id).await? else {
            return Ok(Outcome::rejected_with(
                &params.thread_id,
                ErrorCode::NotFound,
                format!("agent_team run `{}` not found", params.run_id),
            ));
        };
        if run.parent_thread_id != params.thread_id
            || !agent_team_run_in_caller_scope(&run, caller_run_id)
        {
            return Ok(Outcome::rejected_with(
                &params.thread_id,
                ErrorCode::NotFound,
                format!("agent_team run `{}` not found", params.run_id),
            ));
        }
        if agent_team_run_is_terminal(run.status) {
            return Ok(Outcome::rejected_with(
                &params.thread_id,
                ErrorCode::InvalidState,
                format!("agent_team run `{}` is already terminal", params.run_id),
            ));
        }
        let was_active = matches!(
            run.status,
            AgentTeamRunStatus::Preparing
                | AgentTeamRunStatus::Running
                | AgentTeamRunStatus::WaitingApproval
        );
        sqlx::query(
            "UPDATE proj_agent_team_runs SET status = 'cancelled', finished_at = ? \
             WHERE run_id = ? AND status NOT IN \
             ('completed', 'failed', 'cancelled', 'interrupted')",
        )
        .bind(now)
        .bind(&run.run_id)
        .execute(&mut **transaction)
        .await?;
        let approvals =
            cancel_agent_team_pending_approvals_in_tx(transaction, &run.run_id, now).await?;
        let updated = load_agent_team_run_in_tx(transaction, &run.run_id)
            .await?
            .ok_or(CoreError::NotFound)?;
        let mut outcome = Outcome::accepted(&params.thread_id);
        for approval in &approvals {
            outcome.events.push((
                "approval_resolved",
                ServerEvent::ApprovalResolved {
                    approval: approval.clone(),
                },
            ));
        }
        outcome.events.push((
            "agent_team_run_updated",
            ServerEvent::AgentTeamRunUpdated {
                run: updated.clone(),
            },
        ));
        if was_active {
            outcome.actions.push(Action::AgentTeamCancel {
                run_id: run.run_id.clone(),
            });
        }
        if !approvals.is_empty() {
            outcome.actions.push(Action::ReleaseAgentTeamApprovals {
                thread_id: params.thread_id.clone(),
                approvals,
            });
        }
        outcome.actions.push(Action::DrainAgentTeamQueue {
            thread_id: params.thread_id.clone(),
        });
        outcome.data = serde_json::to_value(updated)?;
        Ok(outcome)
    }

    pub(super) async fn plan_agent_team_run_retry(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        params: AgentTeamRunRetryParams,
        now: i64,
        caller_run_id: Option<&str>,
    ) -> Result<Outcome, CoreError> {
        if self.reservation_held(&Self::agent_team_merge_operation_key(&params.run_id)) {
            return Err(CoreError::InvalidRequest(
                "agent_team worktree merge in progress".to_owned(),
            ));
        }
        let Some(thread) = load_thread(transaction, &params.thread_id).await? else {
            return Ok(thread_not_found(&params.thread_id));
        };
        if thread.archived_at.is_some() {
            return Err(CoreError::InvalidRequest(
                "cannot resume agent_team run on archived thread".to_owned(),
            ));
        }
        let Some(run) = load_agent_team_run_in_tx(transaction, &params.run_id).await? else {
            return Ok(Outcome::rejected_with(
                &params.thread_id,
                ErrorCode::NotFound,
                format!("agent_team run `{}` not found", params.run_id),
            ));
        };
        if run.parent_thread_id != params.thread_id
            || !agent_team_run_in_caller_scope(&run, caller_run_id)
        {
            return Ok(Outcome::rejected_with(
                &params.thread_id,
                ErrorCode::NotFound,
                format!("agent_team run `{}` not found", params.run_id),
            ));
        }
        if !agent_team_run_is_terminal(run.status) {
            return Ok(Outcome::rejected_with(
                &params.thread_id,
                ErrorCode::InvalidState,
                format!(
                    "agent_team run `{}` must be terminal before retry",
                    params.run_id
                ),
            ));
        }
        let provider = non_empty_trimmed(params.provider.as_deref())
            .map(str::to_owned)
            .unwrap_or_else(|| run.provider.clone());
        let provider_changed = !provider_equals(&provider, &run.provider);
        let summaries = self.providers.summaries();
        let model = non_empty_trimmed(params.model.as_deref())
            .map(str::to_owned)
            .or_else(|| {
                (provider_changed || run.model.trim().is_empty())
                    .then(|| default_model_for_provider(&summaries, &provider))
                    .flatten()
            })
            .unwrap_or_else(|| run.model.clone());
        let reasoning_effort = non_empty_trimmed(params.reasoning_effort.as_deref())
            .map(str::to_owned)
            .or_else(|| {
                (!provider_changed)
                    .then(|| run.reasoning_effort.clone())
                    .flatten()
            });
        let worktree_merge_state = if run.isolation_mode == AgentTeamIsolationMode::IsolatedWorktree
        {
            AgentTeamWorktreeMergeState::Pending
        } else {
            AgentTeamWorktreeMergeState::None
        };
        let policy = load_agent_team_policy_in_tx(transaction, &params.thread_id).await?;
        let max_concurrency = policy.max_concurrency.max(1) as usize;
        let active_count = list_agent_team_runs_by_status_in_tx(transaction, &params.thread_id)
            .await?
            .len();
        let status = if active_count < max_concurrency {
            AgentTeamRunStatus::Preparing
        } else {
            AgentTeamRunStatus::Queued
        };
        let note = format!("Retry requested with provider `{provider}` and model `{model}`.");
        let item = insert_agent_team_item_in_tx(
            transaction,
            &run.run_id,
            AgentTeamItemKind::SystemNote,
            &note,
            None,
            now,
        )
        .await?;
        sqlx::query(
            "UPDATE proj_agent_team_runs SET provider = ?, model = ?, reasoning_effort = ?, \
             provider_session_id = NULL, worktree_merge_state = ?, merge_conflict_json = NULL, \
             status = ?, verdict = NULL, result_summary = NULL, error_code = NULL, \
             error_message = NULL, usage_json = NULL, summarized_to_lead = 0, started_at = NULL, \
             finished_at = NULL WHERE run_id = ?",
        )
        .bind(&provider)
        .bind(&model)
        .bind(reasoning_effort.as_deref())
        .bind(worktree_merge_state.as_str())
        .bind(status.as_str())
        .bind(&run.run_id)
        .execute(&mut **transaction)
        .await?;
        let updated = load_agent_team_run_in_tx(transaction, &run.run_id)
            .await?
            .ok_or(CoreError::NotFound)?;
        let mut outcome = Outcome::accepted(&params.thread_id);
        outcome.events.push((
            "agent_team_run_item_appended",
            ServerEvent::AgentTeamRunItemAppended { item },
        ));
        outcome.events.push((
            "agent_team_run_updated",
            ServerEvent::AgentTeamRunUpdated {
                run: updated.clone(),
            },
        ));
        if status == AgentTeamRunStatus::Preparing {
            outcome.actions.push(Action::AgentTeamDispatch {
                run_id: run.run_id.clone(),
            });
        }
        outcome.data = serde_json::to_value(updated)?;
        Ok(outcome)
    }

    pub(super) async fn plan_agent_team_run_handoff(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        params: AgentTeamRunHandoffParams,
        now: i64,
        caller_run_id: Option<&str>,
    ) -> Result<Outcome, CoreError> {
        let Some(run) = load_agent_team_run_in_tx(transaction, &params.run_id).await? else {
            return Ok(Outcome::rejected_with(
                &params.thread_id,
                ErrorCode::NotFound,
                format!("agent_team run `{}` not found", params.run_id),
            ));
        };
        if run.parent_thread_id != params.thread_id
            || !agent_team_run_in_caller_scope(&run, caller_run_id)
        {
            return Ok(Outcome::rejected_with(
                &params.thread_id,
                ErrorCode::NotFound,
                format!("agent_team run `{}` not found", params.run_id),
            ));
        }
        if !agent_team_run_is_terminal(run.status) {
            return Ok(Outcome::rejected_with(
                &params.thread_id,
                ErrorCode::InvalidState,
                format!(
                    "agent_team run `{}` must be terminal before handoff",
                    params.run_id
                ),
            ));
        }
        if run.summarized_to_lead {
            return Ok(Outcome::rejected_with(
                &params.thread_id,
                ErrorCode::InvalidState,
                format!("agent_team run `{}` was already handed off", params.run_id),
            ));
        }
        let mut message_text = format!(
            "[Agent Team handoff: {} ({})]\nRole: {}\nProvider: {} / {}\n",
            run.title,
            run.run_id,
            run.role_id.as_deref().unwrap_or("direct"),
            run.provider,
            run.model
        );
        if let Some(verdict) = run.verdict {
            message_text.push_str(&format!("Verdict: {}\n", verdict.as_str()));
        }
        if let Some(goal) = non_empty_trimmed(Some(run.task_packet.goal.as_str())) {
            message_text.push_str(&format!("Goal: {goal}\n"));
        }
        message_text.push('\n');
        let summary = run
            .result_summary
            .as_deref()
            .map(str::trim)
            .filter(|summary| !summary.is_empty())
            .unwrap_or("(no result summary)");
        for line in summary.lines() {
            message_text.push_str("> ");
            message_text.push_str(line);
            message_text.push('\n');
        }
        if let Some(note) = non_empty_trimmed(params.note.as_deref()) {
            message_text.push_str(&format!("\nNote: {note}\n"));
        }
        let submit_params = MessageSubmitParams {
            thread_id: params.thread_id.clone(),
            message: UserMessage {
                text: message_text,
                attachments: Vec::new(),
            },
            dispatch_mode: DispatchMode::StartImmediately,
            delivery_intent: DeliveryIntent::Auto,
            provider: None,
            model: None,
            reasoning_effort: None,
            permission_mode: None,
            interaction_mode: None,
        };
        let submitted = self
            .plan_message_submit(transaction, submit_params, now, None, None, None)
            .await?;
        if submitted.status != CommandStatus::Accepted {
            return Ok(submitted);
        }
        sqlx::query("UPDATE proj_agent_team_runs SET summarized_to_lead = 1 WHERE run_id = ?")
            .bind(&run.run_id)
            .execute(&mut **transaction)
            .await?;
        let updated = load_agent_team_run_in_tx(transaction, &run.run_id)
            .await?
            .ok_or(CoreError::NotFound)?;
        let mut outcome = Outcome::accepted(&params.thread_id);
        outcome.events = submitted.events;
        outcome.notices = submitted.notices;
        outcome.host_events = submitted.host_events;
        outcome.actions = submitted.actions;
        outcome.terminal_cleanup = submitted.terminal_cleanup;
        outcome.events.push((
            "agent_team_run_updated",
            ServerEvent::AgentTeamRunUpdated {
                run: updated.clone(),
            },
        ));
        outcome.data = serde_json::to_value(updated)?;
        Ok(outcome)
    }

    /// Dispatch one committed Agent Team child run in `preparing`.
    pub(super) async fn dispatch_agent_team_run_by_id(
        &self,
        run_id: &str,
    ) -> Result<(), CoreError> {
        let Some(run) = self.storage.get_agent_team_run(run_id).await? else {
            return Ok(());
        };
        self.dispatch_agent_team_run(run).await
    }

    async fn dispatch_agent_team_run(&self, run: AgentTeamRunSummary) -> Result<(), CoreError> {
        if run.status != AgentTeamRunStatus::Preparing {
            return Ok(());
        }
        let Some(thread) = self.storage.get_thread(&run.parent_thread_id).await? else {
            return Ok(());
        };
        let Some(parent_workspace) = self.storage.get_workspace(&thread.workspace_id).await? else {
            return Ok(());
        };
        let (run, workspace) = self
            .prepare_agent_team_execution_workspace(run, &thread, &parent_workspace)
            .await?;
        let records = self
            .storage
            .list_agent_team_role_profiles(None, None)
            .await?;
        let summaries = self.providers.summaries();
        let mut profile = run
            .role_id
            .as_deref()
            .and_then(|role_id| {
                agent_team_roles::resolve_effective_role(
                    role_id,
                    &records,
                    Some(&thread.project_id),
                    Some(&thread.thread_id),
                    &summaries,
                )
            })
            .unwrap_or_else(|| synthetic_agent_team_profile(&run));
        profile.permission_policy = run.permission_policy;
        let effective_prompt = agent_team_roles::compose_effective_prompt_at_depth(
            &profile,
            &run.task_packet,
            run.isolation_mode,
            run.depth,
        );
        let mut user_text = effective_prompt.clone();
        if run.last_sequence > 0 {
            let (items, _) = self
                .storage
                .list_agent_team_items(&run.run_id, run.last_sequence - 1, 1)
                .await?;
            if let Some(item) = items.first()
                && item.kind == AgentTeamItemKind::UserFollowup
                && !item.text.trim().is_empty()
            {
                user_text = item.text.clone();
            }
        }
        let launch = AgentTeamWorkerLaunch {
            run,
            effective_prompt,
            user_text,
            cwd: PathBuf::from(workspace.worktree_path),
            workspace_id: workspace.workspace_id,
            project_id: thread.project_id,
            agent_team_can_delegate: profile.can_delegate,
            agent_team_max_child_depth: profile.max_child_depth,
        };
        self.supervisor.dispatch_agent_team(launch).await
    }

    /// Resolve the checkout one child run executes in, creating its isolated worktree on demand.
    async fn prepare_agent_team_execution_workspace(
        &self,
        run: AgentTeamRunSummary,
        thread: &Thread,
        parent_workspace: &Workspace,
    ) -> Result<(AgentTeamRunSummary, Workspace), CoreError> {
        if run.isolation_mode != AgentTeamIsolationMode::IsolatedWorktree {
            return Ok((run, parent_workspace.clone()));
        }
        if run.workspace_id != thread.workspace_id
            && let Some(workspace) = self.storage.get_workspace(&run.workspace_id).await?
            && workspace.kind == WorkspaceKind::Worktree
            && workspace.status == WorkspaceStatus::Active
            && Path::new(&workspace.worktree_path).is_dir()
        {
            let needs_branch_record = run.worktree_branch.as_deref()
                != Some(workspace.branch_name.as_str())
                || run.worktree_merge_state != AgentTeamWorktreeMergeState::Pending;
            if !needs_branch_record {
                return Ok((run, workspace));
            }
            let now = crate::now_ms();
            let mut transaction = self.storage.begin_write().await?;
            sqlx::query(
                "UPDATE proj_agent_team_runs SET worktree_branch = ?, worktree_merge_state = 'pending' \
                 WHERE run_id = ?",
            )
            .bind(&workspace.branch_name)
            .bind(&run.run_id)
            .execute(&mut *transaction)
            .await?;
            let updated = load_agent_team_run_in_tx(&mut transaction, &run.run_id)
                .await?
                .ok_or(CoreError::NotFound)?;
            self.finalize(
                transaction,
                &run.parent_thread_id,
                &[(
                    "agent_team_run_updated",
                    ServerEvent::AgentTeamRunUpdated {
                        run: updated.clone(),
                    },
                )],
                None,
                now,
            )
            .await?;
            return Ok((updated, workspace));
        }

        let existing = self.storage.get_workspace(&run.workspace_id).await?;
        let child_workspace_id = if run.workspace_id != thread.workspace_id && existing.is_none() {
            run.workspace_id.clone()
        } else {
            uuid::Uuid::now_v7().to_string()
        };
        let repository_root = self
            .storage
            .get_project(&thread.project_id)
            .await?
            .map(|project| PathBuf::from(project.root_path))
            .unwrap_or_default();
        let created = self
            .ports
            .git
            .create_worktree(WorktreeRequest {
                project_id: thread.project_id.clone(),
                repository_root,
                base_branch: Some(parent_workspace.branch_name.clone()),
                thread_id: crate::ports::agent_team_worktree_id(&run.run_id),
                workspace_id: child_workspace_id.clone(),
            })
            .await;
        let checkout = match created {
            Ok(checkout) => checkout,
            Err(error) => {
                tracing::warn!(
                    run_id = %run.run_id,
                    %error,
                    "creating an Agent Team run worktree failed; falling back to shared write"
                );
                let updated = self
                    .fallback_agent_team_to_shared_write(&run, thread, &error.message)
                    .await?;
                return Ok((updated, parent_workspace.clone()));
            }
        };
        let now = crate::now_ms();
        let workspace = Workspace {
            workspace_id: child_workspace_id,
            project_id: thread.project_id.clone(),
            kind: WorkspaceKind::Worktree,
            status: WorkspaceStatus::Active,
            branch_name: checkout.branch_name.clone(),
            worktree_path: checkout.worktree_path.to_string_lossy().into_owned(),
            created_at: now,
            updated_at: now,
            base_branch: Some(checkout.base_branch),
            merge_conflict: None,
            setup_gate: WorkspaceSetupGate::None,
        };
        let mut transaction = self.storage.begin_write().await?;
        insert_workspace(&mut transaction, &workspace).await?;
        sqlx::query(
            "UPDATE proj_agent_team_runs SET workspace_id = ?, worktree_branch = ?, \
             worktree_merge_state = 'pending' WHERE run_id = ?",
        )
        .bind(&workspace.workspace_id)
        .bind(&workspace.branch_name)
        .bind(&run.run_id)
        .execute(&mut *transaction)
        .await?;
        let updated = load_agent_team_run_in_tx(&mut transaction, &run.run_id)
            .await?
            .ok_or(CoreError::NotFound)?;
        self.finalize(
            transaction,
            &run.parent_thread_id,
            &[(
                "agent_team_run_updated",
                ServerEvent::AgentTeamRunUpdated {
                    run: updated.clone(),
                },
            )],
            None,
            now,
        )
        .await?;
        Ok((updated, workspace))
    }

    /// Record the graceful shared-write fallback when isolation cannot create a worktree.
    async fn fallback_agent_team_to_shared_write(
        &self,
        run: &AgentTeamRunSummary,
        thread: &Thread,
        reason: &str,
    ) -> Result<AgentTeamRunSummary, CoreError> {
        let now = crate::now_ms();
        let mut transaction = self.storage.begin_write().await?;
        sqlx::query(
            "UPDATE proj_agent_team_runs SET isolation_mode = 'shared_write', workspace_id = ?, \
             worktree_branch = NULL, worktree_merge_state = 'none', merge_conflict_json = NULL \
             WHERE run_id = ?",
        )
        .bind(&thread.workspace_id)
        .bind(&run.run_id)
        .execute(&mut *transaction)
        .await?;
        let note = format!(
            "Worktree isolation unavailable for this project ({reason}); falling back to shared write."
        );
        let item = insert_agent_team_item_in_tx(
            &mut transaction,
            &run.run_id,
            AgentTeamItemKind::SystemNote,
            &note,
            None,
            now,
        )
        .await?;
        let updated = load_agent_team_run_in_tx(&mut transaction, &run.run_id)
            .await?
            .ok_or(CoreError::NotFound)?;
        self.finalize(
            transaction,
            &run.parent_thread_id,
            &[
                (
                    "agent_team_run_item_appended",
                    ServerEvent::AgentTeamRunItemAppended { item },
                ),
                (
                    "agent_team_run_updated",
                    ServerEvent::AgentTeamRunUpdated {
                        run: updated.clone(),
                    },
                ),
            ],
            None,
            now,
        )
        .await?;
        Ok(updated)
    }

    pub(super) async fn handle_agent_team_worktree_merge_command(
        &self,
        command_id: String,
        params: AgentTeamWorktreeMergeParams,
        caller_run_id: Option<String>,
        reply: oneshot::Sender<Result<CommandResponse, CoreError>>,
    ) {
        if !self.agent_team_plugin_active() {
            let _ = reply.send(Ok(rejected_response(
                command_id,
                ErrorCode::InvalidRequest,
                PLUGIN_DISABLED_MESSAGE,
            )));
            return;
        }
        let now = crate::now_ms();
        let Some(reply) = self.enter_command(&command_id, reply).await else {
            return;
        };
        let Some((mut transaction, reply)) = self.begin_command_write(reply).await else {
            return;
        };
        let preflight = match self
            .preflight_agent_team_worktree_merge(
                &mut transaction,
                &params,
                now,
                caller_run_id.as_deref(),
            )
            .await
        {
            Ok(preflight) => preflight,
            Err(error) => {
                let _ = reply.send(Err(error));
                return;
            }
        };
        match preflight {
            Preflight::Complete(outcome) => {
                let response = self
                    .commit_command_outcome(&command_id, transaction, *outcome, now)
                    .await;
                let _ = reply.send(response);
            }
            Preflight::External(plan) => {
                if let Err(error) = transaction.rollback().await {
                    let _ = reply.send(Err(CoreError::Storage(error)));
                    return;
                }
                let keys = vec![
                    Self::project_operation_key(&plan.project_id),
                    Self::agent_team_merge_operation_key(&plan.run.run_id),
                ];
                if !self.reserve_operation(&command_id, &keys) {
                    let response = self
                        .reject_command(
                            &command_id,
                            &plan.thread.thread_id,
                            ErrorCode::InvalidState,
                            "a workspace operation is already running for this project".to_owned(),
                            now,
                        )
                        .await;
                    let _ = reply.send(response);
                    return;
                }
                let ports = self.ports.clone();
                let requests = self.requests.clone();
                let task_command_id = command_id.clone();
                let task_plan = plan.clone();
                tokio::spawn(async move {
                    let result = run_agent_team_worktree_merge_external(&ports, &task_plan).await;
                    let _ = requests
                        .send(RuntimeRequest::AgentTeamWorktreeMergeReady {
                            command_id: task_command_id,
                            plan: task_plan,
                            result,
                            reply,
                        })
                        .await;
                });
            }
        }
    }

    async fn preflight_agent_team_worktree_merge(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        params: &AgentTeamWorktreeMergeParams,
        now: i64,
        caller_run_id: Option<&str>,
    ) -> Result<Preflight<AgentTeamWorktreeMergePlan>, CoreError> {
        if self.reservation_held(&Self::agent_team_merge_operation_key(&params.run_id)) {
            return Ok(Preflight::complete(Outcome::rejected_with(
                &params.thread_id,
                ErrorCode::InvalidState,
                "agent_team worktree merge in progress",
            )));
        }
        let Some(mut run) = load_agent_team_run_in_tx(transaction, &params.run_id).await? else {
            return Ok(Preflight::complete(Outcome::rejected_with(
                &params.thread_id,
                ErrorCode::NotFound,
                format!("agent_team run `{}` not found", params.run_id),
            )));
        };
        if run.parent_thread_id != params.thread_id
            || !agent_team_run_in_caller_scope(&run, caller_run_id)
        {
            return Ok(Preflight::complete(Outcome::rejected_with(
                &params.thread_id,
                ErrorCode::NotFound,
                format!("agent_team run `{}` not found", params.run_id),
            )));
        }
        if run.isolation_mode != AgentTeamIsolationMode::IsolatedWorktree {
            return Ok(Preflight::complete(Outcome::rejected_with(
                &params.thread_id,
                ErrorCode::InvalidState,
                "only an isolated worktree agent_team run can be merged",
            )));
        }
        if run.status != AgentTeamRunStatus::Completed {
            return Ok(Preflight::complete(Outcome::rejected_with(
                &params.thread_id,
                ErrorCode::InvalidState,
                "only a completed agent_team run can be merged",
            )));
        }
        if matches!(
            run.worktree_merge_state,
            AgentTeamWorktreeMergeState::Merged | AgentTeamWorktreeMergeState::Discarded
        ) {
            return Ok(Preflight::complete(Outcome::rejected_with(
                &params.thread_id,
                ErrorCode::InvalidState,
                "the agent_team run worktree is already resolved",
            )));
        }
        let Some(thread) = load_thread(transaction, &params.thread_id).await? else {
            return Ok(Preflight::complete(thread_not_found(&params.thread_id)));
        };
        let Some(child_workspace) = load_workspace(transaction, &run.workspace_id).await? else {
            return Ok(Preflight::complete(Outcome::rejected_with(
                &params.thread_id,
                ErrorCode::InvalidState,
                "the agent_team run has no recorded worktree workspace",
            )));
        };
        if child_workspace.workspace_id == thread.workspace_id
            || child_workspace.kind != WorkspaceKind::Worktree
            || child_workspace.status != WorkspaceStatus::Active
        {
            return Ok(Preflight::complete(Outcome::rejected_with(
                &params.thread_id,
                ErrorCode::InvalidState,
                "the agent_team run worktree is not active",
            )));
        }
        let Some(parent_workspace) = load_workspace(transaction, &thread.workspace_id).await?
        else {
            return Ok(Preflight::complete(Outcome::rejected_with(
                &params.thread_id,
                ErrorCode::InvalidState,
                "the parent thread has no active workspace",
            )));
        };
        let target_branch = parent_workspace.branch_name.clone();
        if !valid_branch_name(&target_branch) {
            return Ok(Preflight::complete(Outcome::rejected_with(
                &params.thread_id,
                ErrorCode::ValidationFailed,
                format!("`{target_branch}` is not a valid branch name"),
            )));
        }
        if run.worktree_branch.is_none() {
            let branch_name = child_workspace.branch_name.clone();
            sqlx::query("UPDATE proj_agent_team_runs SET worktree_branch = ? WHERE run_id = ?")
                .bind(&branch_name)
                .bind(&run.run_id)
                .execute(&mut **transaction)
                .await?;
            run.worktree_branch = Some(branch_name);
        }
        Ok(Preflight::External(AgentTeamWorktreeMergePlan {
            project_id: thread.project_id.clone(),
            thread,
            run,
            child_workspace,
            parent_workspace,
            target_branch,
            checkpoint_id: uuid::Uuid::now_v7().to_string(),
            max_file_bytes: self.checkpoint_max_file_bytes,
            max_untracked: self.checkpoint_max_untracked,
            now,
        }))
    }

    pub(super) async fn finish_agent_team_worktree_merge(
        &self,
        command_id: String,
        plan: AgentTeamWorktreeMergePlan,
        result: AgentTeamWorktreeMergeExecution,
    ) -> Result<CommandResponse, CoreError> {
        let mut transaction = self.storage.begin_write().await?;
        let run_id = plan.run.run_id.clone();
        let Some(current) = load_agent_team_run_in_tx(&mut transaction, &run_id).await? else {
            let outcome = Outcome::rejected_with(
                &plan.thread.thread_id,
                ErrorCode::NotFound,
                format!("agent_team run `{run_id}` no longer exists"),
            );
            return self
                .commit_command_outcome(&command_id, transaction, outcome, plan.now)
                .await;
        };
        let still_mergeable = current.status == AgentTeamRunStatus::Completed
            && current.isolation_mode == AgentTeamIsolationMode::IsolatedWorktree
            && !matches!(
                current.worktree_merge_state,
                AgentTeamWorktreeMergeState::Merged | AgentTeamWorktreeMergeState::Discarded
            );
        if !still_mergeable {
            let outcome = Outcome::rejected_with(
                &plan.thread.thread_id,
                ErrorCode::InvalidState,
                format!("agent_team run `{run_id}` is no longer in a mergeable completed state"),
            );
            return self
                .commit_command_outcome(&command_id, transaction, outcome, plan.now)
                .await;
        }
        let outcome = match result {
            AgentTeamWorktreeMergeExecution::Rejected { snapshot, error } => {
                if let Some(snapshot) = snapshot {
                    persist_merge_checkpoint_in_tx(&mut transaction, &plan, &snapshot, plan.now)
                        .await?;
                }
                Outcome::rejected_with(&plan.thread.thread_id, error.code, error.message)
            }
            AgentTeamWorktreeMergeExecution::Merged {
                snapshot,
                cleanup_error,
                ..
            } => {
                persist_merge_checkpoint_in_tx(&mut transaction, &plan, &snapshot, plan.now)
                    .await?;
                if let Some(error) = cleanup_error {
                    tracing::warn!(
                        run_id = %run_id,
                        %error,
                        "cleaning a merged Agent Team worktree failed"
                    );
                }
                sqlx::query(
                    "UPDATE proj_agent_team_runs SET worktree_merge_state = 'merged', \
                     merge_conflict_json = NULL WHERE run_id = ?",
                )
                .bind(&run_id)
                .execute(&mut *transaction)
                .await?;
                sqlx::query(
                    "UPDATE proj_workspaces SET status = 'cleaned', updated_at = ?, \
                     merge_conflict_target_branch = NULL, merge_conflict_at = NULL \
                     WHERE workspace_id = ?",
                )
                .bind(plan.now)
                .bind(&plan.child_workspace.workspace_id)
                .execute(&mut *transaction)
                .await?;
                let updated = load_agent_team_run_in_tx(&mut transaction, &run_id)
                    .await?
                    .ok_or(CoreError::NotFound)?;
                let mut outcome = Outcome::accepted(&plan.thread.thread_id);
                outcome.events.push((
                    "agent_team_run_updated",
                    ServerEvent::AgentTeamRunUpdated {
                        run: updated.clone(),
                    },
                ));
                outcome.data = serde_json::to_value(AgentTeamWorktreeMergeResult {
                    run: updated,
                    checkpoint_id: Some(plan.checkpoint_id.clone()),
                    merged: true,
                    conflict: None,
                })?;
                outcome
            }
            AgentTeamWorktreeMergeExecution::Conflict { snapshot, .. } => {
                persist_merge_checkpoint_in_tx(&mut transaction, &plan, &snapshot, plan.now)
                    .await?;
                let conflict = MergeConflict {
                    target_branch: plan.target_branch.clone(),
                    at: plan.now,
                };
                sqlx::query(
                    "UPDATE proj_agent_team_runs SET worktree_merge_state = 'conflict', \
                     merge_conflict_json = ? WHERE run_id = ?",
                )
                .bind(serde_json::to_string(&conflict)?)
                .bind(&run_id)
                .execute(&mut *transaction)
                .await?;
                let updated = load_agent_team_run_in_tx(&mut transaction, &run_id)
                    .await?
                    .ok_or(CoreError::NotFound)?;
                let mut outcome = Outcome::accepted(&plan.thread.thread_id);
                outcome.events.push((
                    "agent_team_run_updated",
                    ServerEvent::AgentTeamRunUpdated {
                        run: updated.clone(),
                    },
                ));
                outcome.data = serde_json::to_value(AgentTeamWorktreeMergeResult {
                    run: updated,
                    checkpoint_id: Some(plan.checkpoint_id.clone()),
                    merged: false,
                    conflict: Some(conflict),
                })?;
                outcome
            }
        };
        self.commit_command_outcome(&command_id, transaction, outcome, plan.now)
            .await
    }

    pub(super) async fn handle_agent_team_worktree_discard_command(
        &self,
        command_id: String,
        params: AgentTeamWorktreeDiscardParams,
        caller_run_id: Option<String>,
        reply: oneshot::Sender<Result<CommandResponse, CoreError>>,
    ) {
        if !self.agent_team_plugin_active() {
            let _ = reply.send(Ok(rejected_response(
                command_id,
                ErrorCode::InvalidRequest,
                PLUGIN_DISABLED_MESSAGE,
            )));
            return;
        }
        let now = crate::now_ms();
        let Some(reply) = self.enter_command(&command_id, reply).await else {
            return;
        };
        let Some((mut transaction, reply)) = self.begin_command_write(reply).await else {
            return;
        };
        let preflight = match self
            .preflight_agent_team_worktree_discard(
                &mut transaction,
                &params,
                now,
                caller_run_id.as_deref(),
            )
            .await
        {
            Ok(preflight) => preflight,
            Err(error) => {
                let _ = reply.send(Err(error));
                return;
            }
        };
        match preflight {
            Preflight::Complete(outcome) => {
                let response = self
                    .commit_command_outcome(&command_id, transaction, *outcome, now)
                    .await;
                let _ = reply.send(response);
            }
            Preflight::External(plan) => {
                if let Err(error) = transaction.rollback().await {
                    let _ = reply.send(Err(CoreError::Storage(error)));
                    return;
                }
                let keys = vec![Self::project_operation_key(&plan.project_id)];
                if !self.reserve_operation(&command_id, &keys) {
                    let response = self
                        .reject_command(
                            &command_id,
                            &plan.parent_thread_id,
                            ErrorCode::InvalidState,
                            "a workspace operation is already running for this project".to_owned(),
                            now,
                        )
                        .await;
                    let _ = reply.send(response);
                    return;
                }
                let ports = self.ports.clone();
                let requests = self.requests.clone();
                let task_command_id = command_id.clone();
                let task_plan = plan.clone();
                tokio::spawn(async move {
                    let result = ports
                        .git
                        .remove_worktree(
                            &task_plan.project_id,
                            Path::new(&task_plan.child_workspace.worktree_path),
                            true,
                        )
                        .await;
                    let _ = requests
                        .send(RuntimeRequest::AgentTeamWorktreeDiscardReady {
                            command_id: task_command_id,
                            plan: task_plan,
                            result,
                            reply,
                        })
                        .await;
                });
            }
        }
    }

    async fn preflight_agent_team_worktree_discard(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        params: &AgentTeamWorktreeDiscardParams,
        now: i64,
        caller_run_id: Option<&str>,
    ) -> Result<Preflight<AgentTeamWorktreeDiscardPlan>, CoreError> {
        if self.reservation_held(&Self::agent_team_merge_operation_key(&params.run_id)) {
            return Err(CoreError::InvalidRequest(
                "agent_team worktree merge in progress".to_owned(),
            ));
        }
        let Some(run) = load_agent_team_run_in_tx(transaction, &params.run_id).await? else {
            return Ok(Preflight::complete(Outcome::rejected_with(
                &params.thread_id,
                ErrorCode::NotFound,
                format!("agent_team run `{}` not found", params.run_id),
            )));
        };
        if run.parent_thread_id != params.thread_id
            || !agent_team_run_in_caller_scope(&run, caller_run_id)
        {
            return Ok(Preflight::complete(Outcome::rejected_with(
                &params.thread_id,
                ErrorCode::NotFound,
                format!("agent_team run `{}` not found", params.run_id),
            )));
        }
        if run.isolation_mode != AgentTeamIsolationMode::IsolatedWorktree {
            return Ok(Preflight::complete(Outcome::rejected_with(
                &params.thread_id,
                ErrorCode::InvalidState,
                "only an isolated worktree agent_team run can be discarded",
            )));
        }
        if !agent_team_run_is_terminal(run.status) {
            return Ok(Preflight::complete(Outcome::rejected_with(
                &params.thread_id,
                ErrorCode::InvalidState,
                "a agent_team run must be terminal before its worktree can be discarded",
            )));
        }
        if matches!(
            run.worktree_merge_state,
            AgentTeamWorktreeMergeState::Merged | AgentTeamWorktreeMergeState::Discarded
        ) {
            return Ok(Preflight::complete(Outcome::rejected_with(
                &params.thread_id,
                ErrorCode::InvalidState,
                "the agent_team run worktree is already resolved",
            )));
        }
        let Some(child_workspace) = load_workspace(transaction, &run.workspace_id).await? else {
            return Ok(Preflight::complete(Outcome::rejected_with(
                &params.thread_id,
                ErrorCode::InvalidState,
                "the agent_team run has no recorded worktree workspace",
            )));
        };
        if child_workspace.kind != WorkspaceKind::Worktree
            || child_workspace.status != WorkspaceStatus::Active
        {
            return Ok(Preflight::complete(Outcome::rejected_with(
                &params.thread_id,
                ErrorCode::InvalidState,
                "the agent_team run worktree is not active",
            )));
        }
        Ok(Preflight::External(AgentTeamWorktreeDiscardPlan {
            project_id: child_workspace.project_id.clone(),
            parent_thread_id: params.thread_id.clone(),
            run,
            child_workspace,
            now,
        }))
    }

    pub(super) async fn finish_agent_team_worktree_discard(
        &self,
        command_id: String,
        plan: AgentTeamWorktreeDiscardPlan,
        result: Result<(), crate::ports::PortError>,
    ) -> Result<CommandResponse, CoreError> {
        let mut transaction = self.storage.begin_write().await?;
        let run_id = plan.run.run_id.clone();
        let outcome = match result {
            Err(error) => Outcome::rejected_with(&plan.parent_thread_id, error.code, error.message),
            Ok(()) => {
                sqlx::query(
                    "UPDATE proj_agent_team_runs SET worktree_merge_state = 'discarded', \
                     merge_conflict_json = NULL WHERE run_id = ?",
                )
                .bind(&run_id)
                .execute(&mut *transaction)
                .await?;
                sqlx::query(
                    "UPDATE proj_workspaces SET status = 'cleaned', updated_at = ?, \
                     merge_conflict_target_branch = NULL, merge_conflict_at = NULL \
                     WHERE workspace_id = ?",
                )
                .bind(plan.now)
                .bind(&plan.child_workspace.workspace_id)
                .execute(&mut *transaction)
                .await?;
                let updated = load_agent_team_run_in_tx(&mut transaction, &run_id)
                    .await?
                    .ok_or(CoreError::NotFound)?;
                let mut outcome = Outcome::accepted(&plan.parent_thread_id);
                outcome.events.push((
                    "agent_team_run_updated",
                    ServerEvent::AgentTeamRunUpdated {
                        run: updated.clone(),
                    },
                ));
                outcome.data = serde_json::to_value(updated)?;
                outcome
            }
        };
        self.commit_command_outcome(&command_id, transaction, outcome, plan.now)
            .await
    }

    /// Promote queued Agent Team child runs of every unarchived thread at startup.
    pub(super) async fn schedule_queued_agent_team_runs(&self) -> Result<usize, CoreError> {
        let thread_ids: Vec<String> = sqlx::query_scalar(
            "SELECT DISTINCT t.thread_id FROM proj_threads t \
             JOIN proj_agent_team_runs r ON r.parent_thread_id = t.thread_id \
             WHERE t.archived_at IS NULL AND r.status = 'queued' \
             ORDER BY t.thread_id",
        )
        .fetch_all(self.storage.read_pool())
        .await?;
        let scheduled = thread_ids.len();
        for thread_id in thread_ids {
            self.schedule_agent_team_queue(&thread_id).await?;
        }
        Ok(scheduled)
    }

    /// Promote queued Agent Team child runs of a thread while a concurrency slot is free.
    pub(super) async fn schedule_agent_team_queue(
        &self,
        parent_thread_id: &str,
    ) -> Result<(), CoreError> {
        loop {
            let now = crate::now_ms();
            let mut transaction = self.storage.begin_write().await?;
            let Some(thread) = load_thread(&mut transaction, parent_thread_id).await? else {
                transaction.rollback().await?;
                return Ok(());
            };
            if thread.archived_at.is_some() {
                transaction.rollback().await?;
                return Ok(());
            }
            let policy = load_agent_team_policy_in_tx(&mut transaction, parent_thread_id).await?;
            let max_concurrency = policy.max_concurrency.max(1) as usize;
            let active =
                list_agent_team_runs_by_status_in_tx(&mut transaction, parent_thread_id).await?;
            if active.len() >= max_concurrency {
                transaction.rollback().await?;
                return Ok(());
            }
            let queued =
                list_queued_agent_team_runs_in_tx(&mut transaction, parent_thread_id).await?;
            let Some(mut next) = queued.into_iter().next() else {
                transaction.rollback().await?;
                return Ok(());
            };
            let active_main_turns: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM proj_turns \
                 WHERE thread_id = ? AND status IN ('preparing', 'running', 'waiting_approval')",
            )
            .bind(parent_thread_id)
            .fetch_one(&mut *transaction)
            .await?;
            let has_active_main_turn = active_main_turns > 0;
            let has_active_write_child = active.iter().any(|run| {
                matches!(
                    run.permission_policy,
                    AgentTeamPermissionPolicy::AutoWrite
                        | AgentTeamPermissionPolicy::IsolatedWrite
                        | AgentTeamPermissionPolicy::FullAccess
                )
            });
            let upgrade_isolation = matches!(
                next.permission_policy,
                AgentTeamPermissionPolicy::AutoWrite | AgentTeamPermissionPolicy::FullAccess
            ) && next.isolation_mode == AgentTeamIsolationMode::SharedWrite
                && (has_active_main_turn || has_active_write_child);
            let claimed = if upgrade_isolation {
                sqlx::query(
                    "UPDATE proj_agent_team_runs SET status = 'preparing', \
                     isolation_mode = 'isolated_worktree', worktree_merge_state = 'pending' \
                     WHERE run_id = ? AND status = 'queued'",
                )
                .bind(&next.run_id)
                .execute(&mut *transaction)
                .await?
            } else {
                sqlx::query(
                    "UPDATE proj_agent_team_runs SET status = 'preparing' \
                     WHERE run_id = ? AND status = 'queued'",
                )
                .bind(&next.run_id)
                .execute(&mut *transaction)
                .await?
            };
            if claimed.rows_affected() == 0 {
                transaction.rollback().await?;
                continue;
            }
            next.status = AgentTeamRunStatus::Preparing;
            if upgrade_isolation {
                next.isolation_mode = AgentTeamIsolationMode::IsolatedWorktree;
                next.worktree_merge_state = AgentTeamWorktreeMergeState::Pending;
            }
            self.finalize(
                transaction,
                parent_thread_id,
                &[(
                    "agent_team_run_updated",
                    ServerEvent::AgentTeamRunUpdated { run: next.clone() },
                )],
                None,
                now,
            )
            .await?;
            self.dispatch_agent_team_run(next).await?;
        }
    }

    async fn append_agent_team_item_and_broadcast(
        &self,
        run: &AgentTeamRunSummary,
        kind: AgentTeamItemKind,
        text: String,
        tool_name: Option<String>,
        now: i64,
    ) -> Result<(), CoreError> {
        if text.is_empty()
            && matches!(
                kind,
                AgentTeamItemKind::AssistantText | AgentTeamItemKind::Reasoning
            )
        {
            return Ok(());
        }
        let mut transaction = self.storage.begin_write().await?;
        let Some(current) = load_agent_team_run_in_tx(&mut transaction, &run.run_id).await? else {
            return Ok(());
        };
        if agent_team_run_is_terminal(current.status) {
            return Ok(());
        }
        let item = insert_agent_team_item_in_tx(
            &mut transaction,
            &run.run_id,
            kind,
            &text,
            tool_name.as_deref(),
            now,
        )
        .await?;
        let updated = load_agent_team_run_in_tx(&mut transaction, &run.run_id)
            .await?
            .ok_or(CoreError::NotFound)?;
        self.finalize(
            transaction,
            &updated.parent_thread_id,
            &[
                (
                    "agent_team_run_item_appended",
                    ServerEvent::AgentTeamRunItemAppended { item },
                ),
                (
                    "agent_team_run_updated",
                    ServerEvent::AgentTeamRunUpdated {
                        run: updated.clone(),
                    },
                ),
            ],
            None,
            now,
        )
        .await
    }

    async fn agent_team_turn_started(
        &self,
        run: AgentTeamRunSummary,
        provider_session_id: Option<String>,
        now: i64,
    ) -> Result<(), CoreError> {
        let mut transaction = self.storage.begin_write().await?;
        let claimed = sqlx::query(
            "UPDATE proj_agent_team_runs SET status = 'running', \
             provider_session_id = COALESCE(?, provider_session_id), \
             started_at = COALESCE(started_at, ?) \
             WHERE run_id = ? AND status NOT IN \
             ('completed', 'failed', 'cancelled', 'interrupted')",
        )
        .bind(provider_session_id.as_deref())
        .bind(now)
        .bind(&run.run_id)
        .execute(&mut *transaction)
        .await?;
        if claimed.rows_affected() == 0 {
            return Ok(());
        }
        let updated = load_agent_team_run_in_tx(&mut transaction, &run.run_id)
            .await?
            .ok_or(CoreError::NotFound)?;
        self.finalize(
            transaction,
            &run.parent_thread_id,
            &[(
                "agent_team_run_updated",
                ServerEvent::AgentTeamRunUpdated {
                    run: updated.clone(),
                },
            )],
            None,
            now,
        )
        .await
    }

    async fn agent_team_approval_requested(
        &self,
        run: AgentTeamRunSummary,
        request_id: String,
        kind: ApprovalKind,
        request: ApprovalRequest,
        now: i64,
    ) -> Result<(), CoreError> {
        if let Some((reason, detail)) =
            agent_team_guardrail_violation(run.permission_policy, kind, &request)
        {
            let mut transaction = self.storage.begin_write().await?;
            let Some(current) = load_agent_team_run_in_tx(&mut transaction, &run.run_id).await?
            else {
                return Ok(());
            };
            if agent_team_run_is_terminal(current.status) {
                return Ok(());
            }
            let text = format!("Blocked by read-only guardrail: {detail}");
            let item = insert_agent_team_item_in_tx(
                &mut transaction,
                &run.run_id,
                AgentTeamItemKind::GuardrailBlocked,
                &text,
                request.tool_name.as_deref(),
                now,
            )
            .await?;
            let updated = load_agent_team_run_in_tx(&mut transaction, &run.run_id)
                .await?
                .ok_or(CoreError::NotFound)?;
            self.finalize(
                transaction,
                &run.parent_thread_id,
                &[
                    (
                        "agent_team_run_item_appended",
                        ServerEvent::AgentTeamRunItemAppended { item },
                    ),
                    (
                        "agent_team_guardrail_blocked",
                        ServerEvent::AgentTeamGuardrailBlocked {
                            run_id: run.run_id.clone(),
                            reason,
                            detail,
                        },
                    ),
                    (
                        "agent_team_run_updated",
                        ServerEvent::AgentTeamRunUpdated {
                            run: updated.clone(),
                        },
                    ),
                ],
                None,
                now,
            )
            .await?;
            self.supervisor.respond_agent_team_approval(
                &run.run_id,
                &request_id,
                ApprovalDecision {
                    outcome: ApprovalOutcome::Denied,
                    modified_input: None,
                    answer: None,
                    answers: None,
                    answers_grouped: None,
                },
            );
            return Ok(());
        }
        let approval_id = format!("{}:{request_id}", run.run_id);
        let approval = Approval {
            approval_id: approval_id.clone(),
            thread_id: run.parent_thread_id.clone(),
            turn_id: run
                .parent_turn_id
                .clone()
                .unwrap_or_else(|| run.run_id.clone()),
            subagent_id: None,
            agent_team_run_id: Some(run.run_id.clone()),
            kind,
            status: ApprovalStatus::Pending,
            request: request.clone(),
            decision: None,
            resolved_by_client: None,
            created_at: now,
            resolved_at: None,
        };
        let mut transaction = self.storage.begin_write().await?;
        let Some(current) = load_agent_team_run_in_tx(&mut transaction, &run.run_id).await? else {
            return Ok(());
        };
        if agent_team_run_is_terminal(current.status) {
            return Ok(());
        }
        sqlx::query(
            "INSERT INTO proj_approvals \
             (approval_id, thread_id, turn_id, subagent_id, agent_team_run_id, kind, status, \
              request_json, created_at) \
             VALUES (?, ?, ?, NULL, ?, ?, 'pending', ?, ?)",
        )
        .bind(&approval_id)
        .bind(&approval.thread_id)
        .bind(&approval.turn_id)
        .bind(approval.agent_team_run_id.as_deref())
        .bind(kind.as_str())
        .bind(serde_json::to_string(&request)?)
        .bind(now)
        .execute(&mut *transaction)
        .await?;
        sqlx::query(
            "UPDATE proj_agent_team_runs SET status = 'waiting_approval' \
             WHERE run_id = ? AND status NOT IN \
             ('completed', 'failed', 'cancelled', 'interrupted')",
        )
        .bind(&run.run_id)
        .execute(&mut *transaction)
        .await?;
        let updated = load_agent_team_run_in_tx(&mut transaction, &run.run_id)
            .await?
            .ok_or(CoreError::NotFound)?;
        self.finalize(
            transaction,
            &run.parent_thread_id,
            &[
                (
                    "approval_requested",
                    ServerEvent::ApprovalRequested {
                        approval: approval.clone(),
                    },
                ),
                (
                    "agent_team_run_updated",
                    ServerEvent::AgentTeamRunUpdated {
                        run: updated.clone(),
                    },
                ),
            ],
            None,
            now,
        )
        .await?;
        self.bus.insert_pending_approval(&approval);
        Ok(())
    }

    /// Plan the automatic lead feedback turn for a finished root Agent Team run.
    ///
    /// The wake key is deterministic per run and the summarized flag is set in the same
    /// transaction, so repeated terminal projections and retries never create a duplicate wake
    /// turn. When the lead thread is busy or its queue is held the wake queues at the tail and
    /// never preempts the active turn.
    async fn plan_agent_team_auto_feedback_in_tx(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        run: &AgentTeamRunSummary,
        now: i64,
    ) -> Result<PlannedAgentTeamFeedback, CoreError> {
        if run.parent_run_id.is_some() || !run.auto_feedback || run.summarized_to_lead {
            return Ok(PlannedAgentTeamFeedback::default());
        }
        let policy = load_agent_team_policy_in_tx(transaction, &run.parent_thread_id).await?;
        if !policy.auto_feedback_to_lead {
            return Ok(PlannedAgentTeamFeedback::default());
        }
        let Some(thread) = load_thread(transaction, &run.parent_thread_id).await? else {
            return Ok(PlannedAgentTeamFeedback::default());
        };
        if thread.archived_at.is_some() {
            return Ok(PlannedAgentTeamFeedback::default());
        }
        let workspace = load_workspace(transaction, &thread.workspace_id).await?;
        if !workspace
            .as_ref()
            .is_some_and(|workspace| workspace.status == WorkspaceStatus::Active)
        {
            return Ok(PlannedAgentTeamFeedback::default());
        }
        let wake_key = format!("agent-team-feedback:{}", run.run_id);
        let duplicate: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM proj_turns WHERE wake_key = ?")
                .bind(&wake_key)
                .fetch_one(&mut **transaction)
                .await?;
        if duplicate > 0 {
            sqlx::query("UPDATE proj_agent_team_runs SET summarized_to_lead = 1 WHERE run_id = ?")
                .bind(&run.run_id)
                .execute(&mut **transaction)
                .await?;
            return Ok(PlannedAgentTeamFeedback {
                marked_summarized: true,
                events: Vec::new(),
                dispatch: None,
            });
        }
        let message = UserMessage {
            text: agent_team_feedback_message(run),
            attachments: Vec::new(),
        };
        let turns = list_turns(transaction, &run.parent_thread_id).await?;
        let active = active_turn(&turns, |turn_id| self.supervisor.is_active(turn_id));
        let ordinal = turns.iter().map(|turn| turn.ordinal).max().unwrap_or(0) + 1;
        let mut events: Vec<(&'static str, ServerEvent)> = Vec::new();
        let dispatch;
        if active.is_some() || thread.queue_held {
            let queue_position = next_queue_position(transaction, &run.parent_thread_id).await?;
            let mut turn = build_turn(
                &run.parent_thread_id,
                ordinal,
                TurnStatus::Queued,
                Some(queue_position),
                None,
                thread.provider.clone(),
                thread.model.clone(),
                thread.reasoning_effort.clone(),
                message,
                now,
            );
            turn.origin = Some(TurnOrigin::DirectedWake);
            turn.wake_of_turn_id = run.parent_turn_id.clone();
            insert_turn(transaction, &turn).await?;
            sqlx::query("UPDATE proj_turns SET wake_key = ? WHERE turn_id = ?")
                .bind(&wake_key)
                .bind(&turn.turn_id)
                .execute(&mut **transaction)
                .await?;
            sqlx::query("UPDATE proj_agent_team_runs SET summarized_to_lead = 1 WHERE run_id = ?")
                .bind(&run.run_id)
                .execute(&mut **transaction)
                .await?;
            let thread_after = load_thread(transaction, &run.parent_thread_id)
                .await?
                .ok_or(CoreError::NotFound)?;
            let queued_turn_ids = queued_ids(transaction, &run.parent_thread_id).await?;
            events.push(("turn_queued", ServerEvent::TurnQueued { turn }));
            events.push((
                "thread_updated",
                ServerEvent::ThreadUpdated {
                    thread: thread_after.clone(),
                },
            ));
            events.push((
                "queue_changed",
                ServerEvent::QueueChanged {
                    thread_id: run.parent_thread_id.clone(),
                    queue_held: thread_after.queue_held,
                    queued_turn_ids,
                },
            ));
            dispatch = None;
        } else {
            let mut turn = build_turn(
                &run.parent_thread_id,
                ordinal,
                TurnStatus::Preparing,
                None,
                None,
                thread.provider.clone(),
                thread.model.clone(),
                thread.reasoning_effort.clone(),
                message,
                now,
            );
            turn.origin = Some(TurnOrigin::DirectedWake);
            turn.wake_of_turn_id = run.parent_turn_id.clone();
            insert_turn(transaction, &turn).await?;
            sqlx::query("UPDATE proj_turns SET wake_key = ? WHERE turn_id = ?")
                .bind(&wake_key)
                .bind(&turn.turn_id)
                .execute(&mut **transaction)
                .await?;
            sqlx::query("UPDATE proj_agent_team_runs SET summarized_to_lead = 1 WHERE run_id = ?")
                .bind(&run.run_id)
                .execute(&mut **transaction)
                .await?;
            sqlx::query(
                "UPDATE proj_threads SET status = 'preparing', completed_at = NULL, updated_at = ? \
                 WHERE thread_id = ?",
            )
            .bind(now)
            .bind(&run.parent_thread_id)
            .execute(&mut **transaction)
            .await?;
            let thread_after = load_thread(transaction, &run.parent_thread_id)
                .await?
                .ok_or(CoreError::NotFound)?;
            let cwd = thread_cwd(transaction, &thread_after).await?;
            events.push((
                "turn_started",
                ServerEvent::TurnStarted { turn: turn.clone() },
            ));
            events.push((
                "thread_updated",
                ServerEvent::ThreadUpdated {
                    thread: thread_after.clone(),
                },
            ));
            dispatch = Some(AgentTeamFeedbackDispatch {
                thread: thread_after,
                turn,
                cwd,
            });
        }
        Ok(PlannedAgentTeamFeedback {
            marked_summarized: true,
            events,
            dispatch,
        })
    }

    async fn agent_team_turn_completed(
        &self,
        run: AgentTeamRunSummary,
        usage: Option<braid_protocol::domain::TurnUsage>,
        now: i64,
    ) -> Result<(), CoreError> {
        let mut transaction = self.storage.begin_write().await?;
        let rows: Vec<(String, String)> = sqlx::query_as(
            "SELECT kind, text FROM proj_agent_team_items \
             WHERE run_id = ? ORDER BY sequence ASC",
        )
        .bind(&run.run_id)
        .fetch_all(&mut *transaction)
        .await?;
        let mut joined = String::new();
        for (kind, text) in rows {
            if kind == "user_followup" || kind == "system_note" {
                joined.clear();
            } else if kind == "assistant_text" {
                joined.push_str(&text);
            }
        }
        let result_summary = (!joined.trim().is_empty()).then(|| joined.trim().to_owned());
        let verdict = parse_verdict(run.task_packet.expected_verdict.as_deref());
        let usage_json = match &usage {
            Some(usage) => Some(serde_json::to_string(usage)?),
            None => None,
        };
        let claimed = sqlx::query(
            "UPDATE proj_agent_team_runs SET status = 'completed', finished_at = ?, \
             result_summary = ?, verdict = ?, error_code = NULL, error_message = NULL, \
             usage_json = ? WHERE run_id = ? AND status NOT IN \
             ('completed', 'failed', 'cancelled', 'interrupted')",
        )
        .bind(now)
        .bind(result_summary.as_deref())
        .bind(verdict.as_str())
        .bind(usage_json.as_deref())
        .bind(&run.run_id)
        .execute(&mut *transaction)
        .await?;
        if claimed.rows_affected() == 0 {
            return Ok(());
        }
        let approvals =
            cancel_agent_team_pending_approvals_in_tx(&mut transaction, &run.run_id, now).await?;
        let updated = load_agent_team_run_in_tx(&mut transaction, &run.run_id)
            .await?
            .ok_or(CoreError::NotFound)?;
        let planned = self
            .plan_agent_team_auto_feedback_in_tx(&mut transaction, &updated, now)
            .await?;
        let updated = if planned.marked_summarized {
            load_agent_team_run_in_tx(&mut transaction, &run.run_id)
                .await?
                .ok_or(CoreError::NotFound)?
        } else {
            updated
        };
        let mut events: Vec<(&'static str, ServerEvent)> = vec![(
            "agent_team_run_updated",
            ServerEvent::AgentTeamRunUpdated {
                run: updated.clone(),
            },
        )];
        for approval in &approvals {
            events.push((
                "approval_resolved",
                ServerEvent::ApprovalResolved {
                    approval: approval.clone(),
                },
            ));
        }
        events.extend(planned.events);
        self.finalize(transaction, &run.parent_thread_id, &events, None, now)
            .await?;
        self.release_agent_team_approval_waiters(&run.parent_thread_id, &approvals)
            .await;
        if let Some(dispatch) = planned.dispatch {
            self.dispatch_action(
                dispatch.thread,
                dispatch.turn,
                dispatch.cwd,
                None,
                false,
                None,
            )
            .await;
        }
        self.schedule_agent_team_queue(&run.parent_thread_id)
            .await?;
        Ok(())
    }

    async fn agent_team_turn_failed(
        &self,
        run: AgentTeamRunSummary,
        error_code: String,
        message: String,
        now: i64,
    ) -> Result<(), CoreError> {
        let mut transaction = self.storage.begin_write().await?;
        let claimed = sqlx::query(
            "UPDATE proj_agent_team_runs SET status = 'failed', finished_at = ?, error_code = ?, \
             error_message = ? WHERE run_id = ? AND status NOT IN \
             ('completed', 'failed', 'cancelled', 'interrupted')",
        )
        .bind(now)
        .bind(&error_code)
        .bind(&message)
        .bind(&run.run_id)
        .execute(&mut *transaction)
        .await?;
        if claimed.rows_affected() == 0 {
            return Ok(());
        }
        let approvals =
            cancel_agent_team_pending_approvals_in_tx(&mut transaction, &run.run_id, now).await?;
        let updated = load_agent_team_run_in_tx(&mut transaction, &run.run_id)
            .await?
            .ok_or(CoreError::NotFound)?;
        let planned = self
            .plan_agent_team_auto_feedback_in_tx(&mut transaction, &updated, now)
            .await?;
        let updated = if planned.marked_summarized {
            load_agent_team_run_in_tx(&mut transaction, &run.run_id)
                .await?
                .ok_or(CoreError::NotFound)?
        } else {
            updated
        };
        let mut events: Vec<(&'static str, ServerEvent)> = vec![(
            "agent_team_run_updated",
            ServerEvent::AgentTeamRunUpdated {
                run: updated.clone(),
            },
        )];
        for approval in &approvals {
            events.push((
                "approval_resolved",
                ServerEvent::ApprovalResolved {
                    approval: approval.clone(),
                },
            ));
        }
        events.extend(planned.events);
        self.finalize(transaction, &run.parent_thread_id, &events, None, now)
            .await?;
        self.release_agent_team_approval_waiters(&run.parent_thread_id, &approvals)
            .await;
        if let Some(dispatch) = planned.dispatch {
            self.dispatch_action(
                dispatch.thread,
                dispatch.turn,
                dispatch.cwd,
                None,
                false,
                None,
            )
            .await;
        }
        self.schedule_agent_team_queue(&run.parent_thread_id)
            .await?;
        Ok(())
    }

    pub(super) async fn handle_agent_team_agent(
        &self,
        run_id: String,
        event: NormalizedAgentEvent,
    ) -> Result<(), CoreError> {
        let Some(run) = self.storage.get_agent_team_run(&run_id).await? else {
            return Ok(());
        };
        if agent_team_run_is_terminal(run.status) {
            return Ok(());
        }
        let now = crate::now_ms();
        match event {
            NormalizedAgentEvent::TurnStarted {
                provider_session_id,
            } => {
                self.agent_team_turn_started(run, provider_session_id, now)
                    .await
            }
            NormalizedAgentEvent::TextDelta { text, .. } => {
                self.append_agent_team_item_and_broadcast(
                    &run,
                    AgentTeamItemKind::AssistantText,
                    text,
                    None,
                    now,
                )
                .await
            }
            NormalizedAgentEvent::ReasoningDelta { text, .. } => {
                self.append_agent_team_item_and_broadcast(
                    &run,
                    AgentTeamItemKind::Reasoning,
                    text,
                    None,
                    now,
                )
                .await
            }
            NormalizedAgentEvent::ToolStarted {
                tool_call_id,
                name,
                input,
            } => {
                let text = match input {
                    serde_json::Value::Null => tool_call_id,
                    other => other.to_string(),
                };
                self.append_agent_team_item_and_broadcast(
                    &run,
                    AgentTeamItemKind::ToolCall,
                    text,
                    Some(name),
                    now,
                )
                .await
            }
            NormalizedAgentEvent::ToolCompleted {
                tool_call_id,
                status,
                output_preview,
                ..
            } => {
                let text = output_preview
                    .filter(|preview| !preview.trim().is_empty())
                    .unwrap_or_else(|| format!("{tool_call_id} ({})", status.as_str()));
                self.append_agent_team_item_and_broadcast(
                    &run,
                    AgentTeamItemKind::ToolCall,
                    text,
                    None,
                    now,
                )
                .await
            }
            NormalizedAgentEvent::ApprovalRequested {
                request_id,
                kind,
                request,
            } => {
                self.agent_team_approval_requested(run, request_id, kind, request, now)
                    .await
            }
            NormalizedAgentEvent::ChildApprovalRequested {
                request_id,
                kind,
                request,
                ..
            } => {
                self.agent_team_approval_requested(run, request_id, kind, request, now)
                    .await
            }
            NormalizedAgentEvent::TurnCompleted { usage } => {
                self.agent_team_turn_completed(run, usage, now).await
            }
            NormalizedAgentEvent::TurnFailed {
                error_code,
                message,
            } => {
                self.agent_team_turn_failed(run, error_code, message, now)
                    .await
            }
            _ => Ok(()),
        }
    }

    pub(super) async fn handle_agent_team_slot_released(
        &self,
        parent_thread_id: &str,
        run_id: &str,
    ) -> Result<(), CoreError> {
        if let Some(run) = self.storage.get_agent_team_run(run_id).await?
            && !agent_team_run_is_terminal(run.status)
        {
            let now = crate::now_ms();
            self.agent_team_turn_failed(
                run,
                "provider_closed".to_owned(),
                "the provider stream ended without a terminal event".to_owned(),
                now,
            )
            .await?;
        }
        self.schedule_agent_team_queue(parent_thread_id).await
    }
}

/// Validated inputs of one Agent Team worktree merge.
#[derive(Clone)]
pub(super) struct AgentTeamWorktreeMergePlan {
    pub(super) project_id: String,
    pub(super) thread: Thread,
    pub(super) run: AgentTeamRunSummary,
    pub(super) child_workspace: Workspace,
    pub(super) parent_workspace: Workspace,
    pub(super) target_branch: String,
    pub(super) checkpoint_id: String,
    pub(super) max_file_bytes: u64,
    pub(super) max_untracked: u64,
    pub(super) now: i64,
}

/// Result of the external checkpoint and merge work of one Agent Team worktree.
pub(super) enum AgentTeamWorktreeMergeExecution {
    Merged {
        snapshot: CheckpointSnapshot,
        cleanup_error: Option<crate::ports::PortError>,
    },
    Conflict {
        snapshot: CheckpointSnapshot,
    },
    Rejected {
        snapshot: Option<CheckpointSnapshot>,
        error: crate::ports::PortError,
    },
}

/// Validated inputs of one Agent Team worktree discard.
#[derive(Clone)]
pub(super) struct AgentTeamWorktreeDiscardPlan {
    pub(super) project_id: String,
    pub(super) parent_thread_id: String,
    pub(super) run: AgentTeamRunSummary,
    pub(super) child_workspace: Workspace,
    pub(super) now: i64,
}

async fn run_agent_team_worktree_merge_external(
    ports: &RuntimePorts,
    plan: &AgentTeamWorktreeMergePlan,
) -> AgentTeamWorktreeMergeExecution {
    let snapshot = match ports
        .git
        .create_checkpoint(CheckpointRequest {
            project_id: plan.project_id.clone(),
            thread_id: plan.thread.thread_id.clone(),
            checkpoint_id: plan.checkpoint_id.clone(),
            worktree_path: PathBuf::from(&plan.parent_workspace.worktree_path),
            kind: CheckpointKind::Turn,
            max_file_bytes: plan.max_file_bytes,
            max_untracked: plan.max_untracked,
        })
        .await
    {
        Ok(snapshot) => snapshot,
        Err(error) => {
            return AgentTeamWorktreeMergeExecution::Rejected {
                snapshot: None,
                error,
            };
        }
    };
    let merged = ports
        .git
        .merge_agent_team_worktree(crate::ports::AgentTeamWorktreeMergeRequest {
            project_id: plan.project_id.clone(),
            worktree_path: PathBuf::from(&plan.child_workspace.worktree_path),
            target_worktree_path: PathBuf::from(&plan.parent_workspace.worktree_path),
            merge_target_branch: plan.target_branch.clone(),
        })
        .await;
    match merged {
        Ok(_) => {
            let cleanup_error = ports
                .git
                .remove_worktree(
                    &plan.project_id,
                    Path::new(&plan.child_workspace.worktree_path),
                    true,
                )
                .await
                .err();
            AgentTeamWorktreeMergeExecution::Merged {
                snapshot,
                cleanup_error,
            }
        }
        Err(error) if error.code == ErrorCode::WorktreeConflict => {
            AgentTeamWorktreeMergeExecution::Conflict { snapshot }
        }
        Err(error) => AgentTeamWorktreeMergeExecution::Rejected {
            snapshot: Some(snapshot),
            error,
        },
    }
}

async fn persist_merge_checkpoint_in_tx(
    transaction: &mut Transaction<'_, Sqlite>,
    plan: &AgentTeamWorktreeMergePlan,
    snapshot: &CheckpointSnapshot,
    now: i64,
) -> Result<(), CoreError> {
    let turn_id = plan
        .run
        .parent_turn_id
        .clone()
        .unwrap_or_else(|| plan.run.run_id.clone());
    sqlx::query(
        "INSERT OR REPLACE INTO checkpoints \
         (checkpoint_id, thread_id, turn_id, kind, git_ref, commit_sha, skipped_files_json, \
          created_at) VALUES (?, ?, ?, 'turn', ?, ?, ?, ?)",
    )
    .bind(&plan.checkpoint_id)
    .bind(&plan.thread.thread_id)
    .bind(&turn_id)
    .bind(&snapshot.git_ref)
    .bind(&snapshot.commit_sha)
    .bind(serde_json::to_string(&snapshot.skipped_files)?)
    .bind(now)
    .execute(&mut **transaction)
    .await?;
    Ok(())
}

/// One Agent Team child worktree that a parent thread still owns on disk.
pub(super) struct OrphanedAgentTeamWorktree {
    pub(super) workspace_id: String,
    pub(super) project_id: String,
    pub(super) worktree_path: String,
}

/// List the active Agent Team child worktrees created for one parent thread.
pub(super) async fn load_orphaned_agent_team_worktrees(
    storage: &Storage,
    thread_id: &str,
) -> Result<Vec<OrphanedAgentTeamWorktree>, CoreError> {
    let rows = sqlx::query(
        "SELECT DISTINCT w.workspace_id, w.project_id, w.worktree_path \
         FROM proj_agent_team_runs r \
         JOIN proj_workspaces w ON w.workspace_id = r.workspace_id \
         WHERE r.parent_thread_id = ? AND w.kind = 'worktree' AND w.status = 'active'",
    )
    .bind(thread_id)
    .fetch_all(storage.read_pool())
    .await?;
    let mut workspaces = Vec::with_capacity(rows.len());
    for row in &rows {
        workspaces.push(OrphanedAgentTeamWorktree {
            workspace_id: row.try_get("workspace_id")?,
            project_id: row.try_get("project_id")?,
            worktree_path: row.try_get("worktree_path")?,
        });
    }
    Ok(workspaces)
}

/// Mark a cleaned agent-team child workspace after its directory was removed.
pub(super) async fn mark_agent_team_workspace_cleaned(
    storage: &Storage,
    workspace_id: &str,
    now: i64,
) -> Result<(), CoreError> {
    let mut transaction = storage.begin_write().await?;
    sqlx::query(
        "UPDATE proj_workspaces SET status = 'cleaned', updated_at = ?, \
         merge_conflict_target_branch = NULL, merge_conflict_at = NULL WHERE workspace_id = ?",
    )
    .bind(now)
    .bind(workspace_id)
    .execute(&mut *transaction)
    .await?;
    transaction.commit().await?;
    Ok(())
}

fn provider_equals(left: &str, right: &str) -> bool {
    left.trim().eq_ignore_ascii_case(right.trim())
}
