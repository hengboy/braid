use braid_protocol::domain::{DeliveryIntent, DispatchMode, UserMessage};
use braid_protocol::rpc::{AgentTeamPlaybookRunStartParams, AgentTeamPlaybookRunStartResult};

use super::*;
use crate::runtime::agent_team_agents::{self, BUILTIN_AGENT_ORCHESTRATOR};
use crate::runtime::agent_team_playbooks::{
    find_playbook, is_active_playbook_run, is_orchestrator_delivery,
};

/// Completed turns of a thread in chronological ordinal order.
fn completed_turns_in_order(turns: Vec<Turn>) -> Vec<Turn> {
    let mut completed: Vec<Turn> = turns
        .into_iter()
        .filter(|turn| turn.status == TurnStatus::Completed)
        .collect();
    completed.sort_by_key(|turn| turn.ordinal);
    completed
}

/// Promotion anchors recorded on a thread entering orchestrator mode: the last completed turn id
/// and the number of completed discussion rounds. Both are absent without completed history.
fn promotion_anchors(completed: &[Turn]) -> (Option<String>, Option<u32>) {
    let last_turn_id = completed.last().map(|turn| turn.turn_id.clone());
    let rounds =
        (!completed.is_empty()).then(|| u32::try_from(completed.len()).unwrap_or(u32::MAX));
    (last_turn_id, rounds)
}

/// Build the deterministic handoff brief for the thread from its completed history and artifacts.
async fn build_handoff_brief_in_tx(
    transaction: &mut Transaction<'_, Sqlite>,
    thread: &Thread,
    completed: &[Turn],
) -> Result<Option<String>, CoreError> {
    if completed.is_empty() {
        return Ok(None);
    }
    let artifacts = list_thread_artifacts_in_tx(transaction, &thread.thread_id).await?;
    let workspace = load_workspace(transaction, &thread.workspace_id).await?;
    let brief =
        handoff::build_orchestrator_handoff_brief(completed, &artifacts, workspace.as_ref());
    Ok((!brief.trim().is_empty()).then_some(brief))
}

/// Goal used by the automatically started `orchestrator-delivery` workflow on promotion.
fn promote_workflow_goal(message: Option<&str>, completed: &[Turn], title: &str) -> String {
    fn bounded(text: &str) -> String {
        let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
        collapsed.chars().take(400).collect()
    }
    if let Some(message) = message.map(str::trim).filter(|value| !value.is_empty()) {
        let goal = bounded(message);
        if !goal.is_empty() {
            return goal;
        }
    }
    for turn in completed.iter().rev() {
        let goal = bounded(&turn.user_message.text);
        if !goal.is_empty() {
            return goal;
        }
    }
    let title = title.trim();
    if !title.is_empty() && title != super::NEW_THREAD_TITLE {
        let goal = bounded(title);
        if !goal.is_empty() {
            return goal;
        }
    }
    "Continue the existing conversation and deliver the requested change.".to_owned()
}

/// Fold an accepted nested outcome's events and actions into the command outcome.
pub(super) fn merge_outcome_parts(target: &mut Outcome, source: Outcome) {
    target.events.extend(source.events);
    target.notices.extend(source.notices);
    target.host_events.extend(source.host_events);
    target.actions.extend(source.actions);
    if let Some(cleanup) = source.terminal_cleanup {
        target.terminal_cleanup = Some(cleanup);
    }
}

/// Return a nested rejection while keeping the events and actions of mutations already applied in
/// the same transaction (which the command commit still persists).
pub(super) fn merge_prior_outcome(prior: Outcome, mut rejection: Outcome) -> Outcome {
    let mut events = prior.events;
    events.extend(rejection.events);
    rejection.events = events;
    let mut notices = prior.notices;
    notices.extend(rejection.notices);
    rejection.notices = notices;
    let mut host_events = prior.host_events;
    host_events.extend(rejection.host_events);
    rejection.host_events = host_events;
    let mut actions = prior.actions;
    actions.extend(rejection.actions);
    rejection.actions = actions;
    if rejection.terminal_cleanup.is_none() {
        rejection.terminal_cleanup = prior.terminal_cleanup;
    }
    rejection
}

