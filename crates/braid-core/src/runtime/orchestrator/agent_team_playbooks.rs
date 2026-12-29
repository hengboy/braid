//! Serial command handlers and state-machine progression for built-in Agent Team playbooks.

use braid_protocol::agent_team::{
    AgentTeamPlaybookDefinition, AgentTeamPlaybookGateKind, AgentTeamPlaybookRun,
    AgentTeamPlaybookRunStatus, AgentTeamPlaybookStageDefinition, AgentTeamPlaybookStageStatus,
    AgentTeamTaskPacket, AgentTeamTriggerSource, AgentTeamWorkerStatus, AgentTeamWorkerSummary,
};
use braid_protocol::rpc::{
    AgentTeamPlaybookListParams, AgentTeamPlaybookListResult, AgentTeamPlaybookRunAdvanceParams,
    AgentTeamPlaybookRunAdvanceResult, AgentTeamPlaybookRunCancelParams,
    AgentTeamPlaybookRunCancelResult, AgentTeamPlaybookRunListParams,
    AgentTeamPlaybookRunListResult, AgentTeamPlaybookRunStartParams,
    AgentTeamPlaybookRunStartResult, AgentTeamWorkerSpawnParams, AgentTeamWorkerSpawnResult,
    AgentTeamWorkerSpawnTarget,
};

use super::*;
use crate::runtime::agent_team_playbooks::{
    builtin_playbook_definitions, find_playbook, initial_playbook_run, is_active_playbook_run,
    stage_consumes_review_round, stage_waits_for_human,
};
use crate::storage::agent_team::{
    AGENT_TEAM_PLAYBOOK_RUN_COLUMNS, agent_team_playbook_run_from_row,
    update_agent_team_playbook_run_on,
};

/// Extra events and actions produced when a worker terminal transition advances a playbook.
#[derive(Default)]
pub(super) struct PlaybookProgression {
    pub(super) events: Vec<(&'static str, ServerEvent)>,
    pub(super) actions: Vec<Action>,
}

/// Arguments bundled for activating one playbook stage.
struct PlaybookStageActivation<'a> {
    stage_index: usize,
    goal: Option<&'a str>,
    now: i64,
}

async fn load_playbook_run_in_tx(
    transaction: &mut Transaction<'_, Sqlite>,
    playbook_run_id: &str,
) -> Result<Option<AgentTeamPlaybookRun>, CoreError> {
    let sql = format!(
        "SELECT {AGENT_TEAM_PLAYBOOK_RUN_COLUMNS} FROM proj_agent_team_playbook_runs \
         WHERE playbook_run_id = ?"
    );
    let row = sqlx::query(AssertSqlSafe(sql))
        .bind(playbook_run_id)
        .fetch_optional(&mut **transaction)
        .await?;
    row.as_ref()
        .map(agent_team_playbook_run_from_row)
        .transpose()
}

async fn save_playbook_run_in_tx(
    transaction: &mut Transaction<'_, Sqlite>,
    run: &AgentTeamPlaybookRun,
) -> Result<(), CoreError> {
    if update_agent_team_playbook_run_on(transaction, run)
        .await?
        .is_none()
    {
        return Err(CoreError::NotFound);
    }
    Ok(())
}

fn playbook_stage_goal(
    definition: &AgentTeamPlaybookDefinition,
    stage: &AgentTeamPlaybookStageDefinition,
    goal: Option<&str>,
) -> String {
    let prefix = format!("[Playbook @{} · {}]", definition.playbook_id, stage.title);
    let routine = stage
        .description
        .as_deref()
        .map(str::trim)
        .filter(|description| !description.is_empty());
    let goal = goal.map(str::trim).filter(|goal| !goal.is_empty());
    match (routine, goal) {
        (Some(routine), Some(goal)) => format!("{prefix} {routine} Goal: {goal}"),
        (Some(routine), None) => format!("{prefix} {routine}"),
        (None, Some(goal)) => format!("{prefix} {goal}"),
        (None, None) => format!("{prefix} Execute this playbook stage."),
    }
}

impl Actor {
    pub(super) async fn handle_agent_team_playbook_list(
        &self,
        command_id: String,
        _params: AgentTeamPlaybookListParams,
    ) -> Result<CommandResponse, CoreError> {
        Ok(CommandResponse {
            command_id,
            status: CommandStatus::Accepted,
            data: serde_json::to_value(AgentTeamPlaybookListResult {
                playbooks: builtin_playbook_definitions(),
            })?,
            error: None,
        })
    }

