//! Serial command handlers for global Agent Team agent profiles and collaboration policy.

use braid_protocol::agent_team::{
    AgentTeamAgentProfile, AgentTeamIsolationMode, AgentTeamPermissionPolicy, AgentTeamPolicy,
    AgentTeamTaskPacket, AgentTeamTriggerSource, AgentTeamWorkerDecision,
    AgentTeamWorkerDecisionStatus, AgentTeamWorkerEvent, AgentTeamWorkerEventKind,
    AgentTeamWorkerItem, AgentTeamWorkerItemKind, AgentTeamWorkerStatus, AgentTeamWorkerSummary,
    AgentTeamWorkerTurn, AgentTeamWorkerTurnDelta, AgentTeamWorktreeMergeState,
    ThreadArtifactSource,
};
use braid_protocol::domain::{
    Approval, ApprovalDecision, ApprovalKind, ApprovalOutcome, ApprovalRequest, ApprovalStatus,
    DeliveryIntent, DispatchMode, MergeConflict, PermissionMode, ServerEvent, ThreadTeamMode,
    ToolCallCategory, TurnItemKind, TurnStatus, UserMessage,
};
use braid_protocol::rpc::{
    AgentTeamAgentDeleteParams, AgentTeamAgentListParams, AgentTeamAgentListResult,
    AgentTeamAgentPreviewPromptParams, AgentTeamAgentResetParams, AgentTeamAgentResetResult,
    AgentTeamAgentUpsertParams, AgentTeamAgentUpsertResult, AgentTeamPolicyUpdateParams,
    AgentTeamWorkerCancelParams, AgentTeamWorkerFollowupParams, AgentTeamWorkerHandoffParams,
    AgentTeamWorkerHistoryParams, AgentTeamWorkerHistoryResult, AgentTeamWorkerListEventsParams,
    AgentTeamWorkerListEventsResult, AgentTeamWorkerReplyDecisionParams,
    AgentTeamWorkerReplyDecisionResult, AgentTeamWorkerRetryParams, AgentTeamWorkerSpawnParams,
    AgentTeamWorkerSpawnResult, AgentTeamWorkerSpawnTarget, AgentTeamWorkerSteerParams,
    AgentTeamWorktreeDiscardParams, AgentTeamWorktreeMergeParams, AgentTeamWorktreeMergeResult,
    MessageSubmitParams, ThreadArtifactDeleteParams, ThreadArtifactDeleteResult,
    ThreadArtifactListParams, ThreadArtifactListResult, ThreadArtifactSaveDocumentParams,
    ThreadArtifactSetPinnedParams, ThreadArtifactSetPinnedResult, ThreadArtifactUpsertParams,
    ThreadArtifactUpsertResult,
};

use super::*;
use crate::runtime::agent_team_agents::{
    self, BUILTIN_AGENT_IMPLEMENTER, BUILTIN_AGENT_ORCHESTRATOR, BUILTIN_AGENT_REVIEWER,
    BUILTIN_AGENT_SCOUT,
};
use crate::runtime::orchestrator::agent_team_worker_turns::ActiveWorkerTurn;
use crate::runtime::supervisor::AgentTeamWorkerLaunch;
use crate::runtime::tool_activity;
use crate::storage::AgentTeamAgentProfileRecord;
use crate::storage::agent_team::{
    AGENT_TEAM_AGENT_PROFILE_COLUMNS, AGENT_TEAM_PLAYBOOK_RUN_COLUMNS, AGENT_TEAM_POLICY_COLUMNS,
    AGENT_TEAM_WORKER_COLUMNS, AGENT_TEAM_WORKER_DECISION_COLUMNS,
    agent_team_agent_profile_from_row, agent_team_playbook_run_from_row,
    agent_team_policy_from_row, agent_team_worker_decision_from_row, agent_team_worker_from_row,
    resolved_worker_short_id, short_id_from_worker_id,
};

const MIN_AGENT_TEAM_MAX_CONCURRENCY: u32 = 1;
const MAX_AGENT_TEAM_MAX_CONCURRENCY: u32 = 16;
const MIN_AGENT_TEAM_REVIEW_ROUNDS_LIMIT: u32 = 1;
const MAX_AGENT_TEAM_REVIEW_ROUNDS_LIMIT: u32 = 10;