/// Reload the thread and ensure the event list ends with a `thread_updated` carrying it.
///
/// When the last recorded `thread_updated` already matches the committed row it is kept, so a
/// nested message submission's own update is not duplicated stale.
async fn ensure_current_thread_event(
    transaction: &mut Transaction<'_, Sqlite>,
    thread_id: &str,
    events: &mut Vec<(&'static str, ServerEvent)>,
) -> Result<Thread, CoreError> {
    let final_thread = load_thread(transaction, thread_id)
        .await?
        .ok_or(CoreError::NotFound)?;
    let already_current = events
        .iter()
        .rev()
        .find_map(|(_, event)| match event {
            ServerEvent::ThreadUpdated { thread } => Some(thread),
            _ => None,
        })
        .is_some_and(|last| last == &final_thread);
    if !already_current {
        events.push((
            "thread_updated",
            ServerEvent::ThreadUpdated {
                thread: final_thread.clone(),
            },
        ));
    }
    Ok(final_thread)
}

/// Off-transaction work and outcome of archiving one thread.
pub(super) struct PreparedThreadArchive {
    prepared_outputs: HashMap<String, PreparedTerminalOutputs>,
    process_outcome: ArchiveProcessOutcome,
}

impl Default for PreparedThreadArchive {
    fn default() -> Self {
        Self {
            prepared_outputs: HashMap::new(),
            process_outcome: ArchiveProcessOutcome::Stopped,
        }
    }
}

/// Whether every session process was confirmed gone before the archive commits.
pub(super) enum ArchiveProcessOutcome {
    Stopped,
    Failed { message: String, detail: Value },
}

impl ArchiveProcessOutcome {
    fn from_error(error: crate::runtime::session_processes::SessionProcessCleanupError) -> Self {
        use crate::runtime::session_processes::SessionProcessCleanupError;
        match error {
            SessionProcessCleanupError::Inspect(reason) => Self::Failed {
                message: format!("could not inspect session processes before archiving: {reason}"),
                detail: json!({ "reason": "inspect_failed", "message": reason }),
            },
            SessionProcessCleanupError::Surviving(processes) => {
                let listed = processes
                    .iter()
                    .take(8)
                    .map(|process| format!("pid {} ({})", process.pid, process.command))
                    .collect::<Vec<_>>()
                    .join(", ");
                let extra = if processes.len() > 8 {
                    format!(", and {} more", processes.len() - 8)
                } else {
                    String::new()
                };
                Self::Failed {
                    message: format!(
                        "could not stop all session processes before archiving: {listed}{extra}"
                    ),
                    detail: json!({
                        "reason": "surviving_processes",
                        "processes": processes,
                    }),
                }
            }
        }
    }
}

/// Fold a cancellation plan into the archive outcome while keeping its events in order.
fn merge_cancel_outcome(target: &mut Outcome, source: Outcome) {
    target.events.extend(source.events);
    target.actions.extend(source.actions);
    target.data = source.data;
    if let Some(cleanup) = source.terminal_cleanup {
        match target.terminal_cleanup.as_mut() {
            Some(existing) => existing
                .cancelled_approvals
                .extend(cleanup.cancelled_approvals),
            None => target.terminal_cleanup = Some(cleanup),
        }
    }
}

/// Record one running task closed by archive and queue its post-commit notification when armed.
///
/// The action executes after the commit: a rejected archive keeps the committed cancellation and
/// notifies the armed task, while a successful archive stamps `archived_at` first and the wake
/// helper skips archived threads.
fn record_closed_thread_background_task(outcome: &mut Outcome, task: BackgroundTaskSummary) {
    if task.wake_policy == BackgroundTaskWakePolicy::OnCompletion {
        outcome.actions.push(Action::NotifyBackgroundTask {
            task: Box::new(task.clone()),
            force: true,
        });
    }
    outcome.events.push((
        "background_task_updated",
        ServerEvent::BackgroundTaskUpdated { task },
    ));
}

/// Reject an archive whose prepared process cleanup did not confirm every session process gone.
fn reject_archive_cleanup_failure(outcome: &mut Outcome, message: String, detail: Value) {
    outcome.status = CommandStatus::Rejected;
    outcome.error = Some(ErrorBody {
        code: ErrorCode::InvalidState,
        message,
        detail: Some(detail.to_string()),
    });
    outcome.data = json!({});
}

impl Actor {
    /// Apply an explicit operator rename and lock the title against automatic renames.
    pub(super) async fn plan_thread_rename(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        thread_id: &str,
        title: String,
        now: i64,
    ) -> Result<Outcome, CoreError> {
        let title = title.trim().to_owned();
        if title.is_empty() {
            return Ok(Outcome::rejected_with(
                thread_id,
                ErrorCode::ValidationFailed,
                "thread title must not be empty",
            ));
        }
        let mut thread = load_thread(transaction, thread_id)
            .await?
            .ok_or(CoreError::NotFound)?;
        sqlx::query(
            "UPDATE proj_threads SET title = ?, title_locked = 1, updated_at = ? \
             WHERE thread_id = ?",
        )
        .bind(&title)
        .bind(now)
        .bind(thread_id)
        .execute(&mut **transaction)
        .await?;
        thread.title = title.clone();
        thread.updated_at = now;

        let mut outcome = Outcome::accepted(thread_id);
        outcome
            .events
            .push(("thread_renamed", ServerEvent::ThreadRenamed { thread }));
        outcome.data = json!({ "thread_id": thread_id, "title": title });
        Ok(outcome)
    }
    /// Change the collaboration mode of a thread.
    ///
    /// Entering orchestrator mode applies the built-in orchestrator routing profile, resets the
    /// provider session and, for a thread that already has completed turns, generates a pending
    /// handoff brief for the first main-session turn. Leaving orchestrator mode refuses while an
    /// Agent Team playbook run is active and clears any pending handoff brief.
    pub(super) async fn plan_thread_set_team_mode(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        params: ThreadSetTeamModeParams,
        now: i64,
    ) -> Result<Outcome, CoreError> {
        let thread_id = params.thread_id;
        if params.mode == ThreadTeamMode::Unknown {
            return Ok(Outcome::rejected_with(
                &thread_id,
                ErrorCode::ValidationFailed,
                "unknown thread team mode",
            ));
        }
        let Some(mut thread) = load_thread(transaction, &thread_id).await? else {
            return Ok(thread_not_found(&thread_id));
        };
        if thread.archived_at.is_some() {
            return Ok(Outcome::rejected_with(
                &thread_id,
                ErrorCode::InvalidState,
                "an archived thread cannot change team mode",
            ));
        }
        let mut outcome = Outcome::accepted(&thread_id);
        match params.mode {
            ThreadTeamMode::Orchestrator => {
                let entering = thread.team_mode != ThreadTeamMode::Orchestrator;
                let routing = self.resolve_orchestrator_routing_in_tx(transaction).await?;
                let (provider, model, reasoning_effort) = match routing {
                    Some((provider, model, effort)) => (
                        provider,
                        model,
                        effort.or_else(|| thread.reasoning_effort.clone()),
                    ),
                    None => (
                        thread.provider.clone(),
                        thread.model.clone(),
                        thread.reasoning_effort.clone(),
                    ),
                };
                let completed =
                    completed_turns_in_order(list_turns(transaction, &thread_id).await?);
                let (promotion_turn_id, promotion_rounds) = promotion_anchors(&completed);
                let brief = if entering {
                    build_handoff_brief_in_tx(transaction, &thread, &completed).await?
                } else {
                    None
                };
                let reset_session = entering
                    || provider != thread.provider
                    || model != thread.model
                    || reasoning_effort != thread.reasoning_effort;
                if reset_session && let Some(session_id) = thread.provider_session_id.clone() {
                    outcome.actions.push(Action::CloseProviderSession {
                        provider: thread.provider.clone(),
                        session_id,
                    });
                }
                if entering {
                    sqlx::query(
                        "UPDATE proj_threads SET team_mode = ?, provider = ?, model = ?, \
                         reasoning_effort = ?, provider_session_id = NULL, \
                         context_usage_json = NULL, orchestrator_handoff_brief = ?, \
                         promoted_to_orchestrator_after_turn_id = ?, promoted_discussion_rounds = ?, \
                         updated_at = ? WHERE thread_id = ?",
                    )
                    .bind(ThreadTeamMode::Orchestrator.as_str())
                    .bind(&provider)
                    .bind(&model)
                    .bind(&reasoning_effort)
                    .bind(brief.as_deref())
                    .bind(&promotion_turn_id)
                    .bind(promotion_rounds.map(i64::from))
                    .bind(now)
                    .bind(&thread_id)
                    .execute(&mut **transaction)
                    .await?;
                } else if reset_session {
                    sqlx::query(
                        "UPDATE proj_threads SET team_mode = ?, provider = ?, model = ?, \
                         reasoning_effort = ?, provider_session_id = NULL, \
                         context_usage_json = NULL, updated_at = ? WHERE thread_id = ?",
                    )
                    .bind(ThreadTeamMode::Orchestrator.as_str())
                    .bind(&provider)
                    .bind(&model)
                    .bind(&reasoning_effort)
                    .bind(now)
                    .bind(&thread_id)
                    .execute(&mut **transaction)
                    .await?;
                } else {
                    sqlx::query(
                        "UPDATE proj_threads SET team_mode = ?, provider = ?, model = ?, \
                         reasoning_effort = ?, updated_at = ? WHERE thread_id = ?",
                    )
                    .bind(ThreadTeamMode::Orchestrator.as_str())
                    .bind(&provider)
                    .bind(&model)
                    .bind(&reasoning_effort)
                    .bind(now)
                    .bind(&thread_id)
                    .execute(&mut **transaction)
                    .await?;
                }
                thread.team_mode = ThreadTeamMode::Orchestrator;
                thread.provider = provider;
                thread.model = model;
                thread.reasoning_effort = reasoning_effort;
                if entering {
                    thread.promoted_to_orchestrator_after_turn_id = promotion_turn_id;
                    thread.promoted_discussion_rounds = promotion_rounds;
                }
                if reset_session {
                    thread.provider_session_id = None;
                    thread.context_usage = None;
                }
                thread.updated_at = now;
            }
            ThreadTeamMode::Standard => {
                let runs = list_playbook_runs_in_tx(transaction, &thread_id).await?;
                if runs.iter().any(|run| is_active_playbook_run(run.status)) {
                    return Ok(Outcome::rejected_with(
                        &thread_id,
                        ErrorCode::InvalidState,
                        "a thread with an active Agent Team playbook run cannot switch to \
                         standard mode; cancel the run first",
                    ));
                }
                sqlx::query(
                    "UPDATE proj_threads SET team_mode = ?, orchestrator_handoff_brief = NULL, \
                     promoted_to_orchestrator_after_turn_id = NULL, promoted_discussion_rounds = NULL, \
                     updated_at = ? WHERE thread_id = ?",
                )
                .bind(ThreadTeamMode::Standard.as_str())
                .bind(now)
                .bind(&thread_id)
                .execute(&mut **transaction)
                .await?;
                thread.team_mode = ThreadTeamMode::Standard;
                thread.promoted_to_orchestrator_after_turn_id = None;
                thread.promoted_discussion_rounds = None;
                thread.updated_at = now;
            }
            ThreadTeamMode::Unknown => unreachable!("unknown team mode rejected above"),
        }
        outcome.events.push((
            "thread_updated",
            ServerEvent::ThreadUpdated {
                thread: thread.clone(),
            },
        ));
        outcome.data = serde_json::to_value(ThreadSetTeamModeResult { thread })?;
        Ok(outcome)
    }

    /// Resolve the built-in orchestrator routing profile inside the caller's transaction.
    ///
    /// Returns `None` when the built-in profile cannot be resolved or carries no usable
    /// provider/model; callers then keep the thread's current routing fields.
    pub(super) async fn resolve_orchestrator_routing_in_tx(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
    ) -> Result<Option<(String, String, Option<String>)>, CoreError> {
        let records = list_agent_profile_records_in_tx(transaction).await?;
        let summaries = self.providers.summaries();
        let Some(profile) = agent_team_agents::resolve_effective_agent(
            BUILTIN_AGENT_ORCHESTRATOR,
            &records,
            &summaries,
        ) else {
            return Ok(None);
        };
        let provider = profile.provider.trim().to_owned();
        let model = profile.model.trim().to_owned();
        if provider.is_empty() || model.is_empty() {
            return Ok(None);
        }
        let reasoning_effort = profile
            .reasoning_effort
            .map(|effort| effort.trim().to_owned())
            .filter(|effort| !effort.is_empty());
        Ok(Some((provider, model, reasoning_effort)))
    }

    /// Promote a thread into orchestrator team mode.
    ///
    /// The promotion preserves every existing turn, artifact and timeline entry, applies the
    /// built-in orchestrator routing profile (overridden by explicit non-empty parameters), resets
    /// the provider session and clears the reported context usage. A thread with completed history
    /// gets a pending handoff brief for its first main-session turn; the optional `message`
    /// continuation is queued and dispatched through the normal submit path, and the
    /// `orchestrator-delivery` workflow starts automatically for a thread with existing history
    /// unless `start_workflow` overrides it.
    pub(super) async fn plan_thread_promote_to_orchestrator(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        params: ThreadPromoteToOrchestratorParams,
        now: i64,
    ) -> Result<Outcome, CoreError> {
        let thread_id = params.thread_id;
        let Some(mut thread) = load_thread(transaction, &thread_id).await? else {
            return Ok(thread_not_found(&thread_id));
        };
        if thread.archived_at.is_some() {
            return Ok(Outcome::rejected_with(
                &thread_id,
                ErrorCode::InvalidState,
                "an archived thread cannot change team mode",
            ));
        }
        let trimmed = |value: Option<String>| value.map(|raw| raw.trim().to_owned());
        let provider_override = trimmed(params.provider);
        let model_override = trimmed(params.model);
        let reasoning_effort_override = trimmed(params.reasoning_effort);
        let message = trimmed(params.message);
        for (value, field) in [
            (provider_override.as_deref(), "provider"),
            (model_override.as_deref(), "model"),
            (reasoning_effort_override.as_deref(), "reasoning_effort"),
            (message.as_deref(), "message"),
        ] {
            if value == Some("") {
                return Ok(Outcome::rejected_with(
                    &thread_id,
                    ErrorCode::ValidationFailed,
                    format!("{field} must not be empty"),
                ));
            }
        }

        let turns = list_turns(transaction, &thread_id).await?;
        let completed = completed_turns_in_order(turns);
        let has_history = !completed.is_empty();
        let (promotion_turn_id, promotion_rounds) = promotion_anchors(&completed);
        let should_start = params.start_workflow.unwrap_or(has_history);
        // Validate the built-in playbook before mutating any row, so a host without the workflow
        // definition rejects the promotion cleanly instead of committing a half-applied switch.
        if should_start && find_playbook("orchestrator-delivery").is_none() {
            return Ok(Outcome::rejected_with(
                &thread_id,
                ErrorCode::NotFound,
                "agent_team playbook `orchestrator-delivery` does not exist",
            ));
        }

        let routing = self.resolve_orchestrator_routing_in_tx(transaction).await?;
        let profile_provider = routing.as_ref().map(|(provider, _, _)| provider.clone());
        let profile_model = routing.as_ref().map(|(_, model, _)| model.clone());
        let profile_effort = routing.and_then(|(_, _, effort)| effort);
        let submit_provider = provider_override.clone();
        let submit_model = model_override.clone();
        let submit_reasoning_effort = reasoning_effort_override.clone();
        let provider = provider_override
            .or(profile_provider)
            .unwrap_or_else(|| thread.provider.clone());
        let model = model_override
            .or(profile_model)
            .unwrap_or_else(|| thread.model.clone());
        let reasoning_effort = reasoning_effort_override
            .or(profile_effort)
            .or_else(|| thread.reasoning_effort.clone());

        let brief = if has_history {
            build_handoff_brief_in_tx(transaction, &thread, &completed).await?
        } else {
            None
        };

        let mut outcome = Outcome::accepted(&thread_id);
        if let Some(session_id) = thread.provider_session_id.clone() {
            outcome.actions.push(Action::CloseProviderSession {
                provider: thread.provider.clone(),
                session_id,
            });
        }
        sqlx::query(
            "UPDATE proj_threads SET team_mode = ?, provider = ?, model = ?, reasoning_effort = ?, \
             provider_session_id = NULL, context_usage_json = NULL, \
             orchestrator_handoff_brief = ?, promoted_to_orchestrator_after_turn_id = ?, \
             promoted_discussion_rounds = ?, updated_at = ? WHERE thread_id = ?",
        )
        .bind(ThreadTeamMode::Orchestrator.as_str())
        .bind(&provider)
        .bind(&model)
        .bind(&reasoning_effort)
        .bind(brief.as_deref())
        .bind(&promotion_turn_id)
        .bind(promotion_rounds.map(i64::from))
        .bind(now)
        .bind(&thread_id)
        .execute(&mut **transaction)
        .await?;
        thread.team_mode = ThreadTeamMode::Orchestrator;
        thread.provider = provider;
        thread.model = model;
        thread.reasoning_effort = reasoning_effort;
        thread.provider_session_id = None;
        thread.context_usage = None;
        thread.promoted_to_orchestrator_after_turn_id = promotion_turn_id;
        thread.promoted_discussion_rounds = promotion_rounds;
        thread.updated_at = now;

        if let Some(message_text) = message.as_deref() {
            let submit = self
                .plan_message_submit(
                    transaction,
                    MessageSubmitParams {
                        thread_id: thread_id.clone(),
                        message: UserMessage {
                            text: message_text.to_owned(),
                            attachments: Vec::new(),
                        },
                        dispatch_mode: DispatchMode::StartImmediately,
                        delivery_intent: DeliveryIntent::default(),
                        provider: submit_provider,
                        model: submit_model,
                        reasoning_effort: submit_reasoning_effort,
                        permission_mode: None,
                        interaction_mode: None,
                    },
                    now,
                    None,
                    None,
                    None,
                )
                .await?;
            if submit.status != CommandStatus::Accepted {
                let mut merged = merge_prior_outcome(outcome, submit);
                ensure_current_thread_event(transaction, &thread_id, &mut merged.events).await?;
                return Ok(merged);
            }
            merge_outcome_parts(&mut outcome, submit);
        }

        let mut playbook_run = list_playbook_runs_in_tx(transaction, &thread_id)
            .await?
            .into_iter()
            .rev()
            .find(|run| {
                is_orchestrator_delivery(&run.playbook_id) && is_active_playbook_run(run.status)
            });
        if playbook_run.is_none() && should_start {
            let goal = promote_workflow_goal(message.as_deref(), &completed, &thread.title);
            let start = self
                .plan_agent_team_playbook_run_start(
                    transaction,
                    AgentTeamPlaybookRunStartParams {
                        thread_id: thread_id.clone(),
                        playbook_id: "orchestrator-delivery".to_owned(),
                        parent_turn_id: None,
                        goal: Some(goal),
                        permission_mode: None,
                    },
                    now,
                )
                .await?;
            if start.status != CommandStatus::Accepted {
                let mut merged = merge_prior_outcome(outcome, start);
                ensure_current_thread_event(transaction, &thread_id, &mut merged.events).await?;
                return Ok(merged);
            }
            let result: AgentTeamPlaybookRunStartResult =
                serde_json::from_value(start.data.clone()).unwrap_or_default();
            playbook_run = Some(result.run);
            merge_outcome_parts(&mut outcome, start);
        }

        let final_thread =
            ensure_current_thread_event(transaction, &thread_id, &mut outcome.events).await?;
        outcome.data = serde_json::to_value(ThreadPromoteToOrchestratorResult {
            thread: final_thread,
            playbook_run,
        })?;
        Ok(outcome)
    }

    /// Prepare the off-transaction work of archiving one thread.
    ///
    /// A live turn is sealed and asked to cancel first, then every process tagged for the thread
    /// (including detached descendants) is terminated synchronously. Cancellation and cleanup run
    /// before the archive transaction opens, so a cleanup failure leaves `archived_at` untouched.
    pub(super) async fn prepare_thread_archive(
        &self,
        thread_id: &str,
    ) -> Result<PreparedThreadArchive, CoreError> {
        let Some(thread) = self.storage.get_thread(thread_id).await? else {
            return Ok(PreparedThreadArchive::default());
        };
        let rows = sqlx::query(
            "SELECT turn_id, status FROM proj_turns WHERE thread_id = ? \
             ORDER BY ordinal, created_at",
        )
        .bind(thread_id)
        .fetch_all(self.storage.read_pool())
        .await?;
        let mut active_turns = Vec::new();
        for row in &rows {
            let status: String = row.try_get("status")?;
            if matches!(
                status.as_str(),
                "preparing" | "running" | "waiting_approval"
            ) {
                active_turns.push(row.try_get::<String, _>("turn_id")?);
            }
        }
        let mut prepared_outputs = HashMap::new();
        for turn_id in &active_turns {
            let prepared = self
                .prepare_terminal_outputs(thread_id, turn_id, TerminalSealMode::Prefix)
                .await;
            prepared_outputs.insert(turn_id.clone(), prepared);
        }
        // Stop the tagged process tree before telling the supervisor to cancel: a provider child
        // that dies first would take the process-group and parent links of its hidden-environment
        // platform descendants with it before this scan could attribute them.
        let process_outcome =
            match crate::runtime::session_processes::stop_thread_processes(thread_id).await {
                Ok(processes) => {
                    tracing::info!(
                        %thread_id,
                        stopped = processes.len(),
                        "stopped session processes for archived thread"
                    );
                    ArchiveProcessOutcome::Stopped
                }
                Err(error) => ArchiveProcessOutcome::from_error(error),
            };
        // Stop Agent Team child runs of this thread alongside its main turn: the tagged process
        // tree kill below also reaches child sessions, and their supervisor slots cancel here.
        self.supervisor.cancel_all_agent_team_for_thread(thread_id);
        for turn_id in &active_turns {
            self.supervisor.request_cancel(turn_id);
        }

        // A cancelled worker finishes its provider cancel handshake and removes its slot before
        // any late process could be spawned; the cleanup above already killed its process tree.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(6);
        while (active_turns
            .iter()
            .any(|turn_id| self.supervisor.is_active(turn_id))
            || self.supervisor.has_active_agent_team_for_thread(thread_id))
            && tokio::time::Instant::now() < deadline
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }

        if matches!(process_outcome, ArchiveProcessOutcome::Stopped)
            && let Some(adapter) = self.providers.get(&thread.provider)
            && let Err(error) = adapter
                .release_thread_processes(thread_id, thread.provider_session_id.as_deref())
                .await
        {
            tracing::warn!(
                %thread_id,
                provider = %thread.provider,
                %error,
                "releasing an archived thread's provider state failed"
            );
        }

        Ok(PreparedThreadArchive {
            prepared_outputs,
            process_outcome,
        })
    }

    /// Archive a thread after stopping everything it started.
    ///
    /// Active turns are cancelled with their queued messages and running background tasks, and the
    /// thread is stamped archived only when the process cleanup prepared before the transaction
    /// confirmed every session process gone. A failed cleanup still commits the turn cancellations
    /// so the aborted session keeps a truthful state, but rejects the archive without stamping
    /// `archived_at`.
    pub(super) async fn plan_thread_archive(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        thread_id: &str,
        mut prepared: PreparedThreadArchive,
        now: i64,
    ) -> Result<Outcome, CoreError> {
        if load_thread(transaction, thread_id).await?.is_none() {
            return Ok(thread_not_found(thread_id));
        };
        let turns = list_turns(transaction, thread_id).await?;
        let had_live_turns = turns
            .iter()
            .any(|turn| is_active(turn.status) || turn.status == TurnStatus::Queued);
        let mut outcome = Outcome::accepted(thread_id);
        for turn in turns.iter().filter(|turn| is_active(turn.status)) {
            let cancel = self
                .plan_turn_cancel(
                    transaction,
                    thread_id,
                    &turn.turn_id,
                    true,
                    prepared.prepared_outputs.remove(&turn.turn_id),
                    now,
                )
                .await?;
            merge_cancel_outcome(&mut outcome, cancel);
        }
        for turn in turns
            .iter()
            .filter(|turn| turn.status == TurnStatus::Queued)
        {
            let cancel = self
                .plan_queued_turn_cancel(transaction, thread_id, &turn.turn_id, now)
                .await?;
            merge_cancel_outcome(&mut outcome, cancel);
        }
        for task in Storage::close_running_background_tasks_for_thread_in_tx(
            transaction,
            thread_id,
            BackgroundTaskStatus::Cancelled,
            now,
        )
        .await?
        {
            record_closed_thread_background_task(&mut outcome, task);
        }
        let (cancelled_agent_team_workers, cancelled_agent_team_approvals) =
            super::agent_team::cancel_agent_team_workers_for_thread_in_tx(
                transaction,
                thread_id,
                now,
            )
            .await?;
        for worker in &cancelled_agent_team_workers {
            outcome.events.push((
                "agent_team_worker_updated",
                ServerEvent::AgentTeamWorkerUpdated {
                    worker: Box::new(worker.clone()),
                },
            ));
        }
        for approval in &cancelled_agent_team_approvals {
            outcome.events.push((
                "approval_resolved",
                ServerEvent::ApprovalResolved {
                    approval: approval.clone(),
                },
            ));
        }
        if !cancelled_agent_team_approvals.is_empty() {
            outcome.actions.push(Action::ReleaseAgentTeamApprovals {
                thread_id: thread_id.to_owned(),
                approvals: cancelled_agent_team_approvals,
            });
        }
        if had_live_turns {
            // Cancellation holds the queue while active; every queued turn is cancelled here too,
            // so an archived or retryable thread must not stay stuck queue-held.
            let reset = sqlx::query(
                "UPDATE proj_threads SET queue_held = 0, updated_at = ? \
                 WHERE thread_id = ? AND queue_held = 1",
            )
            .bind(now)
            .bind(thread_id)
            .execute(&mut **transaction)
            .await?;
            if reset.rows_affected() > 0
                && let Some(thread_after) = load_thread(transaction, thread_id).await?
            {
                outcome.events.push((
                    "thread_updated",
                    ServerEvent::ThreadUpdated {
                        thread: thread_after,
                    },
                ));
                outcome.events.push((
                    "queue_changed",
                    ServerEvent::QueueChanged {
                        thread_id: thread_id.to_owned(),
                        queue_held: false,
                        queued_turn_ids: Vec::new(),
                    },
                ));
            }
        }

        if let ArchiveProcessOutcome::Failed { message, detail } = prepared.process_outcome {
            reject_archive_cleanup_failure(&mut outcome, message, detail);
            return Ok(outcome);
        }

        let Some(mut thread) = load_thread(transaction, thread_id).await? else {
            return Ok(thread_not_found(thread_id));
        };
        sqlx::query("UPDATE proj_threads SET archived_at = ?, updated_at = ? WHERE thread_id = ?")
            .bind(now)
            .bind(now)
            .bind(thread_id)
            .execute(&mut **transaction)
            .await?;
        thread.archived_at = Some(now);
        thread.updated_at = now;
        if let Some(action) = workspace_unwatch_if_unused(transaction, &thread.workspace_id).await?
        {
            outcome.actions.push(action);
        }
        outcome.events.push((
            "thread_updated",
            ServerEvent::ThreadUpdated {
                thread: thread.clone(),
            },
        ));
        outcome.data = serde_json::to_value(&thread)?;
        Ok(outcome)
    }
    /// Clear a thread's archive marker and commit its refreshed projection.
    pub(super) async fn plan_thread_unarchive(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        thread_id: &str,
        now: i64,
    ) -> Result<Outcome, CoreError> {
        let Some(mut thread) = load_thread(transaction, thread_id).await? else {
            return Ok(thread_not_found(thread_id));
        };
        if thread_has_active_turns(transaction, thread_id).await? {
            return Ok(thread_lifecycle_busy(thread_id, "unarchived"));
        }
        sqlx::query(
            "UPDATE proj_threads SET archived_at = NULL, updated_at = ? WHERE thread_id = ?",
        )
        .bind(now)
        .bind(thread_id)
        .execute(&mut **transaction)
        .await?;
        thread.archived_at = None;
        thread.updated_at = now;
        let mut outcome = Outcome::accepted(thread_id);
        if let Some(action) = workspace_watch_action(transaction, &thread.workspace_id).await? {
            outcome.actions.push(action);
        }
        outcome.events.push((
            "thread_updated",
            ServerEvent::ThreadUpdated {
                thread: thread.clone(),
            },
        ));
        outcome.data = serde_json::to_value(&thread)?;
        Ok(outcome)
    }
    /// Stamp a thread pinned and commit its refreshed projection.
    ///
    /// The pin time is the command's receipt time. An archived thread is rejected without any
    /// mutation, because arrangement commands only act on the active inbox.
    pub(super) async fn plan_thread_pin(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        thread_id: &str,
        now: i64,
    ) -> Result<Outcome, CoreError> {
        let Some(mut thread) = load_thread(transaction, thread_id).await? else {
            return Ok(thread_not_found(thread_id));
        };
        if thread.archived_at.is_some() {
            return Ok(thread_arrangement_archived(thread_id, "pinned"));
        }
        sqlx::query("UPDATE proj_threads SET pinned_at = ?, updated_at = ? WHERE thread_id = ?")
            .bind(now)
            .bind(now)
            .bind(thread_id)
            .execute(&mut **transaction)
            .await?;
        thread.pinned_at = Some(now);
        thread.updated_at = now;
        arrangement_accepted(thread)
    }
    /// Clear a thread's pin marker and commit its refreshed projection.
    pub(super) async fn plan_thread_unpin(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        thread_id: &str,
        now: i64,
    ) -> Result<Outcome, CoreError> {
        let Some(mut thread) = load_thread(transaction, thread_id).await? else {
            return Ok(thread_not_found(thread_id));
        };
        sqlx::query("UPDATE proj_threads SET pinned_at = NULL, updated_at = ? WHERE thread_id = ?")
            .bind(now)
            .bind(thread_id)
            .execute(&mut **transaction)
            .await?;
        thread.pinned_at = None;
        thread.updated_at = now;
        arrangement_accepted(thread)
    }
    /// Remove a thread and every row that belongs to it, committing one deletion event.
    ///
    /// Turns (queued ones included), approvals, checkpoints and pull-request rows go first, then
    /// the thread row. Project, workspace and filesystem state stay untouched. The provider session
    /// was already closed before this transaction opened.
    pub(super) async fn plan_thread_delete(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        thread_id: &str,
    ) -> Result<Outcome, CoreError> {
        self.delete_thread_rows(transaction, thread_id, None).await
    }
    /// Remove an archived thread only while it is still archived and, when a cutoff is supplied,
    /// archived at or before that cutoff.
    ///
    /// The archived state is validated inside the same transaction that deletes the rows, so a
    /// thread that was unarchived after the caller's pre-check is left untouched.
    pub(super) async fn plan_thread_cleanup(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        thread_id: &str,
        archived_before: Option<i64>,
    ) -> Result<Outcome, CoreError> {
        self.delete_thread_rows(transaction, thread_id, Some(archived_before))
            .await
    }
    /// Delete one thread, optionally requiring it to still be archived at or before a cutoff.
    async fn delete_thread_rows(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        thread_id: &str,
        archived_guard: Option<Option<i64>>,
    ) -> Result<Outcome, CoreError> {
        let Some(thread) = load_thread(transaction, thread_id).await? else {
            return Ok(thread_not_found(thread_id));
        };
        if let Some(archived_before) = archived_guard {
            let Some(archived_at) = thread.archived_at else {
                return Ok(Outcome::rejected_with(
                    thread_id,
                    ErrorCode::InvalidState,
                    "thread is no longer archived",
                ));
            };
            if let Some(cutoff) = archived_before
                && archived_at > cutoff
            {
                return Ok(Outcome::rejected_with(
                    thread_id,
                    ErrorCode::InvalidState,
                    "thread is not past the retention period",
                ));
            }
        }
        if thread_has_active_turns(transaction, thread_id).await? {
            return Ok(thread_lifecycle_busy(thread_id, "deleted"));
        }
        let active_agent_team_workers: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM proj_agent_team_workers WHERE parent_thread_id = ? \
             AND status IN ('queued', 'preparing', 'running', 'waiting_approval')",
        )
        .bind(thread_id)
        .fetch_one(&mut **transaction)
        .await?;
        if active_agent_team_workers > 0 {
            return Ok(Outcome::rejected_with(
                thread_id,
                ErrorCode::InvalidState,
                "a thread with active or queued Agent Team workers cannot be deleted; wait for \
                 them to finish or cancel them first",
            ));
        }
        let agent_team_worker_ids: Vec<String> = sqlx::query_scalar(
            "SELECT worker_id FROM proj_agent_team_workers WHERE parent_thread_id = ?",
        )
        .bind(thread_id)
        .fetch_all(&mut **transaction)
        .await?;
        if agent_team_worker_ids.iter().any(|worker_id| {
            self.reservation_held(&Self::agent_team_merge_operation_key(worker_id))
        }) {
            return Ok(Outcome::rejected_with(
                thread_id,
                ErrorCode::InvalidState,
                "a thread whose Agent Team worktree merge is in progress cannot be deleted",
            ));
        }
        let pending_agent_team_sql = format!(
            "SELECT {APPROVAL_COLUMNS} FROM proj_approvals \
             WHERE thread_id = ? AND agent_team_worker_id IS NOT NULL AND status = 'pending' \
             ORDER BY created_at, approval_id"
        );
        let pending_agent_team_rows = sqlx::query(AssertSqlSafe(pending_agent_team_sql))
            .bind(thread_id)
            .fetch_all(&mut **transaction)
            .await?;
        let pending_agent_team_approvals = pending_agent_team_rows
            .iter()
            .map(approval_from_row)
            .collect::<Result<Vec<_>, _>>()?;
        for statement in [
            "DELETE FROM proj_approvals WHERE thread_id = ?",
            "DELETE FROM proj_turns WHERE thread_id = ?",
            "DELETE FROM checkpoints WHERE thread_id = ?",
            "DELETE FROM proj_pull_requests WHERE thread_id = ?",
            "DELETE FROM proj_agent_team_workers WHERE parent_thread_id = ?",
        ] {
            sqlx::query(statement)
                .bind(thread_id)
                .execute(&mut **transaction)
                .await?;
        }
        sqlx::query("DELETE FROM proj_threads WHERE thread_id = ?")
            .bind(thread_id)
            .execute(&mut **transaction)
            .await?;
        remove_thread_session_documents(self.storage.data_dir(), thread_id).await;
        let mut outcome = Outcome::accepted(thread_id);
        if !pending_agent_team_approvals.is_empty() {
            outcome.actions.push(Action::ReleaseAgentTeamApprovals {
                thread_id: thread_id.to_owned(),
                approvals: pending_agent_team_approvals,
            });
        }
        if let Some(action) = workspace_unwatch_if_unused(transaction, &thread.workspace_id).await?
        {
            outcome.actions.push(action);
        }
        outcome.events.push((
            "thread_deleted",
            ServerEvent::ThreadDeleted {
                thread_id: thread_id.to_owned(),
            },
        ));
        outcome.data = json!({ "thread_id": thread_id });
        Ok(outcome)
    }
    /// Snapshot the provider session of a thread that is about to be deleted.
    ///
    /// The close itself is dispatched detached only after the delete transaction commits; a
    /// rejected delete therefore keeps its session and a slow provider never stalls the actor.
    pub(super) async fn prepare_thread_session_close(
        &self,
        thread_id: &str,
    ) -> Option<(String, String)> {
        self.supervisor.cancel_all_agent_team_for_thread(thread_id);
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while self.supervisor.has_active_agent_team_for_thread(thread_id)
            && tokio::time::Instant::now() < deadline
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let Ok(Some(thread)) = self.storage.get_thread(thread_id).await else {
            return None;
        };
        let session_id = thread.provider_session_id?;
        Some((thread.provider, session_id))
    }
    ///
    /// The reply is sent by the caller only after this returns, so a title change reaches the event
    /// stream before the effect that produced it is marked done. An automatic rename leaves a
    /// locked title untouched and skips a title that already matches: the lock and the current
    /// title are read inside the same transaction that would rewrite it, so a manual rename that
    /// commits first always wins. An `expected_title` additionally bounds an automatic rename to a
    /// thread that still carries that title, which keeps a generated title from replacing one that
    /// arrived first.
    pub(super) async fn rename_thread(
        &self,
        thread_id: String,
        title: String,
        auto: bool,
        expected_title: Option<String>,
    ) -> Result<(), CoreError> {
        let title = if auto { title.trim().to_owned() } else { title };
        let now = crate::now_ms();
        let mut transaction = self.storage.begin_write().await?;
        let mut thread = load_thread(&mut transaction, &thread_id)
            .await?
            .ok_or(CoreError::NotFound)?;
        if let Some(expected) = expected_title.as_deref()
            && thread.title != expected
        {
            return Ok(());
        }
        if auto && title_is_locked(&mut transaction, &thread_id).await? {
            return Ok(());
        }
        if auto && title == thread.title {
            return Ok(());
        }
        sqlx::query("UPDATE proj_threads SET title = ?, updated_at = ? WHERE thread_id = ?")
            .bind(&title)
            .bind(now)
            .bind(&thread_id)
            .execute(&mut *transaction)
            .await?;
        thread.title = title;
        thread.updated_at = now;
        self.finalize(
            transaction,
            &thread_id,
            &[("thread_updated", ServerEvent::ThreadUpdated { thread })],
            None,
            now,
        )
        .await
    }
    pub(super) async fn handle_thread_create_command(
        &self,
        command_id: String,
        params: ThreadCreateParams,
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
            .preflight_thread_create(&mut transaction, params, now)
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
                let keys = if plan.use_worktree {
                    vec![Self::project_operation_key(&plan.params.project_id)]
                } else {
                    Vec::new()
                };
                if !self.reserve_operation(&command_id, &keys) {
                    let response = self
                        .reject_command(
                            &command_id,
                            "",
                            ErrorCode::InvalidState,
                            "a workspace operation is already running for this project".to_owned(),
                            now,
                        )
                        .await;
                    let _ = reply.send(response);
                    return;
                }
                let ports = self.ports.clone();
                let trust = self.trust.clone();
                let requests = self.requests.clone();
                let task_command_id = command_id.clone();
                let task_plan = plan.clone();
                tokio::spawn(async move {
                    let result = run_thread_create_external(ports, trust, task_plan.clone()).await;
                    let _ = requests
                        .send(RuntimeRequest::ThreadCreateReady {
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

    async fn preflight_thread_create(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        params: ThreadCreateParams,
        now: i64,
    ) -> Result<Preflight<ThreadCreatePlan>, CoreError> {
        let project = sqlx::query(
            "SELECT root_path, default_branch, auto_worktree, hidden FROM proj_projects \
             WHERE project_id = ?",
        )
        .bind(&params.project_id)
        .fetch_optional(&mut **transaction)
        .await?;
        let Some(project) = project else {
            return Err(CoreError::InvalidInput(format!(
                "project `{}` does not exist",
                params.project_id
            )));
        };
        let project_root: String = project.try_get("root_path")?;
        let default_branch: String = project.try_get("default_branch")?;
        let auto_worktree: i64 = project.try_get("auto_worktree")?;
        let hidden: i64 = project.try_get("hidden")?;
        let main_workspace = if hidden == 0 {
            let Some(workspace_id) = main_workspace_id(transaction, &params.project_id).await?
            else {
                return Err(CoreError::InvalidState(
                    "project has no main workspace".to_owned(),
                ));
            };
            Some(
                load_workspace(transaction, &workspace_id)
                    .await?
                    .ok_or_else(|| {
                        CoreError::InvalidState("project has no main workspace".to_owned())
                    })?,
            )
        } else {
            None
        };

        // A project whose root directory is not present cannot host a worktree; an explicit
        // worktree request then fails closed instead of silently creating the thread on `main`.
        let root_usable = Path::new(&project_root).is_dir();
        let requested = params.workspace_mode.unwrap_or(WorkspaceMode::Auto);
        let requested_worktree = match requested {
            WorkspaceMode::Main => false,
            WorkspaceMode::Worktree => {
                if !root_usable {
                    return Ok(Preflight::complete(Outcome::rejected_with(
                        "",
                        ErrorCode::GitUnavailable,
                        format!(
                            "project `{}` is not a repository this host can isolate",
                            params.project_id
                        ),
                    )));
                }
                true
            }
            WorkspaceMode::Auto | WorkspaceMode::Unknown => root_usable && auto_worktree != 0,
        };
        let use_worktree = requested_worktree && hidden == 0;
        // An explicit starting branch only applies to a fresh isolated worktree. A request that
        // cannot honor it is rejected instead of silently falling back to the default branch.
        let selected_base_branch = match params.worktree_base_branch.as_deref() {
            Some(base) => {
                if !use_worktree {
                    return Ok(Preflight::complete(Outcome::rejected_with(
                        "",
                        ErrorCode::ValidationFailed,
                        "worktree_base_branch requires a new isolated worktree",
                    )));
                }
                if !valid_branch_name(base) {
                    return Ok(Preflight::complete(Outcome::rejected_with(
                        "",
                        ErrorCode::ValidationFailed,
                        format!("invalid worktree base branch `{base}`"),
                    )));
                }
                Some(base.to_owned())
            }
            None => None,
        };

        let thread_id = uuid::Uuid::now_v7().to_string();
        let title = if params.title.trim().is_empty() {
            super::NEW_THREAD_TITLE.to_owned()
        } else {
            params.title.clone()
        };
        let thread_directory = (hidden != 0).then(|| {
            crate::storage::no_project_thread_directory(self.storage.data_dir(), &thread_id)
        });
        let plan = ThreadCreatePlan {
            params,
            project_root,
            default_branch,
            selected_base_branch,
            hidden,
            main_workspace,
            use_worktree,
            thread_id,
            title,
            thread_directory,
            now,
        };
        if hidden != 0 || use_worktree {
            return Ok(Preflight::External(plan));
        }
        let outcome = self
            .apply_thread_create(
                transaction,
                plan,
                ThreadCreateExecution::Ready(Box::new(ThreadCreateReadyData {
                    workspace: None,
                    setup: None,
                })),
                now,
            )
            .await?;
        Ok(Preflight::complete(outcome))
    }

    pub(super) async fn finish_thread_create(
        &self,
        command_id: String,
        plan: ThreadCreatePlan,
        result: Result<ThreadCreateExecution, CoreError>,
    ) -> Result<CommandResponse, CoreError> {
        let execution = result?;
        let now = plan.now;
        let mut transaction = self.storage.begin_write().await?;
        let outcome = self
            .apply_thread_create(&mut transaction, plan, execution, now)
            .await?;
        self.commit_command_outcome(&command_id, transaction, outcome, now)
            .await
    }

    async fn apply_thread_create(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        plan: ThreadCreatePlan,
        execution: ThreadCreateExecution,
        now: i64,
    ) -> Result<Outcome, CoreError> {
        let (workspace, setup) = match execution {
            ThreadCreateExecution::Ready(data) => (data.workspace, data.setup),
            ThreadCreateExecution::Rejected { code, message } => {
                return Ok(Outcome::rejected_with("", code, message));
            }
        };
        let (workspace_id, created_workspace, watch_workspace) = if let Some(workspace) = workspace
        {
            insert_workspace(transaction, &workspace).await?;
            (
                workspace.workspace_id.clone(),
                Some(workspace.clone()),
                Some(workspace),
            )
        } else if plan.hidden != 0 {
            let workspace_id = uuid::Uuid::now_v7().to_string();
            let thread_directory = plan
                .thread_directory
                .clone()
                .expect("a hidden thread carries its own directory");
            let workspace = Workspace {
                workspace_id,
                project_id: plan.params.project_id.clone(),
                kind: WorkspaceKind::Main,
                status: WorkspaceStatus::Active,
                branch_name: plan.default_branch.clone(),
                worktree_path: thread_directory.to_string_lossy().to_string(),
                created_at: now,
                updated_at: now,
                base_branch: None,
                merge_conflict: None,
                setup_gate: braid_protocol::domain::WorkspaceSetupGate::None,
            };
            insert_workspace(transaction, &workspace).await?;
            (workspace.workspace_id.clone(), None, None)
        } else {
            let main = plan
                .main_workspace
                .as_ref()
                .expect("a visible project has a main workspace");
            (main.workspace_id.clone(), None, Some(main.clone()))
        };

        let thread = created_thread(&plan, &workspace_id, now);
        insert_thread(transaction, &thread).await?;
        let data = serde_json::to_value(&thread)?;
        let mut outcome = Outcome::accepted(thread.thread_id.clone());
        outcome.events.push((
            "thread_created",
            ServerEvent::ThreadCreated {
                thread: thread.clone(),
            },
        ));
        outcome.data = data;

        if let Some(workspace) = &created_workspace {
            outcome.notices.push(WorkspaceNotice {
                workspace_id: workspace.workspace_id.clone(),
                event: ServerEvent::WorkspaceUpdated {
                    workspace: workspace.clone(),
                },
            });
            if let Some(setup) = setup {
                apply_prepared_setup_actions(
                    transaction,
                    &thread,
                    workspace,
                    setup,
                    &mut outcome,
                    now,
                )
                .await?;
            }
            self.outbox
                .enqueue_in_tx(
                    transaction,
                    "sync_pr",
                    Some(&format!("thread:{}", thread.thread_id)),
                    json!({ "thread_id": &thread.thread_id }),
                    PR_SYNC_RETRIES,
                )
                .await?;
        }
        if let Some(workspace) = watch_workspace
            && plan.hidden == 0
        {
            outcome.actions.push(Action::WatchWorkspace {
                workspace_id: workspace.workspace_id,
                path: PathBuf::from(workspace.worktree_path),
            });
        }
        Ok(outcome)
    }

    pub(super) async fn handle_thread_isolate_command(
        &self,
        command_id: String,
        thread_id: String,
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
            .preflight_thread_isolate(&mut transaction, &thread_id, now)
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
                            &thread_id,
                            ErrorCode::InvalidState,
                            "a workspace operation is already running for this project".to_owned(),
                            now,
                        )
                        .await;
                    let _ = reply.send(response);
                    return;
                }
                let ports = self.ports.clone();
                let trust = self.trust.clone();
                let requests = self.requests.clone();
                let task_command_id = command_id.clone();
                let task_plan = plan.clone();
                tokio::spawn(async move {
                    let result = run_thread_isolate_external(ports, trust, task_plan.clone()).await;
                    let _ = requests
                        .send(RuntimeRequest::ThreadIsolateReady {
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

    async fn preflight_thread_isolate(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        thread_id: &str,
        now: i64,
    ) -> Result<Preflight<ThreadIsolatePlan>, CoreError> {
        let Some(thread) = load_thread(transaction, thread_id).await? else {
            return Ok(Preflight::complete(thread_not_found(thread_id)));
        };
        let turns: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM proj_turns WHERE thread_id = ?")
            .bind(thread_id)
            .fetch_one(&mut **transaction)
            .await?;
        if turns > 0 {
            return Ok(Preflight::complete(Outcome::rejected_with(
                thread_id,
                ErrorCode::InvalidState,
                "only a thread without turns can move into an isolated worktree",
            )));
        }
        let project =
            sqlx::query("SELECT root_path, hidden FROM proj_projects WHERE project_id = ?")
                .bind(&thread.project_id)
                .fetch_optional(&mut **transaction)
                .await?;
        let Some(project) = project else {
            return Err(CoreError::InvalidInput(format!(
                "project `{}` does not exist",
                thread.project_id
            )));
        };
        let project_root: String = project.try_get("root_path")?;
        let hidden: i64 = project.try_get("hidden")?;
        if hidden != 0 {
            return Ok(Preflight::complete(Outcome::rejected_with(
                thread_id,
                ErrorCode::ValidationFailed,
                "the hidden space has no isolated worktree",
            )));
        }
        if load_workspace(transaction, &thread.workspace_id)
            .await?
            .is_some_and(|workspace| {
                workspace.kind == WorkspaceKind::Worktree
                    && workspace.status == WorkspaceStatus::Active
            })
        {
            let mut outcome = Outcome::accepted(thread_id);
            outcome.data = serde_json::to_value(&thread)?;
            return Ok(Preflight::complete(outcome));
        }
        if !Path::new(&project_root).is_dir() {
            return Ok(Preflight::complete(Outcome::rejected_with(
                thread_id,
                ErrorCode::GitUnavailable,
                format!(
                    "project `{}` is not a repository this host can isolate",
                    thread.project_id
                ),
            )));
        }
        Ok(Preflight::External(ThreadIsolatePlan {
            thread_id: thread_id.to_owned(),
            project_id: thread.project_id.clone(),
            project_root,
            workspace_id: uuid::Uuid::now_v7().to_string(),
            thread,
            now,
        }))
    }

    pub(super) async fn finish_thread_isolate(
        &self,
        command_id: String,
        plan: ThreadIsolatePlan,
        result: Result<ThreadIsolateExecution, CoreError>,
    ) -> Result<CommandResponse, CoreError> {
        let execution = result?;
        let now = plan.now;
        let mut transaction = self.storage.begin_write().await?;
        let (workspace, thread, setup) = match &execution {
            ThreadIsolateExecution::Ready(data) => (&data.workspace, &data.thread, &data.setup),
            ThreadIsolateExecution::Rejected { code, message } => {
                let outcome = Outcome::rejected_with(&plan.thread_id, *code, message.clone());
                return self
                    .commit_command_outcome(&command_id, transaction, outcome, now)
                    .await;
            }
        };
        let current = load_thread(&mut transaction, &plan.thread_id).await?;
        let turns: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM proj_turns WHERE thread_id = ?")
            .bind(&plan.thread_id)
            .fetch_one(&mut *transaction)
            .await?;
        if current.is_none() || turns > 0 {
            transaction.rollback().await?;
            let _ = self
                .ports
                .git
                .remove_worktree(&plan.project_id, Path::new(&workspace.worktree_path), true)
                .await;
            return self
                .reject_command(
                    &command_id,
                    &plan.thread_id,
                    ErrorCode::InvalidState,
                    "only a thread without turns can move into an isolated worktree".to_owned(),
                    now,
                )
                .await;
        }
        insert_workspace(&mut transaction, workspace).await?;
        sqlx::query("UPDATE proj_threads SET workspace_id = ?, updated_at = ? WHERE thread_id = ?")
            .bind(&workspace.workspace_id)
            .bind(now)
            .bind(&plan.thread_id)
            .execute(&mut *transaction)
            .await?;
        let mut outcome = Outcome::accepted(&plan.thread_id);
        outcome.events.push((
            "thread_updated",
            ServerEvent::ThreadUpdated {
                thread: thread.clone(),
            },
        ));
        outcome.notices.push(WorkspaceNotice {
            workspace_id: workspace.workspace_id.clone(),
            event: ServerEvent::WorkspaceUpdated {
                workspace: workspace.clone(),
            },
        });
        outcome.data = serde_json::to_value(thread)?;
        apply_prepared_setup_actions(
            &mut transaction,
            thread,
            workspace,
            setup.clone(),
            &mut outcome,
            now,
        )
        .await?;
        self.outbox
            .enqueue_in_tx(
                &mut transaction,
                "sync_pr",
                Some(&format!("thread:{}", plan.thread_id)),
                json!({ "thread_id": &plan.thread_id }),
                PR_SYNC_RETRIES,
            )
            .await?;
        outcome.actions.push(Action::WatchWorkspace {
            workspace_id: workspace.workspace_id.clone(),
            path: PathBuf::from(&workspace.worktree_path),
        });
        self.commit_command_outcome(&command_id, transaction, outcome, now)
            .await
    }
}

/// A validated thread creation waiting for its external worktree or directory work.
#[derive(Clone)]
pub(super) struct ThreadCreatePlan {
    pub(super) params: ThreadCreateParams,
    pub(super) project_root: String,
    pub(super) default_branch: String,
    pub(super) selected_base_branch: Option<String>,
    pub(super) hidden: i64,
    pub(super) main_workspace: Option<Workspace>,
    pub(super) use_worktree: bool,
    pub(super) thread_id: String,
    pub(super) title: String,
    pub(super) thread_directory: Option<PathBuf>,
    pub(super) now: i64,
}

/// Successful external data of one thread creation.
pub(super) struct ThreadCreateReadyData {
    pub(super) workspace: Option<Workspace>,
    pub(super) setup: Option<PreparedSetupActions>,
}

/// Result of the worktree/directory work of one thread creation.
pub(super) enum ThreadCreateExecution {
    Ready(Box<ThreadCreateReadyData>),
    Rejected { code: ErrorCode, message: String },
}

/// A validated thread isolation waiting for its new worktree.
#[derive(Clone)]
pub(super) struct ThreadIsolatePlan {
    pub(super) thread_id: String,
    pub(super) project_id: String,
    pub(super) project_root: String,
    pub(super) workspace_id: String,
    pub(super) thread: Thread,
    pub(super) now: i64,
}

/// Successful external data of one thread isolation.
pub(super) struct ThreadIsolateReadyData {
    pub(super) workspace: Workspace,
    pub(super) thread: Thread,
    pub(super) setup: PreparedSetupActions,
}

/// Result of the worktree work of one thread isolation.
pub(super) enum ThreadIsolateExecution {
    Ready(Box<ThreadIsolateReadyData>),
    Rejected { code: ErrorCode, message: String },
}

/// One setup action already evaluated against the workspace config and trust store.
#[derive(Clone)]
pub(super) enum PreparedSetupAction {
    Started {
        action_id: String,
        commands: Vec<QuickActionCommand>,
        pty_session_id: String,
        running: bool,
    },
    Failed {
        action_id: String,
        commands: Vec<QuickActionCommand>,
        message: String,
    },
    Pending {
        record: ActionApprovalRecord,
        commands: Vec<QuickActionCommand>,
    },
}

/// Setup actions whose config, trust and terminal work already completed outside the actor.
#[derive(Clone)]
pub(super) struct PreparedSetupActions {
    pub(super) warnings: Vec<TrustWarning>,
    pub(super) parse_failed: bool,
    pub(super) items: Vec<PreparedSetupAction>,
    pub(super) bootstrap: WorktreeBootstrapOutcome,
    pub(super) setup_startup: WorktreeSetupStartup,
    /// Whether the workspace must hold its first turn until setup settles or the operator decides.
    pub(super) gate_wait: bool,
    /// Whether a detached completion poll should release the gate once no setup PTY runs.
    pub(super) needs_settle_poll: bool,
}

impl PreparedSetupActions {
    /// A prepared setup with no actions and no bootstrap entries.
    pub(super) fn empty(warnings: Vec<TrustWarning>, parse_failed: bool) -> Self {
        Self {
            warnings,
            parse_failed,
            items: Vec::new(),
            bootstrap: WorktreeBootstrapOutcome::default(),
            setup_startup: WorktreeSetupStartup::Wait,
            gate_wait: false,
            needs_settle_poll: false,
        }
    }
}

fn created_thread(plan: &ThreadCreatePlan, workspace_id: &str, now: i64) -> Thread {
    Thread {
        thread_id: plan.thread_id.clone(),
        project_id: plan.params.project_id.clone(),
        workspace_id: workspace_id.to_owned(),
        title: plan.title.clone(),
        status: ThreadStatus::Idle,
        provider: plan.params.provider.clone(),
        provider_session_id: None,
        model: plan.params.model.clone(),
        reasoning_effort: plan.params.reasoning_effort.clone(),
        permission_mode: plan.params.permission_mode,
        interaction_mode: plan.params.interaction_mode,
        queue_held: false,
        last_event_seq: 0,
        updated_at: now,
        archived_at: None,
        pinned_at: None,
        completed_at: None,
        forked_from_thread_id: None,
        context_usage: None,
        queued_count: 0,
        team_mode: ThreadTeamMode::Standard,
        promoted_to_orchestrator_after_turn_id: None,
        promoted_discussion_rounds: None,
    }
}

async fn run_thread_create_external(
    ports: Arc<RuntimePorts>,
    trust: crate::trust::TrustStore,
    plan: ThreadCreatePlan,
) -> Result<ThreadCreateExecution, CoreError> {
    if plan.hidden != 0 {
        let directory = plan
            .thread_directory
            .clone()
            .expect("a hidden thread carries its own directory");
        return match tokio::fs::create_dir_all(&directory).await {
            Ok(()) => Ok(ThreadCreateExecution::Ready(Box::new(
                ThreadCreateReadyData {
                    workspace: None,
                    setup: None,
                },
            ))),
            Err(error) => Ok(ThreadCreateExecution::Rejected {
                code: ErrorCode::Internal,
                message: format!("could not create the No Project folder: {error}"),
            }),
        };
    }
    let workspace_id = uuid::Uuid::now_v7().to_string();
    let checkout = match ports
        .git
        .create_worktree(WorktreeRequest {
            project_id: plan.params.project_id.clone(),
            repository_root: PathBuf::from(&plan.project_root),
            base_branch: plan.selected_base_branch.clone(),
            thread_id: plan.thread_id.clone(),
            workspace_id: workspace_id.clone(),
        })
        .await
    {
        Ok(checkout) => checkout,
        Err(error) => {
            return Ok(ThreadCreateExecution::Rejected {
                code: error.code,
                message: error.message,
            });
        }
    };
    let mut workspace = Workspace {
        workspace_id,
        project_id: plan.params.project_id.clone(),
        kind: WorkspaceKind::Worktree,
        status: WorkspaceStatus::Active,
        branch_name: checkout.branch_name,
        worktree_path: checkout.worktree_path.to_string_lossy().to_string(),
        created_at: plan.now,
        updated_at: plan.now,
        base_branch: Some(checkout.base_branch.clone()),
        merge_conflict: None,
        setup_gate: WorkspaceSetupGate::None,
    };
    let thread = created_thread(&plan, &workspace.workspace_id, plan.now);
    let setup = prepare_setup_actions(
        ports,
        trust,
        thread,
        workspace.clone(),
        plan.project_root.clone(),
        plan.now,
    )
    .await?;
    if setup.gate_wait {
        workspace.setup_gate = WorkspaceSetupGate::Waiting;
    }
    Ok(ThreadCreateExecution::Ready(Box::new(
        ThreadCreateReadyData {
            workspace: Some(workspace),
            setup: Some(setup),
        },
    )))
}

async fn run_thread_isolate_external(
    ports: Arc<RuntimePorts>,
    trust: crate::trust::TrustStore,
    plan: ThreadIsolatePlan,
) -> Result<ThreadIsolateExecution, CoreError> {
    let checkout = match ports
        .git
        .create_worktree(WorktreeRequest {
            project_id: plan.project_id.clone(),
            repository_root: PathBuf::from(&plan.project_root),
            base_branch: None,
            thread_id: plan.thread_id.clone(),
            workspace_id: plan.workspace_id.clone(),
        })
        .await
    {
        Ok(checkout) => checkout,
        Err(error) => {
            return Ok(ThreadIsolateExecution::Rejected {
                code: error.code,
                message: error.message,
            });
        }
    };
    let mut workspace = Workspace {
        workspace_id: plan.workspace_id.clone(),
        project_id: plan.project_id.clone(),
        kind: WorkspaceKind::Worktree,
        status: WorkspaceStatus::Active,
        branch_name: checkout.branch_name,
        worktree_path: checkout.worktree_path.to_string_lossy().to_string(),
        created_at: plan.now,
        updated_at: plan.now,
        base_branch: Some(checkout.base_branch.clone()),
        merge_conflict: None,
        setup_gate: WorkspaceSetupGate::None,
    };
    let mut thread = plan.thread.clone();
    thread.workspace_id = workspace.workspace_id.clone();
    thread.updated_at = plan.now;
    let setup = prepare_setup_actions(
        ports,
        trust,
        thread.clone(),
        workspace.clone(),
        plan.project_root.clone(),
        plan.now,
    )
    .await?;
    if setup.gate_wait {
        workspace.setup_gate = WorkspaceSetupGate::Waiting;
    }
    Ok(ThreadIsolateExecution::Ready(Box::new(
        ThreadIsolateReadyData {
            workspace,
            thread,
            setup,
        },
    )))
}

/// Evaluate setup actions outside the actor and SQLite transaction.
pub(super) async fn prepare_setup_actions(
    ports: Arc<RuntimePorts>,
    trust: crate::trust::TrustStore,
    thread: Thread,
    workspace: Workspace,
    project_root: String,
    now: i64,
) -> Result<PreparedSetupActions, CoreError> {
    let primary_config_path = workspace_config_path(Path::new(&project_root));
    let worktree_config_path = workspace_config_path(Path::new(&workspace.worktree_path));
    let config = tokio::task::spawn_blocking(move || {
        // Project settings edit the primary checkout's `.braid/config.toml`; a new worktree may
        // not contain an uncommitted settings change yet. Prefer declarations from the worktree
        // when it carries any, otherwise fall back to the primary checkout's settings.
        let worktree = parse_workspace_config(&worktree_config_path);
        let declares = |config: &crate::trust::WorkspaceConfig| {
            !config.actions.is_empty()
                || !config.worktree.copy.is_empty()
                || !config.worktree.shared_directories.is_empty()
                || config.parse_failed
                || !config.warnings.is_empty()
                || config.worktree.setup_startup
                    != braid_protocol::domain::WorktreeSetupStartup::Wait
        };
        if declares(&worktree) {
            return worktree;
        }
        let primary = parse_workspace_config(&primary_config_path);
        if declares(&primary) {
            primary
        } else {
            worktree
        }
    })
    .await
    .map_err(|error| {
        CoreError::InvalidState(format!("reading the workspace config failed: {error}"))
    })?;
    let mut prepared = PreparedSetupActions::empty(config.warnings.clone(), config.parse_failed);
    prepared.setup_startup = config.worktree.setup_startup;
    if config.parse_failed {
        return Ok(prepared);
    }
    if !config.worktree.copy.is_empty() || !config.worktree.shared_directories.is_empty() {
        match ports
            .git
            .materialize_worktree_bootstrap(WorktreeBootstrapRequest {
                project_id: workspace.project_id.clone(),
                repository_root: PathBuf::from(&project_root),
                worktree_path: PathBuf::from(&workspace.worktree_path),
                copy: config.worktree.copy.clone(),
                shared_directories: config.worktree.shared_directories.clone(),
            })
            .await
        {
            Ok(outcome) => {
                for skip in &outcome.skipped {
                    prepared.warnings.push(TrustWarning {
                        action_id: String::new(),
                        message: format!(
                            "worktree bootstrap skipped `{}`: {}",
                            skip.path, skip.reason
                        ),
                    });
                }
                prepared.bootstrap = outcome;
            }
            Err(error) => prepared.warnings.push(TrustWarning {
                action_id: String::new(),
                message: format!("worktree bootstrap failed: {}", error.message),
            }),
        }
    }
    for action_id in &config.setup_action_ids {
        let commands: Vec<QuickActionCommand> = config
            .actions
            .iter()
            .filter(|command| &command.action_id == action_id)
            .cloned()
            .collect();
        if commands.is_empty() {
            continue;
        }
        let command_sha256 = canonical_sha256(action_id, &commands);
        let trusted = matches!(
            trust.status(Path::new(&project_root), action_id, &command_sha256),
            Ok(QuickActionTrustStatus::Trusted)
        );
        if trusted {
            let request = QuickActionSpawnRequest {
                workspace_id: workspace.workspace_id.clone(),
                worktree_path: Path::new(&workspace.worktree_path).to_path_buf(),
                action_id: action_id.clone(),
                commands: commands.clone(),
            };
            match ports.quick_action.spawn_action(request).await {
                Ok(pty_session_id) => {
                    let running = ports
                        .quick_action
                        .has_running_pty(&workspace.workspace_id)
                        .await
                        .unwrap_or(false);
                    prepared.items.push(PreparedSetupAction::Started {
                        action_id: action_id.clone(),
                        commands,
                        pty_session_id,
                        running,
                    });
                }
                Err(error) => prepared.items.push(PreparedSetupAction::Failed {
                    action_id: action_id.clone(),
                    commands,
                    message: error.message,
                }),
            }
            continue;
        }
        let record = ActionApprovalRecord {
            approval_id: uuid::Uuid::now_v7().to_string(),
            project_id: thread.project_id.clone(),
            workspace_id: workspace.workspace_id.clone(),
            thread_id: Some(thread.thread_id.clone()),
            action_id: action_id.clone(),
            canonical_commands_json: serde_json::to_string(&commands)?,
            command_sha256,
            status: ActionApprovalStatus::Pending,
            outcome: None,
            created_at: now,
            resolved_at: None,
        };
        prepared
            .items
            .push(PreparedSetupAction::Pending { record, commands });
    }
    let setup_declared = !config.setup_action_ids.is_empty();
    let any_unsucceeded = prepared
        .items
        .iter()
        .any(|item| !matches!(item, PreparedSetupAction::Started { running: false, .. }));
    prepared.gate_wait = config.worktree.setup_startup == WorktreeSetupStartup::Wait
        && setup_declared
        && !prepared.items.is_empty()
        && any_unsucceeded;
    prepared.needs_settle_poll = prepared.gate_wait
        && prepared.items.iter().all(|item| match item {
            PreparedSetupAction::Started { running, .. } => *running,
            PreparedSetupAction::Failed { .. } | PreparedSetupAction::Pending { .. } => false,
        })
        && prepared
            .items
            .iter()
            .any(|item| matches!(item, PreparedSetupAction::Started { running: true, .. }));
    Ok(prepared)
}

/// Apply already-prepared setup actions inside the thread creation transaction.
pub(super) async fn apply_prepared_setup_actions(
    transaction: &mut Transaction<'_, Sqlite>,
    thread: &Thread,
    workspace: &Workspace,
    prepared: PreparedSetupActions,
    outcome: &mut Outcome,
    now: i64,
) -> Result<(), CoreError> {
    let PreparedSetupActions {
        warnings,
        parse_failed,
        items,
        bootstrap,
        setup_startup,
        needs_settle_poll,
        ..
    } = prepared;
    for warning in &warnings {
        outcome.events.push((
            "activity",
            ServerEvent::Activity {
                activity: setup_warning_activity(thread, warning, now),
            },
        ));
    }
    if parse_failed {
        push_worktree_setup_card(
            thread,
            workspace,
            Vec::new(),
            bootstrap,
            setup_startup,
            now,
            outcome,
        )?;
        return Ok(());
    }
    let mut setup_actions = Vec::new();
    for item in items {
        match item {
            PreparedSetupAction::Started {
                action_id,
                commands,
                pty_session_id,
                running,
            } => {
                setup_actions.push(WorktreeSetupAction {
                    action_id,
                    commands,
                    status: if running {
                        WorktreeSetupStatus::Running
                    } else {
                        WorktreeSetupStatus::Succeeded
                    },
                    pty_session_id: Some(pty_session_id),
                    output_available: running,
                    reason: (!running).then(|| {
                        "the setup terminal is no longer running and its output is \
                         unavailable"
                            .to_owned()
                    }),
                });
                outcome.events.push((
                    "quick_actions_updated",
                    ServerEvent::QuickActionsUpdated {
                        workspace_id: workspace.workspace_id.clone(),
                    },
                ));
            }
            PreparedSetupAction::Failed {
                action_id,
                commands,
                message,
            } => {
                setup_actions.push(WorktreeSetupAction {
                    action_id: action_id.clone(),
                    commands,
                    status: WorktreeSetupStatus::Failed,
                    pty_session_id: None,
                    output_available: false,
                    reason: Some(message.clone()),
                });
                let warning = TrustWarning {
                    action_id: action_id.clone(),
                    message: format!("setup action `{action_id}` could not start: {message}"),
                };
                outcome.events.push((
                    "activity",
                    ServerEvent::Activity {
                        activity: setup_warning_activity(thread, &warning, now),
                    },
                ));
            }
            PreparedSetupAction::Pending { record, commands } => {
                setup_actions.push(WorktreeSetupAction {
                    action_id: record.action_id.clone(),
                    commands,
                    status: WorktreeSetupStatus::PendingApproval,
                    pty_session_id: None,
                    output_available: false,
                    reason: None,
                });
                insert_action_approval(transaction, &record).await?;
                outcome.events.push((
                    "action_approval_requested",
                    ServerEvent::ActionApprovalRequested {
                        approval: action_approval_to_wire(&record)?,
                        workspace_id: workspace.workspace_id.clone(),
                        pty_session_id: None,
                    },
                ));
            }
        }
    }
    push_worktree_setup_card(
        thread,
        workspace,
        setup_actions,
        bootstrap,
        setup_startup,
        now,
        outcome,
    )?;
    if needs_settle_poll {
        outcome.actions.push(Action::PollSetupCompletion {
            workspace_id: workspace.workspace_id.clone(),
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn task(task_id: &str, wake_policy: BackgroundTaskWakePolicy) -> BackgroundTaskSummary {
        BackgroundTaskSummary {
            task_id: task_id.to_owned(),
            thread_id: "thread-1".to_owned(),
            turn_id: "turn-1".to_owned(),
            kind: BackgroundTaskKind::ProviderJob,
            source: BackgroundTaskSource::ProviderJob,
            status: BackgroundTaskStatus::Running,
            title: "Long job".to_owned(),
            command: Some("sleep 600".to_owned()),
            class: BackgroundTaskClass::Task,
            wake_policy,
            started_at: 1,
            updated_at: 1,
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn rejected_archive_keeps_armed_task_cancellation_and_wake_action() {
        let dir = tempfile::tempdir().expect("temp dir");
        let storage = Storage::open(crate::storage::StorageConfig {
            data_dir: dir.path().to_path_buf(),
            read_timeout: Duration::from_secs(5),
            receipt_ttl: Duration::from_secs(60),
        })
        .await
        .expect("storage opens");
        let mut transaction = storage.begin_write().await.expect("write transaction");
        for task in [
            task("job-armed", BackgroundTaskWakePolicy::OnCompletion),
            task("job-unarmed", BackgroundTaskWakePolicy::NotifyOnly),
        ] {
            Storage::upsert_background_task_in_tx(&mut transaction, &task)
                .await
                .expect("task stored");
        }
        let mut outcome = Outcome::accepted("thread-1");
        for closed in Storage::close_running_background_tasks_for_thread_in_tx(
            &mut transaction,
            "thread-1",
            BackgroundTaskStatus::Cancelled,
            50,
        )
        .await
        .expect("tasks closed")
        {
            record_closed_thread_background_task(&mut outcome, closed);
        }
        reject_archive_cleanup_failure(
            &mut outcome,
            "cleanup failed".to_owned(),
            json!({ "reason": "surviving_processes" }),
        );
        transaction.commit().await.expect("commit");
        assert_eq!(outcome.status, CommandStatus::Rejected);
        assert_eq!(
            outcome.error.as_ref().map(|error| error.code),
            Some(ErrorCode::InvalidState)
        );
        assert_eq!(
            outcome.actions.len(),
            1,
            "only the armed task queues a post-commit wake action"
        );
        match &outcome.actions[0] {
            Action::NotifyBackgroundTask { task, force } => {
                assert_eq!(task.task_id, "job-armed");
                assert!(
                    *force,
                    "archive closure wakes cannot use a provider-native wake"
                );
            }
            _ => panic!("expected NotifyBackgroundTask action"),
        }
        assert!(outcome.events.iter().any(|(_, event)| matches!(
            event,
            ServerEvent::BackgroundTaskUpdated { task }
                if task.task_id == "job-armed" && task.status == BackgroundTaskStatus::Cancelled
        )));
        let stored = storage
            .get_background_task("job-armed")
            .await
            .expect("task lookup")
            .expect("task exists");
        assert_eq!(stored.status, BackgroundTaskStatus::Cancelled);
        assert_eq!(stored.finished_at, Some(50));
    }
}