    pub(super) async fn handle_agent_team_playbook_run_list(
        &self,
        command_id: String,
        params: AgentTeamPlaybookRunListParams,
    ) -> Result<CommandResponse, CoreError> {
        if self.storage.get_thread(&params.thread_id).await?.is_none() {
            return Ok(super::agent_team::rejected_response(
                command_id,
                ErrorCode::NotFound,
                format!("thread `{}` not found", params.thread_id),
            ));
        }
        let runs = self
            .storage
            .list_agent_team_playbook_runs(&params.thread_id)
            .await?;
        Ok(CommandResponse {
            command_id,
            status: CommandStatus::Accepted,
            data: serde_json::to_value(AgentTeamPlaybookRunListResult { runs })?,
            error: None,
        })
    }

    /// Spawn the worker for one playbook stage inside the caller transaction.
    ///
    /// Returns the created worker, or the complete rejection outcome when the stage could not be
    /// dispatched (for example because of the review round budget).
    async fn spawn_playbook_stage_worker_in_tx(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        definition: &AgentTeamPlaybookDefinition,
        stage: &AgentTeamPlaybookStageDefinition,
        run: &AgentTeamPlaybookRun,
        goal: Option<&str>,
        now: i64,
    ) -> Result<
        Result<
            (
                AgentTeamWorkerSummary,
                Vec<(&'static str, ServerEvent)>,
                Vec<Action>,
            ),
            Outcome,
        >,
        CoreError,
    > {
        let Some(agent_id) = stage.agent_id.clone() else {
            return Ok(Ok((
                AgentTeamWorkerSummary::default(),
                Vec::new(),
                Vec::new(),
            )));
        };
        let params = AgentTeamWorkerSpawnParams {
            thread_id: run.thread_id.clone(),
            parent_turn_id: None,
            trigger_source: AgentTeamTriggerSource::Playbook,
            permission_mode: None,
            targets: vec![AgentTeamWorkerSpawnTarget {
                agent_id: Some(agent_id),
                provider: None,
                model: None,
                reasoning_effort: None,
                permission_policy: None,
                isolation_mode: None,
                title: Some(format!("{} · {}", definition.display_name, stage.title)),
                auto_feedback: Some(false),
                task_packet: AgentTeamTaskPacket {
                    goal: playbook_stage_goal(definition, stage, goal),
                    expected_verdict: stage.expected_verdict.clone(),
                    ..AgentTeamTaskPacket::default()
                },
            }],
        };
        let outcome = self
            .plan_agent_team_worker_spawn_inner(
                transaction,
                params,
                now,
                None,
                Some(run.playbook_run_id.clone()),
            )
            .await?;
        if outcome.status != CommandStatus::Accepted {
            return Ok(Err(outcome));
        }
        let result: AgentTeamWorkerSpawnResult =
            serde_json::from_value(outcome.data.clone()).unwrap_or_default();
        let worker = result.workers.into_iter().next().unwrap_or_default();
        Ok(Ok((worker, outcome.events, outcome.actions)))
    }

    async fn activate_playbook_stage_in_tx(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        definition: &AgentTeamPlaybookDefinition,
        run: &mut AgentTeamPlaybookRun,
        activation: PlaybookStageActivation<'_>,
        progression: &mut PlaybookProgression,
    ) -> Result<Option<Outcome>, CoreError> {
        let PlaybookStageActivation {
            stage_index,
            goal,
            now,
        } = activation;
        let Some(stage_definition) = definition.stages.get(stage_index).cloned() else {
            run.status = AgentTeamPlaybookRunStatus::Completed;
            run.completed_at = Some(now);
            run.updated_at = now;
            return Ok(None);
        };
        if stage_consumes_review_round(&stage_definition) {
            if run.review_rounds_limit > 0 && run.review_round >= run.review_rounds_limit {
                return Ok(Some(Outcome {
                    thread_id: run.thread_id.clone(),
                    events: Vec::new(),
                    notices: Vec::new(),
                    host_events: Vec::new(),
                    data: json!({ "error_code": "review_budget_exhausted" }),
                    actions: Vec::new(),
                    status: CommandStatus::Rejected,
                    error: Some(ErrorBody {
                        code: ErrorCode::QuotaExceeded,
                        message: format!(
                            "review_budget_exhausted: used {} of {} playbook review rounds",
                            run.review_round, run.review_rounds_limit
                        ),
                        detail: None,
                    }),
                    terminal_cleanup: None,
                }));
            }
            run.review_round = run.review_round.saturating_add(1);
        }
        run.current_stage_index = u32::try_from(stage_index).unwrap_or(u32::MAX);
        run.status = AgentTeamPlaybookRunStatus::Running;
        run.completed_at = None;
        run.updated_at = now;
        if let Some(stage) = run.stages.get_mut(stage_index) {
            stage.status = AgentTeamPlaybookStageStatus::Active;
            stage.started_at = Some(now);
            stage.completed_at = None;
            stage.worker_id = None;
        }
        if !matches!(
            stage_definition.gate,
            AgentTeamPlaybookGateKind::Automatic
                | AgentTeamPlaybookGateKind::HumanConfirm
                | AgentTeamPlaybookGateKind::HumanMerge
                | AgentTeamPlaybookGateKind::Unknown
        ) {
            return Ok(None);
        }
        if stage_definition.agent_id.is_some() {
            match self
                .spawn_playbook_stage_worker_in_tx(
                    transaction,
                    definition,
                    &stage_definition,
                    run,
                    goal,
                    now,
                )
                .await?
            {
                Ok((worker, events, actions)) => {
                    if let Some(stage) = run.stages.get_mut(stage_index) {
                        stage.worker_id = Some(worker.worker_id);
                    }
                    progression.events.extend(events);
                    progression.actions.extend(actions);
                }
                Err(outcome) => return Ok(Some(outcome)),
            }
        } else if stage_waits_for_human(stage_definition.gate) {
            if let Some(stage) = run.stages.get_mut(stage_index) {
                stage.status = AgentTeamPlaybookStageStatus::WaitingGate;
            }
            run.status = AgentTeamPlaybookRunStatus::WaitingGate;
        }
        save_playbook_run_in_tx(transaction, run).await?;
        progression.events.push((
            "agent_team_playbook_run_updated",
            ServerEvent::AgentTeamPlaybookRunUpdated { run: run.clone() },
        ));
        Ok(None)
    }

    pub(super) async fn plan_agent_team_playbook_run_start(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        params: AgentTeamPlaybookRunStartParams,
        now: i64,
    ) -> Result<Outcome, CoreError> {
        let Some(mut thread) = load_thread(transaction, &params.thread_id).await? else {
            return Ok(thread_not_found(&params.thread_id));
        };
        if thread.archived_at.is_some() {
            return Ok(Outcome::rejected_with(
                &params.thread_id,
                ErrorCode::InvalidState,
                "an archived thread cannot start a playbook run",
            ));
        }
        let permission_mode_changed = super::agent_team::apply_thread_permission_mode_in_tx(
            transaction,
            &mut thread,
            params.permission_mode,
            now,
        )
        .await?;
        let Some(definition) = find_playbook(params.playbook_id.trim()) else {
            return Ok(Outcome::rejected_with(
                &params.thread_id,
                ErrorCode::NotFound,
                format!(
                    "agent_team playbook `{}` does not exist",
                    params.playbook_id
                ),
            ));
        };
        let policy = super::agent_team::load_global_agent_team_policy_in_tx(transaction).await?;
        let playbook_run_id = uuid::Uuid::now_v7().to_string();
        let mut run = initial_playbook_run(
            playbook_run_id,
            params.thread_id.clone(),
            &definition,
            policy.review_rounds_limit,
            now,
        );
        crate::storage::agent_team::insert_agent_team_playbook_run_on(transaction, &run).await?;
        let mut progression = PlaybookProgression::default();
        if permission_mode_changed {
            progression.events.push((
                "thread_updated",
                ServerEvent::ThreadUpdated {
                    thread: thread.clone(),
                },
            ));
        }
        progression.events.push((
            "agent_team_playbook_run_updated",
            ServerEvent::AgentTeamPlaybookRunUpdated { run: run.clone() },
        ));
        if let Some(outcome) = self
            .activate_playbook_stage_in_tx(
                transaction,
                &definition,
                &mut run,
                PlaybookStageActivation {
                    stage_index: 0,
                    goal: params.goal.as_deref(),
                    now,
                },
                &mut progression,
            )
            .await?
        {
            let _ =
                sqlx::query("DELETE FROM proj_agent_team_playbook_runs WHERE playbook_run_id = ?")
                    .bind(&run.playbook_run_id)
                    .execute(&mut **transaction)
                    .await;
            return Ok(outcome);
        }
        let mut outcome = Outcome::accepted(&params.thread_id);
        outcome.events = progression.events;
        outcome.actions = progression.actions;
        outcome.data = serde_json::to_value(AgentTeamPlaybookRunStartResult { run })?;
        Ok(outcome)
    }

    pub(super) async fn plan_agent_team_playbook_run_advance(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        params: AgentTeamPlaybookRunAdvanceParams,
        now: i64,
    ) -> Result<Outcome, CoreError> {
        let Some(mut run) = load_playbook_run_in_tx(transaction, &params.playbook_run_id).await?
        else {
            return Ok(Outcome::rejected_with(
                &params.thread_id,
                ErrorCode::NotFound,
                format!("playbook run `{}` not found", params.playbook_run_id),
            ));
        };
        if run.thread_id != params.thread_id {
            return Ok(Outcome::rejected_with(
                &params.thread_id,
                ErrorCode::NotFound,
                format!("playbook run `{}` not found", params.playbook_run_id),
            ));
        }
        if !is_active_playbook_run(run.status) {
            return Ok(Outcome::rejected_with(
                &params.thread_id,
                ErrorCode::InvalidState,
                format!("playbook run `{}` is not active", params.playbook_run_id),
            ));
        }
        let Some(definition) = find_playbook(&run.playbook_id) else {
            return Ok(Outcome::rejected_with(
                &params.thread_id,
                ErrorCode::InvalidState,
                format!("playbook `{}` is no longer available", run.playbook_id),
            ));
        };
        let stage_index = run.current_stage_index as usize;
        let Some(stage_definition) = definition.stages.get(stage_index).cloned() else {
            run.status = AgentTeamPlaybookRunStatus::Completed;
            run.completed_at = Some(now);
            run.updated_at = now;
            save_playbook_run_in_tx(transaction, &run).await?;
            let mut outcome = Outcome::accepted(&params.thread_id);
            outcome.events.push((
                "agent_team_playbook_run_updated",
                ServerEvent::AgentTeamPlaybookRunUpdated { run: run.clone() },
            ));
            outcome.data = serde_json::to_value(AgentTeamPlaybookRunAdvanceResult { run })?;
            return Ok(outcome);
        };
        let skip = params
            .note
            .as_deref()
            .map(str::trim)
            .is_some_and(|note| note.eq_ignore_ascii_case("skip"));
        let mut progression = PlaybookProgression::default();
        if run.status == AgentTeamPlaybookRunStatus::Running
            && let Some(worker_id) = run
                .stages
                .get(stage_index)
                .and_then(|stage| stage.worker_id.clone())
            && let Some(worker) =
                super::agent_team::load_agent_team_worker_in_tx(transaction, &worker_id).await?
        {
            if !super::agent_team_worker_is_terminal(worker.status) {
                return Ok(Outcome::rejected_with(
                    &params.thread_id,
                    ErrorCode::InvalidState,
                    format!(
                        "playbook stage `{}` worker `{worker_id}` is still active",
                        stage_definition.stage_id
                    ),
                ));
            }
            if matches!(
                worker.status,
                AgentTeamWorkerStatus::Failed
                    | AgentTeamWorkerStatus::Cancelled
                    | AgentTeamWorkerStatus::Interrupted
            ) {
                if let Some(stage) = run.stages.get_mut(stage_index) {
                    stage.status = AgentTeamPlaybookStageStatus::Failed;
                    stage.completed_at = Some(now);
                }
                run.status = AgentTeamPlaybookRunStatus::Failed;
                run.updated_at = now;
                run.completed_at = Some(now);
                save_playbook_run_in_tx(transaction, &run).await?;
                let mut outcome = Outcome::accepted(&params.thread_id);
                outcome.events.push((
                    "agent_team_playbook_run_updated",
                    ServerEvent::AgentTeamPlaybookRunUpdated { run: run.clone() },
                ));
                outcome.data = serde_json::to_value(AgentTeamPlaybookRunAdvanceResult { run })?;
                return Ok(outcome);
            }
        }
        if run.status == AgentTeamPlaybookRunStatus::Running {
            if stage_waits_for_human(stage_definition.gate) && !skip {
                if let Some(stage) = run.stages.get_mut(stage_index) {
                    stage.status = AgentTeamPlaybookStageStatus::WaitingGate;
                }
                run.status = AgentTeamPlaybookRunStatus::WaitingGate;
                run.updated_at = now;
                save_playbook_run_in_tx(transaction, &run).await?;
                progression.events.push((
                    "agent_team_playbook_run_updated",
                    ServerEvent::AgentTeamPlaybookRunUpdated { run: run.clone() },
                ));
                let mut outcome = Outcome::accepted(&params.thread_id);
                outcome.events = progression.events;
                outcome.data = serde_json::to_value(AgentTeamPlaybookRunAdvanceResult { run })?;
                return Ok(outcome);
            }
            if let Some(stage) = run.stages.get_mut(stage_index) {
                stage.status = if skip || stage_waits_for_human(stage_definition.gate) {
                    AgentTeamPlaybookStageStatus::Skipped
                } else {
                    AgentTeamPlaybookStageStatus::Completed
                };
                stage.completed_at = Some(now);
            }
        } else {
            // WaitingGate confirmation or skip.
            if let Some(stage) = run.stages.get_mut(stage_index) {
                stage.status = if skip {
                    AgentTeamPlaybookStageStatus::Skipped
                } else {
                    AgentTeamPlaybookStageStatus::Completed
                };
                stage.completed_at = Some(now);
            }
        }
        if let Some(outcome) = self
            .activate_playbook_stage_in_tx(
                transaction,
                &definition,
                &mut run,
                PlaybookStageActivation {
                    stage_index: stage_index.saturating_add(1),
                    goal: params
                        .note
                        .as_deref()
                        .filter(|note| !note.trim().eq_ignore_ascii_case("skip")),
                    now,
                },
                &mut progression,
            )
            .await?
        {
            return Ok(outcome);
        }
        save_playbook_run_in_tx(transaction, &run).await?;
        progression.events.push((
            "agent_team_playbook_run_updated",
            ServerEvent::AgentTeamPlaybookRunUpdated { run: run.clone() },
        ));
        let mut outcome = Outcome::accepted(&params.thread_id);
        outcome.events = progression.events;
        outcome.actions = progression.actions;
        outcome.data = serde_json::to_value(AgentTeamPlaybookRunAdvanceResult { run })?;
        Ok(outcome)
    }

    pub(super) async fn plan_agent_team_playbook_run_cancel(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        params: AgentTeamPlaybookRunCancelParams,
        now: i64,
    ) -> Result<Outcome, CoreError> {
        let Some(mut run) = load_playbook_run_in_tx(transaction, &params.playbook_run_id).await?
        else {
            return Ok(Outcome::rejected_with(
                &params.thread_id,
                ErrorCode::NotFound,
                format!("playbook run `{}` not found", params.playbook_run_id),
            ));
        };
        if run.thread_id != params.thread_id {
            return Ok(Outcome::rejected_with(
                &params.thread_id,
                ErrorCode::NotFound,
                format!("playbook run `{}` not found", params.playbook_run_id),
            ));
        }
        if !is_active_playbook_run(run.status) {
            return Ok(Outcome::rejected_with(
                &params.thread_id,
                ErrorCode::InvalidState,
                format!("playbook run `{}` is not active", params.playbook_run_id),
            ));
        }
        let mut actions = Vec::new();
        let mut events: Vec<(&'static str, ServerEvent)> = Vec::new();
        for stage in &mut run.stages {
            if matches!(
                stage.status,
                AgentTeamPlaybookStageStatus::Active | AgentTeamPlaybookStageStatus::WaitingGate
            ) {
                stage.status = AgentTeamPlaybookStageStatus::Skipped;
                stage.completed_at = Some(now);
                if let Some(worker_id) = stage.worker_id.clone() {
                    let cancelled = self
                        .plan_agent_team_worker_cancel(
                            transaction,
                            braid_protocol::rpc::AgentTeamWorkerCancelParams {
                                thread_id: params.thread_id.clone(),
                                worker_id,
                            },
                            now,
                            None,
                        )
                        .await?;
                    if cancelled.status == CommandStatus::Accepted {
                        events.extend(cancelled.events);
                        actions.extend(cancelled.actions);
                    }
                }
            }
        }
        run.status = AgentTeamPlaybookRunStatus::Cancelled;
        run.updated_at = now;
        run.completed_at = Some(now);
        save_playbook_run_in_tx(transaction, &run).await?;
        let mut outcome = Outcome::accepted(&params.thread_id);
        outcome.events = events;
        outcome.events.push((
            "agent_team_playbook_run_updated",
            ServerEvent::AgentTeamPlaybookRunUpdated { run: run.clone() },
        ));
        outcome.actions = actions;
        outcome.data = serde_json::to_value(AgentTeamPlaybookRunCancelResult { run })?;
        Ok(outcome)
    }

    /// Advance a playbook run when the worker owning its active stage reaches a terminal state.
    pub(super) async fn advance_playbook_after_worker_terminal_in_tx(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        worker: &AgentTeamWorkerSummary,
        now: i64,
    ) -> Result<PlaybookProgression, CoreError> {
        let Some(playbook_run_id) = worker.playbook_run_id.as_deref() else {
            return Ok(PlaybookProgression::default());
        };
        let Some(mut run) = load_playbook_run_in_tx(transaction, playbook_run_id).await? else {
            return Ok(PlaybookProgression::default());
        };
        if !is_active_playbook_run(run.status) {
            return Ok(PlaybookProgression::default());
        }
        let Some(definition) = find_playbook(&run.playbook_id) else {
            return Ok(PlaybookProgression::default());
        };
        let Some(stage_index) = run
            .stages
            .iter()
            .position(|stage| stage.worker_id.as_deref() == Some(worker.worker_id.as_str()))
        else {
            return Ok(PlaybookProgression::default());
        };
        let Some(stage_definition) = definition.stages.get(stage_index).cloned() else {
            return Ok(PlaybookProgression::default());
        };
        let mut progression = PlaybookProgression::default();
        if !matches!(worker.status, AgentTeamWorkerStatus::Completed) {
            if let Some(stage) = run.stages.get_mut(stage_index) {
                stage.status = AgentTeamPlaybookStageStatus::Failed;
                stage.completed_at = Some(now);
            }
            run.status = AgentTeamPlaybookRunStatus::Failed;
            run.updated_at = now;
            run.completed_at = Some(now);
            save_playbook_run_in_tx(transaction, &run).await?;
            progression.events.push((
                "agent_team_playbook_run_updated",
                ServerEvent::AgentTeamPlaybookRunUpdated { run },
            ));
            return Ok(progression);
        }
        if stage_waits_for_human(stage_definition.gate) {
            if let Some(stage) = run.stages.get_mut(stage_index) {
                stage.status = AgentTeamPlaybookStageStatus::WaitingGate;
            }
            run.status = AgentTeamPlaybookRunStatus::WaitingGate;
            run.updated_at = now;
            save_playbook_run_in_tx(transaction, &run).await?;
            progression.events.push((
                "agent_team_playbook_run_updated",
                ServerEvent::AgentTeamPlaybookRunUpdated { run },
            ));
            return Ok(progression);
        }
        if let Some(stage) = run.stages.get_mut(stage_index) {
            stage.status = AgentTeamPlaybookStageStatus::Completed;
            stage.completed_at = Some(now);
        }
        if let Some(outcome) = self
            .activate_playbook_stage_in_tx(
                transaction,
                &definition,
                &mut run,
                PlaybookStageActivation {
                    stage_index: stage_index.saturating_add(1),
                    goal: None,
                    now,
                },
                &mut progression,
            )
            .await?
        {
            if outcome.status != CommandStatus::Accepted {
                progression.events.push((
                    "agent_team_playbook_run_updated",
                    ServerEvent::AgentTeamPlaybookRunUpdated {
                        run: {
                            run.status = AgentTeamPlaybookRunStatus::Failed;
                            run.updated_at = now;
                            run.completed_at = Some(now);
                            run.clone()
                        },
                    },
                ));
                save_playbook_run_in_tx(transaction, &run).await?;
            }
            return Ok(progression);
        }
        save_playbook_run_in_tx(transaction, &run).await?;
        progression.events.push((
            "agent_team_playbook_run_updated",
            ServerEvent::AgentTeamPlaybookRunUpdated { run },
        ));
        Ok(progression)
    }
}