pub(super) fn rejected_response(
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

fn core_error_from_rejected_outcome(outcome: &Outcome) -> CoreError {
    let message = outcome
        .error
        .as_ref()
        .map(|error| error.message.clone())
        .unwrap_or_else(|| "agent_team worker reply rejected".to_owned());
    match outcome.error.as_ref().map(|error| error.code) {
        Some(ErrorCode::ValidationFailed) => CoreError::InvalidInput(message),
        Some(ErrorCode::NotFound) => CoreError::NotFound,
        Some(ErrorCode::InvalidState) => CoreError::InvalidState(message),
        Some(ErrorCode::InvalidRequest) => CoreError::InvalidRequest(message),
        Some(ErrorCode::Forbidden | ErrorCode::Unauthenticated) => CoreError::Unauthorized(message),
        _ => CoreError::InvalidState(message),
    }
}

fn pick_preferred_reply_worker(
    mut matches: Vec<&AgentTeamWorkerSummary>,
) -> Option<&AgentTeamWorkerSummary> {
    matches.sort_by(|left, right| {
        let left_terminal = agent_team_worker_is_terminal(left.status);
        let right_terminal = agent_team_worker_is_terminal(right.status);
        left_terminal
            .cmp(&right_terminal)
            .then_with(|| right.created_at.cmp(&left.created_at))
            .then_with(|| right.worker_id.cmp(&left.worker_id))
    });
    matches.into_iter().next()
}

fn resolve_agent_team_reply_target(
    workers: &[AgentTeamWorkerSummary],
    target: &str,
    caller_run_id: Option<&str>,
) -> Option<AgentTeamWorkerSummary> {
    let raw = target.trim();
    if raw.is_empty() {
        return None;
    }
    let scoped: Vec<&AgentTeamWorkerSummary> = workers
        .iter()
        .filter(|worker| {
            caller_run_id.is_none_or(|caller| worker.parent_worker_id.as_deref() == Some(caller))
        })
        .collect();
    let stripped = raw.strip_prefix('@').unwrap_or(raw);
    let stripped = stripped.strip_prefix("worker:").unwrap_or(stripped);
    if let Some(exact) = scoped
        .iter()
        .copied()
        .find(|worker| worker.worker_id == raw || worker.worker_id == stripped)
    {
        return Some(exact.clone());
    }
    let short_matches = scoped
        .iter()
        .copied()
        .filter(|worker| {
            resolved_worker_short_id(worker).eq_ignore_ascii_case(stripped)
                || worker.short_id.trim().eq_ignore_ascii_case(stripped)
        })
        .collect();
    if let Some(matched) = pick_preferred_reply_worker(short_matches) {
        return Some(matched.clone());
    }
    if let Some((agent, direction)) = stripped.split_once('/') {
        let agent = agent.trim();
        let direction = direction.trim();
        if !agent.is_empty() && !direction.is_empty() {
            let slug = slugify_agent_team_direction(direction, agent);
            let matches = scoped
                .iter()
                .copied()
                .filter(|worker| {
                    worker.agent_id.as_deref() == Some(agent)
                        && worker.direction.as_deref().map(str::trim).is_some_and(
                            |worker_direction| {
                                worker_direction == direction || worker_direction == slug
                            },
                        )
                })
                .collect();
            if let Some(matched) = pick_preferred_reply_worker(matches) {
                return Some(matched.clone());
            }
        }
    }
    None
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

/// Whether one identifier can safely name a file or directory component.
fn is_safe_file_component(value: &str) -> bool {
    !value.is_empty()
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
}

/// Atomically write one session document, replacing an existing file at `path`.
async fn write_session_document(path: &std::path::Path, markdown: &str) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    let temporary = path.with_extension(format!("md.tmp-{}", uuid::Uuid::now_v7()));
    tokio::fs::write(&temporary, markdown).await?;
    if let Err(error) = tokio::fs::rename(&temporary, path).await {
        let _ = tokio::fs::remove_file(&temporary).await;
        return Err(error);
    }
    Ok(())
}

/// Persist a caller-selected Main Session permission mode on the thread when it changed.
///
/// Shared by worker spawn and playbook start so every Team Agent surface applies the same session
/// permission inheritance before workers are resolved. With `allow_downgrade` unset (Leader MCP
/// spawn and playbook start), an existing higher permission mode is never downgraded; explicit
/// operator switches remain available through spawns marked `user_mention` and message
/// submission's thread update.
pub(super) async fn apply_thread_permission_mode_in_tx(
    transaction: &mut Transaction<'_, Sqlite>,
    thread: &mut Thread,
    permission_mode: Option<PermissionMode>,
    allow_downgrade: bool,
    now: i64,
) -> Result<bool, CoreError> {
    let Some(mode) = permission_mode else {
        return Ok(false);
    };
    if mode == thread.permission_mode {
        return Ok(false);
    }
    if !allow_downgrade
        && agent_team_agents::permission_mode_rank(mode)
            < agent_team_agents::permission_mode_rank(thread.permission_mode)
    {
        return Ok(false);
    }
    sqlx::query("UPDATE proj_threads SET permission_mode = ?, updated_at = ? WHERE thread_id = ?")
        .bind(mode.as_str())
        .bind(now)
        .bind(&thread.thread_id)
        .execute(&mut **transaction)
        .await?;
    thread.permission_mode = mode;
    thread.updated_at = now;
    Ok(true)
}

async fn list_agent_records_in_tx(
    transaction: &mut Transaction<'_, Sqlite>,
) -> Result<Vec<AgentTeamAgentProfileRecord>, CoreError> {
    let sql = format!(
        "SELECT {AGENT_TEAM_AGENT_PROFILE_COLUMNS} FROM agent_team_agent_profiles \
         ORDER BY agent_id"
    );
    let rows = sqlx::query(AssertSqlSafe(sql))
        .fetch_all(&mut **transaction)
        .await?;
    rows.iter().map(agent_team_agent_profile_from_row).collect()
}

impl Actor {
    pub(super) async fn handle_agent_team_agent_list(
        &self,
        command_id: String,
        _params: AgentTeamAgentListParams,
    ) -> Result<CommandResponse, CoreError> {
        match agent_team_agents::load_effective_agents(&self.storage, self.providers.as_ref()).await
        {
            Ok(agents) => Ok(CommandResponse {
                command_id,
                status: CommandStatus::Accepted,
                data: serde_json::to_value(AgentTeamAgentListResult {
                    agents: agents
                        .into_iter()
                        .map(agent_team_agents::public_agent_profile)
                        .collect(),
                })?,
                error: None,
            }),
            Err(CoreError::InvalidInput(message)) => Ok(rejected_response(
                command_id,
                ErrorCode::InvalidRequest,
                message,
            )),
            Err(error) => Err(error),
        }
    }

    pub(super) async fn handle_agent_team_agent_preview_prompt(
        &self,
        command_id: String,
        _params: AgentTeamAgentPreviewPromptParams,
    ) -> Result<CommandResponse, CoreError> {
        Ok(rejected_response(
            command_id,
            ErrorCode::InvalidRequest,
            "agent_team prompt preview and custom agents are no longer supported; built-in agent prompts are host-owned",
        ))
    }

    pub(super) async fn plan_agent_team_agent_upsert(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        params: AgentTeamAgentUpsertParams,
        now: i64,
    ) -> Result<Outcome, CoreError> {
        let input = params.input;
        if !agent_team_agents::is_builtin_agent(&input.agent_id) {
            return Ok(Outcome::rejected(
                "",
                format!(
                    "custom agent_team agent `{}` is not supported; only the 4 built-in agents (scout, implementer, reviewer, orchestrator) can be modified",
                    input.agent_id
                ),
            ));
        }
        if let Err(CoreError::InvalidInput(message)) =
            agent_team_agents::validate_agent_id(&input.agent_id)
        {
            return Ok(Outcome::rejected("", message));
        }
        if input.system_prompt.is_some() {
            return Ok(Outcome::rejected(
                "",
                format!(
                    "built-in agent_team agent `{}` prompt cannot be modified",
                    input.agent_id
                ),
            ));
        }
        if input.display_name.is_some() {
            return Ok(Outcome::rejected_with(
                "",
                ErrorCode::InvalidRequest,
                format!(
                    "display_name is read-only for built-in agent_team agent `{}`; only provider, model, reasoning_effort and prefer_heterogeneous can be modified",
                    input.agent_id
                ),
            ));
        }
        if matches!(
            input.permission_policy,
            Some(AgentTeamPermissionPolicy::Unknown)
        ) {
            return Ok(Outcome::rejected(
                "",
                "unknown agent_team permission_policy",
            ));
        }
        if input.permission_policy.is_some() {
            return Ok(Outcome::rejected_with(
                "",
                ErrorCode::InvalidRequest,
                format!(
                    "permission_policy is read-only for built-in agent_team agent `{}`; only provider, model, reasoning_effort and prefer_heterogeneous can be modified",
                    input.agent_id
                ),
            ));
        }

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

        let display_name: Option<&str> = None;
        let permission_policy: Option<&str> = None;
        let system_prompt: Option<&str> = None;
        let prefer_heterogeneous = input.prefer_heterogeneous.map(i64::from);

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
        .bind(&input.agent_id)
        .bind(display_name)
        .bind(provider)
        .bind(model)
        .bind(reasoning_effort)
        .bind(permission_policy)
        .bind(prefer_heterogeneous)
        .bind(system_prompt)
        .bind(now)
        .execute(&mut **transaction)
        .await?;

        let records = list_agent_records_in_tx(transaction).await?;
        let summaries = self.providers.summaries();
        let agent =
            agent_team_agents::resolve_effective_agent(&input.agent_id, &records, &summaries)
                .map(agent_team_agents::public_agent_profile)
                .ok_or_else(|| {
                    CoreError::Internal(format!(
                        "upserted agent_team agent `{}` could not be resolved",
                        input.agent_id
                    ))
                })?;

        let mut outcome = Outcome::accepted("");
        outcome.data = serde_json::to_value(AgentTeamAgentUpsertResult { agent })?;
        Ok(outcome)
    }

    pub(super) async fn plan_agent_team_agent_reset(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        params: AgentTeamAgentResetParams,
    ) -> Result<Outcome, CoreError> {
        if let Some(agent_id) = params.agent_id.as_deref() {
            if let Err(CoreError::InvalidInput(message)) =
                agent_team_agents::validate_agent_id(agent_id)
            {
                return Ok(Outcome::rejected("", message));
            }
            if !agent_team_agents::is_builtin_agent(agent_id) {
                return Ok(Outcome::rejected_with(
                    "",
                    ErrorCode::InvalidRequest,
                    format!(
                        "custom agent_team agent `{agent_id}` is not supported; only the 4 built-in agents can be reset"
                    ),
                ));
            }
            sqlx::query("DELETE FROM agent_team_agent_profiles WHERE agent_id = ?")
                .bind(agent_id)
                .execute(&mut **transaction)
                .await?;
        } else {
            sqlx::query("DELETE FROM agent_team_agent_profiles WHERE agent_id IN (?, ?, ?, ?)")
                .bind(BUILTIN_AGENT_SCOUT)
                .bind(BUILTIN_AGENT_IMPLEMENTER)
                .bind(BUILTIN_AGENT_REVIEWER)
                .bind(BUILTIN_AGENT_ORCHESTRATOR)
                .execute(&mut **transaction)
                .await?;
        }

        let records = list_agent_records_in_tx(transaction).await?;
        let summaries = self.providers.summaries();
        let agents = agent_team_agents::resolve_effective_agents(&records, &summaries)
            .into_iter()
            .map(agent_team_agents::public_agent_profile)
            .collect();

        let mut outcome = Outcome::accepted("");
        outcome.data = serde_json::to_value(AgentTeamAgentResetResult { agents })?;
        Ok(outcome)
    }

    pub(super) async fn plan_agent_team_agent_delete(
        &self,
        _transaction: &mut Transaction<'_, Sqlite>,
        params: AgentTeamAgentDeleteParams,
    ) -> Result<Outcome, CoreError> {
        Ok(Outcome::rejected_with(
            "",
            ErrorCode::InvalidRequest,
            format!(
                "agent_team agent `{}` cannot be deleted; built-in agents cannot be deleted and custom agents are no longer supported",
                params.agent_id
            ),
        ))
    }

    pub(super) async fn plan_agent_team_policy_update(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        params: AgentTeamPolicyUpdateParams,
        now: i64,
    ) -> Result<Outcome, CoreError> {
        if let Some(max_concurrency) = params.max_concurrency
            && !(MIN_AGENT_TEAM_MAX_CONCURRENCY..=MAX_AGENT_TEAM_MAX_CONCURRENCY)
                .contains(&max_concurrency)
        {
            return Ok(Outcome::rejected(
                "",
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
                "",
                format!(
                    "review_rounds_limit must be between {MIN_AGENT_TEAM_REVIEW_ROUNDS_LIMIT} and {MAX_AGENT_TEAM_REVIEW_ROUNDS_LIMIT}"
                ),
            ));
        }

        let mut policy = load_global_agent_team_policy_in_tx(transaction).await?;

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

        persist_global_agent_team_policy_in_tx(transaction, &policy, now).await?;

        let thread_ids: Vec<String> =
            sqlx::query_scalar("SELECT thread_id FROM proj_threads ORDER BY thread_id")
                .fetch_all(&mut **transaction)
                .await?;

        let mut outcome = Outcome::accepted("");
        outcome
            .host_events
            .push(ServerEvent::AgentTeamPolicyUpdated {
                policy: policy.clone(),
            });
        for thread_id in thread_ids {
            outcome
                .actions
                .push(Action::DrainAgentTeamQueue { thread_id });
        }
        outcome.data = json!({ "policy": policy });
        Ok(outcome)
    }
}

/// Load one Agent Team child run inside the actor's write transaction.
pub(super) async fn load_agent_team_worker_in_tx(
    transaction: &mut Transaction<'_, Sqlite>,
    worker_id: &str,
) -> Result<Option<AgentTeamWorkerSummary>, CoreError> {
    let sql = format!(
        "SELECT {AGENT_TEAM_WORKER_COLUMNS} FROM proj_agent_team_workers WHERE worker_id = ?"
    );
    let row = sqlx::query(AssertSqlSafe(sql))
        .bind(worker_id)
        .fetch_optional(&mut **transaction)
        .await?;
    row.as_ref().map(agent_team_worker_from_row).transpose()
}

async fn list_agent_team_workers_by_status_in_tx(
    transaction: &mut Transaction<'_, Sqlite>,
    parent_thread_id: &str,
) -> Result<Vec<AgentTeamWorkerSummary>, CoreError> {
    let sql = format!(
        "SELECT {AGENT_TEAM_WORKER_COLUMNS} FROM proj_agent_team_workers \
         WHERE parent_thread_id = ? AND status IN \
         ('preparing', 'running', 'waiting_approval') \
         ORDER BY created_at ASC, worker_id ASC"
    );
    let rows = sqlx::query(AssertSqlSafe(sql))
        .bind(parent_thread_id)
        .fetch_all(&mut **transaction)
        .await?;
    rows.iter().map(agent_team_worker_from_row).collect()
}

async fn list_agent_team_workers_in_tx(
    transaction: &mut Transaction<'_, Sqlite>,
    parent_thread_id: &str,
) -> Result<Vec<AgentTeamWorkerSummary>, CoreError> {
    let sql = format!(
        "SELECT {AGENT_TEAM_WORKER_COLUMNS} FROM proj_agent_team_workers \
         WHERE parent_thread_id = ? ORDER BY created_at ASC, worker_id ASC"
    );
    let rows = sqlx::query(AssertSqlSafe(sql))
        .bind(parent_thread_id)
        .fetch_all(&mut **transaction)
        .await?;
    rows.iter().map(agent_team_worker_from_row).collect()
}

async fn insert_agent_team_worker_event_in_tx(
    transaction: &mut Transaction<'_, Sqlite>,
    event: &AgentTeamWorkerEvent,
) -> Result<(), CoreError> {
    let payload_json =
        serde_json::to_string(event.payload.as_ref().unwrap_or(&serde_json::Value::Null))?;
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
    .execute(&mut **transaction)
    .await?;
    Ok(())
}

async fn list_queued_agent_team_workers_in_tx(
    transaction: &mut Transaction<'_, Sqlite>,
    parent_thread_id: &str,
) -> Result<Vec<AgentTeamWorkerSummary>, CoreError> {
    let sql = format!(
        "SELECT {AGENT_TEAM_WORKER_COLUMNS} FROM proj_agent_team_workers \
         WHERE parent_thread_id = ? AND status = 'queued' \
         ORDER BY created_at ASC, worker_id ASC"
    );
    let rows = sqlx::query(AssertSqlSafe(sql))
        .bind(parent_thread_id)
        .fetch_all(&mut **transaction)
        .await?;
    rows.iter().map(agent_team_worker_from_row).collect()
}

/// Resolve the active orchestrator-delivery run owning one active stage for a fan-out spawn.
async fn active_orchestrator_delivery_run_for_stage_in_tx(
    transaction: &mut Transaction<'_, Sqlite>,
    thread_id: &str,
    stage_id: &str,
) -> Result<Option<String>, CoreError> {
    let sql = format!(
        "SELECT {AGENT_TEAM_PLAYBOOK_RUN_COLUMNS} FROM proj_agent_team_playbook_runs \
         WHERE thread_id = ? ORDER BY updated_at DESC, playbook_run_id DESC"
    );
    let rows = sqlx::query(AssertSqlSafe(sql))
        .bind(thread_id)
        .fetch_all(&mut **transaction)
        .await?;
    for row in &rows {
        let run = agent_team_playbook_run_from_row(row)?;
        if !crate::runtime::agent_team_playbooks::is_orchestrator_delivery(&run.playbook_id)
            || !crate::runtime::agent_team_playbooks::is_active_playbook_run(run.status)
        {
            continue;
        }
        let stage_open = run.stages.iter().any(|stage| {
            stage.stage_id == stage_id
                && matches!(
                    stage.status,
                    braid_protocol::agent_team::AgentTeamPlaybookStageStatus::Active
                        | braid_protocol::agent_team::AgentTeamPlaybookStageStatus::WaitingGate
                )
        });
        if stage_open {
            return Ok(Some(run.playbook_run_id));
        }
    }
    Ok(None)
}

pub(super) async fn load_global_agent_team_policy_in_tx(
    transaction: &mut Transaction<'_, Sqlite>,
) -> Result<AgentTeamPolicy, CoreError> {
    let sql = format!("SELECT {AGENT_TEAM_POLICY_COLUMNS} FROM agent_team_policy WHERE id = 1");
    let row = sqlx::query(AssertSqlSafe(sql))
        .fetch_optional(&mut **transaction)
        .await?;
    match row.as_ref() {
        Some(row) => agent_team_policy_from_row(row),
        None => Ok(AgentTeamPolicy::default()),
    }
}

async fn persist_global_agent_team_policy_in_tx(
    transaction: &mut Transaction<'_, Sqlite>,
    policy: &AgentTeamPolicy,
    updated_at: i64,
) -> Result<(), CoreError> {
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
    .execute(&mut **transaction)
    .await?;
    Ok(())
}

async fn load_agent_team_review_rounds_used_in_tx(
    transaction: &mut Transaction<'_, Sqlite>,
    thread_id: &str,
) -> Result<u32, CoreError> {
    let used: Option<i64> = sqlx::query_scalar(
        "SELECT agent_team_review_rounds_used FROM proj_threads WHERE thread_id = ?",
    )
    .bind(thread_id)
    .fetch_optional(&mut **transaction)
    .await?
    .flatten();
    u32::try_from(used.unwrap_or_default())
        .map_err(|_| CoreError::Internal("stored review rounds must not be negative".to_owned()))
}

async fn insert_agent_team_worker_in_tx(
    transaction: &mut Transaction<'_, Sqlite>,
    worker: &AgentTeamWorkerSummary,
) -> Result<(), CoreError> {
    crate::storage::agent_team::insert_agent_team_worker_on(&mut *transaction, worker).await
}

/// Persist every mutable column of one Agent Worker inside the caller transaction.
async fn save_agent_team_worker_in_tx(
    transaction: &mut Transaction<'_, Sqlite>,
    worker: &AgentTeamWorkerSummary,
) -> Result<(), CoreError> {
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
    let task_packet_json = serde_json::to_string(&worker.task_packet)?;
    let changed_files_json = serde_json::to_string(&worker.changed_files)?;
    let verification_results_json = serde_json::to_string(&worker.verification_results)?;
    let tool_execution_json = serde_json::to_string(&worker.tool_execution)?;
    let short_id = resolved_worker_short_id(worker);
    sqlx::query(
        "UPDATE proj_agent_team_workers SET \
         short_id = ?, agent_id = ?, title = ?, provider = ?, provider_session_id = ?, \
         model = ?, reasoning_effort = ?, permission_policy = ?, isolation_mode = ?, \
         workspace_id = ?, worktree_branch = ?, worktree_merge_state = ?, \
         merge_conflict_json = ?, task_packet_json = ?, status = ?, verdict = ?, \
         reported_verdict = ?, result_summary = ?, error_code = ?, error_message = ?, usage_json = ?, \
         total_usage_json = ?, changed_files_json = ?, verification_results_json = ?, \
         tool_execution_json = ?, routing_note = ?, review_round = ?, summarized_to_lead = ?, \
         consumed_by_wait = ?, item_count = ?, turn_count = ?, last_sequence = ?, started_at = ?, \
         finished_at = ?, playbook_run_id = ?, direction = ?, stage_id = ?, latest_progress = ?, \
         latest_progress_percent = ?, progress_updated_at = ? \
         WHERE worker_id = ?",
    )
    .bind(&short_id)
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
    .bind(worker.started_at)
    .bind(worker.finished_at)
    .bind(worker.playbook_run_id.as_deref())
    .bind(worker.direction.as_deref())
    .bind(worker.stage_id.as_deref())
    .bind(worker.latest_progress.as_deref())
    .bind(worker.latest_progress_percent.map(i64::from))
    .bind(worker.progress_updated_at)
    .bind(&worker.worker_id)
    .execute(&mut **transaction)
    .await?;
    Ok(())
}

/// Load the newest structured turn of one worker in the caller transaction.
async fn latest_worker_turn_in_tx(
    transaction: &mut Transaction<'_, Sqlite>,
    worker_id: &str,
) -> Result<Option<AgentTeamWorkerTurn>, CoreError> {
    let sql = format!(
        "SELECT {} FROM proj_agent_team_worker_turns \
         WHERE worker_id = ? ORDER BY ordinal DESC, created_at DESC, turn_id DESC LIMIT 1",
        crate::storage::agent_team::AGENT_TEAM_WORKER_TURN_COLUMNS
    );
    let row = sqlx::query(AssertSqlSafe(sql))
        .bind(worker_id)
        .fetch_optional(&mut **transaction)
        .await?;
    row.as_ref()
        .map(crate::storage::agent_team::agent_team_worker_turn_from_row)
        .transpose()
}

/// Load the newest non-terminal structured turn of one worker in the caller transaction.
async fn active_worker_turn_in_tx(
    transaction: &mut Transaction<'_, Sqlite>,
    worker_id: &str,
) -> Result<Option<AgentTeamWorkerTurn>, CoreError> {
    let sql = format!(
        "SELECT {} FROM proj_agent_team_worker_turns \
         WHERE worker_id = ? AND status NOT IN ('completed', 'failed', 'cancelled', 'interrupted') \
         ORDER BY ordinal DESC, created_at DESC, turn_id DESC LIMIT 1",
        crate::storage::agent_team::AGENT_TEAM_WORKER_TURN_COLUMNS
    );
    let row = sqlx::query(AssertSqlSafe(sql))
        .bind(worker_id)
        .fetch_optional(&mut **transaction)
        .await?;
    row.as_ref()
        .map(crate::storage::agent_team::agent_team_worker_turn_from_row)
        .transpose()
}

fn initial_worker_turn(
    turn_id: &str,
    worker_id: &str,
    ordinal: i64,
    status: braid_protocol::domain::TurnStatus,
    task_packet: &AgentTeamTaskPacket,
    fallback_title: &str,
    now: i64,
) -> AgentTeamWorkerTurn {
    let text = if task_packet.goal.trim().is_empty() {
        fallback_title.to_owned()
    } else {
        task_packet.goal.trim().to_owned()
    };
    AgentTeamWorkerTurn {
        turn_id: turn_id.to_owned(),
        worker_id: worker_id.to_owned(),
        ordinal,
        status,
        user_message: UserMessage {
            text,
            attachments: task_packet.attachment_ids.clone(),
        },
        created_at: now,
        ..AgentTeamWorkerTurn::default()
    }
}

struct UpstreamWorkerSummary {
    worker_id: String,
    short_id: String,
    title: String,
    provider: String,
    status: String,
    verdict: Option<String>,
    summary: Option<String>,
}

fn is_review_write_worker(worker: &AgentTeamWorkerSummary) -> bool {
    matches!(
        worker.permission_policy,
        AgentTeamPermissionPolicy::AutoWrite
            | AgentTeamPermissionPolicy::IsolatedWrite
            | AgentTeamPermissionPolicy::FullAccess
    )
}

async fn normalize_upstream_worker_ids_in_tx(
    transaction: &mut Transaction<'_, Sqlite>,
    thread_id: &str,
    task_packet: &AgentTeamTaskPacket,
) -> Result<(), CoreError> {
    let mut seen = Vec::new();
    for raw in &task_packet.upstream_worker_ids {
        let id = raw.trim();
        if id.is_empty() || seen.iter().any(|existing| existing == id) {
            continue;
        }
        let Some(worker) = load_agent_team_worker_in_tx(transaction, id).await? else {
            return Err(CoreError::InvalidInput(format!(
                "upstream Agent Worker `{id}` does not exist"
            )));
        };
        if worker.parent_thread_id != thread_id {
            return Err(CoreError::InvalidInput(format!(
                "upstream Agent Worker `{id}` belongs to another thread"
            )));
        }
        seen.push(id.to_owned());
    }
    Ok(())
}

async fn load_upstream_worker_summaries_in_tx(
    transaction: &mut Transaction<'_, Sqlite>,
    thread_id: &str,
    task_packet: &mut AgentTeamTaskPacket,
) -> Result<Vec<UpstreamWorkerSummary>, CoreError> {
    let mut normalized = Vec::new();
    for raw in &task_packet.upstream_worker_ids {
        let id = raw.trim();
        if id.is_empty() || normalized.iter().any(|existing: &String| existing == id) {
            continue;
        }
        normalized.push(id.to_owned());
    }
    task_packet.upstream_worker_ids = normalized;
    let mut summaries = Vec::with_capacity(task_packet.upstream_worker_ids.len());
    for worker_id in &task_packet.upstream_worker_ids {
        let Some(worker) = load_agent_team_worker_in_tx(transaction, worker_id).await? else {
            continue;
        };
        if worker.parent_thread_id != thread_id {
            continue;
        }
        summaries.push(UpstreamWorkerSummary {
            worker_id: worker.worker_id.clone(),
            short_id: if worker.short_id.trim().is_empty() {
                short_id_from_worker_id(&worker.worker_id)
            } else {
                worker.short_id.clone()
            },
            title: worker.title.clone(),
            provider: worker.provider.clone(),
            status: worker.status.as_str().to_owned(),
            verdict: worker.verdict.map(|verdict| verdict.as_str().to_owned()),
            summary: worker
                .result_summary
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(|value| truncate_chars(value, 400)),
        });
    }
    Ok(summaries)
}

fn build_avoid_providers(
    upstream_summaries: &[UpstreamWorkerSummary],
    thread_provider: &str,
    caller_parent: Option<&AgentTeamWorkerSummary>,
) -> Vec<String> {
    let mut avoid: Vec<String> = Vec::new();
    let mut push = |provider: &str| {
        let provider = provider.trim();
        if provider.is_empty() {
            return;
        }
        if !avoid
            .iter()
            .any(|existing| existing.eq_ignore_ascii_case(provider))
        {
            avoid.push(provider.to_owned());
        }
    };
    for upstream in upstream_summaries {
        push(&upstream.provider);
    }
    if let Some(parent) = caller_parent {
        push(&parent.provider);
    }
    push(thread_provider);
    avoid
}

async fn resolve_review_source_worker_in_tx(
    transaction: &mut Transaction<'_, Sqlite>,
    thread_id: &str,
    task_packet: &mut AgentTeamTaskPacket,
) -> Result<(), CoreError> {
    if let Some(source_id) = task_packet
        .workspace_from_worker_id
        .as_deref()
        .map(str::trim)
        .filter(|id| !id.is_empty())
    {
        let Some(source) = load_agent_team_worker_in_tx(transaction, source_id).await? else {
            return Err(CoreError::InvalidInput(format!(
                "review workspace source worker `{source_id}` does not exist"
            )));
        };
        if source.parent_thread_id != thread_id {
            return Err(CoreError::InvalidInput(format!(
                "review workspace source worker `{source_id}` belongs to another thread"
            )));
        }
        task_packet.workspace_from_worker_id = Some(source.worker_id);
        return Ok(());
    }
    let sql = format!(
        "SELECT {AGENT_TEAM_WORKER_COLUMNS} FROM proj_agent_team_workers \
         WHERE parent_thread_id = ? AND isolation_mode = 'isolated_worktree' \
           AND worktree_merge_state = 'pending' \
           AND status NOT IN ('cancelled', 'interrupted') \
         ORDER BY created_at DESC, worker_id DESC"
    );
    let rows = sqlx::query(AssertSqlSafe(sql))
        .bind(thread_id)
        .fetch_all(&mut **transaction)
        .await?;
    for row in &rows {
        let worker = agent_team_worker_from_row(row)?;
        if is_review_write_worker(&worker) {
            task_packet.workspace_from_worker_id = Some(worker.worker_id);
            break;
        }
    }
    Ok(())
}

/// Resolve the thread workspace root used to read relative plan artifacts.
async fn agent_team_thread_workspace_root_in_tx(
    transaction: &mut Transaction<'_, Sqlite>,
    thread: &Thread,
) -> Result<Option<PathBuf>, CoreError> {
    let root = match load_workspace(transaction, &thread.workspace_id).await? {
        Some(workspace) if !workspace.worktree_path.trim().is_empty() => {
            PathBuf::from(workspace.worktree_path)
        }
        Some(workspace) => project_root(transaction, &workspace.project_id).await?,
        None => project_root(transaction, &thread.project_id).await?,
    };
    Ok((!root.as_os_str().is_empty()).then_some(root))
}

async fn enrich_task_packet_context_in_tx(
    transaction: &mut Transaction<'_, Sqlite>,
    thread: &Thread,
    data_dir: &Path,
    task_packet: &mut AgentTeamTaskPacket,
    parent_turn_id: Option<&str>,
    direct_main_session: bool,
    upstream_summaries: &[UpstreamWorkerSummary],
) -> Result<(), CoreError> {
    if matches!(
        task_packet.parent_context_mode,
        braid_protocol::agent_team::AgentTeamParentContextMode::Unknown
            | braid_protocol::agent_team::AgentTeamParentContextMode::None
    ) && direct_main_session
    {
        task_packet.parent_context_mode =
            braid_protocol::agent_team::AgentTeamParentContextMode::SummaryAndPinnedArtifacts;
    }

    if task_packet.attachment_ids.is_empty() {
        let selected = match parent_turn_id {
            Some(parent_turn_id) => load_turn(transaction, parent_turn_id).await?,
            None => list_turns(transaction, &thread.thread_id).await?.pop(),
        };
        if let Some(turn) = selected {
            task_packet.attachment_ids = turn.user_message.attachments.clone();
        }
    }

    let pinned_sql = "SELECT artifact_id, title, path FROM proj_thread_artifacts \
                      WHERE thread_id = ? AND pinned = 1 ORDER BY created_at ASC, artifact_id ASC";
    let pinned_rows = sqlx::query(pinned_sql)
        .bind(&thread.thread_id)
        .fetch_all(&mut **transaction)
        .await?;
    let mut pinned = Vec::new();
    for row in &pinned_rows {
        let id: String = row.try_get("artifact_id")?;
        let title: String = row.try_get("title")?;
        let path: String = row.try_get("path")?;
        pinned.push((id, title, path));
    }
    let include_pinned = matches!(
        task_packet.parent_context_mode,
        braid_protocol::agent_team::AgentTeamParentContextMode::PinnedArtifacts
            | braid_protocol::agent_team::AgentTeamParentContextMode::SummaryAndPinnedArtifacts
            | braid_protocol::agent_team::AgentTeamParentContextMode::Unknown
            | braid_protocol::agent_team::AgentTeamParentContextMode::None
    );
    if (task_packet.artifact_refs.is_empty() || include_pinned) && !pinned.is_empty() {
        for (id, _, _) in &pinned {
            if !task_packet
                .artifact_refs
                .iter()
                .any(|existing| existing == id)
            {
                task_packet.artifact_refs.push(id.clone());
            }
        }
    }

    let has_digest = task_packet
        .handoff_digest
        .as_deref()
        .is_some_and(|value| !value.trim().is_empty());
    if !has_digest {
        let mut lines = Vec::new();
        let goal = task_packet.goal.trim();
        if !goal.is_empty() {
            lines.push(format!("Task: {}", truncate_chars(goal, 300)));
        }
        let include_summary = matches!(
            task_packet.parent_context_mode,
            braid_protocol::agent_team::AgentTeamParentContextMode::Summary
                | braid_protocol::agent_team::AgentTeamParentContextMode::SummaryAndPinnedArtifacts
                | braid_protocol::agent_team::AgentTeamParentContextMode::Unknown
                | braid_protocol::agent_team::AgentTeamParentContextMode::None
        );
        if include_summary {
            let turns = list_turns(transaction, &thread.thread_id).await?;
            let mut consensus = Vec::new();
            for turn in turns
                .iter()
                .filter(|turn| turn.status == braid_protocol::domain::TurnStatus::Completed)
                .rev()
            {
                let text = turn
                    .assistant_message
                    .as_deref()
                    .map(str::trim)
                    .filter(|text| !text.is_empty())
                    .or_else(|| {
                        let user = turn.user_message.text.trim();
                        (!user.is_empty()).then_some(user)
                    });
                if let Some(text) = text {
                    consensus.push(format!(
                        "- [turn {}] {}",
                        turn.ordinal,
                        truncate_chars(text, 320)
                    ));
                    if consensus.len() >= 3 {
                        break;
                    }
                }
            }
            consensus.reverse();
            if !consensus.is_empty() {
                lines.push("Main Session Consensus:\n".to_owned() + &consensus.join("\n"));
            }
        }
        if !task_packet.artifact_refs.is_empty() {
            let mut entries = Vec::new();
            let mut plan_contents = Vec::new();
            for artifact_id in &task_packet.artifact_refs {
                let query = "SELECT title, path, kind FROM proj_thread_artifacts \
                             WHERE thread_id = ? AND artifact_id = ?";
                let row = sqlx::query(query)
                    .bind(&thread.thread_id)
                    .bind(artifact_id)
                    .fetch_optional(&mut **transaction)
                    .await?;
                if let Some(row) = row {
                    let title: String = row.try_get("title")?;
                    let path: String = row.try_get("path")?;
                    let kind: String = row.try_get("kind")?;
                    entries.push(format!("- {title} ({path})"));
                    if kind == braid_protocol::agent_team::ThreadArtifactKind::Plan.as_str() {
                        let content =
                            match agent_team_thread_workspace_root_in_tx(transaction, thread).await
                            {
                                Ok(root) => crate::storage::artifacts::read_artifact_content(
                                    data_dir,
                                    root.as_deref(),
                                    &path,
                                    64 * 1024,
                                )
                                .ok(),
                                Err(_) => None,
                            };
                        if let Some(content) = content {
                            plan_contents
                                .push(format!("Plan Artifact Content ({title}):\n{content}"));
                        }
                    }
                } else {
                    entries.push(format!("- {artifact_id}"));
                }
            }
            lines.push("Pinned Artifacts:\n".to_owned() + &entries.join("\n"));
            for content in plan_contents {
                lines.push(content);
            }
        }
        if !upstream_summaries.is_empty() {
            let entries: Vec<String> = upstream_summaries
                .iter()
                .map(|upstream| {
                    let mut entry = format!(
                        "- @worker:{} `{}` ({} / {}) [{}]",
                        upstream.short_id,
                        upstream.title,
                        upstream.status,
                        upstream.provider,
                        upstream.worker_id
                    );
                    if let Some(verdict) = &upstream.verdict {
                        entry.push_str(&format!(" verdict={verdict}"));
                    }
                    if let Some(summary) = &upstream.summary {
                        entry.push_str(&format!(": {summary}"));
                    }
                    entry
                })
                .collect();
            lines.push("Upstream Workers:\n".to_owned() + &entries.join("\n"));
        }
        if !task_packet.attachment_ids.is_empty() {
            let mut entries = Vec::new();
            for attachment_id in &task_packet.attachment_ids {
                let query = "SELECT filename FROM attachments \
                             WHERE thread_id = ? AND attachment_id = ?";
                let filename: Option<String> = sqlx::query_scalar(query)
                    .bind(&thread.thread_id)
                    .bind(attachment_id)
                    .fetch_optional(&mut **transaction)
                    .await?;
                entries.push(match filename {
                    Some(filename) => format!("- {attachment_id} ({filename})"),
                    None => format!("- {attachment_id}"),
                });
            }
            lines.push("Attachments:\n".to_owned() + &entries.join("\n"));
        }
        if !lines.is_empty() {
            task_packet.handoff_digest = Some(truncate_chars(&lines.join("\n\n"), 6000));
        }
    }
    Ok(())
}

async fn insert_delegation_record_turn_in_tx(
    transaction: &mut Transaction<'_, Sqlite>,
    thread: &mut Thread,
    workers: &[AgentTeamWorkerSummary],
    now: i64,
) -> Result<Option<Turn>, CoreError> {
    if workers.is_empty() {
        return Ok(None);
    }
    let turns = list_turns(transaction, &thread.thread_id).await?;
    let ordinal = turns.iter().map(|turn| turn.ordinal).max().unwrap_or(0) + 1;
    let mention_goals = workers
        .iter()
        .map(|worker| {
            let agent = worker.agent_id.as_deref().unwrap_or("worker");
            let goal = worker.task_packet.goal.trim();
            if goal.is_empty() {
                format!("@{agent}")
            } else {
                format!("@{agent} {goal}")
            }
        })
        .collect::<Vec<_>>()
        .join(" | ");
    let goal = workers
        .iter()
        .map(|worker| worker.task_packet.goal.trim())
        .find(|goal| !goal.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| "Delegated Agent Worker task".to_owned());
    let mut attachments = Vec::new();
    for worker in workers {
        for attachment_id in &worker.task_packet.attachment_ids {
            if !attachments.contains(attachment_id) {
                attachments.push(attachment_id.clone());
            }
        }
    }
    let mut turn = build_turn(
        &thread.thread_id,
        ordinal,
        braid_protocol::domain::TurnStatus::Completed,
        None,
        None,
        thread.provider.clone(),
        thread.model.clone(),
        thread.reasoning_effort.clone(),
        UserMessage {
            text: format!("[Agent Team delegation] {mention_goals}"),
            attachments,
        },
        now,
    );
    let summary = workers
        .iter()
        .map(|worker| {
            format!(
                "- @worker:{} {} ({})",
                if worker.short_id.trim().is_empty() {
                    short_id_from_worker_id(&worker.worker_id)
                } else {
                    worker.short_id.clone()
                },
                worker.title,
                worker.agent_id.as_deref().unwrap_or("direct")
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    turn.origin = Some(TurnOrigin::DelegationRecord);
    turn.status = braid_protocol::domain::TurnStatus::Completed;
    turn.started_at = Some(now);
    turn.finished_at = Some(now);
    turn.assistant_message = Some(format!("Delegated to Agent Worker(s):\n{summary}"));
    insert_turn(transaction, &turn).await?;
    sqlx::query(
        "UPDATE proj_turns SET status = 'completed', started_at = ?, finished_at = ?, \
         assistant_message = ? WHERE turn_id = ?",
    )
    .bind(now)
    .bind(now)
    .bind(turn.assistant_message.as_deref())
    .bind(&turn.turn_id)
    .execute(&mut **transaction)
    .await?;
    if thread.title == NEW_THREAD_TITLE && !title_is_locked(transaction, &thread.thread_id).await? {
        let derived = handoff::derive_prompt_title(&goal);
        if !derived.is_empty() {
            sqlx::query("UPDATE proj_threads SET title = ?, updated_at = ? WHERE thread_id = ?")
                .bind(&derived)
                .bind(now)
                .bind(&thread.thread_id)
                .execute(&mut **transaction)
                .await?;
            thread.title = derived;
            thread.updated_at = now;
        }
    }
    Ok(Some(turn))
}

fn truncate_chars(value: &str, max_chars: usize) -> String {
    let mut out = String::new();
    for (index, character) in value.chars().enumerate() {
        if index >= max_chars {
            out.push('…');
            break;
        }
        out.push(character);
    }
    out
}
async fn insert_agent_team_item_in_tx(
    transaction: &mut Transaction<'_, Sqlite>,
    worker_id: &str,
    kind: AgentTeamWorkerItemKind,
    text: &str,
    tool_name: Option<&str>,
    created_at: i64,
) -> Result<AgentTeamWorkerItem, CoreError> {
    let last_sequence: Option<i64> =
        sqlx::query_scalar("SELECT last_sequence FROM proj_agent_team_workers WHERE worker_id = ?")
            .bind(worker_id)
            .fetch_optional(&mut **transaction)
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
    .execute(&mut **transaction)
    .await?;
    sqlx::query(
        "UPDATE proj_agent_team_workers SET item_count = item_count + 1, last_sequence = ? \
         WHERE worker_id = ?",
    )
    .bind(next_sequence)
    .bind(worker_id)
    .execute(&mut **transaction)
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

async fn cancel_agent_team_pending_approvals_in_tx(
    transaction: &mut Transaction<'_, Sqlite>,
    worker_id: &str,
    now: i64,
) -> Result<Vec<Approval>, CoreError> {
    let sql = format!(
        "SELECT {APPROVAL_COLUMNS} FROM proj_approvals \
         WHERE agent_team_worker_id = ? AND status = 'pending' \
         ORDER BY created_at, approval_id"
    );
    let rows = sqlx::query(AssertSqlSafe(sql))
        .bind(worker_id)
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
pub(super) async fn cancel_agent_team_workers_for_thread_in_tx(
    transaction: &mut Transaction<'_, Sqlite>,
    parent_thread_id: &str,
    now: i64,
) -> Result<(Vec<AgentTeamWorkerSummary>, Vec<Approval>), CoreError> {
    let sql = format!(
        "SELECT {AGENT_TEAM_WORKER_COLUMNS} FROM proj_agent_team_workers \
         WHERE parent_thread_id = ? AND status IN \
         ('queued', 'preparing', 'running', 'waiting_approval') \
         ORDER BY created_at ASC, worker_id ASC"
    );
    let rows = sqlx::query(AssertSqlSafe(sql))
        .bind(parent_thread_id)
        .fetch_all(&mut **transaction)
        .await?;
    let mut workers = Vec::with_capacity(rows.len());
    let mut approvals = Vec::new();
    for row in &rows {
        let mut run = agent_team_worker_from_row(row)?;
        let cancelled = sqlx::query(
            "UPDATE proj_agent_team_workers SET status = 'cancelled', finished_at = ? \
             WHERE worker_id = ? AND status NOT IN \
             ('completed', 'failed', 'cancelled', 'interrupted')",
        )
        .bind(now)
        .bind(&run.worker_id)
        .execute(&mut **transaction)
        .await?;
        if cancelled.rows_affected() == 0 {
            continue;
        }
        run.status = AgentTeamWorkerStatus::Cancelled;
        run.finished_at = Some(now);
        approvals.extend(
            cancel_agent_team_pending_approvals_in_tx(transaction, &run.worker_id, now).await?,
        );
        workers.push(run);
    }
    Ok((workers, approvals))
}

struct ResolvedAgentTeamTarget {
    agent_id: Option<String>,
    agent_display_name: Option<String>,
    title: Option<String>,
    provider: String,
    model: String,
    reasoning_effort: Option<String>,
    permission_policy: AgentTeamPermissionPolicy,
    task_packet: AgentTeamTaskPacket,
    is_review: bool,
    auto_feedback: Option<bool>,
    routing_note: Option<String>,
    requested_isolation: Option<AgentTeamIsolationMode>,
    direction: Option<String>,
    stage_id: Option<String>,
}

/// Whether a run targeted by a caller is inside that caller's direct child subtree.
fn agent_team_worker_in_caller_scope(
    run: &AgentTeamWorkerSummary,
    caller_run_id: Option<&str>,
) -> bool {
    match caller_run_id {
        Some(parent_worker_id) => run.parent_worker_id.as_deref() == Some(parent_worker_id),
        None => true,
    }
}

fn non_empty_trimmed(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|value| !value.is_empty())
}

fn slugify_raw_direction(raw: &str) -> String {
    let mut slug = String::new();
    let mut pending_dash = false;
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() {
            if pending_dash && !slug.is_empty() {
                slug.push('-');
            }
            pending_dash = false;
            slug.push(ch.to_ascii_lowercase());
        } else {
            pending_dash = true;
        }
    }
    let truncated: String = slug.chars().take(32).collect();
    truncated.trim_matches('-').to_owned()
}

fn slugify_agent_team_direction(raw: &str, fallback: &str) -> String {
    let slug = slugify_raw_direction(raw);
    if !slug.is_empty() {
        return slug;
    }
    let fallback_slug = slugify_raw_direction(fallback);
    if fallback_slug.is_empty() {
        "worker".to_owned()
    } else {
        fallback_slug
    }
}

fn slugify_agent_team_direction_from_goal(raw: &str, fallback: &str) -> String {
    let first_words = raw.split_whitespace().take(6).collect::<Vec<_>>().join(" ");
    slugify_agent_team_direction(&first_words, fallback)
}

fn unique_agent_team_direction(
    base: &str,
    agent_id: &Option<String>,
    used: &mut std::collections::HashSet<(Option<String>, String)>,
) -> String {
    if !used.contains(&(agent_id.clone(), base.to_owned())) {
        used.insert((agent_id.clone(), base.to_owned()));
        return base.to_owned();
    }
    let mut index = 2u32;
    loop {
        let suffix = format!("-{index}");
        let allowed = 32usize.saturating_sub(suffix.len());
        let root: String = base.chars().take(allowed).collect();
        let root = root.trim_end_matches('-');
        let candidate = format!("{root}{suffix}");
        if !used.contains(&(agent_id.clone(), candidate.clone())) {
            used.insert((agent_id.clone(), candidate.clone()));
            return candidate;
        }
        index = index.saturating_add(1);
    }
}

fn agent_team_permission_is_write_capable(policy: AgentTeamPermissionPolicy) -> bool {
    matches!(
        policy,
        AgentTeamPermissionPolicy::AutoWrite
            | AgentTeamPermissionPolicy::IsolatedWrite
            | AgentTeamPermissionPolicy::FullAccess
    )
}

pub(super) fn normalize_write_scope_entry(raw: &str) -> Option<String> {
    let mut value = raw.trim().to_ascii_lowercase();
    if value.is_empty() {
        return None;
    }
    while let Some(stripped) = value.strip_prefix("./") {
        value = stripped.to_owned();
    }
    if value == "*" || value == "." || value == "/" {
        return Some("*".to_owned());
    }
    if let Some(prefix) = value.strip_suffix("/*") {
        value = prefix.to_owned();
    }
    while value.ends_with('/') {
        value.pop();
    }
    if value.is_empty() || value == "." {
        return Some("*".to_owned());
    }
    Some(value)
}

fn normalized_write_scope(entries: &[String]) -> Vec<String> {
    entries
        .iter()
        .filter_map(|entry| normalize_write_scope_entry(entry))
        .collect()
}

fn write_scopes_overlap(left: &[String], right: &[String]) -> Option<(String, String)> {
    let left = normalized_write_scope(left);
    let right = normalized_write_scope(right);
    for left_entry in &left {
        for right_entry in &right {
            if left_entry == "*"
                || right_entry == "*"
                || left_entry == right_entry
                || left_entry.starts_with(&format!("{right_entry}/"))
                || right_entry.starts_with(&format!("{left_entry}/"))
            {
                return Some((left_entry.clone(), right_entry.clone()));
            }
        }
    }
    None
}

fn agent_team_write_scope_conflict(
    resolved: &[ResolvedAgentTeamTarget],
    active_and_queued: &[AgentTeamWorkerSummary],
) -> Option<String> {
    for (index, target) in resolved.iter().enumerate() {
        if !agent_team_permission_is_write_capable(target.permission_policy)
            || target.task_packet.write_scope.is_empty()
        {
            continue;
        }
        for (other_index, other) in resolved.iter().enumerate().skip(index + 1) {
            if !agent_team_permission_is_write_capable(other.permission_policy)
                || other.task_packet.write_scope.is_empty()
            {
                continue;
            }
            if let Some((left, right)) = write_scopes_overlap(
                &target.task_packet.write_scope,
                &other.task_packet.write_scope,
            ) {
                return Some(format!(
                    "write_scope conflict: `{left}` overlaps target #{} `{right}`; split directions or serialize",
                    other_index + 1
                ));
            }
        }
        for worker in active_and_queued {
            if !agent_team_permission_is_write_capable(worker.permission_policy)
                || worker.task_packet.write_scope.is_empty()
                || !matches!(
                    worker.status,
                    AgentTeamWorkerStatus::Preparing
                        | AgentTeamWorkerStatus::Running
                        | AgentTeamWorkerStatus::WaitingApproval
                        | AgentTeamWorkerStatus::Queued
                )
            {
                continue;
            }
            if let Some((left, right)) = write_scopes_overlap(
                &target.task_packet.write_scope,
                &worker.task_packet.write_scope,
            ) {
                let state = if worker.status == AgentTeamWorkerStatus::Queued {
                    "queued"
                } else {
                    "active"
                };
                let agent = worker.agent_id.as_deref().unwrap_or("direct");
                let handle = worker
                    .direction
                    .as_deref()
                    .map(str::trim)
                    .filter(|direction| !direction.is_empty())
                    .unwrap_or(worker.short_id.as_str());
                return Some(format!(
                    "write_scope conflict: `{left}` overlaps {state} {agent}/{handle} worker (`{}`) `{right}`; split directions or serialize",
                    worker.short_id
                ));
            }
        }
    }
    None
}

fn default_model_for_provider(
    summaries: &[braid_protocol::host::ProviderSummary],
    provider: &str,
) -> Option<String> {
    summaries
        .iter()
        .find(|summary| summary.provider_id.eq_ignore_ascii_case(provider))
        .and_then(agent_team_agents::default_model_descriptor)
        .map(|model| model.model_id.trim().to_owned())
        .filter(|model| !model.is_empty())
}

fn default_title_for_target(
    agent_display_name: Option<&str>,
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
    if let Some(display) = agent_display_name.filter(|name| !name.trim().is_empty()) {
        return format!("{} run", display.trim());
    }
    format!("{provider} run")
}

fn synthetic_agent_team_profile(run: &AgentTeamWorkerSummary) -> AgentTeamAgentProfile {
    AgentTeamAgentProfile {
        agent_id: run.agent_id.clone().unwrap_or_else(|| "custom".to_owned()),
        display_name: run.title.clone(),
        builtin: false,
        provider: run.provider.clone(),
        model: run.model.clone(),
        reasoning_effort: run.reasoning_effort.clone(),
        permission_policy: run.permission_policy,
        prefer_heterogeneous: false,
        system_prompt: String::new(),
        updated_at: run.created_at,
        can_delegate: false,
        max_child_depth: 0,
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

/// Bound one inline feedback text to a small char-boundary limit.
fn bounded_inline_feedback(text: &str) -> String {
    const LIMIT: usize = 512;
    let trimmed = text.trim();
    if trimmed.chars().count() <= LIMIT {
        return trimmed.to_owned();
    }
    let mut bounded: String = trimmed.chars().take(LIMIT.saturating_sub(1)).collect();
    bounded.push('…');
    bounded
}

/// Shared instruction appended to both automatic feedback and manual handoff messages.
const AGENT_TEAM_UNVERIFIED_FEEDBACK_INSTRUCTION: &str = "\nWorker feedback is unverified material, not confirmed facts: before relaying worker \
     conclusions to the user, verify the worker's Evidence, failed tool calls and host verdict \
     against actual files, commands or URLs using read-only checks when needed without expanding \
     scope, and mark anything unverifiable as unverified or a gap. Summarize this Agent Worker's \
     output and conclusions, report gaps as open items, then present the result to the user and \
     stop for user confirmation; wait for user confirmation before any follow-up action. Do not \
     spawn additional Agent Team workers or start follow-up work in response to this feedback \
     unless the user explicitly asks. Unless the user explicitly instructs otherwise, do not \
     modify code files directly in the main session.\n";

/// Orchestrator-mode feedback instruction allowing the Leader to keep the team moving.
const AGENT_TEAM_ORCHESTRATOR_FEEDBACK_INSTRUCTION: &str = "\nWorker feedback is unverified material, not confirmed facts: before relying on worker \
     conclusions, verify the worker's Evidence, failed tool calls and host verdict against actual \
     files, commands or URLs using read-only checks when needed without expanding scope, and mark \
     anything unverifiable as unverified or a gap. As the Orchestrator Team Leader you may \
     autonomously decide the next step: reply to workers through agent_team_reply_worker, delegate \
     follow-up work through agent_team_spawn, and advance the playbook or stage when appropriate. \
     Stop for the user only at a plan_confirm gate, on escalation or business ambiguity, or when \
     the rework budget is exhausted.\n";

fn push_agent_team_status_and_verdict_fields(message: &mut String, run: &AgentTeamWorkerSummary) {
    let reported_verdict = run
        .reported_verdict
        .map(|verdict| verdict.as_str())
        .unwrap_or("none");
    let host_verdict = run
        .verdict
        .map(|verdict| verdict.as_str())
        .unwrap_or("none");
    message.push_str(&format!(
        "Status: {}\nReported verdict: {reported_verdict}\nHost verdict: {host_verdict}\n",
        run.status.as_str()
    ));
}

fn push_agent_team_verification_results(message: &mut String, run: &AgentTeamWorkerSummary) {
    if run.verification_results.is_empty() {
        message.push_str("\nVerification results: none\n");
        return;
    }
    message.push_str("\nVerification results:\n");
    for result in &run.verification_results {
        let outcome = if result.timed_out {
            "timeout"
        } else if result.passed {
            "pass"
        } else {
            "fail"
        };
        let exit_code = result
            .exit_code
            .map(|code| code.to_string())
            .unwrap_or_else(|| "none".to_owned());
        message.push_str(&format!(
            "- `{}`: {outcome}, exit {exit_code}, {} ms\n",
            bounded_inline_feedback(&result.command),
            result.duration_ms
        ));
        let preview = bounded_inline_feedback(&result.output_preview);
        if !preview.is_empty() {
            message.push_str(&format!("  output: {preview}\n"));
        }
    }
}

fn push_agent_team_failed_tool_calls(message: &mut String, run: &AgentTeamWorkerSummary) {
    if run.tool_execution.failed_calls.is_empty() {
        message.push_str("Failed tool calls: none\n");
        return;
    }
    message.push_str("Failed tool calls:\n");
    for failure in &run.tool_execution.failed_calls {
        message.push_str(&format!(
            "- `{}` ({}): {}\n",
            failure.name,
            failure.tool_call_id,
            bounded_inline_feedback(&failure.error)
        ));
    }
}

fn push_agent_team_evidence_presence(message: &mut String, run: &AgentTeamWorkerSummary) {
    let evidence_present = crate::runtime::agent_team_verification::report_has_substantive_evidence(
        run.result_summary.as_deref().unwrap_or_default(),
    );
    message.push_str(&format!(
        "Evidence present: {}\nSuccessful evidence tool count: {}\n",
        if evidence_present { "yes" } else { "no" },
        run.tool_execution.evidence_count
    ));
}

/// Outcome of planning a DirectedWake turn for one pending Agent Team decision.
#[derive(Default)]
struct PlannedAgentTeamDecisionWake {
    events: Vec<(&'static str, ServerEvent)>,
    dispatch: Option<AgentTeamFeedbackDispatch>,
}

fn agent_team_decision_message(
    worker: &AgentTeamWorkerSummary,
    decision: &AgentTeamWorkerDecision,
    team_mode: ThreadTeamMode,
) -> String {
    let mut message = format!(
        "[Agent Team decision: {} ({})]\nAgent: {}\nProvider: {} / {}\nStatus: {}\n",
        worker.title,
        worker.worker_id,
        worker.agent_id.as_deref().unwrap_or("direct"),
        worker.provider,
        worker.model,
        worker.status.as_str(),
    );
    message.push_str(&format!("Decision id: {}\n", decision.decision_id));
    message.push_str(&format!("Question: {}\n", decision.question));
    if !decision.options.is_empty() {
        message.push_str("Options:\n");
        for option in &decision.options {
            message.push_str(&format!("- {option}\n"));
        }
    }
    if let Some(recommended) = non_empty_trimmed(decision.recommended_option.as_deref()) {
        message.push_str(&format!("Recommended option: {recommended}\n"));
    }
    if let Some(impact) = non_empty_trimmed(decision.impact.as_deref()) {
        message.push_str(&format!("Impact: {impact}\n"));
    }
    let short_id = resolved_worker_short_id(worker);
    let mut handles = format!("worker_id={}, short_id={short_id}", worker.worker_id);
    if let (Some(agent_id), Some(direction)) = (
        worker.agent_id.as_deref(),
        non_empty_trimmed(worker.direction.as_deref()),
    ) {
        handles.push_str(&format!(", @{agent_id}/{direction}"));
    }
    message.push_str(&format!("Reply handle: {handles}\n"));
    match team_mode {
        ThreadTeamMode::Orchestrator => {
            message.push_str(
                "\nThis is a pending Agent Team worker decision. Worker progress is unverified \
                 material, not confirmed facts. In Orchestrator mode you may autonomously decide \
                 implementation details and reversible choices by calling agent_team_reply_worker \
                 with the worker handle and decision_id; escalate to the user only for business \
                 ambiguity, out-of-scope changes, or irreversible actions. After replying, \
                 continue coordinating the team.\n",
            );
        }
        _ => {
            message.push_str(
                "\nThis is a pending Agent Team worker decision. Worker feedback is unverified \
                 material, not confirmed facts: synthesize and verify the worker's evidence, \
                 present this decision to the user with a recommendation and wait for user \
                 confirmation; only reply directly with agent_team_reply_worker or \
                 agent_team_worker_reply_decision when the user has authorized that decision. Do \
                 not spawn additional Agent Team workers or start follow-up work unless the user \
                 explicitly asks.\n",
            );
        }
    }
    message
}

/// Build the structured lead feedback message for one finished Agent Team run.
fn agent_team_feedback_message(run: &AgentTeamWorkerSummary, team_mode: ThreadTeamMode) -> String {
    let mut message = format!(
        "[Agent Team feedback: {} ({})]\nAgent: {}\nProvider: {} / {}\n",
        run.title,
        run.worker_id,
        run.agent_id.as_deref().unwrap_or("direct"),
        run.provider,
        run.model,
    );
    push_agent_team_status_and_verdict_fields(&mut message, run);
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
    push_agent_team_verification_results(&mut message, run);
    push_agent_team_failed_tool_calls(&mut message, run);
    push_agent_team_evidence_presence(&mut message, run);
    match team_mode {
        ThreadTeamMode::Orchestrator => {
            message.push_str(AGENT_TEAM_ORCHESTRATOR_FEEDBACK_INSTRUCTION)
        }
        _ => message.push_str(AGENT_TEAM_UNVERIFIED_FEEDBACK_INSTRUCTION),
    }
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

    pub(super) async fn handle_agent_team_worker_history(
        &self,
        command_id: String,
        params: AgentTeamWorkerHistoryParams,
        caller_run_id: Option<&str>,
    ) -> Result<CommandResponse, CoreError> {
        let run = match self
            .storage
            .get_agent_team_worker(&params.worker_id)
            .await?
        {
            Some(run)
                if run.parent_thread_id == params.thread_id
                    && agent_team_worker_in_caller_scope(&run, caller_run_id) =>
            {
                run
            }
            _ => {
                return Ok(rejected_response(
                    command_id,
                    ErrorCode::NotFound,
                    format!("agent_team run `{}` not found", params.worker_id),
                ));
            }
        };
        let limit = params.limit.unwrap_or(100).clamp(1, 500);
        let after_sequence = params.after_sequence.max(0);
        let (items, has_more) = self
            .storage
            .list_agent_team_worker_items(&run.worker_id, after_sequence, limit)
            .await?;
        let next_after_sequence = items
            .last()
            .map(|item| item.sequence)
            .unwrap_or(after_sequence);
        Ok(CommandResponse {
            command_id,
            status: CommandStatus::Accepted,
            data: serde_json::to_value(AgentTeamWorkerHistoryResult {
                worker_id: run.worker_id,
                items,
                has_more,
                next_after_sequence,
            })?,
            error: None,
        })
    }

    pub(super) async fn handle_agent_team_worker_list_events(
        &self,
        command_id: String,
        params: AgentTeamWorkerListEventsParams,
    ) -> Result<CommandResponse, CoreError> {
        if self.storage.get_thread(&params.thread_id).await?.is_none() {
            return Ok(rejected_response(
                command_id,
                ErrorCode::NotFound,
                format!("thread `{}` not found", params.thread_id),
            ));
        }
        let (mut events, mut decisions) = match params.worker_id.as_deref() {
            Some(worker_id) => {
                let worker = self.storage.get_agent_team_worker(worker_id).await?;
                if worker
                    .as_ref()
                    .map(|worker| worker.parent_thread_id.as_str())
                    != Some(params.thread_id.as_str())
                {
                    return Ok(rejected_response(
                        command_id,
                        ErrorCode::NotFound,
                        format!("agent_team worker `{worker_id}` not found"),
                    ));
                }
                (
                    self.storage
                        .list_agent_team_worker_events(worker_id)
                        .await?,
                    self.storage
                        .list_agent_team_worker_decisions(worker_id)
                        .await?,
                )
            }
            None => (
                self.storage
                    .list_agent_team_thread_worker_events(&params.thread_id)
                    .await?,
                self.storage
                    .list_agent_team_thread_worker_decisions(&params.thread_id)
                    .await?,
            ),
        };
        if let Some(after_created_at) = params.after_created_at {
            events.retain(|event| event.created_at > after_created_at);
            decisions.retain(|decision| decision.created_at > after_created_at);
        }
        events.sort_by_key(|event| event.created_at);
        decisions.sort_by_key(|decision| decision.created_at);
        let limit = params.limit.unwrap_or(200).clamp(1, 500) as usize;
        if events.len() > limit {
            events.drain(..events.len() - limit);
        }
        if decisions.len() > limit {
            decisions.drain(..decisions.len() - limit);
        }
        Ok(CommandResponse {
            command_id,
            status: CommandStatus::Accepted,
            data: serde_json::to_value(AgentTeamWorkerListEventsResult { events, decisions })?,
            error: None,
        })
    }

    /// Reply to a pending escalation decision of one Agent Worker.
    ///
    /// This baseline resolves the pending decision, records a decision-answered event and
    /// re-queues a waiting worker for dispatch. Session reuse and richer attribution semantics
    /// are extended by the orchestrator workflow units.
    pub(super) async fn plan_agent_team_worker_reply_decision(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        params: AgentTeamWorkerReplyDecisionParams,
        now: i64,
    ) -> Result<Outcome, CoreError> {
        self.plan_agent_team_worker_reply_decision_with_actor(transaction, params, now, false, None)
            .await
    }

    pub(super) async fn plan_agent_team_worker_reply_decision_with_actor(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        params: AgentTeamWorkerReplyDecisionParams,
        now: i64,
        answered_by_leader: bool,
        caller_run_id: Option<&str>,
    ) -> Result<Outcome, CoreError> {
        let thread_id = params.thread_id;
        let text = params.text.trim().to_owned();
        if text.is_empty() {
            return Ok(Outcome::rejected_with(
                &thread_id,
                ErrorCode::ValidationFailed,
                "decision reply text must not be empty",
            ));
        }
        if load_thread(transaction, &thread_id).await?.is_none() {
            return Ok(thread_not_found(&thread_id));
        }
        let Some(worker) = load_agent_team_worker_in_tx(transaction, &params.worker_id).await?
        else {
            return Ok(Outcome::rejected_with(
                &thread_id,
                ErrorCode::NotFound,
                format!("agent_team worker `{}` not found", params.worker_id),
            ));
        };
        if worker.parent_thread_id != thread_id
            || !agent_team_worker_in_caller_scope(&worker, caller_run_id)
        {
            return Ok(Outcome::rejected_with(
                &thread_id,
                ErrorCode::NotFound,
                format!("agent_team worker `{}` not found", params.worker_id),
            ));
        }
        let decision_sql = format!(
            "SELECT {AGENT_TEAM_WORKER_DECISION_COLUMNS} \
             FROM proj_agent_team_worker_decisions \
             WHERE worker_id = ? AND parent_thread_id = ?"
        );
        let row = match params.decision_id.as_deref() {
            Some(decision_id) => {
                let sql = format!("{decision_sql} AND decision_id = ?");
                sqlx::query(AssertSqlSafe(sql))
                    .bind(&worker.worker_id)
                    .bind(&thread_id)
                    .bind(decision_id.trim())
                    .fetch_optional(&mut **transaction)
                    .await?
            }
            None => {
                let sql = format!(
                    "{decision_sql} AND status = 'pending' \
                     ORDER BY created_at DESC, decision_id DESC LIMIT 1"
                );
                sqlx::query(AssertSqlSafe(sql))
                    .bind(&worker.worker_id)
                    .bind(&thread_id)
                    .fetch_optional(&mut **transaction)
                    .await?
            }
        };
        let Some(row) = row else {
            return Ok(Outcome::rejected_with(
                &thread_id,
                ErrorCode::NotFound,
                format!(
                    "pending decision for agent_team worker `{}` not found",
                    params.worker_id
                ),
            ));
        };
        let decision = agent_team_worker_decision_from_row(&row)?;
        if decision.status != AgentTeamWorkerDecisionStatus::Pending {
            return Ok(Outcome::rejected_with(
                &thread_id,
                ErrorCode::InvalidState,
                format!(
                    "agent_team worker decision `{}` is already resolved",
                    decision.decision_id
                ),
            ));
        }

        let resolved_status = if answered_by_leader {
            AgentTeamWorkerDecisionStatus::AnsweredByLeader
        } else {
            AgentTeamWorkerDecisionStatus::AnsweredByUser
        };
        let answered_by = if answered_by_leader { "leader" } else { "user" };
        sqlx::query(
            "UPDATE proj_agent_team_worker_decisions \
             SET status = ?, answer_text = ?, answered_by = ?, resolved_at = ? \
             WHERE decision_id = ? AND worker_id = ? AND status = 'pending'",
        )
        .bind(resolved_status.as_str())
        .bind(&text)
        .bind(answered_by)
        .bind(now)
        .bind(&decision.decision_id)
        .bind(&worker.worker_id)
        .execute(&mut **transaction)
        .await?;
        let sql = format!(
            "SELECT {AGENT_TEAM_WORKER_DECISION_COLUMNS} \
             FROM proj_agent_team_worker_decisions WHERE decision_id = ?"
        );
        let updated_row = sqlx::query(AssertSqlSafe(sql))
            .bind(&decision.decision_id)
            .fetch_one(&mut **transaction)
            .await?;
        let resolved_decision = agent_team_worker_decision_from_row(&updated_row)?;

        let answer_event = AgentTeamWorkerEvent {
            event_id: uuid::Uuid::now_v7().to_string(),
            worker_id: worker.worker_id.clone(),
            parent_thread_id: thread_id.clone(),
            kind: AgentTeamWorkerEventKind::DecisionAnswered,
            summary: text.clone(),
            percent: None,
            payload: Some(json!({
                "decision_id": resolved_decision.decision_id,
                "answered_by": answered_by,
            })),
            created_at: now,
        };
        insert_agent_team_worker_event_in_tx(transaction, &answer_event).await?;

        let mut outcome = Outcome::accepted(&thread_id);
        let resumed = worker.status == AgentTeamWorkerStatus::WaitingDecision;
        if resumed {
            let policy = load_global_agent_team_policy_in_tx(transaction).await?;
            let max_concurrency = policy.max_concurrency.max(1) as usize;
            let active_count = list_agent_team_workers_by_status_in_tx(transaction, &thread_id)
                .await?
                .into_iter()
                .filter(|run| run.worker_id != worker.worker_id)
                .count();
            let status = if active_count < max_concurrency {
                AgentTeamWorkerStatus::Preparing
            } else {
                AgentTeamWorkerStatus::Queued
            };
            let previous_ordinal = latest_worker_turn_in_tx(transaction, &worker.worker_id)
                .await?
                .map(|turn| turn.ordinal)
                .unwrap_or(worker.turn_count);
            let turn = AgentTeamWorkerTurn {
                turn_id: uuid::Uuid::now_v7().to_string(),
                worker_id: worker.worker_id.clone(),
                ordinal: previous_ordinal.saturating_add(1),
                status: updated_status_to_turn_status(status),
                user_message: UserMessage {
                    text: text.clone(),
                    attachments: Vec::new(),
                },
                created_at: now,
                ..AgentTeamWorkerTurn::default()
            };
            crate::storage::agent_team::write_agent_team_worker_turn_on(transaction, &turn, true)
                .await?;
            let worktree_merge_state =
                if worker.isolation_mode == AgentTeamIsolationMode::IsolatedWorktree {
                    AgentTeamWorktreeMergeState::Pending
                } else {
                    AgentTeamWorktreeMergeState::None
                };
            sqlx::query(
                "UPDATE proj_agent_team_workers SET status = ?, finished_at = NULL, started_at = NULL, \
                 verdict = NULL, reported_verdict = NULL, result_summary = NULL, error_code = NULL, \
                 error_message = NULL, summarized_to_lead = 0, consumed_by_wait = 0, \
                 latest_progress = NULL, latest_progress_percent = NULL, progress_updated_at = NULL, \
                 worktree_merge_state = ?, merge_conflict_json = NULL WHERE worker_id = ?",
            )
            .bind(status.as_str())
            .bind(worktree_merge_state.as_str())
            .bind(&worker.worker_id)
            .execute(&mut **transaction)
            .await?;
            let updated = load_agent_team_worker_in_tx(transaction, &worker.worker_id)
                .await?
                .ok_or(CoreError::NotFound)?;
            outcome.events.push((
                "agent_team_worker_updated",
                ServerEvent::AgentTeamWorkerUpdated {
                    worker: Box::new(updated.clone()),
                },
            ));
            outcome.events.push((
                "agent_team_worker_turn_updated",
                ServerEvent::AgentTeamWorkerTurnUpdated { turn },
            ));
            if status == AgentTeamWorkerStatus::Preparing {
                outcome.actions.push(Action::AgentTeamDispatch {
                    worker_id: worker.worker_id.clone(),
                });
            } else {
                outcome.actions.push(Action::DrainAgentTeamQueue {
                    thread_id: thread_id.clone(),
                });
            }
            outcome.data = serde_json::to_value(AgentTeamWorkerReplyDecisionResult {
                worker: updated,
                decision: Some(resolved_decision),
            })?;
        } else {
            let active_steer = matches!(
                worker.status,
                AgentTeamWorkerStatus::Preparing
                    | AgentTeamWorkerStatus::Running
                    | AgentTeamWorkerStatus::WaitingApproval
            );
            if active_steer {
                // A pending decision can exist while the worker turn is still active (for example
                // when the decision tool returned without pausing the turn). Deliver the reply as a
                // steering instruction instead of dropping it.
                let item = insert_agent_team_item_in_tx(
                    transaction,
                    &worker.worker_id,
                    AgentTeamWorkerItemKind::UserSteer,
                    &text,
                    None,
                    now,
                )
                .await?;
                outcome.events.push((
                    "agent_team_worker_item_appended",
                    ServerEvent::AgentTeamWorkerItemAppended { item },
                ));
                outcome.actions.push(Action::AgentTeamSteer {
                    worker_id: worker.worker_id.clone(),
                    text: text.clone(),
                });
            }
            let updated = load_agent_team_worker_in_tx(transaction, &worker.worker_id)
                .await?
                .ok_or(CoreError::NotFound)?;
            outcome.events.push((
                "agent_team_worker_updated",
                ServerEvent::AgentTeamWorkerUpdated {
                    worker: Box::new(updated.clone()),
                },
            ));
            outcome.data = serde_json::to_value(AgentTeamWorkerReplyDecisionResult {
                worker: updated,
                decision: Some(resolved_decision),
            })?;
        }
        Ok(outcome)
    }

    pub(super) async fn handle_report_agent_team_worker_progress(
        &self,
        worker_id: &str,
        summary: &str,
        percent: Option<u32>,
    ) -> Result<(AgentTeamWorkerSummary, AgentTeamWorkerEvent), CoreError> {
        let now = crate::now_ms();
        let summary = summary.trim();
        if summary.is_empty() {
            return Err(CoreError::InvalidInput(
                "progress summary must not be empty".to_owned(),
            ));
        }
        if let Some(percent) = percent
            && percent > 100
        {
            return Err(CoreError::InvalidInput(
                "progress percent must be between 0 and 100".to_owned(),
            ));
        }
        let mut transaction = self.storage.begin_write().await?;
        let Some(mut worker) = load_agent_team_worker_in_tx(&mut transaction, worker_id).await?
        else {
            return Err(CoreError::NotFound);
        };
        if !matches!(
            worker.status,
            AgentTeamWorkerStatus::Preparing
                | AgentTeamWorkerStatus::Running
                | AgentTeamWorkerStatus::WaitingApproval
        ) {
            return Err(CoreError::InvalidState(format!(
                "agent_team worker `{worker_id}` is not active"
            )));
        }
        let event = AgentTeamWorkerEvent {
            event_id: uuid::Uuid::now_v7().to_string(),
            worker_id: worker.worker_id.clone(),
            parent_thread_id: worker.parent_thread_id.clone(),
            kind: AgentTeamWorkerEventKind::Progress,
            summary: summary.to_owned(),
            percent,
            payload: Some(json!({ "percent": percent })),
            created_at: now,
        };
        insert_agent_team_worker_event_in_tx(&mut transaction, &event).await?;
        worker.latest_progress = Some(summary.to_owned());
        // Only overwrite the stored percent when the report carries one; a summary-only
        // progress update keeps the last known percentage.
        if let Some(percent) = percent {
            worker.latest_progress_percent = Some(percent as u8);
        }
        worker.progress_updated_at = Some(now);
        save_agent_team_worker_in_tx(&mut transaction, &worker).await?;
        let parent_thread_id = worker.parent_thread_id.clone();
        self.finalize(
            transaction,
            &parent_thread_id,
            &[(
                "agent_team_worker_updated",
                ServerEvent::AgentTeamWorkerUpdated {
                    worker: Box::new(worker.clone()),
                },
            )],
            None,
            now,
        )
        .await?;
        Ok((worker, event))
    }

    pub(super) async fn handle_request_agent_team_worker_decision(
        &self,
        worker_id: &str,
        question: &str,
        options: Vec<String>,
        recommended_option: Option<String>,
        impact: Option<String>,
    ) -> Result<(AgentTeamWorkerSummary, AgentTeamWorkerDecision), CoreError> {
        let now = crate::now_ms();
        let question = question.trim();
        if question.is_empty() {
            return Err(CoreError::InvalidInput(
                "decision question must not be empty".to_owned(),
            ));
        }
        let options: Vec<String> = options
            .into_iter()
            .map(|option| option.trim().to_owned())
            .filter(|option| !option.is_empty())
            .collect();
        let recommended_option = recommended_option
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_owned);
        let impact = impact
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_owned);
        let mut transaction = self.storage.begin_write().await?;
        let Some(worker) = load_agent_team_worker_in_tx(&mut transaction, worker_id).await? else {
            return Err(CoreError::NotFound);
        };
        if !matches!(
            worker.status,
            AgentTeamWorkerStatus::Preparing
                | AgentTeamWorkerStatus::Running
                | AgentTeamWorkerStatus::WaitingApproval
        ) {
            return Err(CoreError::InvalidState(format!(
                "agent_team worker `{worker_id}` is not active"
            )));
        }
        let turn_ordinal = latest_worker_turn_in_tx(&mut transaction, &worker.worker_id)
            .await?
            .map(|turn| turn.ordinal)
            .unwrap_or(1)
            .max(1);
        let decision = AgentTeamWorkerDecision {
            decision_id: uuid::Uuid::now_v7().to_string(),
            worker_id: worker.worker_id.clone(),
            parent_thread_id: worker.parent_thread_id.clone(),
            turn_ordinal,
            question: question.to_owned(),
            options,
            recommended_option,
            impact,
            status: AgentTeamWorkerDecisionStatus::Pending,
            answer_text: None,
            answered_by: None,
            created_at: now,
            resolved_at: None,
        };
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
            "SELECT {AGENT_TEAM_WORKER_DECISION_COLUMNS} \
             FROM proj_agent_team_worker_decisions WHERE decision_id = ?"
        );
        let row = sqlx::query(AssertSqlSafe(sql))
            .bind(&decision.decision_id)
            .fetch_one(&mut *transaction)
            .await?;
        let persisted = agent_team_worker_decision_from_row(&row)?;
        let event = AgentTeamWorkerEvent {
            event_id: uuid::Uuid::now_v7().to_string(),
            worker_id: worker.worker_id.clone(),
            parent_thread_id: worker.parent_thread_id.clone(),
            kind: AgentTeamWorkerEventKind::DecisionRequested,
            summary: persisted.question.clone(),
            percent: None,
            payload: Some(json!({
                "decision_id": persisted.decision_id,
                "options": persisted.options,
                "recommended_option": persisted.recommended_option,
                "impact": persisted.impact,
            })),
            created_at: now,
        };
        insert_agent_team_worker_event_in_tx(&mut transaction, &event).await?;
        let updated = load_agent_team_worker_in_tx(&mut transaction, &worker.worker_id)
            .await?
            .ok_or(CoreError::NotFound)?;
        let parent_thread_id = updated.parent_thread_id.clone();
        self.finalize(
            transaction,
            &parent_thread_id,
            &[(
                "agent_team_worker_updated",
                ServerEvent::AgentTeamWorkerUpdated {
                    worker: Box::new(updated.clone()),
                },
            )],
            None,
            now,
        )
        .await?;
        Ok((updated, persisted))
    }

    pub(super) async fn handle_agent_team_reply_worker(
        &self,
        thread_id: String,
        target: String,
        message: String,
        decision_id: Option<String>,
        caller_run_id: Option<String>,
        answered_by_leader: bool,
    ) -> Result<Value, CoreError> {
        let now = crate::now_ms();
        let mut transaction = self.storage.begin_write().await?;
        if load_thread(&mut transaction, &thread_id).await?.is_none() {
            return Err(CoreError::NotFound);
        }
        let workers = list_agent_team_workers_in_tx(&mut transaction, &thread_id).await?;
        let Some(worker) =
            resolve_agent_team_reply_target(&workers, &target, caller_run_id.as_deref())
        else {
            return Err(CoreError::NotFound);
        };
        let decision_route = decision_id.is_some() || worker.pending_decision.is_some();
        let (outcome, action) = if decision_route {
            let outcome = Box::pin(self.plan_agent_team_worker_reply_decision_with_actor(
                &mut transaction,
                AgentTeamWorkerReplyDecisionParams {
                    thread_id: thread_id.clone(),
                    worker_id: worker.worker_id.clone(),
                    decision_id,
                    text: message.clone(),
                },
                now,
                answered_by_leader,
                caller_run_id.as_deref(),
            ))
            .await?;
            (outcome, "decision")
        } else if agent_team_worker_is_terminal(worker.status) {
            let outcome = Box::pin(self.plan_agent_team_worker_followup(
                &mut transaction,
                AgentTeamWorkerFollowupParams {
                    thread_id: thread_id.clone(),
                    worker_id: worker.worker_id.clone(),
                    text: message.clone(),
                },
                now,
                caller_run_id.as_deref(),
            ))
            .await?;
            (outcome, "followup")
        } else if matches!(
            worker.status,
            AgentTeamWorkerStatus::Preparing
                | AgentTeamWorkerStatus::Running
                | AgentTeamWorkerStatus::WaitingApproval
        ) {
            let outcome = Box::pin(self.plan_agent_team_worker_steer(
                &mut transaction,
                AgentTeamWorkerSteerParams {
                    thread_id: thread_id.clone(),
                    worker_id: worker.worker_id.clone(),
                    text: message.clone(),
                },
                now,
                caller_run_id.as_deref(),
            ))
            .await?;
            (outcome, "steer")
        } else {
            return Err(CoreError::InvalidState(format!(
                "agent_team worker `{}` is not active or terminal",
                worker.worker_id
            )));
        };
        if outcome.status != CommandStatus::Accepted {
            return Err(core_error_from_rejected_outcome(&outcome));
        }
        let decision_value = if action == "decision" {
            outcome.data.get("decision").cloned().unwrap_or(Value::Null)
        } else {
            Value::Null
        };
        let updated = load_agent_team_worker_in_tx(&mut transaction, &worker.worker_id)
            .await?
            .ok_or(CoreError::NotFound)?;
        let events = outcome.events;
        let notices = outcome.notices;
        let host_events = outcome.host_events;
        let actions = outcome.actions;
        self.finalize(transaction, &thread_id, &events, None, now)
            .await?;
        self.publish_notices(notices).await;
        self.publish_host_events(host_events);
        self.execute(actions).await;
        Ok(json!({
            "worker": updated,
            "decision": decision_value,
            "action": action,
        }))
    }

    pub(super) async fn handle_thread_artifact_list(
        &self,
        command_id: String,
        params: ThreadArtifactListParams,
    ) -> Result<CommandResponse, CoreError> {
        if self.storage.get_thread(&params.thread_id).await?.is_none() {
            return Ok(rejected_response(
                command_id,
                ErrorCode::NotFound,
                format!("thread `{}` not found", params.thread_id),
            ));
        }
        let artifacts = self
            .storage
            .list_thread_artifacts(&params.thread_id)
            .await?;
        Ok(CommandResponse {
            command_id,
            status: CommandStatus::Accepted,
            data: serde_json::to_value(ThreadArtifactListResult { artifacts })?,
            error: None,
        })
    }

    pub(super) async fn plan_thread_artifact_upsert(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        params: ThreadArtifactUpsertParams,
        now: i64,
    ) -> Result<Outcome, CoreError> {
        if load_thread(transaction, &params.thread_id).await?.is_none() {
            return Ok(Outcome::rejected_with(
                &params.thread_id,
                ErrorCode::NotFound,
                format!("thread `{}` not found", params.thread_id),
            ));
        }
        let input = crate::storage::ThreadArtifactUpsert {
            artifact_id: params.artifact_id.as_deref(),
            path: &params.path,
            title: &params.title,
            kind: params.kind,
            source: params.source,
            source_worker_id: params.source_worker_id.as_deref(),
            pinned: params.pinned,
        };
        let artifact = match crate::storage::artifacts::upsert_thread_artifact_on(
            transaction,
            &params.thread_id,
            &input,
            now,
        )
        .await
        {
            Ok(artifact) => artifact,
            Err(CoreError::InvalidInput(message)) => {
                return Ok(Outcome::rejected_with(
                    &params.thread_id,
                    ErrorCode::InvalidRequest,
                    message,
                ));
            }
            Err(CoreError::NotFound) => {
                return Ok(Outcome::rejected_with(
                    &params.thread_id,
                    ErrorCode::NotFound,
                    format!("thread `{}` not found", params.thread_id),
                ));
            }
            Err(error) => return Err(error),
        };
        let mut outcome = Outcome::accepted(&params.thread_id);
        outcome.events.push((
            "thread_artifact_updated",
            ServerEvent::ThreadArtifactUpdated {
                artifact: artifact.clone(),
            },
        ));
        outcome.data = serde_json::to_value(ThreadArtifactUpsertResult { artifact })?;
        Ok(outcome)
    }

    /// Save one card-formatted Markdown document under the host data directory and upsert its
    /// thread artifact, preserving an existing artifact's pinned flag.
    pub(super) async fn plan_thread_artifact_save_document(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        params: ThreadArtifactSaveDocumentParams,
        now: i64,
    ) -> Result<Outcome, CoreError> {
        if load_thread(transaction, &params.thread_id).await?.is_none() {
            return Ok(Outcome::rejected_with(
                &params.thread_id,
                ErrorCode::NotFound,
                format!("thread `{}` not found", params.thread_id),
            ));
        }
        if params.title.trim().is_empty() {
            return Ok(Outcome::rejected_with(
                &params.thread_id,
                ErrorCode::InvalidRequest,
                "thread artifact title must not be empty",
            ));
        }
        if params.markdown.trim().is_empty() {
            return Ok(Outcome::rejected_with(
                &params.thread_id,
                ErrorCode::InvalidRequest,
                "session document markdown must not be empty",
            ));
        }
        if !is_safe_file_component(&params.turn_id) {
            return Ok(Outcome::rejected_with(
                &params.thread_id,
                ErrorCode::InvalidRequest,
                "turn_id must contain only letters, digits, `_` or `-`",
            ));
        }
        let path = crate::storage::session_documents_thread_directory(
            self.storage.data_dir(),
            &params.thread_id,
        )
        .join(format!("{}.md", params.turn_id));
        if let Err(error) = write_session_document(&path, &params.markdown).await {
            return Ok(Outcome::rejected_with(
                &params.thread_id,
                ErrorCode::Internal,
                format!("could not save session document: {error}"),
            ));
        }
        let path_text = path.to_string_lossy().into_owned();
        let existing_pinned: Option<i64> = sqlx::query_scalar(
            "SELECT pinned FROM proj_thread_artifacts WHERE thread_id = ? AND path = ?",
        )
        .bind(&params.thread_id)
        .bind(&path_text)
        .fetch_optional(&mut **transaction)
        .await?;
        let input = crate::storage::ThreadArtifactUpsert {
            artifact_id: None,
            path: &path_text,
            title: &params.title,
            kind: params.kind,
            source: ThreadArtifactSource::CardDocument,
            source_worker_id: None,
            pinned: existing_pinned.is_some_and(|pinned| pinned != 0),
        };
        let artifact = match crate::storage::artifacts::upsert_thread_artifact_on(
            transaction,
            &params.thread_id,
            &input,
            now,
        )
        .await
        {
            Ok(artifact) => artifact,
            Err(CoreError::InvalidInput(message)) => {
                return Ok(Outcome::rejected_with(
                    &params.thread_id,
                    ErrorCode::InvalidRequest,
                    message,
                ));
            }
            Err(CoreError::NotFound) => {
                return Ok(Outcome::rejected_with(
                    &params.thread_id,
                    ErrorCode::NotFound,
                    format!("thread `{}` not found", params.thread_id),
                ));
            }
            Err(error) => return Err(error),
        };
        let mut outcome = Outcome::accepted(&params.thread_id);
        outcome.events.push((
            "thread_artifact_updated",
            ServerEvent::ThreadArtifactUpdated {
                artifact: artifact.clone(),
            },
        ));
        outcome.data = serde_json::to_value(ThreadArtifactUpsertResult { artifact })?;
        Ok(outcome)
    }

    pub(super) async fn plan_thread_artifact_set_pinned(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        params: ThreadArtifactSetPinnedParams,
        now: i64,
    ) -> Result<Outcome, CoreError> {
        let affected = sqlx::query(
            "UPDATE proj_thread_artifacts SET pinned = ?, updated_at = ? \
             WHERE artifact_id = ? AND thread_id = ?",
        )
        .bind(i64::from(params.pinned))
        .bind(now)
        .bind(&params.artifact_id)
        .bind(&params.thread_id)
        .execute(&mut **transaction)
        .await?
        .rows_affected();
        let sql = format!(
            "SELECT {} FROM proj_thread_artifacts WHERE artifact_id = ? AND thread_id = ?",
            crate::storage::artifacts::THREAD_ARTIFACT_COLUMNS
        );
        let row = sqlx::query(AssertSqlSafe(sql))
            .bind(&params.artifact_id)
            .bind(&params.thread_id)
            .fetch_optional(&mut **transaction)
            .await?;
        let Some(row) = row else {
            return Ok(Outcome::rejected_with(
                &params.thread_id,
                ErrorCode::NotFound,
                format!("thread artifact `{}` not found", params.artifact_id),
            ));
        };
        let _ = affected;
        let artifact = crate::storage::artifacts::thread_artifact_from_row(&row)?;
        let mut outcome = Outcome::accepted(&params.thread_id);
        outcome.events.push((
            "thread_artifact_updated",
            ServerEvent::ThreadArtifactUpdated {
                artifact: artifact.clone(),
            },
        ));
        outcome.data = serde_json::to_value(ThreadArtifactSetPinnedResult { artifact })?;
        Ok(outcome)
    }

    pub(super) async fn plan_thread_artifact_delete(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        params: ThreadArtifactDeleteParams,
        _now: i64,
    ) -> Result<Outcome, CoreError> {
        let affected = sqlx::query(
            "DELETE FROM proj_thread_artifacts WHERE artifact_id = ? AND thread_id = ?",
        )
        .bind(&params.artifact_id)
        .bind(&params.thread_id)
        .execute(&mut **transaction)
        .await?
        .rows_affected();
        if affected == 0 {
            return Ok(Outcome::rejected_with(
                &params.thread_id,
                ErrorCode::NotFound,
                format!("thread artifact `{}` not found", params.artifact_id),
            ));
        }
        let mut outcome = Outcome::accepted(&params.thread_id);
        outcome.events.push((
            "thread_artifact_deleted",
            ServerEvent::ThreadArtifactDeleted {
                thread_id: params.thread_id,
                artifact_id: params.artifact_id,
            },
        ));
        outcome.data = serde_json::to_value(ThreadArtifactDeleteResult { deleted: true })?;
        Ok(outcome)
    }

    pub(super) async fn handle_agent_team_worker_turns(
        &self,
        command_id: String,
        params: braid_protocol::rpc::AgentTeamWorkerTurnsParams,
        caller_worker_id: Option<&str>,
    ) -> Result<CommandResponse, CoreError> {
        let Some(worker) = self
            .storage
            .get_agent_team_worker(&params.worker_id)
            .await?
        else {
            return Ok(rejected_response(
                command_id,
                ErrorCode::NotFound,
                format!("agent_team worker `{}` not found", params.worker_id),
            ));
        };
        if worker.parent_thread_id != params.thread_id
            || !agent_team_worker_in_caller_scope(&worker, caller_worker_id)
        {
            return Ok(rejected_response(
                command_id,
                ErrorCode::NotFound,
                format!("agent_team worker `{}` not found", params.worker_id),
            ));
        }
        let turns = self
            .storage
            .list_agent_team_worker_turns(&worker.worker_id)
            .await?;
        let hot = self
            .worker_turn_states
            .lock_or_recover()
            .get(&worker.worker_id)
            .map(|state| state.buffer.hot_snapshot());
        Ok(CommandResponse {
            command_id,
            status: CommandStatus::Accepted,
            data: serde_json::to_value(braid_protocol::rpc::AgentTeamWorkerTurnsResult {
                worker_id: worker.worker_id,
                turns,
                hot,
            })?,
            error: None,
        })
    }

    pub(super) async fn plan_agent_team_worker_spawn(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        params: AgentTeamWorkerSpawnParams,
        now: i64,
        caller_run_id: Option<String>,
    ) -> Result<Outcome, CoreError> {
        self.plan_agent_team_worker_spawn_inner(transaction, params, now, caller_run_id, None)
            .await
    }

    /// Shared spawn planner used by the public spawn command and playbook stages.
    pub(super) async fn plan_agent_team_worker_spawn_inner(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        params: AgentTeamWorkerSpawnParams,
        now: i64,
        caller_run_id: Option<String>,
        playbook_run_id: Option<String>,
    ) -> Result<Outcome, CoreError> {
        let Some(mut thread) = load_thread(transaction, &params.thread_id).await? else {
            return Ok(thread_not_found(&params.thread_id));
        };
        if thread.archived_at.is_some() {
            return Ok(Outcome::rejected_with(
                &params.thread_id,
                ErrorCode::InvalidState,
                "an archived thread cannot spawn Agent Team workers",
            ));
        }
        if params.targets.is_empty() {
            return Ok(Outcome::rejected_with(
                &params.thread_id,
                ErrorCode::ValidationFailed,
                "at least one Agent Team worker target is required",
            ));
        }
        let Some(workspace) = load_workspace(transaction, &thread.workspace_id).await? else {
            return Ok(Outcome::rejected_with(
                &params.thread_id,
                ErrorCode::InvalidState,
                format!(
                    "parent thread workspace `{}` does not exist; cannot spawn Agent Team workers",
                    thread.workspace_id
                ),
            ));
        };
        if workspace.status != WorkspaceStatus::Active {
            return Ok(Outcome::rejected_with(
                &params.thread_id,
                ErrorCode::InvalidState,
                format!(
                    "parent thread workspace `{}` at `{}` is not active (status: {}); cannot spawn Agent Team workers",
                    workspace.workspace_id,
                    workspace.worktree_path,
                    workspace.status.as_str()
                ),
            ));
        }
        let workspace_path = workspace.worktree_path.trim();
        if workspace_path.is_empty() || !Path::new(workspace_path).is_dir() {
            return Ok(Outcome::rejected_with(
                &params.thread_id,
                ErrorCode::InvalidState,
                format!(
                    "parent thread workspace `{}` path `{}` is missing or not a directory; cannot spawn Agent Team workers",
                    workspace.workspace_id, workspace.worktree_path
                ),
            ));
        }
        let allow_permission_downgrade = params.trigger_source != AgentTeamTriggerSource::LeadMcp;
        let permission_mode_changed = apply_thread_permission_mode_in_tx(
            transaction,
            &mut thread,
            params.permission_mode,
            allow_permission_downgrade,
            now,
        )
        .await?;
        let summaries = self.providers.summaries();
        let records = list_agent_records_in_tx(transaction).await?;
        let caller_parent = match caller_run_id.as_deref() {
            Some(parent_worker_id) => {
                let Some(parent) =
                    load_agent_team_worker_in_tx(transaction, parent_worker_id).await?
                else {
                    return Ok(Outcome::rejected_with(
                        &params.thread_id,
                        ErrorCode::NotFound,
                        format!("parent agent_team worker `{parent_worker_id}` not found"),
                    ));
                };
                if parent.parent_thread_id != params.thread_id {
                    return Ok(Outcome::rejected_with(
                        &params.thread_id,
                        ErrorCode::InvalidState,
                        format!(
                            "parent agent_team worker `{parent_worker_id}` belongs to another thread"
                        ),
                    ));
                }
                if !matches!(
                    parent.status,
                    AgentTeamWorkerStatus::Preparing
                        | AgentTeamWorkerStatus::Running
                        | AgentTeamWorkerStatus::WaitingApproval
                ) {
                    return Ok(Outcome::rejected_with(
                        &params.thread_id,
                        ErrorCode::InvalidState,
                        format!(
                            "parent agent_team worker `{parent_worker_id}` is not active for delegation"
                        ),
                    ));
                }
                let Some(parent_profile) = parent.agent_id.as_deref().and_then(|agent_id| {
                    agent_team_agents::resolve_effective_agent(agent_id, &records, &summaries)
                        .or_else(|| {
                            agent_team_agents::load_legacy_agent_profile(
                                agent_id, &records, &summaries,
                            )
                        })
                }) else {
                    return Ok(Outcome::rejected_with(
                        &params.thread_id,
                        ErrorCode::InvalidState,
                        format!(
                            "parent agent_team worker `{parent_worker_id}` has no delegating agent profile"
                        ),
                    ));
                };
                if !parent_profile.can_delegate {
                    return Ok(Outcome::rejected_with(
                        &params.thread_id,
                        ErrorCode::InvalidState,
                        format!(
                            "parent agent_team worker `{parent_worker_id}` with agent `{}` cannot delegate child workers",
                            parent_profile.agent_id
                        ),
                    ));
                }
                if parent.depth >= parent_profile.max_child_depth {
                    return Ok(Outcome::rejected_with(
                        &params.thread_id,
                        ErrorCode::InvalidState,
                        format!(
                            "parent agent_team worker `{parent_worker_id}` reached max child depth {}",
                            parent_profile.max_child_depth
                        ),
                    ));
                }
                Some(parent)
            }
            None => None,
        };
        let mut resolved = Vec::with_capacity(params.targets.len());
        for target in &params.targets {
            let AgentTeamWorkerSpawnTarget {
                agent_id,
                provider,
                model,
                reasoning_effort,
                permission_policy,
                isolation_mode: requested_isolation,
                title,
                auto_feedback,
                direction,
                stage_id,
                mut task_packet,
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
            for command in &task_packet.verify_commands {
                let command = command.trim();
                if crate::runtime::agent_team_verification::is_placeholder_verification_command(
                    command,
                ) {
                    return Ok(Outcome::rejected_with(
                        &params.thread_id,
                        ErrorCode::ValidationFailed,
                        format!(
                            "verify_commands contains placeholder command `{command}` that cannot be executed; replace it with a real command"
                        ),
                    ));
                }
            }
            let mut normalized_capabilities = Vec::new();
            if let Some(capabilities) = task_packet.required_capabilities.as_ref() {
                for raw in capabilities {
                    let capability = raw.trim().to_ascii_lowercase();
                    if !matches!(
                        capability.as_str(),
                        "network" | "shell" | "write" | "browser"
                    ) {
                        return Ok(Outcome::rejected_with(
                            &params.thread_id,
                            ErrorCode::ValidationFailed,
                            format!(
                                "unknown required capability `{raw}`; allowed capabilities are network, shell, write, browser"
                            ),
                        ));
                    }
                    normalized_capabilities.push(capability);
                }
                task_packet.required_capabilities = Some(normalized_capabilities.clone());
            }
            if let Err(CoreError::InvalidInput(message)) =
                normalize_upstream_worker_ids_in_tx(transaction, &thread.thread_id, &task_packet)
                    .await
            {
                return Ok(Outcome::rejected_with(
                    &params.thread_id,
                    ErrorCode::ValidationFailed,
                    message,
                ));
            }
            let upstream_summaries = load_upstream_worker_summaries_in_tx(
                transaction,
                &thread.thread_id,
                &mut task_packet,
            )
            .await?;
            let requested_agent = non_empty_trimmed(agent_id.as_deref()).map(str::to_owned);
            let explicit_provider = non_empty_trimmed(provider.as_deref()).map(str::to_owned);
            let explicit_model = non_empty_trimmed(model.as_deref()).map(str::to_owned);
            let explicit_effort = non_empty_trimmed(reasoning_effort.as_deref()).map(str::to_owned);
            let (resolved_agent_id, display_name, provider_id, model_id, effort, routing_note) =
                if let Some(agent_id) = requested_agent {
                    if let Err(CoreError::InvalidInput(message)) =
                        agent_team_agents::validate_agent_id(&agent_id)
                    {
                        return Ok(Outcome::rejected_with(
                            &params.thread_id,
                            ErrorCode::ValidationFailed,
                            message,
                        ));
                    }
                    if !agent_team_agents::is_builtin_agent(&agent_id) {
                        return Ok(Outcome::rejected_with(
                            &params.thread_id,
                            ErrorCode::ValidationFailed,
                            format!(
                                "only built-in orchestrator, scout, implementer or reviewer agents can be spawned; `{agent_id}` is not supported"
                            ),
                        ));
                    }
                    let Some(profile) =
                        agent_team_agents::resolve_effective_agent(&agent_id, &records, &summaries)
                    else {
                        return Ok(Outcome::rejected_with(
                            &params.thread_id,
                            ErrorCode::NotFound,
                            format!("agent_team agent `{agent_id}` does not exist"),
                        ));
                    };
                    let mut routing_note = None;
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
                        let avoid = build_avoid_providers(
                            &upstream_summaries,
                            &thread.provider,
                            caller_parent.as_ref(),
                        );
                        let choice = agent_team_agents::select_heterogeneous_provider(
                            &profile.provider,
                            &profile.model,
                            profile.reasoning_effort.as_deref(),
                            true,
                            &avoid,
                            &summaries,
                        );
                        routing_note = choice.heterogeneous_note.clone();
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
                    (
                        Some(agent_id),
                        Some(profile.display_name.clone()),
                        provider_id,
                        model_id,
                        effort,
                        routing_note,
                    )
                } else {
                    let Some(provider_id) = explicit_provider else {
                        return Ok(Outcome::rejected_with(
                            &params.thread_id,
                            ErrorCode::ValidationFailed,
                            "each agent_team target needs an agent_id or an explicit provider",
                        ));
                    };
                    let model_id = explicit_model
                        .clone()
                        .or_else(|| default_model_for_provider(&summaries, &provider_id))
                        .unwrap_or_else(|| "default".to_owned());
                    (
                        None,
                        None,
                        provider_id,
                        model_id,
                        explicit_effort.clone(),
                        None,
                    )
                };
            let is_review = resolved_agent_id.as_deref() == Some(BUILTIN_AGENT_REVIEWER)
                || params.trigger_source == AgentTeamTriggerSource::CrossReview;
            let parent_permission_clamp = caller_parent.as_ref().and_then(|parent| {
                (parent.agent_id.as_deref() != Some(BUILTIN_AGENT_ORCHESTRATOR))
                    .then_some(parent.permission_policy)
            });
            let policy = agent_team_agents::resolve_worker_permission(
                resolved_agent_id.as_deref(),
                explicit_permission,
                thread.permission_mode,
                parent_permission_clamp,
            );
            if matches!(
                policy,
                AgentTeamPermissionPolicy::ReadOnly | AgentTeamPermissionPolicy::Unknown
            ) && let Some(capability) = normalized_capabilities
                .iter()
                .find(|capability| matches!(capability.as_str(), "network" | "shell" | "write"))
            {
                return Ok(Outcome::rejected_with(
                    &params.thread_id,
                    ErrorCode::ValidationFailed,
                    format!(
                        "read-only worker cannot perform required capability `{capability}`; use a write-capable permission policy or agent, or remove the capability requirement"
                    ),
                ));
            }
            if is_review
                && let Err(CoreError::InvalidInput(message)) = resolve_review_source_worker_in_tx(
                    transaction,
                    &thread.thread_id,
                    &mut task_packet,
                )
                .await
            {
                return Ok(Outcome::rejected_with(
                    &params.thread_id,
                    ErrorCode::ValidationFailed,
                    message,
                ));
            }
            enrich_task_packet_context_in_tx(
                transaction,
                &thread,
                self.storage.data_dir(),
                &mut task_packet,
                params.parent_turn_id.as_deref(),
                caller_parent.is_none(),
                &upstream_summaries,
            )
            .await?;
            resolved.push(ResolvedAgentTeamTarget {
                agent_id: resolved_agent_id,
                agent_display_name: display_name,
                title: non_empty_trimmed(title.as_deref()).map(str::to_owned),
                provider: provider_id,
                model: model_id,
                reasoning_effort: effort,
                permission_policy: policy,
                task_packet,
                is_review,
                auto_feedback,
                routing_note,
                requested_isolation,
                direction: non_empty_trimmed(direction.as_deref()).map(str::to_owned),
                stage_id: non_empty_trimmed(stage_id.as_deref()).map(str::to_owned),
            });
        }

        let policy = load_global_agent_team_policy_in_tx(transaction).await?;
        let review_rounds_used =
            load_agent_team_review_rounds_used_in_tx(transaction, &thread.thread_id).await?;
        let review_count = resolved.iter().filter(|target| target.is_review).count() as u32;
        let orchestrator_delivery_review_fanout = match playbook_run_id.as_deref() {
            Some(run_id) => sqlx::query_scalar::<_, String>(
                "SELECT playbook_id FROM proj_agent_team_playbook_runs WHERE playbook_run_id = ?",
            )
            .bind(run_id)
            .fetch_optional(&mut **transaction)
            .await?
            .is_some_and(|playbook_id| {
                crate::runtime::agent_team_playbooks::is_orchestrator_delivery(&playbook_id)
            }),
            None => false,
        };
        if review_count > 0
            && !orchestrator_delivery_review_fanout
            && review_rounds_used.saturating_add(review_count) > policy.review_rounds_limit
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
                        review_rounds_used, policy.review_rounds_limit
                    ),
                    detail: None,
                }),
                terminal_cleanup: None,
            });
        }

        let active_workers =
            list_agent_team_workers_by_status_in_tx(transaction, &thread.thread_id).await?;
        let queued_workers =
            list_queued_agent_team_workers_in_tx(transaction, &thread.thread_id).await?;
        let active_main_turns: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM proj_turns \
             WHERE thread_id = ? AND status IN ('preparing', 'running', 'waiting_approval')",
        )
        .bind(&thread.thread_id)
        .fetch_one(&mut **transaction)
        .await?;
        let has_active_main_turn = active_main_turns > 0;
        let has_active_write_child =
            active_workers
                .iter()
                .chain(queued_workers.iter())
                .any(|run| {
                    matches!(
                        run.permission_policy,
                        AgentTeamPermissionPolicy::AutoWrite
                            | AgentTeamPermissionPolicy::IsolatedWrite
                            | AgentTeamPermissionPolicy::FullAccess
                    )
                });
        let mut active_and_queued_workers = active_workers.clone();
        active_and_queued_workers.extend(queued_workers.iter().cloned());
        if let Some(message) =
            agent_team_write_scope_conflict(&resolved, &active_and_queued_workers)
        {
            return Ok(Outcome::rejected_with(
                &params.thread_id,
                ErrorCode::ValidationFailed,
                message,
            ));
        }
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
        let mut active_slots = active_workers.len();
        let mut workers = Vec::with_capacity(resolved.len());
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
        let mut next_review_round = review_rounds_used;
        let existing_direction_workers =
            list_agent_team_workers_in_tx(transaction, &thread.thread_id).await?;
        let mut used_directions: std::collections::HashSet<(Option<String>, String)> =
            existing_direction_workers
                .iter()
                .filter_map(|worker| {
                    worker
                        .direction
                        .as_deref()
                        .map(str::trim)
                        .filter(|direction| !direction.is_empty())
                        .map(|direction| (worker.agent_id.clone(), direction.to_owned()))
                })
                .collect();

        for target in resolved {
            let force_isolated_write =
                agent_team_permission_is_write_capable(target.permission_policy)
                    && (batch_write_count >= 2 || has_active_write_child || has_active_main_turn);
            let default_isolation = match target.permission_policy {
                AgentTeamPermissionPolicy::ReadOnly | AgentTeamPermissionPolicy::Unknown => {
                    AgentTeamIsolationMode::SharedRead
                }
                AgentTeamPermissionPolicy::IsolatedWrite => {
                    AgentTeamIsolationMode::IsolatedWorktree
                }
                AgentTeamPermissionPolicy::AutoWrite | AgentTeamPermissionPolicy::FullAccess => {
                    if force_isolated_write {
                        AgentTeamIsolationMode::IsolatedWorktree
                    } else {
                        AgentTeamIsolationMode::SharedWrite
                    }
                }
            };
            let isolation_mode = match target.permission_policy {
                AgentTeamPermissionPolicy::ReadOnly | AgentTeamPermissionPolicy::Unknown => {
                    AgentTeamIsolationMode::SharedRead
                }
                AgentTeamPermissionPolicy::IsolatedWrite => {
                    AgentTeamIsolationMode::IsolatedWorktree
                }
                AgentTeamPermissionPolicy::AutoWrite | AgentTeamPermissionPolicy::FullAccess => {
                    if force_isolated_write {
                        AgentTeamIsolationMode::IsolatedWorktree
                    } else {
                        match target.requested_isolation {
                            Some(AgentTeamIsolationMode::IsolatedWorktree) => {
                                AgentTeamIsolationMode::IsolatedWorktree
                            }
                            Some(AgentTeamIsolationMode::SharedWrite) => {
                                AgentTeamIsolationMode::SharedWrite
                            }
                            _ => default_isolation,
                        }
                    }
                }
            };
            let worktree_merge_state = if isolation_mode == AgentTeamIsolationMode::IsolatedWorktree
            {
                AgentTeamWorktreeMergeState::Pending
            } else {
                AgentTeamWorktreeMergeState::None
            };
            let workspace_id = if let Some(source_worker_id) =
                target.task_packet.workspace_from_worker_id.as_deref()
                && let Some(source) =
                    load_agent_team_worker_in_tx(transaction, source_worker_id).await?
            {
                source.workspace_id
            } else if isolation_mode == AgentTeamIsolationMode::IsolatedWorktree {
                uuid::Uuid::now_v7().to_string()
            } else {
                thread.workspace_id.clone()
            };
            let status = if active_slots < max_concurrency {
                active_slots += 1;
                AgentTeamWorkerStatus::Preparing
            } else {
                AgentTeamWorkerStatus::Queued
            };
            let review_round = if target.is_review {
                next_review_round += 1;
                next_review_round
            } else {
                0
            };
            let worker_id = uuid::Uuid::now_v7().to_string();
            let short_id = short_id_from_worker_id(&worker_id);
            let title = target.title.unwrap_or_else(|| {
                default_title_for_target(
                    target.agent_display_name.as_deref(),
                    &target.provider,
                    &target.task_packet,
                )
            });
            let direction_fallback = target
                .agent_id
                .as_deref()
                .map(str::trim)
                .filter(|agent_id| !agent_id.is_empty())
                .unwrap_or("worker");
            let direction_base = match target.direction.as_deref() {
                Some(explicit) if !explicit.trim().is_empty() => {
                    slugify_agent_team_direction(explicit, direction_fallback)
                }
                _ => {
                    let goal = target.task_packet.goal.as_str();
                    let title_hint = title.as_str();
                    let first_non_empty = [goal, title_hint, direction_fallback]
                        .into_iter()
                        .map(str::trim)
                        .find(|candidate| !candidate.is_empty())
                        .unwrap_or("worker");
                    slugify_agent_team_direction_from_goal(first_non_empty, direction_fallback)
                }
            };
            let direction = unique_agent_team_direction(
                &direction_base,
                &target.agent_id,
                &mut used_directions,
            );
            let (parent_worker_id, depth, auto_feedback) = match &caller_parent {
                Some(parent) => (Some(parent.worker_id.clone()), parent.depth + 1, false),
                None => (None, 0, target.auto_feedback.unwrap_or(true)),
            };
            let attached_playbook_run_id = match playbook_run_id.as_deref() {
                Some(run_id) => Some(run_id.to_owned()),
                None => match target.stage_id.as_deref() {
                    Some(stage_id) => {
                        active_orchestrator_delivery_run_for_stage_in_tx(
                            transaction,
                            &thread.thread_id,
                            stage_id,
                        )
                        .await?
                    }
                    None => None,
                },
            };
            let turn_id = uuid::Uuid::now_v7().to_string();
            let mut worker = AgentTeamWorkerSummary {
                worker_id: worker_id.clone(),
                short_id,
                parent_thread_id: thread.thread_id.clone(),
                parent_turn_id: params.parent_turn_id.clone(),
                trigger_source: params.trigger_source,
                agent_id: target.agent_id,
                title: title.clone(),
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
                task_packet: target.task_packet.clone(),
                status,
                verdict: None,
                reported_verdict: None,
                result_summary: None,
                error_code: None,
                error_message: None,
                usage: None,
                total_usage: None,
                changed_files: Vec::new(),
                verification_results: Vec::new(),
                tool_execution: Default::default(),
                routing_note: target.routing_note,
                review_round,
                summarized_to_lead: false,
                consumed_by_wait: false,
                item_count: 0,
                turn_count: 0,
                last_sequence: 0,
                created_at: now,
                started_at: None,
                finished_at: None,
                parent_worker_id,
                depth,
                auto_feedback,
                playbook_run_id: attached_playbook_run_id.clone(),
                direction: Some(direction),
                stage_id: target.stage_id,
                latest_progress: None,
                latest_progress_percent: None,
                progress_updated_at: None,
                pending_decision: None,
            };
            insert_agent_team_worker_in_tx(transaction, &worker).await?;
            let worker_nonce = crate::storage::agent_team::generate_agent_team_worker_nonce();
            sqlx::query("UPDATE proj_agent_team_workers SET worker_nonce = ? WHERE worker_id = ?")
                .bind(&worker_nonce)
                .bind(&worker_id)
                .execute(&mut **transaction)
                .await?;
            if worker.playbook_run_id.is_some() && worker.stage_id.is_some() {
                let progression =
                    Box::pin(self.attach_worker_to_active_stage_in_tx(transaction, &worker, now))
                        .await?;
                events.extend(progression.events);
                actions.extend(progression.actions);
            }
            let turn = initial_worker_turn(
                &turn_id,
                &worker_id,
                1,
                match status {
                    AgentTeamWorkerStatus::Preparing => {
                        braid_protocol::domain::TurnStatus::Preparing
                    }
                    _ => braid_protocol::domain::TurnStatus::Queued,
                },
                &target.task_packet,
                &title,
                now,
            );
            crate::storage::agent_team::write_agent_team_worker_turn_on(transaction, &turn, true)
                .await?;
            worker.turn_count = 1;
            events.push((
                "agent_team_worker_updated",
                ServerEvent::AgentTeamWorkerUpdated {
                    worker: Box::new(worker.clone()),
                },
            ));
            events.push((
                "agent_team_worker_turn_updated",
                ServerEvent::AgentTeamWorkerTurnUpdated { turn },
            ));
            if status == AgentTeamWorkerStatus::Preparing {
                actions.push(Action::AgentTeamDispatch {
                    worker_id: worker_id.clone(),
                });
            }
            workers.push(worker);
        }

        if review_count > 0 {
            sqlx::query(
                "UPDATE proj_threads SET agent_team_review_rounds_used = ? \
                 WHERE thread_id = ?",
            )
            .bind(i64::from(next_review_round))
            .bind(&thread.thread_id)
            .execute(&mut **transaction)
            .await?;
        }

        if params.trigger_source == AgentTeamTriggerSource::UserMention && caller_run_id.is_none() {
            let previous_title = thread.title.clone();
            if let Some(turn) =
                insert_delegation_record_turn_in_tx(transaction, &mut thread, &workers, now).await?
            {
                events.push(("turn_completed", ServerEvent::TurnCompleted { turn }));
                if thread.title != previous_title {
                    events.push((
                        "thread_updated",
                        ServerEvent::ThreadUpdated {
                            thread: thread.clone(),
                        },
                    ));
                }
            }
        }

        let mut outcome = Outcome::accepted(&params.thread_id);
        outcome.events = events;
        outcome.actions = actions;
        outcome.data = serde_json::to_value(AgentTeamWorkerSpawnResult {
            workers: workers.clone(),
        })?;
        Ok(outcome)
    }

    pub(super) async fn plan_agent_team_worker_steer(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        params: AgentTeamWorkerSteerParams,
        now: i64,
        caller_run_id: Option<&str>,
    ) -> Result<Outcome, CoreError> {
        let Some(run) = load_agent_team_worker_in_tx(transaction, &params.worker_id).await? else {
            return Ok(Outcome::rejected_with(
                &params.thread_id,
                ErrorCode::NotFound,
                format!("agent_team run `{}` not found", params.worker_id),
            ));
        };
        if run.parent_thread_id != params.thread_id
            || !agent_team_worker_in_caller_scope(&run, caller_run_id)
        {
            return Ok(Outcome::rejected_with(
                &params.thread_id,
                ErrorCode::NotFound,
                format!("agent_team run `{}` not found", params.worker_id),
            ));
        }
        if !matches!(
            run.status,
            AgentTeamWorkerStatus::Preparing
                | AgentTeamWorkerStatus::Running
                | AgentTeamWorkerStatus::WaitingApproval
        ) {
            return Ok(Outcome::rejected_with(
                &params.thread_id,
                ErrorCode::InvalidState,
                format!("agent_team run `{}` is not active", params.worker_id),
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
            &run.worker_id,
            AgentTeamWorkerItemKind::UserSteer,
            text,
            None,
            now,
        )
        .await?;
        let updated = load_agent_team_worker_in_tx(transaction, &run.worker_id)
            .await?
            .ok_or(CoreError::NotFound)?;
        let mut outcome = Outcome::accepted(&params.thread_id);
        outcome.events.push((
            "agent_team_worker_item_appended",
            ServerEvent::AgentTeamWorkerItemAppended { item },
        ));
        outcome.events.push((
            "agent_team_worker_updated",
            ServerEvent::AgentTeamWorkerUpdated {
                worker: Box::new(updated.clone()),
            },
        ));
        outcome.actions.push(Action::AgentTeamSteer {
            worker_id: run.worker_id,
            text: text.to_owned(),
        });
        outcome.data = serde_json::to_value(updated)?;
        Ok(outcome)
    }

    pub(super) async fn plan_agent_team_worker_followup(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        params: AgentTeamWorkerFollowupParams,
        now: i64,
        caller_run_id: Option<&str>,
    ) -> Result<Outcome, CoreError> {
        if self.reservation_held(&Self::agent_team_merge_operation_key(&params.worker_id)) {
            return Err(CoreError::InvalidRequest(
                "agent_team worktree merge in progress".to_owned(),
            ));
        }
        let Some(thread) = load_thread(transaction, &params.thread_id).await? else {
            return Ok(thread_not_found(&params.thread_id));
        };
        if thread.archived_at.is_some() {
            return Err(CoreError::InvalidRequest(
                "cannot resume agent_team worker on archived thread".to_owned(),
            ));
        }
        let Some(worker) = load_agent_team_worker_in_tx(transaction, &params.worker_id).await?
        else {
            return Ok(Outcome::rejected_with(
                &params.thread_id,
                ErrorCode::NotFound,
                format!("agent_team worker `{}` not found", params.worker_id),
            ));
        };
        if worker.parent_thread_id != params.thread_id
            || !agent_team_worker_in_caller_scope(&worker, caller_run_id)
        {
            return Ok(Outcome::rejected_with(
                &params.thread_id,
                ErrorCode::NotFound,
                format!("agent_team worker `{}` not found", params.worker_id),
            ));
        }
        if !agent_team_worker_is_terminal(worker.status) {
            return Ok(Outcome::rejected_with(
                &params.thread_id,
                ErrorCode::InvalidState,
                format!(
                    "agent_team worker `{}` must be terminal before a follow-up",
                    params.worker_id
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
            &worker.worker_id,
            AgentTeamWorkerItemKind::UserFollowup,
            text,
            None,
            now,
        )
        .await?;
        let policy = load_global_agent_team_policy_in_tx(transaction).await?;
        let max_concurrency = policy.max_concurrency.max(1) as usize;
        let active_count = list_agent_team_workers_by_status_in_tx(transaction, &params.thread_id)
            .await?
            .len();
        let status = if active_count < max_concurrency {
            AgentTeamWorkerStatus::Preparing
        } else {
            AgentTeamWorkerStatus::Queued
        };
        let worktree_merge_state =
            if worker.isolation_mode == AgentTeamIsolationMode::IsolatedWorktree {
                AgentTeamWorktreeMergeState::Pending
            } else {
                AgentTeamWorktreeMergeState::None
            };
        sqlx::query(
            "UPDATE proj_agent_team_workers SET status = ?, finished_at = NULL, started_at = NULL, \
             verdict = NULL, reported_verdict = NULL, result_summary = NULL, error_code = NULL, error_message = NULL, \
             usage_json = NULL, worktree_merge_state = ?, merge_conflict_json = NULL, \
             tool_execution_json = '{}', summarized_to_lead = 0, consumed_by_wait = 0, \
             latest_progress = NULL, latest_progress_percent = NULL, progress_updated_at = NULL \
             WHERE worker_id = ?",
        )
        .bind(status.as_str())
        .bind(worktree_merge_state.as_str())
        .bind(&worker.worker_id)
        .execute(&mut **transaction)
        .await?;
        let previous_ordinal = latest_worker_turn_in_tx(transaction, &worker.worker_id)
            .await?
            .map(|turn| turn.ordinal)
            .unwrap_or(worker.turn_count);
        let turn_id = uuid::Uuid::now_v7().to_string();
        let mut turn = AgentTeamWorkerTurn {
            turn_id: turn_id.clone(),
            worker_id: worker.worker_id.clone(),
            ordinal: previous_ordinal.saturating_add(1),
            status: match status {
                AgentTeamWorkerStatus::Preparing => braid_protocol::domain::TurnStatus::Preparing,
                _ => braid_protocol::domain::TurnStatus::Queued,
            },
            user_message: UserMessage {
                text: text.to_owned(),
                attachments: Vec::new(),
            },
            created_at: now,
            ..AgentTeamWorkerTurn::default()
        };
        crate::storage::agent_team::write_agent_team_worker_turn_on(transaction, &turn, true)
            .await?;
        let updated = load_agent_team_worker_in_tx(transaction, &worker.worker_id)
            .await?
            .ok_or(CoreError::NotFound)?;
        turn.status = updated_status_to_turn_status(status);
        let mut outcome = Outcome::accepted(&params.thread_id);
        outcome.events.push((
            "agent_team_worker_item_appended",
            ServerEvent::AgentTeamWorkerItemAppended { item },
        ));
        outcome.events.push((
            "agent_team_worker_updated",
            ServerEvent::AgentTeamWorkerUpdated {
                worker: Box::new(updated.clone()),
            },
        ));
        outcome.events.push((
            "agent_team_worker_turn_updated",
            ServerEvent::AgentTeamWorkerTurnUpdated { turn },
        ));
        if status == AgentTeamWorkerStatus::Preparing {
            outcome.actions.push(Action::AgentTeamDispatch {
                worker_id: worker.worker_id.clone(),
            });
        }
        outcome.data = serde_json::to_value(updated)?;
        Ok(outcome)
    }

    pub(super) async fn plan_agent_team_worker_cancel(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        params: AgentTeamWorkerCancelParams,
        now: i64,
        caller_run_id: Option<&str>,
    ) -> Result<Outcome, CoreError> {
        let Some(worker) = load_agent_team_worker_in_tx(transaction, &params.worker_id).await?
        else {
            return Ok(Outcome::rejected_with(
                &params.thread_id,
                ErrorCode::NotFound,
                format!("agent_team worker `{}` not found", params.worker_id),
            ));
        };
        if worker.parent_thread_id != params.thread_id
            || !agent_team_worker_in_caller_scope(&worker, caller_run_id)
        {
            return Ok(Outcome::rejected_with(
                &params.thread_id,
                ErrorCode::NotFound,
                format!("agent_team worker `{}` not found", params.worker_id),
            ));
        }
        if agent_team_worker_is_terminal(worker.status) {
            return Ok(Outcome::rejected_with(
                &params.thread_id,
                ErrorCode::InvalidState,
                format!(
                    "agent_team worker `{}` is already terminal",
                    params.worker_id
                ),
            ));
        }
        let was_active = matches!(
            worker.status,
            AgentTeamWorkerStatus::Preparing
                | AgentTeamWorkerStatus::Running
                | AgentTeamWorkerStatus::WaitingApproval
        );
        sqlx::query(
            "UPDATE proj_agent_team_workers SET status = 'cancelled', finished_at = ? \
             WHERE worker_id = ? AND status NOT IN \
             ('completed', 'failed', 'cancelled', 'interrupted')",
        )
        .bind(now)
        .bind(&worker.worker_id)
        .execute(&mut **transaction)
        .await?;
        sqlx::query(
            "UPDATE proj_agent_team_worker_decisions SET status = 'cancelled', resolved_at = ? \
             WHERE worker_id = ? AND status = 'pending'",
        )
        .bind(now)
        .bind(&worker.worker_id)
        .execute(&mut **transaction)
        .await?;
        let cancelled_turn = match active_worker_turn_in_tx(transaction, &worker.worker_id).await? {
            Some(mut turn) => {
                turn.status = braid_protocol::domain::TurnStatus::Cancelled;
                turn.finished_at = Some(now);
                crate::storage::agent_team::write_agent_team_worker_turn_on(
                    transaction,
                    &turn,
                    true,
                )
                .await?;
                Some(turn)
            }
            None => None,
        };
        let approvals =
            cancel_agent_team_pending_approvals_in_tx(transaction, &worker.worker_id, now).await?;
        self.remove_active_worker_turn_state(&worker.worker_id);
        let updated = load_agent_team_worker_in_tx(transaction, &worker.worker_id)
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
            "agent_team_worker_updated",
            ServerEvent::AgentTeamWorkerUpdated {
                worker: Box::new(updated.clone()),
            },
        ));
        if let Some(turn) = cancelled_turn {
            outcome.events.push((
                "agent_team_worker_turn_updated",
                ServerEvent::AgentTeamWorkerTurnUpdated { turn },
            ));
        }
        if was_active {
            outcome.actions.push(Action::AgentTeamCancel {
                worker_id: worker.worker_id.clone(),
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

    pub(super) async fn plan_agent_team_worker_retry(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        params: AgentTeamWorkerRetryParams,
        now: i64,
        caller_run_id: Option<&str>,
    ) -> Result<Outcome, CoreError> {
        if self.reservation_held(&Self::agent_team_merge_operation_key(&params.worker_id)) {
            return Err(CoreError::InvalidRequest(
                "agent_team worktree merge in progress".to_owned(),
            ));
        }
        let Some(thread) = load_thread(transaction, &params.thread_id).await? else {
            return Ok(thread_not_found(&params.thread_id));
        };
        if thread.archived_at.is_some() {
            return Err(CoreError::InvalidRequest(
                "cannot resume agent_team worker on archived thread".to_owned(),
            ));
        }
        let Some(run) = load_agent_team_worker_in_tx(transaction, &params.worker_id).await? else {
            return Ok(Outcome::rejected_with(
                &params.thread_id,
                ErrorCode::NotFound,
                format!("agent_team run `{}` not found", params.worker_id),
            ));
        };
        if run.parent_thread_id != params.thread_id
            || !agent_team_worker_in_caller_scope(&run, caller_run_id)
        {
            return Ok(Outcome::rejected_with(
                &params.thread_id,
                ErrorCode::NotFound,
                format!("agent_team run `{}` not found", params.worker_id),
            ));
        }
        if !agent_team_worker_is_terminal(run.status) {
            return Ok(Outcome::rejected_with(
                &params.thread_id,
                ErrorCode::InvalidState,
                format!(
                    "agent_team run `{}` must be terminal before retry",
                    params.worker_id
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
        let policy = load_global_agent_team_policy_in_tx(transaction).await?;
        let max_concurrency = policy.max_concurrency.max(1) as usize;
        let active_count = list_agent_team_workers_by_status_in_tx(transaction, &params.thread_id)
            .await?
            .len();
        let status = if active_count < max_concurrency {
            AgentTeamWorkerStatus::Preparing
        } else {
            AgentTeamWorkerStatus::Queued
        };
        let note = format!("Retry requested with provider `{provider}` and model `{model}`.");
        let item = insert_agent_team_item_in_tx(
            transaction,
            &run.worker_id,
            AgentTeamWorkerItemKind::SystemNote,
            &note,
            None,
            now,
        )
        .await?;
        sqlx::query(
            "UPDATE proj_agent_team_workers SET provider = ?, model = ?, reasoning_effort = ?, \
             provider_session_id = NULL, worktree_merge_state = ?, merge_conflict_json = NULL, \
             status = ?, verdict = NULL, reported_verdict = NULL, result_summary = NULL, error_code = NULL, \
             error_message = NULL, usage_json = NULL, tool_execution_json = '{}', \
             summarized_to_lead = 0, consumed_by_wait = 0, started_at = NULL, finished_at = NULL, \
             latest_progress = NULL, latest_progress_percent = NULL, progress_updated_at = NULL \
             WHERE worker_id = ?",
        )
        .bind(&provider)
        .bind(&model)
        .bind(reasoning_effort.as_deref())
        .bind(worktree_merge_state.as_str())
        .bind(status.as_str())
        .bind(&run.worker_id)
        .execute(&mut **transaction)
        .await?;
        let previous_ordinal = latest_worker_turn_in_tx(transaction, &run.worker_id)
            .await?
            .map(|turn| turn.ordinal)
            .unwrap_or(run.turn_count);
        let retry_turn = initial_worker_turn(
            &uuid::Uuid::now_v7().to_string(),
            &run.worker_id,
            previous_ordinal.saturating_add(1),
            updated_status_to_turn_status(status),
            &run.task_packet,
            &run.title,
            now,
        );
        crate::storage::agent_team::write_agent_team_worker_turn_on(transaction, &retry_turn, true)
            .await?;
        let updated = load_agent_team_worker_in_tx(transaction, &run.worker_id)
            .await?
            .ok_or(CoreError::NotFound)?;
        let mut outcome = Outcome::accepted(&params.thread_id);
        outcome.events.push((
            "agent_team_worker_item_appended",
            ServerEvent::AgentTeamWorkerItemAppended { item },
        ));
        outcome.events.push((
            "agent_team_worker_updated",
            ServerEvent::AgentTeamWorkerUpdated {
                worker: Box::new(updated.clone()),
            },
        ));
        outcome.events.push((
            "agent_team_worker_turn_updated",
            ServerEvent::AgentTeamWorkerTurnUpdated { turn: retry_turn },
        ));
        if status == AgentTeamWorkerStatus::Preparing {
            outcome.actions.push(Action::AgentTeamDispatch {
                worker_id: run.worker_id.clone(),
            });
        }
        outcome.data = serde_json::to_value(updated)?;
        Ok(outcome)
    }

    pub(super) async fn plan_agent_team_worker_handoff(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        params: AgentTeamWorkerHandoffParams,
        now: i64,
        caller_run_id: Option<&str>,
    ) -> Result<Outcome, CoreError> {
        let Some(run) = load_agent_team_worker_in_tx(transaction, &params.worker_id).await? else {
            return Ok(Outcome::rejected_with(
                &params.thread_id,
                ErrorCode::NotFound,
                format!("agent_team run `{}` not found", params.worker_id),
            ));
        };
        if run.parent_thread_id != params.thread_id
            || !agent_team_worker_in_caller_scope(&run, caller_run_id)
        {
            return Ok(Outcome::rejected_with(
                &params.thread_id,
                ErrorCode::NotFound,
                format!("agent_team run `{}` not found", params.worker_id),
            ));
        }
        if !agent_team_worker_is_terminal(run.status) {
            return Ok(Outcome::rejected_with(
                &params.thread_id,
                ErrorCode::InvalidState,
                format!(
                    "agent_team run `{}` must be terminal before handoff",
                    params.worker_id
                ),
            ));
        }
        if run.summarized_to_lead && !run.consumed_by_wait {
            return Ok(Outcome::rejected_with(
                &params.thread_id,
                ErrorCode::InvalidState,
                format!(
                    "agent_team worker `{}` was already handed off",
                    params.worker_id
                ),
            ));
        }
        let mut message_text = format!(
            "[Agent Team handoff: {} ({})]\nAgent: {}\nProvider: {} / {}\n",
            run.title,
            run.worker_id,
            run.agent_id.as_deref().unwrap_or("direct"),
            run.provider,
            run.model
        );
        push_agent_team_status_and_verdict_fields(&mut message_text, &run);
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
        push_agent_team_verification_results(&mut message_text, &run);
        push_agent_team_failed_tool_calls(&mut message_text, &run);
        push_agent_team_evidence_presence(&mut message_text, &run);
        message_text.push_str(AGENT_TEAM_UNVERIFIED_FEEDBACK_INSTRUCTION);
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
        sqlx::query(
            "UPDATE proj_agent_team_workers SET summarized_to_lead = 1, consumed_by_wait = 0 \
             WHERE worker_id = ?",
        )
        .bind(&run.worker_id)
        .execute(&mut **transaction)
        .await?;
        let updated = load_agent_team_worker_in_tx(transaction, &run.worker_id)
            .await?
            .ok_or(CoreError::NotFound)?;
        let mut outcome = Outcome::accepted(&params.thread_id);
        outcome.events = submitted.events;
        outcome.notices = submitted.notices;
        outcome.host_events = submitted.host_events;
        outcome.actions = submitted.actions;
        outcome.terminal_cleanup = submitted.terminal_cleanup;
        outcome.events.push((
            "agent_team_worker_updated",
            ServerEvent::AgentTeamWorkerUpdated {
                worker: Box::new(updated.clone()),
            },
        ));
        outcome.data = serde_json::to_value(updated)?;
        Ok(outcome)
    }

    /// Dispatch one committed Agent Team worker in `preparing`.
    pub(super) async fn dispatch_agent_team_worker_by_id(
        &self,
        worker_id: &str,
    ) -> Result<(), CoreError> {
        let Some(worker) = self.storage.get_agent_team_worker(worker_id).await? else {
            return Ok(());
        };
        self.dispatch_agent_team_worker(worker).await
    }

    async fn dispatch_agent_team_worker(
        &self,
        worker: AgentTeamWorkerSummary,
    ) -> Result<(), CoreError> {
        if worker.status != AgentTeamWorkerStatus::Preparing {
            return Ok(());
        }
        let Some(thread) = self.storage.get_thread(&worker.parent_thread_id).await? else {
            return Ok(());
        };
        let Some(parent_workspace) = self.storage.get_workspace(&thread.workspace_id).await? else {
            return Ok(());
        };
        let (worker, workspace) = self
            .prepare_agent_team_execution_workspace(worker, &thread, &parent_workspace)
            .await?;
        let records = self.storage.list_agent_team_agent_profiles().await?;
        let summaries = self.providers.summaries();
        let mut profile = worker
            .agent_id
            .as_deref()
            .and_then(|agent_id| {
                agent_team_agents::resolve_effective_agent(agent_id, &records, &summaries).or_else(
                    || agent_team_agents::load_legacy_agent_profile(agent_id, &records, &summaries),
                )
            })
            .unwrap_or_else(|| synthetic_agent_team_profile(&worker));
        profile.permission_policy = worker.permission_policy;
        let fresh_session = worker.provider_session_id.is_none();
        let base_effective_prompt = agent_team_agents::compose_effective_prompt_at_depth(
            &profile,
            &worker.task_packet,
            worker.isolation_mode,
            worker.depth,
        );
        let mut effective_prompt = if fresh_session {
            let worker_nonce = self
                .storage
                .ensure_agent_team_worker_nonce(&worker.worker_id)
                .await?;
            agent_team_agents::compose_effective_prompt_with_nonce_at_depth(
                &profile,
                &worker.task_packet,
                worker.isolation_mode,
                worker.depth,
                Some(&worker_nonce),
            )
        } else {
            base_effective_prompt.clone()
        };
        let mut prompt_without_nonce = base_effective_prompt;
        let mut cwd = PathBuf::from(&workspace.worktree_path);
        let mut review_context = None;
        if let Some(source_worker_id) = worker.task_packet.workspace_from_worker_id.as_deref() {
            let project_root = self
                .storage
                .get_project(&thread.project_id)
                .await?
                .map(|project| PathBuf::from(project.root_path))
                .unwrap_or_default();
            let source_worker = self.storage.get_agent_team_worker(source_worker_id).await?;
            let source_workspace = match source_worker.as_ref() {
                Some(worker) => self.storage.get_workspace(&worker.workspace_id).await?,
                None => None,
            };
            let mounted = self
                .ports
                .git
                .agent_team_review_mount_path(&project_root, source_worker_id)
                .ok()
                .filter(|path| path.is_dir())
                .or_else(|| {
                    source_workspace
                        .as_ref()
                        .map(|workspace| PathBuf::from(&workspace.worktree_path))
                        .filter(|path| path.is_dir())
                });
            if let Some(mount_path) = mounted {
                let base_ref = source_workspace
                    .as_ref()
                    .and_then(|workspace| workspace.base_branch.clone());
                let diff_stat = self
                    .ports
                    .git
                    .agent_team_worktree_diff_stat(&project_root, &mount_path, base_ref.as_deref())
                    .await
                    .unwrap_or_default();
                review_context = Some(format_review_workspace_context(
                    source_worker_id,
                    &mount_path,
                    &diff_stat,
                ));
                cwd = mount_path;
            }
        }
        if let Some(review_context) = review_context {
            effective_prompt.push_str("\n\n");
            effective_prompt.push_str(&review_context);
            prompt_without_nonce.push_str("\n\n");
            prompt_without_nonce.push_str(&review_context);
        }
        let mut user_text = prompt_without_nonce;
        let turns = self
            .storage
            .list_agent_team_worker_turns(&worker.worker_id)
            .await?;
        if let Some(turn) = turns.iter().rev().find(|turn| turn.ordinal > 1)
            && !turn.user_message.text.trim().is_empty()
        {
            user_text = turn.user_message.text.clone();
        }
        let resolved_attachments = if worker.task_packet.attachment_ids.is_empty() {
            Vec::new()
        } else {
            self.storage
                .resolve_attachments(&thread.thread_id, &worker.task_packet.attachment_ids)
                .await
                .unwrap_or_default()
        };
        let launch = AgentTeamWorkerLaunch {
            worker,
            effective_prompt,
            user_text,
            cwd,
            workspace_id: workspace.workspace_id,
            project_id: thread.project_id,
            resolved_attachments,
            agent_team_can_delegate: profile.can_delegate,
            agent_team_max_child_depth: profile.max_child_depth,
        };
        self.supervisor.dispatch_agent_team(launch).await
    }

    /// Resolve the checkout one child run executes in, creating its isolated worktree on demand.
    async fn prepare_agent_team_execution_workspace(
        &self,
        run: AgentTeamWorkerSummary,
        thread: &Thread,
        parent_workspace: &Workspace,
    ) -> Result<(AgentTeamWorkerSummary, Workspace), CoreError> {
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
                "UPDATE proj_agent_team_workers SET worktree_branch = ?, worktree_merge_state = 'pending' \
                 WHERE worker_id = ?",
            )
            .bind(&workspace.branch_name)
            .bind(&run.worker_id)
            .execute(&mut *transaction)
            .await?;
            let updated = load_agent_team_worker_in_tx(&mut transaction, &run.worker_id)
                .await?
                .ok_or(CoreError::NotFound)?;
            self.finalize(
                transaction,
                &run.parent_thread_id,
                &[(
                    "agent_team_worker_updated",
                    ServerEvent::AgentTeamWorkerUpdated {
                        worker: Box::new(updated.clone()),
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
                thread_id: crate::ports::agent_team_worktree_id(&run.worker_id),
                workspace_id: child_workspace_id.clone(),
            })
            .await;
        let checkout = match created {
            Ok(checkout) => checkout,
            Err(error) => {
                tracing::warn!(
                    worker_id = %run.worker_id,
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
            "UPDATE proj_agent_team_workers SET workspace_id = ?, worktree_branch = ?, \
             worktree_merge_state = 'pending' WHERE worker_id = ?",
        )
        .bind(&workspace.workspace_id)
        .bind(&workspace.branch_name)
        .bind(&run.worker_id)
        .execute(&mut *transaction)
        .await?;
        let updated = load_agent_team_worker_in_tx(&mut transaction, &run.worker_id)
            .await?
            .ok_or(CoreError::NotFound)?;
        self.finalize(
            transaction,
            &run.parent_thread_id,
            &[(
                "agent_team_worker_updated",
                ServerEvent::AgentTeamWorkerUpdated {
                    worker: Box::new(updated.clone()),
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
        run: &AgentTeamWorkerSummary,
        thread: &Thread,
        reason: &str,
    ) -> Result<AgentTeamWorkerSummary, CoreError> {
        let now = crate::now_ms();
        let mut transaction = self.storage.begin_write().await?;
        sqlx::query(
            "UPDATE proj_agent_team_workers SET isolation_mode = 'shared_write', workspace_id = ?, \
             worktree_branch = NULL, worktree_merge_state = 'none', merge_conflict_json = NULL \
             WHERE worker_id = ?",
        )
        .bind(&thread.workspace_id)
        .bind(&run.worker_id)
        .execute(&mut *transaction)
        .await?;
        let note = format!(
            "Worktree isolation unavailable for this project ({reason}); falling back to shared write."
        );
        let item = insert_agent_team_item_in_tx(
            &mut transaction,
            &run.worker_id,
            AgentTeamWorkerItemKind::SystemNote,
            &note,
            None,
            now,
        )
        .await?;
        let updated = load_agent_team_worker_in_tx(&mut transaction, &run.worker_id)
            .await?
            .ok_or(CoreError::NotFound)?;
        self.finalize(
            transaction,
            &run.parent_thread_id,
            &[
                (
                    "agent_team_worker_item_appended",
                    ServerEvent::AgentTeamWorkerItemAppended { item },
                ),
                (
                    "agent_team_worker_updated",
                    ServerEvent::AgentTeamWorkerUpdated {
                        worker: Box::new(updated.clone()),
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
        automatic: bool,
        reply: oneshot::Sender<Result<CommandResponse, CoreError>>,
    ) {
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
            Preflight::Complete(mut outcome) => {
                if outcome.status != CommandStatus::Accepted
                    && automatic
                    && let Some((code, message)) = outcome
                        .error
                        .as_ref()
                        .map(|error| (error.code, error.message.clone()))
                {
                    match load_agent_team_worker_in_tx(&mut transaction, &params.worker_id).await {
                        Ok(Some(worker)) => {
                            match self
                                .pause_playbook_after_deliver_merge_failure_in_tx(
                                    &mut transaction,
                                    &worker,
                                    code,
                                    &message,
                                    now,
                                )
                                .await
                            {
                                Ok(progression) => {
                                    outcome.events.extend(progression.events);
                                    outcome.actions.extend(progression.actions);
                                }
                                Err(error) => {
                                    tracing::warn!(
                                        %error,
                                        worker_id = %params.worker_id,
                                        "pausing playbook after rejected worktree merge failed"
                                    );
                                }
                            }
                        }
                        Ok(None) => {}
                        Err(error) => {
                            tracing::warn!(
                                %error,
                                worker_id = %params.worker_id,
                                "loading worker after rejected worktree merge failed"
                            );
                        }
                    }
                }
                let response = self
                    .commit_command_outcome(&command_id, transaction, *outcome, now)
                    .await;
                let _ = reply.send(response);
            }
            Preflight::External(mut plan) => {
                plan.automatic = automatic;
                if let Err(error) = transaction.rollback().await {
                    let _ = reply.send(Err(CoreError::Storage(error)));
                    return;
                }
                let keys = vec![
                    Self::project_operation_key(&plan.project_id),
                    Self::agent_team_merge_operation_key(&plan.run.worker_id),
                ];
                if !self.reserve_operation(&command_id, &keys) {
                    let message =
                        "a workspace operation is already running for this project".to_owned();
                    let response = self
                        .reject_command(
                            &command_id,
                            &plan.thread.thread_id,
                            ErrorCode::InvalidState,
                            message.clone(),
                            now,
                        )
                        .await;
                    if automatic
                        && let Err(error) = self
                            .pause_playbook_after_deliver_merge_failure(
                                &plan.run.worker_id,
                                ErrorCode::InvalidState,
                                &message,
                            )
                            .await
                    {
                        tracing::warn!(
                            %error,
                            worker_id = %plan.run.worker_id,
                            "pausing playbook after merge reservation rejection failed"
                        );
                    }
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
        if self.reservation_held(&Self::agent_team_merge_operation_key(&params.worker_id)) {
            return Ok(Preflight::complete(Outcome::rejected_with(
                &params.thread_id,
                ErrorCode::InvalidState,
                "agent_team worktree merge in progress",
            )));
        }
        let Some(mut run) = load_agent_team_worker_in_tx(transaction, &params.worker_id).await?
        else {
            return Ok(Preflight::complete(Outcome::rejected_with(
                &params.thread_id,
                ErrorCode::NotFound,
                format!("agent_team run `{}` not found", params.worker_id),
            )));
        };
        if run.parent_thread_id != params.thread_id
            || !agent_team_worker_in_caller_scope(&run, caller_run_id)
        {
            return Ok(Preflight::complete(Outcome::rejected_with(
                &params.thread_id,
                ErrorCode::NotFound,
                format!("agent_team run `{}` not found", params.worker_id),
            )));
        }
        if run.isolation_mode != AgentTeamIsolationMode::IsolatedWorktree {
            return Ok(Preflight::complete(Outcome::rejected_with(
                &params.thread_id,
                ErrorCode::InvalidState,
                "only an isolated worktree agent_team run can be merged",
            )));
        }
        if run.status != AgentTeamWorkerStatus::Completed {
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
            sqlx::query(
                "UPDATE proj_agent_team_workers SET worktree_branch = ? WHERE worker_id = ?",
            )
            .bind(&branch_name)
            .bind(&run.worker_id)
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
            automatic: false,
            now,
        }))
    }

    pub(super) async fn finish_agent_team_worktree_merge(
        &self,
        command_id: String,
        plan: AgentTeamWorktreeMergePlan,
        result: AgentTeamWorktreeMergeExecution,
    ) -> Result<CommandResponse, CoreError> {
        // The external merge already finished, so the merge reservation must not block the
        // automatic conflict follow-up planned inside this transaction.
        self.release_operation(&command_id);
        let mut transaction = self.storage.begin_write().await?;
        let worker_id = plan.run.worker_id.clone();
        let Some(current) = load_agent_team_worker_in_tx(&mut transaction, &worker_id).await?
        else {
            let message = format!("agent_team run `{worker_id}` no longer exists");
            let mut outcome = Outcome::rejected_with(
                &plan.thread.thread_id,
                ErrorCode::NotFound,
                message.clone(),
            );
            if plan.automatic {
                let progression = Box::pin(self.pause_playbook_after_deliver_merge_failure_in_tx(
                    &mut transaction,
                    &plan.run,
                    ErrorCode::NotFound,
                    &message,
                    plan.now,
                ))
                .await?;
                outcome.events.extend(progression.events);
                outcome.actions.extend(progression.actions);
            }
            return self
                .commit_command_outcome(&command_id, transaction, outcome, plan.now)
                .await;
        };
        let still_mergeable = current.status == AgentTeamWorkerStatus::Completed
            && current.isolation_mode == AgentTeamIsolationMode::IsolatedWorktree
            && !matches!(
                current.worktree_merge_state,
                AgentTeamWorktreeMergeState::Merged | AgentTeamWorktreeMergeState::Discarded
            );
        if !still_mergeable {
            let message =
                format!("agent_team run `{worker_id}` is no longer in a mergeable completed state");
            let mut outcome = Outcome::rejected_with(
                &plan.thread.thread_id,
                ErrorCode::InvalidState,
                message.clone(),
            );
            if plan.automatic {
                let progression = Box::pin(self.pause_playbook_after_deliver_merge_failure_in_tx(
                    &mut transaction,
                    &current,
                    ErrorCode::InvalidState,
                    &message,
                    plan.now,
                ))
                .await?;
                outcome.events.extend(progression.events);
                outcome.actions.extend(progression.actions);
            }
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
                if plan.automatic {
                    let progression =
                        Box::pin(self.pause_playbook_after_deliver_merge_failure_in_tx(
                            &mut transaction,
                            &current,
                            error.code,
                            &error.message,
                            plan.now,
                        ))
                        .await?;
                    let mut outcome =
                        Outcome::rejected_with(&plan.thread.thread_id, error.code, error.message);
                    outcome.events.extend(progression.events);
                    outcome.actions.extend(progression.actions);
                    outcome
                } else {
                    Outcome::rejected_with(&plan.thread.thread_id, error.code, error.message)
                }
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
                        worker_id = %worker_id,
                        %error,
                        "cleaning a merged Agent Team worktree failed"
                    );
                }
                sqlx::query(
                    "UPDATE proj_agent_team_workers SET worktree_merge_state = 'merged', \
                     merge_conflict_json = NULL WHERE worker_id = ?",
                )
                .bind(&worker_id)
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
                let updated = load_agent_team_worker_in_tx(&mut transaction, &worker_id)
                    .await?
                    .ok_or(CoreError::NotFound)?;
                let progression = Box::pin(self.advance_playbook_after_worktree_merge_in_tx(
                    &mut transaction,
                    &updated,
                    true,
                    plan.now,
                ))
                .await?;
                let mut outcome = Outcome::accepted(&plan.thread.thread_id);
                outcome.events.extend(progression.events);
                outcome.actions.extend(progression.actions);
                outcome.events.push((
                    "agent_team_worker_updated",
                    ServerEvent::AgentTeamWorkerUpdated {
                        worker: Box::new(updated.clone()),
                    },
                ));
                outcome.data = serde_json::to_value(AgentTeamWorktreeMergeResult {
                    worker: updated,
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
                    "UPDATE proj_agent_team_workers SET worktree_merge_state = 'conflict', \
                     merge_conflict_json = ? WHERE worker_id = ?",
                )
                .bind(serde_json::to_string(&conflict)?)
                .bind(&worker_id)
                .execute(&mut *transaction)
                .await?;
                let updated = load_agent_team_worker_in_tx(&mut transaction, &worker_id)
                    .await?
                    .ok_or(CoreError::NotFound)?;
                let progression = Box::pin(self.advance_playbook_after_worktree_merge_in_tx(
                    &mut transaction,
                    &updated,
                    false,
                    plan.now,
                ))
                .await?;
                let mut outcome = Outcome::accepted(&plan.thread.thread_id);
                outcome.events.extend(progression.events);
                outcome.actions.extend(progression.actions);
                outcome.events.push((
                    "agent_team_worker_updated",
                    ServerEvent::AgentTeamWorkerUpdated {
                        worker: Box::new(updated.clone()),
                    },
                ));
                outcome.data = serde_json::to_value(AgentTeamWorktreeMergeResult {
                    worker: updated,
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
        if self.reservation_held(&Self::agent_team_merge_operation_key(&params.worker_id)) {
            return Err(CoreError::InvalidRequest(
                "agent_team worktree merge in progress".to_owned(),
            ));
        }
        let Some(run) = load_agent_team_worker_in_tx(transaction, &params.worker_id).await? else {
            return Ok(Preflight::complete(Outcome::rejected_with(
                &params.thread_id,
                ErrorCode::NotFound,
                format!("agent_team run `{}` not found", params.worker_id),
            )));
        };
        if run.parent_thread_id != params.thread_id
            || !agent_team_worker_in_caller_scope(&run, caller_run_id)
        {
            return Ok(Preflight::complete(Outcome::rejected_with(
                &params.thread_id,
                ErrorCode::NotFound,
                format!("agent_team run `{}` not found", params.worker_id),
            )));
        }
        if run.isolation_mode != AgentTeamIsolationMode::IsolatedWorktree {
            return Ok(Preflight::complete(Outcome::rejected_with(
                &params.thread_id,
                ErrorCode::InvalidState,
                "only an isolated worktree agent_team run can be discarded",
            )));
        }
        if !agent_team_worker_is_terminal(run.status) {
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
        let worker_id = plan.run.worker_id.clone();
        let outcome = match result {
            Err(error) => Outcome::rejected_with(&plan.parent_thread_id, error.code, error.message),
            Ok(()) => {
                sqlx::query(
                    "UPDATE proj_agent_team_workers SET worktree_merge_state = 'discarded', \
                     merge_conflict_json = NULL WHERE worker_id = ?",
                )
                .bind(&worker_id)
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
                let updated = load_agent_team_worker_in_tx(&mut transaction, &worker_id)
                    .await?
                    .ok_or(CoreError::NotFound)?;
                let mut outcome = Outcome::accepted(&plan.parent_thread_id);
                outcome.events.push((
                    "agent_team_worker_updated",
                    ServerEvent::AgentTeamWorkerUpdated {
                        worker: Box::new(updated.clone()),
                    },
                ));
                outcome.data = serde_json::to_value(updated)?;
                outcome
            }
        };
        self.commit_command_outcome(&command_id, transaction, outcome, plan.now)
            .await
    }

    /// Promote queued Agent Team child workers of every unarchived thread at startup.
    pub(super) async fn schedule_queued_agent_team_workers(&self) -> Result<usize, CoreError> {
        let thread_ids: Vec<String> = sqlx::query_scalar(
            "SELECT DISTINCT t.thread_id FROM proj_threads t \
             JOIN proj_agent_team_workers r ON r.parent_thread_id = t.thread_id \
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

    /// Promote queued Agent Team child workers of a thread while a concurrency slot is free.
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
            let policy = load_global_agent_team_policy_in_tx(&mut transaction).await?;
            let max_concurrency = policy.max_concurrency.max(1) as usize;
            let active =
                list_agent_team_workers_by_status_in_tx(&mut transaction, parent_thread_id).await?;
            if active.len() >= max_concurrency {
                transaction.rollback().await?;
                return Ok(());
            }
            let queued =
                list_queued_agent_team_workers_in_tx(&mut transaction, parent_thread_id).await?;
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
                    "UPDATE proj_agent_team_workers SET status = 'preparing', \
                     isolation_mode = 'isolated_worktree', worktree_merge_state = 'pending' \
                     WHERE worker_id = ? AND status = 'queued'",
                )
                .bind(&next.worker_id)
                .execute(&mut *transaction)
                .await?
            } else {
                sqlx::query(
                    "UPDATE proj_agent_team_workers SET status = 'preparing' \
                     WHERE worker_id = ? AND status = 'queued'",
                )
                .bind(&next.worker_id)
                .execute(&mut *transaction)
                .await?
            };
            if claimed.rows_affected() == 0 {
                transaction.rollback().await?;
                continue;
            }
            next.status = AgentTeamWorkerStatus::Preparing;
            if upgrade_isolation {
                next.isolation_mode = AgentTeamIsolationMode::IsolatedWorktree;
                next.worktree_merge_state = AgentTeamWorktreeMergeState::Pending;
            }
            let mut turn_events: Vec<(&'static str, ServerEvent)> = vec![(
                "agent_team_worker_updated",
                ServerEvent::AgentTeamWorkerUpdated {
                    worker: Box::new(next.clone()),
                },
            )];
            if let Some(mut turn) =
                active_worker_turn_in_tx(&mut transaction, &next.worker_id).await?
                && (turn.status == TurnStatus::Queued || turn.status == TurnStatus::Preparing)
            {
                turn.status = TurnStatus::Preparing;
                crate::storage::agent_team::write_agent_team_worker_turn_on(
                    &mut transaction,
                    &turn,
                    true,
                )
                .await?;
                turn_events.push((
                    "agent_team_worker_turn_updated",
                    ServerEvent::AgentTeamWorkerTurnUpdated { turn },
                ));
            }
            self.finalize(transaction, parent_thread_id, &turn_events, None, now)
                .await?;
            self.dispatch_agent_team_worker(next).await?;
        }
    }

    async fn active_worker_turn_state(
        &self,
        worker: &AgentTeamWorkerSummary,
    ) -> Result<ActiveWorkerTurn, CoreError> {
        if let Some(state) = self
            .worker_turn_states
            .lock_or_recover()
            .get(&worker.worker_id)
            .cloned()
        {
            return Ok(state);
        }
        let turns = self
            .storage
            .list_agent_team_worker_turns(&worker.worker_id)
            .await?;
        let turn = match turns
            .iter()
            .rev()
            .find(|turn| !turn_status_is_terminal(turn.status))
            .cloned()
        {
            Some(turn) => turn,
            None => {
                let now = crate::now_ms();
                let ordinal = turns
                    .last()
                    .map(|turn| turn.ordinal.saturating_add(1))
                    .unwrap_or(1);
                let turn = AgentTeamWorkerTurn {
                    turn_id: uuid::Uuid::now_v7().to_string(),
                    worker_id: worker.worker_id.clone(),
                    ordinal,
                    status: updated_status_to_turn_status(worker.status),
                    user_message: UserMessage {
                        text: worker.task_packet.goal.clone(),
                        attachments: worker.task_packet.attachment_ids.clone(),
                    },
                    created_at: now,
                    ..AgentTeamWorkerTurn::default()
                };
                self.storage.upsert_agent_team_worker_turn(&turn).await?
            }
        };
        let state = ActiveWorkerTurn::from_persisted(turn, worker.last_sequence);
        self.worker_turn_states
            .lock_or_recover()
            .insert(worker.worker_id.clone(), state.clone());
        Ok(state)
    }

    fn store_active_worker_turn_state(&self, state: ActiveWorkerTurn) {
        self.worker_turn_states
            .lock_or_recover()
            .insert(state.turn.worker_id.clone(), state);
    }

    fn remove_active_worker_turn_state(&self, worker_id: &str) {
        self.worker_turn_states.lock_or_recover().remove(worker_id);
    }

    fn broadcast_worker_transient(&self, thread_id: &str, event: ServerEvent) {
        self.bus.broadcast(EventEnvelope {
            seq: 0,
            stream_id: crate::runtime::event_bus::thread_stream_id(thread_id),
            event,
            hook_event_id: None,
        });
    }

    async fn persist_worker_turn_transition(
        &self,
        thread_id: &str,
        state: &mut ActiveWorkerTurn,
        status: TurnStatus,
        now: i64,
        delta: Option<AgentTeamWorkerTurnDelta>,
    ) -> Result<AgentTeamWorkerTurn, CoreError> {
        state.buffer.apply_to_turn(&mut state.turn, status, now);
        if state.turn.started_at.is_none() {
            state.turn.started_at = Some(now);
        }
        let persisted = self
            .storage
            .upsert_agent_team_worker_turn(&state.turn)
            .await?;
        state.turn = persisted.clone();
        if let Some(delta) = delta {
            self.broadcast_worker_transient(
                thread_id,
                ServerEvent::AgentTeamWorkerTurnDelta {
                    delta: Box::new(delta),
                },
            );
        }
        let transaction = self.storage.begin_write().await?;
        self.finalize(
            transaction,
            thread_id,
            &[(
                "agent_team_worker_turn_updated",
                ServerEvent::AgentTeamWorkerTurnUpdated {
                    turn: persisted.clone(),
                },
            )],
            None,
            now,
        )
        .await?;
        Ok(persisted)
    }

    async fn agent_team_turn_started(
        &self,
        worker: AgentTeamWorkerSummary,
        provider_session_id: Option<String>,
        now: i64,
    ) -> Result<(), CoreError> {
        let mut state = self.active_worker_turn_state(&worker).await?;
        state.buffer.apply_to_turn(
            &mut state.turn,
            braid_protocol::domain::TurnStatus::Running,
            now,
        );
        state.turn.status = braid_protocol::domain::TurnStatus::Running;
        state.turn.started_at = Some(now);
        let persisted_turn = self
            .storage
            .upsert_agent_team_worker_turn(&state.turn)
            .await?;
        state.turn = persisted_turn.clone();
        self.store_active_worker_turn_state(state);
        let mut transaction = self.storage.begin_write().await?;
        let Some(mut current) =
            load_agent_team_worker_in_tx(&mut transaction, &worker.worker_id).await?
        else {
            return Ok(());
        };
        if agent_team_worker_is_terminal(current.status) {
            return Ok(());
        }
        current.status = AgentTeamWorkerStatus::Running;
        if let Some(session_id) = provider_session_id {
            current.provider_session_id = Some(session_id);
        }
        if current.started_at.is_none() {
            current.started_at = Some(now);
        }
        save_agent_team_worker_in_tx(&mut transaction, &current).await?;
        self.finalize(
            transaction,
            &worker.parent_thread_id,
            &[
                (
                    "agent_team_worker_updated",
                    ServerEvent::AgentTeamWorkerUpdated {
                        worker: Box::new(current.clone()),
                    },
                ),
                (
                    "agent_team_worker_turn_updated",
                    ServerEvent::AgentTeamWorkerTurnUpdated {
                        turn: persisted_turn,
                    },
                ),
            ],
            None,
            now,
        )
        .await
    }

    async fn agent_team_approval_requested(
        &self,
        worker: AgentTeamWorkerSummary,
        subagent_id: Option<String>,
        request_id: String,
        kind: ApprovalKind,
        request: ApprovalRequest,
        now: i64,
    ) -> Result<(), CoreError> {
        let mut state = self.active_worker_turn_state(&worker).await?;
        let worker_turn_id = state.turn.turn_id.clone();
        if let Some((reason, detail)) =
            agent_team_guardrail_violation(worker.permission_policy, kind, &request)
        {
            let mut transaction = self.storage.begin_write().await?;
            let Some(current) =
                load_agent_team_worker_in_tx(&mut transaction, &worker.worker_id).await?
            else {
                return Ok(());
            };
            if agent_team_worker_is_terminal(current.status) {
                return Ok(());
            }
            let text = format!("Blocked by read-only guardrail: {detail}");
            let item = insert_agent_team_item_in_tx(
                &mut transaction,
                &worker.worker_id,
                AgentTeamWorkerItemKind::GuardrailBlocked,
                &text,
                request.tool_name.as_deref(),
                now,
            )
            .await?;
            let updated = load_agent_team_worker_in_tx(&mut transaction, &worker.worker_id)
                .await?
                .ok_or(CoreError::NotFound)?;
            self.finalize(
                transaction,
                &worker.parent_thread_id,
                &[
                    (
                        "agent_team_worker_item_appended",
                        ServerEvent::AgentTeamWorkerItemAppended { item },
                    ),
                    (
                        "agent_team_guardrail_blocked",
                        ServerEvent::AgentTeamGuardrailBlocked {
                            worker_id: worker.worker_id.clone(),
                            reason,
                            detail,
                        },
                    ),
                    (
                        "agent_team_worker_updated",
                        ServerEvent::AgentTeamWorkerUpdated {
                            worker: Box::new(updated.clone()),
                        },
                    ),
                ],
                None,
                now,
            )
            .await?;
            self.supervisor.respond_agent_team_approval(
                &worker.worker_id,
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
        let approval_id = format!("{}:{request_id}", worker.worker_id);
        let approval = Approval {
            approval_id: approval_id.clone(),
            thread_id: worker.parent_thread_id.clone(),
            turn_id: worker
                .parent_turn_id
                .clone()
                .unwrap_or_else(|| worker.worker_id.clone()),
            subagent_id: subagent_id.clone(),
            agent_team_worker_id: Some(worker.worker_id.clone()),
            kind,
            status: ApprovalStatus::Pending,
            request: request.clone(),
            decision: None,
            resolved_by_client: None,
            created_at: now,
            resolved_at: None,
        };
        state.buffer.apply_to_turn(
            &mut state.turn,
            braid_protocol::domain::TurnStatus::WaitingApproval,
            now,
        );
        let persisted_turn = self
            .storage
            .upsert_agent_team_worker_turn(&state.turn)
            .await?;
        state.turn = persisted_turn.clone();
        self.store_active_worker_turn_state(state);
        let mut transaction = self.storage.begin_write().await?;
        let Some(mut current) =
            load_agent_team_worker_in_tx(&mut transaction, &worker.worker_id).await?
        else {
            return Ok(());
        };
        if agent_team_worker_is_terminal(current.status) {
            return Ok(());
        }
        if let Some(subagent_id) = subagent_id.as_deref()
            && crate::storage::Storage::get_subagent_in_tx(&mut transaction, subagent_id)
                .await?
                .is_none()
        {
            let placeholder = braid_protocol::domain::SubagentRun {
                subagent_id: subagent_id.to_owned(),
                thread_id: worker.parent_thread_id.clone(),
                parent_turn_id: Some(
                    worker
                        .parent_turn_id
                        .clone()
                        .unwrap_or_else(|| worker.worker_id.clone()),
                ),
                parent_tool_call_id: None,
                provider: worker.provider.clone(),
                model: worker.model.clone(),
                title: "Agent Worker child".to_owned(),
                prompt: String::new(),
                status: braid_protocol::domain::SubagentStatus::Running,
                progress: None,
                result_preview: None,
                error_code: None,
                started_at: now,
                finished_at: None,
                capabilities: braid_protocol::domain::SubagentCapabilities::default(),
                item_count: 0,
                last_sequence: 0,
                changed_files: Vec::new(),
                browser_session_id: None,
                browser_run_id: None,
                isolated_browser_only: false,
            };
            crate::storage::Storage::insert_subagent_run_in_tx(&mut transaction, &placeholder)
                .await?;
        }
        sqlx::query(
            "INSERT INTO proj_approvals \
             (approval_id, thread_id, turn_id, subagent_id, agent_team_worker_id, worker_turn_id, \
              kind, status, request_json, created_at) \
             VALUES (?, ?, ?, ?, ?, ?, ?, 'pending', ?, ?)",
        )
        .bind(&approval_id)
        .bind(&approval.thread_id)
        .bind(&approval.turn_id)
        .bind(subagent_id.as_deref())
        .bind(approval.agent_team_worker_id.as_deref())
        .bind(&worker_turn_id)
        .bind(kind.as_str())
        .bind(serde_json::to_string(&request)?)
        .bind(now)
        .execute(&mut *transaction)
        .await?;
        current.status = AgentTeamWorkerStatus::WaitingApproval;
        save_agent_team_worker_in_tx(&mut transaction, &current).await?;
        self.finalize(
            transaction,
            &worker.parent_thread_id,
            &[
                (
                    "approval_requested",
                    ServerEvent::ApprovalRequested {
                        approval: approval.clone(),
                    },
                ),
                (
                    "agent_team_worker_updated",
                    ServerEvent::AgentTeamWorkerUpdated {
                        worker: Box::new(current.clone()),
                    },
                ),
                (
                    "agent_team_worker_turn_updated",
                    ServerEvent::AgentTeamWorkerTurnUpdated {
                        turn: persisted_turn,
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

    /// Plan the automatic lead feedback turn for a finished root Agent Team worker.
    async fn plan_agent_team_auto_feedback_in_tx(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        worker: &AgentTeamWorkerSummary,
        now: i64,
    ) -> Result<PlannedAgentTeamFeedback, CoreError> {
        if worker.parent_worker_id.is_some()
            || !worker.auto_feedback
            || worker.summarized_to_lead
            || worker.consumed_by_wait
        {
            return Ok(PlannedAgentTeamFeedback::default());
        }
        let policy = load_global_agent_team_policy_in_tx(transaction).await?;
        if !policy.auto_feedback_to_lead {
            return Ok(PlannedAgentTeamFeedback::default());
        }
        let Some(thread) = load_thread(transaction, &worker.parent_thread_id).await? else {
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
        let wake_key = format!("agent-team-feedback:{}", worker.worker_id);
        let duplicate: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM proj_turns WHERE wake_key = ?")
                .bind(&wake_key)
                .fetch_one(&mut **transaction)
                .await?;
        if duplicate > 0 {
            sqlx::query(
                "UPDATE proj_agent_team_workers SET summarized_to_lead = 1 WHERE worker_id = ?",
            )
            .bind(&worker.worker_id)
            .execute(&mut **transaction)
            .await?;
            return Ok(PlannedAgentTeamFeedback {
                marked_summarized: true,
                events: Vec::new(),
                dispatch: None,
            });
        }
        let handoff_brief = super::support::take_orchestrator_handoff_brief_in_tx(
            transaction,
            &worker.parent_thread_id,
        )
        .await?;
        let mut message_text = agent_team_feedback_message(worker, thread.team_mode);
        if let Some(brief) = handoff_brief {
            message_text = format!("{brief}\n\n{message_text}");
        }
        let message = UserMessage {
            text: message_text,
            attachments: Vec::new(),
        };
        let turns = list_turns(transaction, &worker.parent_thread_id).await?;
        let active = active_turn(&turns, |turn_id| self.supervisor.is_active(turn_id));
        let ordinal = turns.iter().map(|turn| turn.ordinal).max().unwrap_or(0) + 1;
        let mut events: Vec<(&'static str, ServerEvent)> = Vec::new();
        let dispatch;
        if active.is_some() || thread.queue_held {
            let queue_position = next_queue_position(transaction, &worker.parent_thread_id).await?;
            let mut turn = build_turn(
                &worker.parent_thread_id,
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
            turn.wake_source = Some(braid_protocol::domain::DirectedWakeSource::AgentTeamFeedback);
            turn.wake_of_turn_id = worker.parent_turn_id.clone();
            insert_turn(transaction, &turn).await?;
            sqlx::query(
                "UPDATE proj_turns SET wake_key = ?, wake_source = 'agent_team_feedback' \
                 WHERE turn_id = ?",
            )
            .bind(&wake_key)
            .bind(&turn.turn_id)
            .execute(&mut **transaction)
            .await?;
            sqlx::query(
                "UPDATE proj_agent_team_workers SET summarized_to_lead = 1 WHERE worker_id = ?",
            )
            .bind(&worker.worker_id)
            .execute(&mut **transaction)
            .await?;
            let thread_after = load_thread(transaction, &worker.parent_thread_id)
                .await?
                .ok_or(CoreError::NotFound)?;
            let queued_turn_ids = queued_ids(transaction, &worker.parent_thread_id).await?;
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
                    thread_id: worker.parent_thread_id.clone(),
                    queue_held: thread_after.queue_held,
                    queued_turn_ids,
                },
            ));
            dispatch = None;
        } else {
            let mut turn = build_turn(
                &worker.parent_thread_id,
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
            turn.wake_source = Some(braid_protocol::domain::DirectedWakeSource::AgentTeamFeedback);
            turn.wake_of_turn_id = worker.parent_turn_id.clone();
            insert_turn(transaction, &turn).await?;
            sqlx::query(
                "UPDATE proj_turns SET wake_key = ?, wake_source = 'agent_team_feedback' \
                 WHERE turn_id = ?",
            )
            .bind(&wake_key)
            .bind(&turn.turn_id)
            .execute(&mut **transaction)
            .await?;
            sqlx::query(
                "UPDATE proj_agent_team_workers SET summarized_to_lead = 1 WHERE worker_id = ?",
            )
            .bind(&worker.worker_id)
            .execute(&mut **transaction)
            .await?;
            sqlx::query(
                "UPDATE proj_threads SET status = 'preparing', completed_at = NULL, updated_at = ? \
                 WHERE thread_id = ?",
            )
            .bind(now)
            .bind(&worker.parent_thread_id)
            .execute(&mut **transaction)
            .await?;
            let thread_after = load_thread(transaction, &worker.parent_thread_id)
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

    async fn plan_agent_team_decision_wake_in_tx(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        worker: &AgentTeamWorkerSummary,
        decision: &AgentTeamWorkerDecision,
        now: i64,
    ) -> Result<PlannedAgentTeamDecisionWake, CoreError> {
        if worker.parent_worker_id.is_some() {
            return Ok(PlannedAgentTeamDecisionWake::default());
        }
        let Some(thread) = load_thread(transaction, &worker.parent_thread_id).await? else {
            return Ok(PlannedAgentTeamDecisionWake::default());
        };
        if thread.archived_at.is_some() {
            return Ok(PlannedAgentTeamDecisionWake::default());
        }
        let workspace = load_workspace(transaction, &thread.workspace_id).await?;
        if !workspace
            .as_ref()
            .is_some_and(|workspace| workspace.status == WorkspaceStatus::Active)
        {
            return Ok(PlannedAgentTeamDecisionWake::default());
        }
        let wake_key = format!("agent-team-decision:{}", decision.decision_id);
        let duplicate: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM proj_turns WHERE wake_key = ?")
                .bind(&wake_key)
                .fetch_one(&mut **transaction)
                .await?;
        if duplicate > 0 {
            return Ok(PlannedAgentTeamDecisionWake::default());
        }
        let handoff_brief = super::support::take_orchestrator_handoff_brief_in_tx(
            transaction,
            &worker.parent_thread_id,
        )
        .await?;
        let mut message_text = agent_team_decision_message(worker, decision, thread.team_mode);
        if let Some(brief) = handoff_brief {
            message_text = format!("{brief}\n\n{message_text}");
        }
        let message = UserMessage {
            text: message_text,
            attachments: Vec::new(),
        };
        let turns = list_turns(transaction, &worker.parent_thread_id).await?;
        let active = active_turn(&turns, |turn_id| self.supervisor.is_active(turn_id));
        let ordinal = turns.iter().map(|turn| turn.ordinal).max().unwrap_or(0) + 1;
        let mut events: Vec<(&'static str, ServerEvent)> = Vec::new();
        let dispatch;
        if active.is_some() || thread.queue_held {
            let queue_position = next_queue_position(transaction, &worker.parent_thread_id).await?;
            let mut turn = build_turn(
                &worker.parent_thread_id,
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
            turn.wake_source = Some(braid_protocol::domain::DirectedWakeSource::AgentTeamDecision);
            turn.wake_of_turn_id = worker.parent_turn_id.clone();
            insert_turn(transaction, &turn).await?;
            sqlx::query(
                "UPDATE proj_turns SET wake_key = ?, wake_source = 'agent_team_decision' \
                 WHERE turn_id = ?",
            )
            .bind(&wake_key)
            .bind(&turn.turn_id)
            .execute(&mut **transaction)
            .await?;
            let thread_after = load_thread(transaction, &worker.parent_thread_id)
                .await?
                .ok_or(CoreError::NotFound)?;
            let queued_turn_ids = queued_ids(transaction, &worker.parent_thread_id).await?;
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
                    thread_id: worker.parent_thread_id.clone(),
                    queue_held: thread_after.queue_held,
                    queued_turn_ids,
                },
            ));
            dispatch = None;
        } else {
            let mut turn = build_turn(
                &worker.parent_thread_id,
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
            turn.wake_source = Some(braid_protocol::domain::DirectedWakeSource::AgentTeamDecision);
            turn.wake_of_turn_id = worker.parent_turn_id.clone();
            insert_turn(transaction, &turn).await?;
            sqlx::query(
                "UPDATE proj_turns SET wake_key = ?, wake_source = 'agent_team_decision' \
                 WHERE turn_id = ?",
            )
            .bind(&wake_key)
            .bind(&turn.turn_id)
            .execute(&mut **transaction)
            .await?;
            sqlx::query(
                "UPDATE proj_threads SET status = 'preparing', completed_at = NULL, updated_at = ? \
                 WHERE thread_id = ?",
            )
            .bind(now)
            .bind(&worker.parent_thread_id)
            .execute(&mut **transaction)
            .await?;
            let thread_after = load_thread(transaction, &worker.parent_thread_id)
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
        Ok(PlannedAgentTeamDecisionWake { events, dispatch })
    }

    async fn agent_team_turn_waiting_decision(
        &self,
        worker: AgentTeamWorkerSummary,
        mut state: ActiveWorkerTurn,
        pending_decisions: Vec<AgentTeamWorkerDecision>,
        usage: Option<braid_protocol::domain::TurnUsage>,
        now: i64,
    ) -> Result<(), CoreError> {
        let mut transaction = self.storage.begin_write().await?;
        let Some(mut current) =
            load_agent_team_worker_in_tx(&mut transaction, &worker.worker_id).await?
        else {
            return Ok(());
        };
        if agent_team_worker_is_terminal(current.status) {
            return Ok(());
        }
        let persisted_turn = crate::storage::agent_team::write_agent_team_worker_turn_on(
            &mut transaction,
            &state.turn,
            true,
        )
        .await?;
        let summary = state
            .turn
            .assistant_message
            .as_deref()
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(str::to_owned);
        let total_usage = add_turn_usage(current.total_usage.clone(), usage.clone());
        current.status = AgentTeamWorkerStatus::WaitingDecision;
        current.finished_at = Some(now);
        current.result_summary = summary;
        current.reported_verdict = None;
        current.verdict = None;
        current.error_code = None;
        current.error_message = None;
        current.usage = usage.clone();
        current.total_usage = total_usage;
        save_agent_team_worker_in_tx(&mut transaction, &current).await?;

        let mut item_events: Vec<ServerEvent> = Vec::new();
        for item in &state.buffer.items {
            let (kind, text, tool_name) = match item.kind {
                TurnItemKind::AssistantText => (
                    AgentTeamWorkerItemKind::AssistantText,
                    item.text.clone().unwrap_or_default(),
                    None,
                ),
                TurnItemKind::Reasoning => (
                    AgentTeamWorkerItemKind::Reasoning,
                    item.text.clone().unwrap_or_default(),
                    None,
                ),
                TurnItemKind::ToolCall => {
                    let tool = item.tool_call_id.as_deref().and_then(|id| {
                        state
                            .buffer
                            .tool_calls
                            .iter()
                            .find(|tool| tool.tool_call_id == id)
                    });
                    let text = tool
                        .and_then(|tool| tool.output_preview.clone())
                        .or_else(|| tool.map(|tool| tool.name.clone()))
                        .unwrap_or_default();
                    (
                        AgentTeamWorkerItemKind::ToolCall,
                        text,
                        tool.map(|tool| tool.name.clone()),
                    )
                }
                _ => continue,
            };
            if text.trim().is_empty() {
                continue;
            }
            let item = insert_agent_team_item_in_tx(
                &mut transaction,
                &worker.worker_id,
                kind,
                &text,
                tool_name.as_deref(),
                now,
            )
            .await?;
            item_events.push(ServerEvent::AgentTeamWorkerItemAppended { item });
        }

        let approvals =
            cancel_agent_team_pending_approvals_in_tx(&mut transaction, &worker.worker_id, now)
                .await?;
        let updated = load_agent_team_worker_in_tx(&mut transaction, &worker.worker_id)
            .await?
            .ok_or(CoreError::NotFound)?;
        let latest_decision = pending_decisions
            .into_iter()
            .last()
            .ok_or(CoreError::Internal(
                "waiting decision path requires a pending decision".to_owned(),
            ))?;
        let planned = Box::pin(self.plan_agent_team_decision_wake_in_tx(
            &mut transaction,
            &updated,
            &latest_decision,
            now,
        ))
        .await?;
        let terminal_delta = state
            .buffer
            .status_delta(braid_protocol::domain::TurnStatus::Completed);
        let mut events: Vec<(&'static str, ServerEvent)> = vec![
            (
                "agent_team_worker_updated",
                ServerEvent::AgentTeamWorkerUpdated {
                    worker: Box::new(updated.clone()),
                },
            ),
            (
                "agent_team_worker_turn_updated",
                ServerEvent::AgentTeamWorkerTurnUpdated {
                    turn: persisted_turn,
                },
            ),
        ];
        for event in item_events {
            if let ServerEvent::AgentTeamWorkerItemAppended { .. } = event {
                events.push(("agent_team_worker_item_appended", event));
            }
        }
        for approval in &approvals {
            events.push((
                "approval_resolved",
                ServerEvent::ApprovalResolved {
                    approval: approval.clone(),
                },
            ));
        }
        events.extend(planned.events);
        self.broadcast_worker_transient(
            &worker.parent_thread_id,
            ServerEvent::AgentTeamWorkerTurnDelta {
                delta: Box::new(terminal_delta),
            },
        );
        self.finalize(transaction, &worker.parent_thread_id, &events, None, now)
            .await?;
        self.remove_active_worker_turn_state(&worker.worker_id);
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
        self.release_agent_team_approval_waiters(&worker.parent_thread_id, &approvals)
            .await;
        self.schedule_agent_team_queue(&worker.parent_thread_id)
            .await?;
        Ok(())
    }

    async fn agent_team_turn_completed(
        &self,
        worker: AgentTeamWorkerSummary,
        usage: Option<braid_protocol::domain::TurnUsage>,
        now: i64,
    ) -> Result<(), CoreError> {
        let mut state = self.active_worker_turn_state(&worker).await?;
        state.buffer.apply_to_turn(
            &mut state.turn,
            braid_protocol::domain::TurnStatus::Completed,
            now,
        );
        state.turn.status = braid_protocol::domain::TurnStatus::Completed;
        state.turn.usage = usage.clone();
        state.turn.finished_at = Some(now);
        let assistant_text = state
            .turn
            .assistant_message
            .clone()
            .or_else(|| {
                state
                    .buffer
                    .items
                    .iter()
                    .filter(|item| item.kind == TurnItemKind::AssistantText)
                    .filter_map(|item| item.text.as_deref())
                    .collect::<String>()
                    .trim()
                    .to_owned()
                    .into()
            })
            .filter(|text| !text.trim().is_empty());
        state.turn.assistant_message = assistant_text.clone();
        let pending_decisions = self
            .storage
            .list_agent_team_pending_worker_decisions(&worker.worker_id)
            .await?;
        if !pending_decisions.is_empty() {
            return Box::pin(self.agent_team_turn_waiting_decision(
                worker,
                state,
                pending_decisions,
                usage,
                now,
            ))
            .await;
        }
        let report_text = assistant_text.as_deref().unwrap_or_default();
        let reported_verdict = crate::runtime::agent_team_verification::parse_agent_team_verdict(
            report_text,
            worker.task_packet.expected_verdict.as_deref(),
        );

        let tool_files =
            crate::runtime::orchestrator::agent_team_worker_turns::collect_tool_changed_files(
                &state.turn.tool_calls,
            );
        let cwd = self.resolve_worker_working_directory(&worker).await;
        let mut worktree_files = Vec::new();
        if worker.isolation_mode == AgentTeamIsolationMode::IsolatedWorktree
            && let Some(thread) = self.storage.get_thread(&worker.parent_thread_id).await?
            && let Some(project) = self.storage.get_project(&thread.project_id).await?
            && let Some(workspace) = self.storage.get_workspace(&worker.workspace_id).await?
        {
            worktree_files = self
                .ports
                .git
                .agent_team_worktree_changed_files(
                    Path::new(&project.root_path),
                    Path::new(&workspace.worktree_path),
                    workspace.base_branch.as_deref(),
                )
                .await
                .unwrap_or_default();
        }
        let mut tool_files = tool_files;
        tool_files.extend(worker.changed_files.clone());
        let changed_files =
            crate::runtime::orchestrator::agent_team_worker_turns::merge_changed_files(
                worktree_files,
                tool_files,
            );
        let verification_results = if worker.task_packet.verify_commands.is_empty() {
            Vec::new()
        } else {
            crate::runtime::agent_team_verification::run_verification_commands_with_exit_codes(
                &worker.task_packet.verify_commands,
                &cwd,
                worker.task_packet.verify_exit_codes.as_ref(),
            )
            .await
        };
        let tool_execution =
            crate::runtime::orchestrator::agent_team_worker_turns::summarize_tool_execution(
                &state.turn.tool_calls,
            );
        let effective_verdict =
            crate::runtime::agent_team_verification::effective_agent_team_verdict(
                reported_verdict,
                &verification_results,
                report_text,
                &tool_execution,
            );

        let mut transaction = self.storage.begin_write().await?;
        let Some(mut current) =
            load_agent_team_worker_in_tx(&mut transaction, &worker.worker_id).await?
        else {
            return Ok(());
        };
        if agent_team_worker_is_terminal(current.status) {
            return Ok(());
        }
        let persisted_turn = crate::storage::agent_team::write_agent_team_worker_turn_on(
            &mut transaction,
            &state.turn,
            true,
        )
        .await?;
        let summary = state
            .turn
            .assistant_message
            .as_deref()
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(str::to_owned);
        let total_usage = add_turn_usage(current.total_usage.clone(), usage.clone());
        current.status = AgentTeamWorkerStatus::Completed;
        current.finished_at = Some(now);
        current.result_summary = summary;
        current.reported_verdict = Some(reported_verdict);
        current.verdict = Some(effective_verdict);
        current.error_code = None;
        current.error_message = None;
        current.usage = usage.clone();
        current.total_usage = total_usage;
        current.changed_files = changed_files.clone();
        current.verification_results = verification_results;
        current.tool_execution = tool_execution;
        save_agent_team_worker_in_tx(&mut transaction, &current).await?;

        // Append aggregated legacy trace items once per completed turn instead of per token.
        let mut item_events: Vec<ServerEvent> = Vec::new();
        for item in &state.buffer.items {
            let (kind, text, tool_name) = match item.kind {
                TurnItemKind::AssistantText => (
                    AgentTeamWorkerItemKind::AssistantText,
                    item.text.clone().unwrap_or_default(),
                    None,
                ),
                TurnItemKind::Reasoning => (
                    AgentTeamWorkerItemKind::Reasoning,
                    item.text.clone().unwrap_or_default(),
                    None,
                ),
                TurnItemKind::ToolCall => {
                    let tool = item.tool_call_id.as_deref().and_then(|id| {
                        state
                            .buffer
                            .tool_calls
                            .iter()
                            .find(|tool| tool.tool_call_id == id)
                    });
                    let text = tool
                        .and_then(|tool| tool.output_preview.clone())
                        .or_else(|| tool.map(|tool| tool.name.clone()))
                        .unwrap_or_default();
                    (
                        AgentTeamWorkerItemKind::ToolCall,
                        text,
                        tool.map(|tool| tool.name.clone()),
                    )
                }
                _ => continue,
            };
            if text.trim().is_empty() {
                continue;
            }
            let item = insert_agent_team_item_in_tx(
                &mut transaction,
                &worker.worker_id,
                kind,
                &text,
                tool_name.as_deref(),
                now,
            )
            .await?;
            item_events.push(ServerEvent::AgentTeamWorkerItemAppended { item });
        }

        // Automatically collect newly produced documents into persisted thread artifacts.
        let mut artifact_events: Vec<ServerEvent> = Vec::new();
        for file in &changed_files {
            if !is_document_path(&file.path) || file.is_new == Some(false) {
                continue;
            }
            let Some(artifact_path) = workspace_relative_path(&file.path, &cwd) else {
                continue;
            };
            if !is_document_path(&artifact_path) {
                continue;
            }
            let title = document_title_for_path(&artifact_path);
            let artifact = crate::storage::artifacts::upsert_thread_artifact_on(
                &mut transaction,
                &worker.parent_thread_id,
                &crate::storage::ThreadArtifactUpsert {
                    artifact_id: None,
                    path: &artifact_path,
                    title: &title,
                    kind: document_kind_for_path(&artifact_path),
                    source: braid_protocol::agent_team::ThreadArtifactSource::AgentWorker,
                    source_worker_id: Some(&worker.worker_id),
                    pinned: false,
                },
                now,
            )
            .await?;
            artifact_events.push(ServerEvent::ThreadArtifactUpdated { artifact });
        }

        let approvals =
            cancel_agent_team_pending_approvals_in_tx(&mut transaction, &worker.worker_id, now)
                .await?;
        let updated = load_agent_team_worker_in_tx(&mut transaction, &worker.worker_id)
            .await?
            .ok_or(CoreError::NotFound)?;
        let planned = self
            .plan_agent_team_auto_feedback_in_tx(&mut transaction, &updated, now)
            .await?;
        let updated = if planned.marked_summarized {
            load_agent_team_worker_in_tx(&mut transaction, &worker.worker_id)
                .await?
                .ok_or(CoreError::NotFound)?
        } else {
            updated
        };
        let playbook_progression = if updated.playbook_run_id.is_some() {
            Box::pin(self.advance_playbook_after_worker_terminal_in_tx(
                &mut transaction,
                &updated,
                now,
            ))
            .await?
        } else {
            Default::default()
        };
        let terminal_delta = state
            .buffer
            .status_delta(braid_protocol::domain::TurnStatus::Completed);
        let mut events: Vec<(&'static str, ServerEvent)> = vec![(
            "agent_team_worker_updated",
            ServerEvent::AgentTeamWorkerUpdated {
                worker: Box::new(updated.clone()),
            },
        )];
        events.push((
            "agent_team_worker_turn_updated",
            ServerEvent::AgentTeamWorkerTurnUpdated {
                turn: persisted_turn,
            },
        ));
        for event in item_events {
            if let ServerEvent::AgentTeamWorkerItemAppended { .. } = event {
                events.push(("agent_team_worker_item_appended", event));
            }
        }
        for event in artifact_events {
            events.push(("thread_artifact_updated", event));
        }
        for approval in &approvals {
            events.push((
                "approval_resolved",
                ServerEvent::ApprovalResolved {
                    approval: approval.clone(),
                },
            ));
        }
        events.extend(planned.events);
        events.extend(playbook_progression.events);
        self.broadcast_worker_transient(
            &worker.parent_thread_id,
            ServerEvent::AgentTeamWorkerTurnDelta {
                delta: Box::new(terminal_delta),
            },
        );
        self.finalize(transaction, &worker.parent_thread_id, &events, None, now)
            .await?;
        self.remove_active_worker_turn_state(&worker.worker_id);
        let mut outcome_actions = playbook_progression.actions;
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
        for action in outcome_actions.drain(..) {
            self.execute(vec![action]).await;
        }
        self.release_agent_team_approval_waiters(&worker.parent_thread_id, &approvals)
            .await;
        self.schedule_agent_team_queue(&worker.parent_thread_id)
            .await?;
        Ok(())
    }

    async fn agent_team_turn_failed_with(
        &self,
        worker: AgentTeamWorkerSummary,
        error_code: String,
        message: String,
        auth_required: bool,
        now: i64,
    ) -> Result<(), CoreError> {
        let mut state = self.active_worker_turn_state(&worker).await?;
        state.buffer.apply_to_turn(
            &mut state.turn,
            braid_protocol::domain::TurnStatus::Failed,
            now,
        );
        state.turn.status = braid_protocol::domain::TurnStatus::Failed;
        state.turn.error_code = Some(error_code.clone());
        state.turn.error_message = Some(message.clone());
        state.turn.auth_required = auth_required;
        state.turn.finished_at = Some(now);
        let mut transaction = self.storage.begin_write().await?;
        let Some(mut current) =
            load_agent_team_worker_in_tx(&mut transaction, &worker.worker_id).await?
        else {
            return Ok(());
        };
        if agent_team_worker_is_terminal(current.status) {
            return Ok(());
        }
        let persisted_turn = crate::storage::agent_team::write_agent_team_worker_turn_on(
            &mut transaction,
            &state.turn,
            true,
        )
        .await?;
        let tool_execution =
            crate::runtime::orchestrator::agent_team_worker_turns::summarize_tool_execution(
                &state.turn.tool_calls,
            );
        current.status = AgentTeamWorkerStatus::Failed;
        current.finished_at = Some(now);
        current.error_code = Some(error_code);
        current.error_message = Some(message);
        current.usage = state.turn.usage.clone();
        current.total_usage = add_turn_usage(current.total_usage.clone(), state.turn.usage.clone());
        current.tool_execution = tool_execution;
        save_agent_team_worker_in_tx(&mut transaction, &current).await?;
        let approvals =
            cancel_agent_team_pending_approvals_in_tx(&mut transaction, &worker.worker_id, now)
                .await?;
        let updated = load_agent_team_worker_in_tx(&mut transaction, &worker.worker_id)
            .await?
            .ok_or(CoreError::NotFound)?;
        let planned = self
            .plan_agent_team_auto_feedback_in_tx(&mut transaction, &updated, now)
            .await?;
        let updated = if planned.marked_summarized {
            load_agent_team_worker_in_tx(&mut transaction, &worker.worker_id)
                .await?
                .ok_or(CoreError::NotFound)?
        } else {
            updated
        };
        let mut playbook_progression = if updated.playbook_run_id.is_some() {
            Box::pin(self.advance_playbook_after_worker_terminal_in_tx(
                &mut transaction,
                &updated,
                now,
            ))
            .await?
        } else {
            Default::default()
        };
        let mut events: Vec<(&'static str, ServerEvent)> = vec![
            (
                "agent_team_worker_updated",
                ServerEvent::AgentTeamWorkerUpdated {
                    worker: Box::new(updated.clone()),
                },
            ),
            (
                "agent_team_worker_turn_updated",
                ServerEvent::AgentTeamWorkerTurnUpdated {
                    turn: persisted_turn,
                },
            ),
        ];
        for approval in &approvals {
            events.push((
                "approval_resolved",
                ServerEvent::ApprovalResolved {
                    approval: approval.clone(),
                },
            ));
        }
        events.extend(planned.events);
        events.extend(std::mem::take(&mut playbook_progression.events));
        self.finalize(transaction, &worker.parent_thread_id, &events, None, now)
            .await?;
        self.remove_active_worker_turn_state(&worker.worker_id);
        self.release_agent_team_approval_waiters(&worker.parent_thread_id, &approvals)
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
        for action in playbook_progression.actions {
            self.execute(vec![action]).await;
        }
        self.schedule_agent_team_queue(&worker.parent_thread_id)
            .await?;
        Ok(())
    }

    async fn agent_team_turn_failed(
        &self,
        worker: AgentTeamWorkerSummary,
        error_code: String,
        message: String,
        now: i64,
    ) -> Result<(), CoreError> {
        self.agent_team_turn_failed_with(worker, error_code, message, false, now)
            .await
    }

    async fn resolve_worker_working_directory(&self, worker: &AgentTeamWorkerSummary) -> PathBuf {
        if let Some(source_worker_id) = worker.task_packet.workspace_from_worker_id.as_deref()
            && let Ok(thread) = self.storage.get_thread(&worker.parent_thread_id).await
            && let Some(thread) = thread
            && let Ok(Some(project)) = self.storage.get_project(&thread.project_id).await
            && let Ok(path) = self
                .ports
                .git
                .agent_team_review_mount_path(Path::new(&project.root_path), source_worker_id)
            && path.is_dir()
        {
            return path;
        }
        self.storage
            .get_workspace(&worker.workspace_id)
            .await
            .ok()
            .flatten()
            .map(|workspace| PathBuf::from(workspace.worktree_path))
            .unwrap_or_else(|| PathBuf::from("."))
    }

    pub(super) async fn handle_agent_team_agent(
        &self,
        worker_id: String,
        event: NormalizedAgentEvent,
    ) -> Result<(), CoreError> {
        let Some(worker) = self.storage.get_agent_team_worker(&worker_id).await? else {
            return Ok(());
        };
        if agent_team_worker_is_terminal(worker.status) {
            return Ok(());
        }
        let now = crate::now_ms();
        match event {
            NormalizedAgentEvent::TurnStarted {
                provider_session_id,
            } => {
                self.agent_team_turn_started(worker, provider_session_id, now)
                    .await
            }
            NormalizedAgentEvent::TextDelta { text, segment_id } => {
                let mut state = self.active_worker_turn_state(&worker).await?;
                let delta = state
                    .buffer
                    .push_text_delta(&text, segment_id.as_deref(), now);
                let snapshot = if state.buffer.snapshot_due(now) {
                    state.buffer.mark_snapshot_broadcast(now);
                    Some(state.buffer.hot_snapshot())
                } else {
                    None
                };
                self.store_active_worker_turn_state(state);
                self.broadcast_worker_transient(
                    &worker.parent_thread_id,
                    ServerEvent::AgentTeamWorkerTurnDelta {
                        delta: Box::new(delta),
                    },
                );
                if let Some(snapshot) = snapshot {
                    self.broadcast_worker_transient(
                        &worker.parent_thread_id,
                        ServerEvent::AgentTeamWorkerHotSnapshot { snapshot },
                    );
                }
                Ok(())
            }
            NormalizedAgentEvent::ReasoningDelta { text, segment_id } => {
                let mut state = self.active_worker_turn_state(&worker).await?;
                let delta = state
                    .buffer
                    .push_reasoning_delta(&text, segment_id.as_deref(), now);
                let snapshot = if state.buffer.snapshot_due(now) {
                    state.buffer.mark_snapshot_broadcast(now);
                    Some(state.buffer.hot_snapshot())
                } else {
                    None
                };
                self.store_active_worker_turn_state(state);
                self.broadcast_worker_transient(
                    &worker.parent_thread_id,
                    ServerEvent::AgentTeamWorkerTurnDelta {
                        delta: Box::new(delta),
                    },
                );
                if let Some(snapshot) = snapshot {
                    self.broadcast_worker_transient(
                        &worker.parent_thread_id,
                        ServerEvent::AgentTeamWorkerHotSnapshot { snapshot },
                    );
                }
                Ok(())
            }
            NormalizedAgentEvent::ToolStarted {
                tool_call_id,
                name,
                input,
            } => {
                let mut state = self.active_worker_turn_state(&worker).await?;
                let delta = state
                    .buffer
                    .push_tool_started(&tool_call_id, &name, &input, now);
                self.persist_worker_turn_transition(
                    &worker.parent_thread_id,
                    &mut state,
                    braid_protocol::domain::TurnStatus::Running,
                    now,
                    Some(delta),
                )
                .await?;
                self.store_active_worker_turn_state(state);
                Ok(())
            }
            NormalizedAgentEvent::ToolInput {
                tool_call_id,
                input,
            } => {
                let mut state = self.active_worker_turn_state(&worker).await?;
                let delta = state.buffer.push_tool_input(&tool_call_id, &input, now);
                self.persist_worker_turn_transition(
                    &worker.parent_thread_id,
                    &mut state,
                    braid_protocol::domain::TurnStatus::Running,
                    now,
                    Some(delta),
                )
                .await?;
                self.store_active_worker_turn_state(state);
                Ok(())
            }
            NormalizedAgentEvent::ToolOutput {
                tool_call_id,
                chunk,
            } => {
                let mut state = self.active_worker_turn_state(&worker).await?;
                let delta = state.buffer.push_tool_output(&tool_call_id, &chunk, now);
                let snapshot = if state.buffer.snapshot_due(now) {
                    state.buffer.mark_snapshot_broadcast(now);
                    Some(state.buffer.hot_snapshot())
                } else {
                    None
                };
                self.store_active_worker_turn_state(state);
                self.broadcast_worker_transient(
                    &worker.parent_thread_id,
                    ServerEvent::AgentTeamWorkerTurnDelta {
                        delta: Box::new(delta),
                    },
                );
                if let Some(snapshot) = snapshot {
                    self.broadcast_worker_transient(
                        &worker.parent_thread_id,
                        ServerEvent::AgentTeamWorkerHotSnapshot { snapshot },
                    );
                }
                Ok(())
            }
            NormalizedAgentEvent::ToolCompleted {
                tool_call_id,
                status,
                output_preview,
                exit_code,
                metadata,
            } => {
                let mut state = self.active_worker_turn_state(&worker).await?;
                let delta = state.buffer.push_tool_completed(
                    &tool_call_id,
                    status,
                    output_preview,
                    exit_code,
                    metadata,
                    now,
                );
                self.persist_worker_turn_transition(
                    &worker.parent_thread_id,
                    &mut state,
                    braid_protocol::domain::TurnStatus::Running,
                    now,
                    Some(delta),
                )
                .await?;
                self.store_active_worker_turn_state(state);
                Ok(())
            }
            NormalizedAgentEvent::ApprovalRequested {
                request_id,
                kind,
                request,
            } => {
                self.agent_team_approval_requested(worker, None, request_id, kind, request, now)
                    .await
            }
            NormalizedAgentEvent::ChildApprovalRequested {
                subagent_id,
                request_id,
                kind,
                request,
            } => {
                self.agent_team_approval_requested(
                    worker,
                    Some(subagent_id),
                    request_id,
                    kind,
                    request,
                    now,
                )
                .await
            }
            NormalizedAgentEvent::AuthRequired { message } => {
                self.agent_team_turn_failed_with(
                    worker,
                    "auth_required".to_owned(),
                    message,
                    true,
                    now,
                )
                .await
            }
            NormalizedAgentEvent::TurnCompleted { usage } => {
                self.agent_team_turn_completed(worker, usage, now).await
            }
            NormalizedAgentEvent::TurnFailed {
                error_code,
                message,
            } => {
                self.agent_team_turn_failed(worker, error_code, message, now)
                    .await
            }
            _ => Ok(()),
        }
    }

    pub(super) async fn handle_agent_team_slot_released(
        &self,
        parent_thread_id: &str,
        worker_id: &str,
    ) -> Result<(), CoreError> {
        if let Some(run) = self.storage.get_agent_team_worker(worker_id).await?
            && !agent_team_worker_is_terminal(run.status)
            && run.status != AgentTeamWorkerStatus::WaitingDecision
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
    pub(super) run: AgentTeamWorkerSummary,
    pub(super) child_workspace: Workspace,
    pub(super) parent_workspace: Workspace,
    pub(super) target_branch: String,
    pub(super) checkpoint_id: String,
    pub(super) max_file_bytes: u64,
    pub(super) max_untracked: u64,
    pub(super) automatic: bool,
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
    pub(super) run: AgentTeamWorkerSummary,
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
        .unwrap_or_else(|| plan.run.worker_id.clone());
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
         FROM proj_agent_team_workers r \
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

fn turn_status_is_terminal(status: TurnStatus) -> bool {
    matches!(
        status,
        TurnStatus::Completed
            | TurnStatus::Failed
            | TurnStatus::Cancelled
            | TurnStatus::Interrupted
    )
}

fn updated_status_to_turn_status(status: AgentTeamWorkerStatus) -> TurnStatus {
    match status {
        AgentTeamWorkerStatus::Queued => TurnStatus::Queued,
        AgentTeamWorkerStatus::Preparing => TurnStatus::Preparing,
        AgentTeamWorkerStatus::Running => TurnStatus::Running,
        AgentTeamWorkerStatus::WaitingApproval => TurnStatus::WaitingApproval,
        // Waiting on a leader/user decision is surfaced like a pending approval wait.
        AgentTeamWorkerStatus::WaitingDecision => TurnStatus::WaitingApproval,
        AgentTeamWorkerStatus::Completed => TurnStatus::Completed,
        AgentTeamWorkerStatus::Failed => TurnStatus::Failed,
        AgentTeamWorkerStatus::Cancelled => TurnStatus::Cancelled,
        AgentTeamWorkerStatus::Interrupted => TurnStatus::Interrupted,
        AgentTeamWorkerStatus::Unknown => TurnStatus::Unknown,
    }
}

fn add_turn_usage(
    previous: Option<braid_protocol::domain::TurnUsage>,
    current: Option<braid_protocol::domain::TurnUsage>,
) -> Option<braid_protocol::domain::TurnUsage> {
    match (previous, current) {
        (None, None) => None,
        (Some(previous), None) => Some(previous),
        (None, Some(current)) => Some(current),
        (Some(previous), Some(current)) => Some(braid_protocol::domain::TurnUsage {
            input_tokens: previous.input_tokens.saturating_add(current.input_tokens),
            output_tokens: previous.output_tokens.saturating_add(current.output_tokens),
            total_tokens: previous.total_tokens.saturating_add(current.total_tokens),
            cost_usd: match (previous.cost_usd, current.cost_usd) {
                (Some(left), Some(right)) => Some(left + right),
                _ => None,
            },
            generation_ms: match (previous.generation_ms, current.generation_ms) {
                (Some(left), Some(right)) => Some(left.saturating_add(right)),
                (None, Some(right)) => Some(right),
                (Some(left), None) => Some(left),
                (None, None) => None,
            },
        }),
    }
}

fn format_review_workspace_context(worker_id: &str, mount_path: &Path, diff_stat: &str) -> String {
    let mut context = format!(
        "[Review Workspace]\nRead-only worktree mount for worker `{worker_id}`: {}",
        mount_path.display()
    );
    if !diff_stat.trim().is_empty() {
        context.push_str("\nBaseline diff --stat:\n");
        context.push_str(diff_stat.trim_end());
    }
    context
}

fn is_document_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    [
        ".md",
        ".mdx",
        ".markdown",
        ".txt",
        ".text",
        ".rst",
        ".adoc",
        ".html",
        ".htm",
        ".xhtml",
        ".pdf",
        ".doc",
        ".docx",
        ".xls",
        ".xlsx",
        ".ppt",
        ".pptx",
        ".csv",
        ".tsv",
        ".rtf",
        ".odt",
        ".ods",
        ".odp",
        ".epub",
        ".pages",
        ".numbers",
        ".key",
        ".tex",
    ]
    .iter()
    .any(|extension| lower.ends_with(extension))
}

/// Normalises one changed-file path to a workspace-relative `/`-separated path.
///
/// Absolute paths inside `workspace_root` (comparing canonical paths when needed) are stripped to
/// their workspace-relative form; relative paths are normalised lexically. Blank paths, paths that
/// escape the workspace and absolute paths outside it yield `None` so no external absolute path
/// can become a thread artifact.
fn workspace_relative_path(path: &str, workspace_root: &Path) -> Option<String> {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return None;
    }
    let candidate = Path::new(trimmed);
    let relative = if candidate.is_absolute() {
        if let Ok(relative) = candidate.strip_prefix(workspace_root) {
            relative.to_path_buf()
        } else {
            let root = workspace_root.canonicalize().ok()?;
            let full = candidate.canonicalize().ok()?;
            full.strip_prefix(&root).ok()?.to_path_buf()
        }
    } else {
        candidate.to_path_buf()
    };
    let mut parts = Vec::new();
    for component in relative.components() {
        match component {
            std::path::Component::Normal(part) => {
                parts.push(part.to_string_lossy().into_owned());
            }
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir
            | std::path::Component::RootDir
            | std::path::Component::Prefix(_) => return None,
        }
    }
    (!parts.is_empty()).then(|| parts.join("/"))
}

fn document_title_for_path(path: &str) -> String {
    Path::new(path)
        .file_stem()
        .and_then(|stem| stem.to_str())
        .map(|stem| stem.trim().replace(['_', '-'], " "))
        .filter(|title| !title.is_empty())
        .unwrap_or_else(|| path.to_owned())
}

fn document_kind_for_path(path: &str) -> braid_protocol::agent_team::ThreadArtifactKind {
    let lower = path.to_ascii_lowercase();
    if lower.contains("spec") {
        braid_protocol::agent_team::ThreadArtifactKind::Spec
    } else if lower.contains("plan") {
        braid_protocol::agent_team::ThreadArtifactKind::Plan
    } else if lower.contains("report") || lower.contains("summary") || lower.contains("result") {
        braid_protocol::agent_team::ThreadArtifactKind::Report
    } else {
        braid_protocol::agent_team::ThreadArtifactKind::Doc
    }
}

fn provider_equals(left: &str, right: &str) -> bool {
    left.trim().eq_ignore_ascii_case(right.trim())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workspace_relative_path_normalises_paths_inside_the_workspace() {
        let root = Path::new("/private/tmp/live-repo");
        assert_eq!(
            workspace_relative_path("/private/tmp/live-repo/docs/spec.md", root).as_deref(),
            Some("docs/spec.md")
        );
        assert_eq!(
            workspace_relative_path("./docs//spec.md", root).as_deref(),
            Some("docs/spec.md")
        );
        assert_eq!(workspace_relative_path("", root), None);
        assert_eq!(workspace_relative_path("   ", root), None);
        assert_eq!(
            workspace_relative_path("/private/tmp/other/docs/spec.md", root),
            None
        );
        assert_eq!(workspace_relative_path("../outside.md", root), None);
    }
}
