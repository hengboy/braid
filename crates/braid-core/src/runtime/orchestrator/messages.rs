use super::*;

use crate::runtime::agent_team_playbooks::{is_active_playbook_run, is_orchestrator_delivery};
use braid_protocol::rpc::{AgentTeamPlaybookRunStartParams, AgentTeamPlaybookRunStartResult};

/// Goal of the automatically started `orchestrator-delivery` workflow for one submitted message.
///
/// The caller passes the operator's original message text before any handoff brief is prepended;
/// a blank message falls back to the thread title and finally a generic delivery goal.
fn orchestrator_submit_goal(message_text: &str, title: &str) -> String {
    let message = message_text.trim();
    if !message.is_empty() {
        return message.to_owned();
    }
    let title = title.trim();
    if !title.is_empty() && title != super::NEW_THREAD_TITLE {
        return title.to_owned();
    }
    "Continue the existing conversation and deliver the requested change.".to_owned()
}

/// System bootstrap block for the first Orchestrator main-session turn when this submission
/// auto-started the `orchestrator-delivery` workflow and already dispatched the Stage 1 scout.
///
/// The leader waits for that host-dispatched scout instead of racing it with competing work, and
/// never bypasses the `plan_confirm` human gate. A payload that cannot be decoded yields `None` so
/// a malformed start result never blocks the submitted message.
fn orchestrator_delivery_bootstrap_block(start_data: &serde_json::Value) -> Option<String> {
    let result: AgentTeamPlaybookRunStartResult =
        serde_json::from_value(start_data.clone()).ok()?;
    let run = result.run;
    let research = run.stages.iter().find(|stage| stage.stage_id == "research");
    let worker_id = research.and_then(|stage| {
        stage
            .worker_id
            .clone()
            .or_else(|| stage.worker_ids.first().cloned())
    });
    let scout_line = match worker_id {
        Some(worker_id) => format!(
            "Stage 1 `research` has already auto-dispatched scout worker `{worker_id}` \
             (stage `research`, direction `research`)."
        ),
        None => "Stage 1 `research` has already auto-dispatched the research scout \
                 (stage `research`, direction `research`)."
            .to_owned(),
    };
    Some(format!(
        "[Braid Host Workflow Bootstrap] The host has already started the `orchestrator-delivery` \
         workflow for this thread (playbook_run_id: `{}`). {scout_line} Do not start competing \
         work: wait for the scout worker to finish (for example with `agent_team_wait` or by \
         waiting for its automatic report) before calling `agent_team_workflow_submit_plan` with \
         a plan grounded in the scout's research evidence. Never skip research or directly edit \
         code yourself, and stop at the `plan_confirm` human confirmation gate before any \
         implementation begins. After calling `agent_team_workflow_submit_plan`, do not call \
         the ordinary `question` or `ask_user` tool or ask another plan approval confirmation \
         question; the host renders the plan confirmation card, so reply with only a brief \
         summary asking the user to review and approve on that card.",
        run.playbook_run_id,
    ))
}

/// Resolve the model a submitted turn runs on.
///
/// An explicit submission model always wins, and any real thread model is kept. A thread still
/// carrying the `imported` placeholder (or an empty model) from history import falls back to the
/// running provider's first advertised model, and otherwise keeps the existing value.
fn resolve_submit_model(
    requested: Option<String>,
    thread_model: &str,
    provider: &str,
    summaries: impl FnOnce() -> Vec<braid_protocol::host::ProviderSummary>,
) -> String {
    if let Some(model) = requested {
        return model;
    }
    if !thread_model.is_empty() && thread_model != "imported" {
        return thread_model.to_owned();
    }
    summaries()
        .into_iter()
        .find(|summary| summary.provider_id == provider)
        .and_then(|summary| {
            summary
                .models
                .into_iter()
                .map(|model| model.model_id)
                .find(|model_id| !model_id.is_empty())
        })
        .unwrap_or_else(|| thread_model.to_owned())
}

/// Why an active turn was interrupted; chooses the system-activity copy and payload reason.
#[derive(Clone, Copy)]
enum TurnInterruptReason {
    UserStopped,
    RestartActive,
}

impl TurnInterruptReason {
    fn as_str(self) -> &'static str {
        match self {
            Self::UserStopped => "turn_cancelled",
            Self::RestartActive => "restart_active",
        }
    }

    fn summary_prefix(self) -> &'static str {
        match self {
            Self::UserStopped => "Turn stopped by user",
            Self::RestartActive => "Turn interrupted to run the next message",
        }
    }
}

/// System timeline notice for an active turn stopped by its operator or superseded by a restart.
///
/// The activity stays bound to the interrupted turn so the timeline renders it at that turn's
/// bottom, and its payload carries the closed child runs the same transaction cancelled.
fn turn_interrupt_activity(
    thread_id: &str,
    turn_id: &str,
    closed_runs: &[SubagentRun],
    reason: TurnInterruptReason,
    now: i64,
) -> Activity {
    let stopped = closed_runs.len();
    let prefix = reason.summary_prefix();
    let summary = match stopped {
        0 => format!("{prefix}."),
        1 => format!("{prefix}; stopped 1 running subagent."),
        count => format!("{prefix}; stopped {count} running subagents."),
    };
    let stopped_subagent_ids: Vec<&str> = closed_runs
        .iter()
        .map(|run| run.subagent_id.as_str())
        .collect();
    Activity {
        activity_id: uuid::Uuid::now_v7().to_string(),
        thread_id: thread_id.to_owned(),
        turn_id: Some(turn_id.to_owned()),
        kind: ActivityKind::System,
        summary,
        payload: json!({
            "reason": reason.as_str(),
            "stopped_subagents": stopped,
            "stopped_subagent_ids": stopped_subagent_ids,
        }),
        created_at: now,
    }
}

/// Plan the dispatch of the oldest ordinary queued turn of an idle, unheld thread.
///
/// Returns `None` unless the thread is unarchived, its workspace is active, its queue is unheld,
/// no turn is active and at least one queued turn exists. Orphaned staged turns are demoted to
/// ordinary queued turns first so they can never stay hidden behind a finished target.
pub(super) async fn plan_drain_idle_queue(
    transaction: &mut Transaction<'_, Sqlite>,
    thread_id: &str,
    now: i64,
) -> Result<Option<Outcome>, CoreError> {
    let Some(thread) = load_thread(transaction, thread_id).await? else {
        return Ok(None);
    };
    if thread.archived_at.is_some() || thread.queue_held || thread.status != ThreadStatus::Idle {
        return Ok(None);
    }
    let Some(workspace) = load_workspace(transaction, &thread.workspace_id).await? else {
        return Ok(None);
    };
    if workspace.status != WorkspaceStatus::Active
        || workspace.setup_gate == WorkspaceSetupGate::Waiting
    {
        return Ok(None);
    }
    let turns = list_turns(transaction, thread_id).await?;
    if turns.iter().any(|turn| is_active(turn.status)) {
        return Ok(None);
    }
    let queued = list_staged_or_queue(transaction, thread_id).await?;
    if queued.is_empty() {
        return Ok(None);
    }

    let mut outcome = Outcome::accepted(thread_id);
    let mut queue_changed = false;
    let orphaned: Vec<Turn> = queued
        .iter()
        .filter(|turn| turn.steer_when_ready_turn_id.is_some())
        .filter(|turn| {
            let Some(target_id) = turn.steer_when_ready_turn_id.as_deref() else {
                return false;
            };
            !turns
                .iter()
                .any(|candidate| candidate.turn_id == target_id && is_active(candidate.status))
        })
        .cloned()
        .collect();
    if !orphaned.is_empty() {
        let demoted = demote_staged(transaction, thread_id, orphaned).await?;
        for turn in demoted {
            outcome
                .events
                .push(("turn_updated", ServerEvent::TurnUpdated { turn }));
        }
        queue_changed = true;
    }

    let has_ordinary = list_staged_or_queue(transaction, thread_id)
        .await?
        .iter()
        .any(|turn| turn.steer_when_ready_turn_id.is_none());
    let dequeued = if has_ordinary {
        auto_dequeue(transaction, thread_id, now).await?
    } else {
        None
    };
    if let Some((next, thread_after)) = dequeued {
        let cwd = thread_cwd(transaction, &thread_after).await?;
        outcome.events.push((
            "turn_started",
            ServerEvent::TurnStarted { turn: next.clone() },
        ));
        outcome.events.push((
            "thread_updated",
            ServerEvent::ThreadUpdated {
                thread: thread_after.clone(),
            },
        ));
        outcome.actions.push(Action::Dispatch {
            thread: Box::new(thread_after.clone()),
            turn: Box::new(next),
            cwd,
            handoff: None,
            host_restart_continuation: false,
        });
        let queued_turn_ids = queued_ids(transaction, thread_id).await?;
        outcome.events.push((
            "queue_changed",
            ServerEvent::QueueChanged {
                thread_id: thread_id.to_owned(),
                queue_held: thread_after.queue_held,
                queued_turn_ids,
            },
        ));
    } else if queue_changed {
        let thread_after = load_thread(transaction, thread_id)
            .await?
            .ok_or(CoreError::NotFound)?;
        outcome.events.push((
            "thread_updated",
            ServerEvent::ThreadUpdated {
                thread: thread_after.clone(),
            },
        ));
        let queued_turn_ids = queued_ids(transaction, thread_id).await?;
        outcome.events.push((
            "queue_changed",
            ServerEvent::QueueChanged {
                thread_id: thread_id.to_owned(),
                queue_held: thread_after.queue_held,
                queued_turn_ids,
            },
        ));
    } else {
        return Ok(None);
    }
    Ok(Some(outcome))
}

/// Inputs for generating and applying a first-message branch name off the serial actor loop.
struct FirstMessageBranchPlan {
    workspace: Workspace,
    repository_root: PathBuf,
    thread_id: String,
    provider_id: String,
    model: String,
    title: String,
}

impl Actor {
    /// Commit and dispatch the oldest pending provider wake or ordinary queued turn of an idle,
    /// unheld thread.
    pub(super) async fn drain_idle_thread_queue(&self, thread_id: &str) -> Result<bool, CoreError> {
        if self.reservation_held(&Self::thread_operation_key(thread_id)) {
            return Ok(false);
        }
        let now = crate::now_ms();
        let mut transaction = self.storage.begin_write().await?;
        if self.has_pending_provider_wake_for_thread(thread_id) {
            let thread = load_thread(&mut transaction, thread_id).await?;
            let workspace = match thread.as_ref() {
                Some(thread) => load_workspace(&mut transaction, &thread.workspace_id).await?,
                None => None,
            };
            let ready = thread.as_ref().is_some_and(|thread| {
                thread.archived_at.is_none()
                    && !thread.queue_held
                    && thread.status == ThreadStatus::Idle
            }) && workspace.as_ref().is_some_and(|workspace| {
                workspace.status == WorkspaceStatus::Active
                    && workspace.setup_gate != WorkspaceSetupGate::Waiting
            });
            let has_active = if ready {
                list_turns(&mut transaction, thread_id)
                    .await?
                    .iter()
                    .any(|turn| is_active(turn.status))
            } else {
                false
            };
            if ready && !has_active {
                let mut events = Vec::new();
                let mut actions = Vec::new();
                if let Some(dispatched) = self
                    .dispatch_pending_provider_wake(&mut transaction, thread_id, now, &mut actions)
                    .await?
                {
                    events.push((
                        "turn_started",
                        ServerEvent::TurnStarted {
                            turn: dispatched.turn.clone(),
                        },
                    ));
                    events.push((
                        "thread_updated",
                        ServerEvent::ThreadUpdated {
                            thread: dispatched.thread.clone(),
                        },
                    ));
                    actions.push(Action::Dispatch {
                        thread: Box::new(dispatched.thread),
                        turn: Box::new(dispatched.turn),
                        cwd: dispatched.cwd,
                        handoff: None,
                        host_restart_continuation: false,
                    });
                    self.finalize(transaction, thread_id, &events, None, now)
                        .await?;
                    self.execute(actions).await;
                    return Ok(true);
                }
                if !actions.is_empty() {
                    transaction.rollback().await?;
                    self.execute(actions).await;
                    transaction = self.storage.begin_write().await?;
                }
            }
        }
        let Some(outcome) = plan_drain_idle_queue(&mut transaction, thread_id, now).await? else {
            transaction.rollback().await?;
            return Ok(false);
        };
        let events = outcome.events;
        let actions = outcome.actions;
        self.finalize(transaction, thread_id, &events, None, now)
            .await?;
        self.execute(actions).await;
        Ok(true)
    }

    /// Dispatch every legacy idle thread whose persisted queue is unheld and non-empty.
    pub(super) async fn normalize_idle_queued_threads(&self) -> Result<usize, CoreError> {
        let thread_ids: Vec<String> = sqlx::query_scalar(
            "SELECT t.thread_id FROM proj_threads t \
             WHERE t.archived_at IS NULL AND t.queue_held = 0 AND t.status = 'idle' \
             AND EXISTS (SELECT 1 FROM proj_turns q WHERE q.thread_id = t.thread_id \
                 AND q.status = 'queued') \
             AND NOT EXISTS (SELECT 1 FROM proj_turns a WHERE a.thread_id = t.thread_id \
                 AND a.status IN ('preparing', 'running', 'waiting_approval')) \
             ORDER BY t.updated_at",
        )
        .fetch_all(self.storage.read_pool())
        .await?;
        let mut drained = 0;
        for thread_id in thread_ids {
            if self.drain_idle_thread_queue(&thread_id).await? {
                drained += 1;
            }
        }
        Ok(drained)
    }

    /// Route one message submission, moving an automatic workspace reopen off the actor loop.
    pub(super) async fn handle_message_submit_command(
        &self,
        command_id: String,
        params: MessageSubmitParams,
        reply: oneshot::Sender<Result<CommandResponse, CoreError>>,
    ) {
        let now = crate::now_ms();
        let Some(reply) = self.enter_command(&command_id, reply).await else {
            return;
        };
        if self.reservation_held(&Self::thread_operation_key(&params.thread_id)) {
            let response = self
                .reject_command(
                    &command_id,
                    &params.thread_id,
                    ErrorCode::InvalidState,
                    "the thread is being rolled back".to_owned(),
                    now,
                )
                .await;
            let _ = reply.send(response);
            return;
        }
        // Every precondition that would reject the send runs first; only a valid send to a cleaned
        // workspace or a first message that can name its placeholder worktree has external work.
        if params.message.text.trim().is_empty() {
            self.forward_sync_message_submit(command_id, params, reply)
                .await;
            return;
        }
        match attachments_belong_to_thread(
            &self.storage,
            &params.thread_id,
            &params.message.attachments,
        )
        .await
        {
            Ok(true) => {}
            Ok(false) => {
                self.forward_sync_message_submit(command_id, params, reply)
                    .await;
                return;
            }
            Err(error) => {
                let _ = reply.send(Err(error));
                return;
            }
        }
        let thread = match self.storage.get_thread(&params.thread_id).await {
            Ok(Some(thread)) => thread,
            Ok(None) => {
                self.forward_sync_message_submit(command_id, params, reply)
                    .await;
                return;
            }
            Err(error) => {
                let _ = reply.send(Err(error));
                return;
            }
        };
        let workspace = match self.storage.get_workspace(&thread.workspace_id).await {
            Ok(Some(workspace)) => workspace,
            Ok(None) => {
                self.forward_sync_message_submit(command_id, params, reply)
                    .await;
                return;
            }
            Err(error) => {
                let _ = reply.send(Err(error));
                return;
            }
        };
        if workspace.status != WorkspaceStatus::Cleaned {
            let plan = match self
                .first_message_branch_plan(&thread, &workspace, &params)
                .await
            {
                Ok(plan) => plan,
                Err(error) => {
                    let _ = reply.send(Err(error));
                    return;
                }
            };
            let Some(plan) = plan else {
                self.forward_sync_message_submit(command_id, params, reply)
                    .await;
                return;
            };
            let keys = vec![
                Self::project_operation_key(&thread.project_id),
                Self::thread_operation_key(&thread.thread_id),
            ];
            if !self.reserve_operation(&command_id, &keys) {
                let response = self
                    .reject_command(
                        &command_id,
                        &params.thread_id,
                        ErrorCode::InvalidState,
                        "a workspace operation is already running for this project".to_owned(),
                        now,
                    )
                    .await;
                let _ = reply.send(response);
                return;
            }
            // Commit the message first so opening a new session never waits on the provider
            // lightweight call that names its worktree: the turn stays held out of dispatch until
            // the rename settles, and the workbench already shows the conversation. The future is
            // boxed to keep the actor's command path off the stack budget.
            match Box::pin(self.commit_first_message_with_deferred_branch(
                &command_id,
                params,
                now,
                plan,
            ))
            .await
            {
                Ok((response, accepted)) => {
                    let _ = reply.send(Ok(response));
                    if !accepted {
                        self.release_operation(&command_id);
                    }
                }
                Err(error) => {
                    self.release_operation(&command_id);
                    let _ = reply.send(Err(error));
                }
            }
            return;
        }
        let Some((mut transaction, reply)) = self.begin_command_write(reply).await else {
            return;
        };
        let prepared = self
            .prepare_workspace_reopen(&mut transaction, &workspace.project_id, &workspace, now)
            .await;
        match prepared {
            Ok(super::workspaces::ReopenPrepare::External(plan)) => {
                if let Err(error) = transaction.rollback().await {
                    let _ = reply.send(Err(CoreError::Storage(error)));
                    return;
                }
                let keys = vec![Self::project_operation_key(&plan.project_id)];
                if !self.reserve_operation(&command_id, &keys) {
                    let response = self
                        .reject_command(
                            &command_id,
                            &params.thread_id,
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
                let task_params = params.clone();
                tokio::spawn(async move {
                    let result = Self::run_prepared_workspace_reopen(&ports, &task_plan).await;
                    let _ = requests
                        .send(RuntimeRequest::MessageSubmitReady {
                            command_id: task_command_id,
                            params: task_params,
                            now,
                            plan: task_plan,
                            result,
                            reply,
                        })
                        .await;
                });
            }
            Ok(super::workspaces::ReopenPrepare::AlreadyActive(_)) => {
                if let Err(error) = transaction.rollback().await {
                    let _ = reply.send(Err(CoreError::Storage(error)));
                    return;
                }
                self.forward_sync_message_submit(command_id, params, reply)
                    .await;
            }
            Err(super::workspaces::ReopenFailure::Port(error)) => {
                let outcome = Outcome::rejected_with(&params.thread_id, error.code, error.message);
                let response = self
                    .commit_command_outcome(&command_id, transaction, outcome, now)
                    .await;
                let _ = reply.send(response);
            }
            Err(super::workspaces::ReopenFailure::Core(error)) => {
                let _ = reply.send(Err(error));
            }
        }
    }

    /// Commit one first-message submission now and hold its dispatch behind the branch rename.
    ///
    /// The message and its preparing turn become visible immediately, while the lightweight branch
    /// name and Git rename run off the actor loop. The returned dispatch is sent back through the
    /// actor once the rename settles, so a provider process never runs in a checkout being moved.
    async fn commit_first_message_with_deferred_branch(
        &self,
        command_id: &str,
        params: MessageSubmitParams,
        now: i64,
        plan: FirstMessageBranchPlan,
    ) -> Result<(CommandResponse, bool), CoreError> {
        let prepared_handoff = self.prepare_handoff(&params).await?;
        let prepared_restart = self.prepare_restart_outputs_for_message(&params).await;
        let mut transaction = self.storage.begin_write().await?;
        let mut outcome = match self
            .plan_message_submit(
                &mut transaction,
                params,
                now,
                prepared_handoff,
                prepared_restart,
                None,
            )
            .await
        {
            Ok(outcome) => outcome,
            Err(error) => {
                let _ = transaction.rollback().await;
                return Err(error);
            }
        };
        let deferred_dispatch = outcome
            .actions
            .iter()
            .position(|action| matches!(action, Action::Dispatch { .. }))
            .map(|index| outcome.actions.remove(index));
        let accepted = outcome.status == CommandStatus::Accepted;
        let response = self
            .commit_command_outcome(command_id, transaction, outcome, now)
            .await?;
        if accepted {
            let providers = self.providers.clone();
            let git = self.ports.git.clone();
            let requests = self.requests.clone();
            let timeout = self.lightweight_generation_timeout;
            let task_command_id = command_id.to_owned();
            let task_thread_id = plan.thread_id.clone();
            tokio::spawn(async move {
                let renamed = match super::effects::generate_branch_name_for_title(
                    &providers,
                    &plan.thread_id,
                    &plan.provider_id,
                    &plan.model,
                    &plan.title,
                    timeout,
                )
                .await
                {
                    Some(proposed_branch) => match git
                        .rename_worktree(WorktreeRenameRequest {
                            project_id: plan.workspace.project_id.clone(),
                            workspace_id: plan.workspace.workspace_id.clone(),
                            repository_root: plan.repository_root,
                            worktree_path: PathBuf::from(&plan.workspace.worktree_path),
                            branch_name: plan.workspace.branch_name.clone(),
                            proposed_branch,
                        })
                        .await
                    {
                        Ok(renamed) => Some(renamed),
                        Err(error) => {
                            tracing::warn!(
                                thread_id = %plan.thread_id,
                                %error,
                                "renaming a worktree for the first message failed"
                            );
                            None
                        }
                    },
                    None => None,
                };
                let _ = requests
                    .send(RuntimeRequest::MessageSubmitBranchReady {
                        command_id: task_command_id,
                        thread_id: task_thread_id,
                        workspace: plan.workspace,
                        renamed,
                        dispatch: deferred_dispatch.map(Box::new),
                    })
                    .await;
            });
        }
        Ok((response, accepted))
    }

    /// Describe a first-message branch rename when the idle placeholder worktree can take one now.
    async fn first_message_branch_plan(
        &self,
        thread: &Thread,
        workspace: &Workspace,
        params: &MessageSubmitParams,
    ) -> Result<Option<FirstMessageBranchPlan>, CoreError> {
        if thread.archived_at.is_some()
            || thread.status != ThreadStatus::Idle
            || workspace.kind != WorkspaceKind::Worktree
            || workspace.status != WorkspaceStatus::Active
            || !is_placeholder_branch_name(&thread.thread_id, &workspace.branch_name)
        {
            return Ok(None);
        }
        let title = if thread.title.trim().is_empty() || thread.title == super::NEW_THREAD_TITLE {
            handoff::derive_prompt_title(&params.message.text)
        } else {
            thread.title.trim().to_owned()
        };
        if title.is_empty() {
            return Ok(None);
        }
        let Some(project) = self.storage.get_project(&thread.project_id).await? else {
            return Ok(None);
        };
        let provider_id = params
            .provider
            .clone()
            .unwrap_or_else(|| thread.provider.clone());
        let model = resolve_submit_model(params.model.clone(), &thread.model, &provider_id, || {
            self.providers.summaries()
        });
        Ok(Some(FirstMessageBranchPlan {
            workspace: workspace.clone(),
            repository_root: PathBuf::from(project.root_path),
            thread_id: thread.thread_id.clone(),
            provider_id,
            model,
            title,
        }))
    }

    /// Apply one first-message branch rename, then run or release the dispatch held behind it.
    pub(super) async fn finish_message_submit_branch(
        &self,
        command_id: String,
        thread_id: String,
        workspace: Workspace,
        renamed: Option<crate::ports::WorktreeRenameOutcome>,
        mut dispatch: Option<Box<Action>>,
    ) {
        if let Some(renamed) = renamed {
            let renamed_path = renamed.worktree_path.clone();
            if let Err(error) = self
                .persist_renamed_worktree(workspace, renamed, crate::now_ms())
                .await
            {
                tracing::warn!(%error, "persisting a generated worktree branch name failed");
            } else if let Some(Action::Dispatch { cwd, .. }) = dispatch.as_deref_mut() {
                *cwd = renamed_path;
            }
        }
        self.release_operation(&command_id);
        if let Some(dispatch) = dispatch {
            if self.deferred_dispatch_is_current(&dispatch).await {
                self.execute(vec![*dispatch]).await;
            }
        } else if let Err(error) = self.drain_idle_thread_queue(&thread_id).await {
            tracing::warn!(
                %thread_id,
                %error,
                "draining a thread after its first branch rename failed"
            );
        }
    }

    /// Whether a dispatch held behind first-message branch naming is still runnable.
    pub(super) async fn deferred_dispatch_is_current(&self, dispatch: &Action) -> bool {
        let Action::Dispatch { thread, turn, .. } = dispatch else {
            return true;
        };
        let Ok(Some(current)) = self.storage.get_thread(&thread.thread_id).await else {
            return false;
        };
        if current.archived_at.is_some() || current.status != ThreadStatus::Preparing {
            return false;
        }
        matches!(
            self.storage.get_turn(&turn.turn_id).await,
            Ok(Some(current_turn)) if current_turn.status == TurnStatus::Preparing
        )
    }

    async fn forward_sync_message_submit(
        &self,
        command_id: String,
        params: MessageSubmitParams,
        reply: oneshot::Sender<Result<CommandResponse, CoreError>>,
    ) {
        let result = self
            .handle_command(
                CommandEnvelope {
                    command_id,
                    command: Command::MessageSubmit(params),
                },
                None,
            )
            .await;
        let _ = reply.send(result);
    }

    /// Commit a message submission whose automatic reopen completed outside the actor.
    pub(super) async fn finish_message_submit_ready(
        &self,
        command_id: String,
        params: MessageSubmitParams,
        now: i64,
        _plan: super::workspaces::WorkspaceReopenPlan,
        result: Result<crate::ports::WorktreeReopenOutcome, PortError>,
    ) -> Result<CommandResponse, CoreError> {
        let reopened = match result {
            Ok(reopened) => reopened,
            Err(error) => {
                return self
                    .reject_command(
                        &command_id,
                        &params.thread_id,
                        error.code,
                        error.message,
                        now,
                    )
                    .await;
            }
        };
        if let Some(data) = self.storage.command_receipt(&command_id).await? {
            return Ok(CommandResponse {
                command_id,
                status: CommandStatus::AlreadyAccepted,
                data,
                error: None,
            });
        }
        let prepared_handoff = self.prepare_handoff(&params).await?;
        let prepared_restart = self.prepare_restart_outputs_for_message(&params).await;
        let mut transaction = self.storage.begin_write().await?;
        let outcome = self
            .plan_message_submit(
                &mut transaction,
                params,
                now,
                prepared_handoff,
                prepared_restart,
                Some(reopened),
            )
            .await?;
        self.commit_command_outcome(&command_id, transaction, outcome, now)
            .await
    }

    /// Snapshot the inputs of a portable handoff for a cross-provider message before its
    /// transaction opens.
    ///
    /// Reading completed turns is a cheap committed-state read; the fast-model generation itself
    /// runs inside the turn worker (immediate dispatch) or is replaced by deterministic local text
    /// (queued/staged paths), so the actor never waits on a provider.
    pub(super) async fn prepare_handoff(
        &self,
        params: &MessageSubmitParams,
    ) -> Result<Option<HandoffPlan>, CoreError> {
        let Some(thread) = self.storage.get_thread(&params.thread_id).await? else {
            return Ok(None);
        };
        let next_provider = params
            .provider
            .clone()
            .unwrap_or_else(|| thread.provider.clone());
        if next_provider == thread.provider {
            return Ok(None);
        }
        if self
            .storage
            .count_completed_turns(&thread.thread_id)
            .await?
            == 0
        {
            return Ok(None);
        }
        let completed_turns = self
            .storage
            .list_completed_turns(&thread.thread_id, HANDOFF_CONTEXT_TURNS)
            .await?;
        Ok(Some(HandoffPlan {
            previous_provider: thread.provider,
            next_provider,
            completed_turns,
            timeout: self.lightweight_generation_timeout,
        }))
    }

    async fn local_handoff(&self, plan: &HandoffPlan) -> PreparedHandoff {
        let (summary, source) = handoff::generate_handoff(
            None,
            &plan.previous_provider,
            &plan.next_provider,
            &plan.completed_turns,
            Duration::ZERO,
        )
        .await;
        PreparedHandoff {
            previous_provider: plan.previous_provider.clone(),
            next_provider: plan.next_provider.clone(),
            summary,
            source,
        }
    }

    /// Pre-seal an active turn's prefix when a message submission will restart it.
    ///
    /// The same read-only preconditions the command transaction repeats guard this side effect, so
    /// a rejected submission never seals a live turn; matching the dispatch decision here keeps
    /// fsync/rename outside the SQLite write transaction.
    pub(super) async fn prepare_restart_outputs_for_message(
        &self,
        params: &MessageSubmitParams,
    ) -> Option<PreparedTerminalOutputs> {
        if params.message.text.trim().is_empty() {
            return None;
        }
        if !attachments_belong_to_thread(
            &self.storage,
            &params.thread_id,
            &params.message.attachments,
        )
        .await
        .ok()?
        {
            return None;
        }
        let thread = self
            .storage
            .get_thread(&params.thread_id)
            .await
            .ok()
            .flatten()?;
        let workspace = self
            .storage
            .get_workspace(&thread.workspace_id)
            .await
            .ok()
            .flatten()?;
        if workspace.status != WorkspaceStatus::Active {
            return None;
        }
        let turns = self.storage.list_turns(&thread.thread_id).await.ok()?;
        let provider = params
            .provider
            .clone()
            .unwrap_or_else(|| thread.provider.clone());
        let active = active_turn(&turns, |turn_id| self.supervisor.is_active(turn_id));
        let caps = self
            .providers
            .get(&provider)
            .map(|adapter| adapter.capabilities())
            .unwrap_or_default();
        let request = DispatchRequest {
            requested: params.dispatch_mode,
            intent: params.delivery_intent,
            provider: params.provider.clone(),
            text: params.message.text.clone(),
        };
        let decision = dispatch_policy::decide(active.as_ref(), &caps, &request, &thread.provider);
        match decision {
            dispatch_policy::DispatchDecision::RestartActive { target_turn_id }
                if turns
                    .iter()
                    .any(|turn| turn.turn_id == target_turn_id && is_active(turn.status)) =>
            {
                Some(
                    self.prepare_terminal_outputs(
                        &thread.thread_id,
                        &target_turn_id,
                        TerminalSealMode::Prefix,
                    )
                    .await,
                )
            }
            _ => None,
        }
    }

    /// Pre-seal the active turn's prefix when promoting a queued turn will restart it.
    pub(super) async fn prepare_restart_outputs_for_promote(
        &self,
        thread_id: &str,
        turn_id: &str,
    ) -> Option<PreparedTerminalOutputs> {
        let thread = self.storage.get_thread(thread_id).await.ok().flatten()?;
        let workspace = self
            .storage
            .get_workspace(&thread.workspace_id)
            .await
            .ok()
            .flatten()?;
        if workspace.status != WorkspaceStatus::Active {
            return None;
        }
        let turn = self.storage.get_turn(turn_id).await.ok().flatten()?;
        if turn.thread_id != thread_id
            || turn.status != TurnStatus::Queued
            || turn.steer_when_ready_turn_id.is_some()
        {
            return None;
        }
        let turns = self.storage.list_turns(thread_id).await.ok()?;
        let active = active_turn(&turns, |id| self.supervisor.is_active(id));
        let caps = self
            .providers
            .get(&turn.provider)
            .map(|adapter| adapter.capabilities())
            .unwrap_or_default();
        let request = DispatchRequest {
            requested: braid_protocol::domain::DispatchMode::SteerActive,
            intent: braid_protocol::domain::DeliveryIntent::Explicit,
            provider: Some(turn.provider.clone()),
            text: turn.user_message.text.clone(),
        };
        let decision = dispatch_policy::decide(active.as_ref(), &caps, &request, &thread.provider);
        match decision {
            dispatch_policy::DispatchDecision::RestartActive { target_turn_id }
                if turns
                    .iter()
                    .any(|item| item.turn_id == target_turn_id && is_active(item.status)) =>
            {
                Some(
                    self.prepare_terminal_outputs(
                        thread_id,
                        &target_turn_id,
                        TerminalSealMode::Prefix,
                    )
                    .await,
                )
            }
            _ => None,
        }
    }

    pub(super) async fn plan_message_submit(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        mut params: MessageSubmitParams,
        now: i64,
        handoff: Option<HandoffPlan>,
        prepared_restart: Option<PreparedTerminalOutputs>,
        prepared_reopen: Option<crate::ports::WorktreeReopenOutcome>,
    ) -> Result<Outcome, CoreError> {
        if params.message.text.trim().is_empty() {
            return Ok(Outcome {
                thread_id: params.thread_id,
                events: Vec::new(),
                notices: Vec::new(),
                host_events: Vec::new(),
                data: json!({}),
                actions: Vec::new(),
                status: CommandStatus::Rejected,
                error: Some(ErrorBody {
                    code: ErrorCode::ValidationFailed,
                    message: "message text must not be empty".to_owned(),
                    detail: None,
                }),
                terminal_cleanup: None,
            });
        }
        if !attachments_belong_to_thread(
            &self.storage,
            &params.thread_id,
            &params.message.attachments,
        )
        .await?
        {
            return Ok(Outcome::rejected_with(
                params.thread_id,
                ErrorCode::ValidationFailed,
                "an attachment does not belong to this thread",
            ));
        }
        let thread = load_thread(transaction, &params.thread_id)
            .await?
            .ok_or(CoreError::NotFound)?;
        let workspace = load_workspace(transaction, &thread.workspace_id)
            .await?
            .ok_or(CoreError::NotFound)?;
        let mut reopened_notices = Vec::new();
        let mut reopened_actions = Vec::new();
        let mut reopen_activity = None;
        if workspace.status == WorkspaceStatus::Cleaned {
            // A send is the operator's intent to continue, so its automatic reopen is prepared and
            // executed before this transaction opens. A rejected restore leaves no message and no
            // turn behind.
            let Some(reopened_outcome) = prepared_reopen else {
                return Err(CoreError::InvalidState(
                    "the workspace reopen was not prepared".to_owned(),
                ));
            };
            let reopened = self
                .apply_reopened_workspace(transaction, &workspace, reopened_outcome, now)
                .await?;
            reopen_activity = Some(Activity {
                activity_id: uuid::Uuid::now_v7().to_string(),
                thread_id: thread.thread_id.clone(),
                turn_id: None,
                kind: ActivityKind::System,
                summary: "Worktree reopened to continue this conversation.".to_owned(),
                payload: json!({
                    "workspace_id": reopened.workspace.workspace_id,
                    "branch_name": reopened.workspace.branch_name,
                    "branch_recreated": reopened.branch_recreated,
                }),
                created_at: now,
            });
            reopened_notices = reopened.notices;
            reopened_actions = reopened.actions;
        } else if workspace.status != WorkspaceStatus::Active {
            return Ok(Outcome::rejected_with(
                thread.thread_id,
                ErrorCode::InvalidState,
                "a message cannot be submitted to a workspace that is no longer active",
            ));
        }
        let mut outcome = Outcome::accepted(thread.thread_id.clone());
        outcome.notices = reopened_notices;
        outcome.actions = reopened_actions;
        if let Some(activity) = reopen_activity {
            outcome
                .events
                .push(("activity", ServerEvent::Activity { activity }));
        }
        // Any accepted send on an orchestrator-mode thread without an active delivery workflow
        // starts `orchestrator-delivery`, using the operator's original message as its goal before
        // any handoff brief is prepended. Running the start before the turn is persisted lets a
        // rejected workflow start abort without a half-submitted turn.
        let mut pending_playbook_start = None;
        let mut orchestrator_bootstrap = None;
        if thread.team_mode == ThreadTeamMode::Orchestrator {
            let runs = list_playbook_runs_in_tx(transaction, &thread.thread_id).await?;
            let has_active_run = runs.iter().any(|run| {
                is_orchestrator_delivery(&run.playbook_id) && is_active_playbook_run(run.status)
            });
            if !has_active_run {
                let goal = orchestrator_submit_goal(&params.message.text, &thread.title);
                let start = self
                    .plan_agent_team_playbook_run_start(
                        transaction,
                        AgentTeamPlaybookRunStartParams {
                            thread_id: thread.thread_id.clone(),
                            playbook_id: "orchestrator-delivery".to_owned(),
                            parent_turn_id: None,
                            goal: Some(goal),
                            permission_mode: None,
                        },
                        now,
                    )
                    .await?;
                if start.status != CommandStatus::Accepted {
                    return Ok(super::threads::merge_prior_outcome(outcome, start));
                }
                orchestrator_bootstrap = orchestrator_delivery_bootstrap_block(&start.data);
                pending_playbook_start = Some(start);
            }
        }
        let mut thread_after = thread.clone();
        // Each override touches only its own column, so a client that changes one axis never
        // silently rewrites the other one from a stale view.
        if let Some(permission_mode) = params.permission_mode {
            sqlx::query(
                "UPDATE proj_threads SET permission_mode = ?, updated_at = ? WHERE thread_id = ?",
            )
            .bind(permission_mode.as_str())
            .bind(now)
            .bind(&thread.thread_id)
            .execute(&mut **transaction)
            .await?;
            thread_after.permission_mode = permission_mode;
        }
        if let Some(interaction_mode) = params.interaction_mode {
            sqlx::query(
                "UPDATE proj_threads SET interaction_mode = ?, updated_at = ? WHERE thread_id = ?",
            )
            .bind(interaction_mode.as_str())
            .bind(now)
            .bind(&thread.thread_id)
            .execute(&mut **transaction)
            .await?;
            thread_after.interaction_mode = interaction_mode;
        }
        let modes_changed = thread_after.permission_mode != thread.permission_mode
            || thread_after.interaction_mode != thread.interaction_mode;
        thread_after.updated_at = now;

        let orchestrator_mode = thread.team_mode == ThreadTeamMode::Orchestrator;
        let submitted_provider = params
            .provider
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_owned);
        let submitted_model = params
            .model
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_owned);
        let submitted_effort = params
            .reasoning_effort
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_owned);
        // In Orchestrator mode a submission that omits a routing axis uses the built-in
        // orchestrator profile instead of inheriting the thread's previous standard routing.
        let orchestrator_routing = if orchestrator_mode
            && (submitted_provider.is_none()
                || submitted_model.is_none()
                || submitted_effort.is_none())
        {
            self.resolve_orchestrator_routing_in_tx(transaction).await?
        } else {
            None
        };
        let provider = if orchestrator_mode {
            submitted_provider
                .clone()
                .or_else(|| {
                    orchestrator_routing
                        .as_ref()
                        .map(|(provider, _, _)| provider.clone())
                })
                .unwrap_or_else(|| thread.provider.clone())
        } else {
            params
                .provider
                .clone()
                .unwrap_or_else(|| thread.provider.clone())
        };
        let mut replaced_session = None;
        if provider != thread.provider
            && let Some(session_id) = thread.provider_session_id.clone()
        {
            sqlx::query(
                "UPDATE proj_threads SET provider_session_id = NULL, updated_at = ? \
                     WHERE thread_id = ?",
            )
            .bind(now)
            .bind(&thread.thread_id)
            .execute(&mut **transaction)
            .await?;
            thread_after.provider_session_id = None;
            replaced_session = Some((thread.provider.clone(), session_id));
        }

        let turns = list_turns(transaction, &thread.thread_id).await?;
        // A turn whose persisted status is already terminal but whose provider run is still
        // supervised is in stop teardown: the supervisor drops it only once the provider reports
        // back or its process ends, so a concurrent submission must not start beside it. Only the
        // newest terminal turn can be stopping, so an older stale slot never blocks the thread.
        let active_turn = active_turn(&turns, |turn_id| self.supervisor.is_active(turn_id));
        // Capabilities belong to the provider the submitted turn will actually run on.
        let caps = self
            .providers
            .get(&provider)
            .map(|adapter| adapter.capabilities())
            .unwrap_or_default();
        let request = DispatchRequest {
            requested: params.dispatch_mode,
            intent: params.delivery_intent,
            provider: params.provider.clone(),
            text: params.message.text.clone(),
        };
        let setup_blocked = workspace.setup_gate == WorkspaceSetupGate::Waiting;
        let decision = if setup_blocked && active_turn.is_none() {
            // The workspace setup gate holds the first turn without dispatching until setup
            // settles or the operator explicitly skips it.
            dispatch_policy::DispatchDecision::QueueAfterActive
        } else {
            dispatch_policy::decide(active_turn.as_ref(), &caps, &request, &thread.provider)
        };

        let ordinal = turns.iter().map(|turn| turn.ordinal).max().unwrap_or(0) + 1;
        // A thread still carrying the placeholder gets its local title as soon as the first
        // message is accepted, so a long first turn never leaves the sidebar on `New Thread`.
        // Provider-suggested titles arrive later as automatic renames and still win, while an
        // operator-locked title stays untouched.
        if ordinal == 1
            && thread_after.title == super::NEW_THREAD_TITLE
            && !title_is_locked(transaction, &thread.thread_id).await?
        {
            let derived = handoff::derive_prompt_title(&params.message.text);
            if !derived.is_empty() {
                sqlx::query(
                    "UPDATE proj_threads SET title = ?, updated_at = ? WHERE thread_id = ?",
                )
                .bind(&derived)
                .bind(now)
                .bind(&thread.thread_id)
                .execute(&mut **transaction)
                .await?;
                thread_after.title = derived;
            }
        }
        // A thread promoted to Orchestrator carries a one-shot handoff brief for the first
        // main-session turn. It is prepended after title derivation and every dispatch branch
        // below reads the same `params.message` text, so immediate, steer, queued and restart
        // dispatches all deliver it exactly once.
        if let Some(brief) =
            take_orchestrator_handoff_brief_in_tx(transaction, &params.thread_id).await?
        {
            params.message.text = format!("{brief}\n\n{}", params.message.text);
        }
        // A submission that auto-started `orchestrator-delivery` carries a one-shot bootstrap
        // telling the leader to wait for the host-dispatched Stage 1 scout instead of racing it.
        // The block is prepended after every branch reads the same `params.message` text, so
        // immediate, steer, queued and restart dispatches all deliver it exactly once.
        if let Some(bootstrap) = orchestrator_bootstrap {
            params.message.text = format!("{bootstrap}\n\n{}", params.message.text);
        }
        let model = if orchestrator_mode {
            match submitted_model.as_deref() {
                Some(model) => model.to_owned(),
                None => match orchestrator_routing.as_ref() {
                    Some((_, model, _)) => model.clone(),
                    None => resolve_submit_model(None, &thread.model, &provider, || {
                        self.providers.summaries()
                    }),
                },
            }
        } else {
            resolve_submit_model(params.model.clone(), &thread.model, &provider, || {
                self.providers.summaries()
            })
        };
        let effort = if orchestrator_mode {
            match submitted_effort.as_deref() {
                Some(effort) => Some(effort.to_owned()),
                None => match orchestrator_routing.as_ref() {
                    Some((_, _, effort)) => effort.clone(),
                    None => thread.reasoning_effort.clone(),
                },
            }
        } else {
            params
                .reasoning_effort
                .clone()
                .or_else(|| thread.reasoning_effort.clone())
        };
        let context_usage_invalidated = provider != thread.provider || model != thread.model;
        if context_usage_invalidated {
            sqlx::query(
                "UPDATE proj_threads SET provider = ?, model = ?, context_usage_json = NULL, \
                 updated_at = ? WHERE thread_id = ?",
            )
            .bind(&provider)
            .bind(&model)
            .bind(now)
            .bind(&thread.thread_id)
            .execute(&mut **transaction)
            .await?;
            thread_after.provider = provider.clone();
            thread_after.model = model.clone();
            thread_after.context_usage = None;
        }
        if let Some((provider, session_id)) = replaced_session {
            // Runs before any dispatch of the new provider's turn.
            outcome.actions.push(Action::CloseProviderSession {
                provider,
                session_id,
            });
        }

        match decision {
            dispatch_policy::DispatchDecision::StartImmediately => {
                let turn = build_turn(
                    &thread.thread_id,
                    ordinal,
                    TurnStatus::Preparing,
                    None,
                    None,
                    provider.clone(),
                    model.clone(),
                    effort.clone(),
                    params.message.clone(),
                    now,
                );
                insert_turn(transaction, &turn).await?;
                sqlx::query(
                    "UPDATE proj_threads SET status = 'preparing', completed_at = NULL, \
                     queue_held = 0, provider = ?, \
                     model = ?, reasoning_effort = ?, updated_at = ? WHERE thread_id = ?",
                )
                .bind(&provider)
                .bind(&model)
                .bind(&effort)
                .bind(now)
                .bind(&thread.thread_id)
                .execute(&mut **transaction)
                .await?;

                thread_after.status = ThreadStatus::Preparing;
                thread_after.completed_at = None;
                thread_after.queue_held = false;
                thread_after.provider = provider;
                thread_after.model = model;
                thread_after.reasoning_effort = effort;
                thread_after.updated_at = now;
                let cwd = thread_cwd(transaction, &thread_after).await?;

                outcome.events.push((
                    "turn_started",
                    ServerEvent::TurnStarted { turn: turn.clone() },
                ));
                outcome.events.push((
                    "thread_updated",
                    ServerEvent::ThreadUpdated {
                        thread: thread_after.clone(),
                    },
                ));
                outcome.actions.push(Action::Dispatch {
                    thread: Box::new(thread_after.clone()),
                    turn: Box::new(turn.clone()),
                    cwd,
                    handoff,
                    host_restart_continuation: false,
                });
                outcome.data = json!({
                    "dispatch": "start_immediately",
                    "turn_id": turn.turn_id,
                    "queued_turn_id": Value::Null,
                });
            }
            dispatch_policy::DispatchDecision::SteerActive { target_turn_id } => {
                let resolved_attachments = match self
                    .storage
                    .resolve_attachments(&thread.thread_id, &params.message.attachments)
                    .await
                {
                    Ok(resolved) => resolved,
                    Err(CoreError::InvalidInput(message)) => {
                        let rejected = Outcome::rejected_with(
                            thread.thread_id.clone(),
                            ErrorCode::ValidationFailed,
                            message,
                        );
                        let mut merged = super::threads::merge_prior_outcome(outcome, rejected);
                        if let Some(start) = pending_playbook_start {
                            super::threads::merge_outcome_parts(&mut merged, start);
                        }
                        return Ok(merged);
                    }
                    Err(error) => return Err(error),
                };
                outcome.actions.push(Action::Steer {
                    turn_id: target_turn_id.clone(),
                    input: SteerInput {
                        text: params.message.text.clone(),
                        attachments: params.message.attachments.clone(),
                        resolved_attachments,
                    },
                });
                if context_usage_invalidated {
                    outcome.events.push((
                        "thread_updated",
                        ServerEvent::ThreadUpdated {
                            thread: thread_after.clone(),
                        },
                    ));
                }
                outcome.data = json!({
                    "dispatch": "steer_active",
                    "turn_id": target_turn_id,
                    "queued_turn_id": Value::Null,
                });
            }
            dispatch_policy::DispatchDecision::StageForReady { target_turn_id } => {
                // The queued path is deterministic: a local handoff is stored with the queued
                // message immediately instead of waiting on a fast model.
                let local_handoff = match &handoff {
                    Some(plan) => Some(self.local_handoff(plan).await),
                    None => None,
                };
                let turn = build_turn(
                    &thread.thread_id,
                    ordinal,
                    TurnStatus::Queued,
                    None,
                    Some(target_turn_id.clone()),
                    provider,
                    model,
                    effort,
                    queued_user_message(&params.message, local_handoff.as_ref()),
                    now,
                );
                insert_turn(transaction, &turn).await?;
                outcome.events.push((
                    "turn_queued",
                    ServerEvent::TurnQueued { turn: turn.clone() },
                ));
                if let Some(local_handoff) = &local_handoff {
                    outcome.events.push((
                        "activity",
                        ServerEvent::Activity {
                            activity: handoff_activity(
                                &thread.thread_id,
                                &turn.turn_id,
                                local_handoff,
                                now,
                            ),
                        },
                    ));
                }
                if context_usage_invalidated {
                    outcome.events.push((
                        "thread_updated",
                        ServerEvent::ThreadUpdated {
                            thread: thread_after.clone(),
                        },
                    ));
                }
                outcome.data = json!({
                    "dispatch": "stage_for_ready",
                    "turn_id": target_turn_id,
                    "queued_turn_id": turn.turn_id,
                });
            }
            dispatch_policy::DispatchDecision::QueueAfterActive => {
                let local_handoff = match &handoff {
                    Some(plan) => Some(self.local_handoff(plan).await),
                    None => None,
                };
                let position = turns
                    .iter()
                    .filter(|turn| {
                        turn.status == TurnStatus::Queued && turn.steer_when_ready_turn_id.is_none()
                    })
                    .filter_map(|turn| turn.queue_position)
                    .max()
                    .unwrap_or(0)
                    + 1;
                let turn = build_turn(
                    &thread.thread_id,
                    ordinal,
                    TurnStatus::Queued,
                    Some(position),
                    None,
                    provider,
                    model,
                    effort,
                    queued_user_message(&params.message, local_handoff.as_ref()),
                    now,
                );
                insert_turn(transaction, &turn).await?;
                sqlx::query(
                    "UPDATE proj_threads SET queue_held = ?, updated_at = ? WHERE thread_id = ?",
                )
                .bind(i64::from(setup_blocked))
                .bind(now)
                .bind(&thread.thread_id)
                .execute(&mut **transaction)
                .await?;
                // Re-read after the insert so the emitted thread row carries the new queued count.
                thread_after = load_thread(transaction, &thread.thread_id)
                    .await?
                    .ok_or(CoreError::NotFound)?;

                let queued_turn_ids = queued_ids(transaction, &thread.thread_id).await?;
                outcome.events.push((
                    "turn_queued",
                    ServerEvent::TurnQueued { turn: turn.clone() },
                ));
                if let Some(local_handoff) = &local_handoff {
                    outcome.events.push((
                        "activity",
                        ServerEvent::Activity {
                            activity: handoff_activity(
                                &thread.thread_id,
                                &turn.turn_id,
                                local_handoff,
                                now,
                            ),
                        },
                    ));
                }
                outcome.events.push((
                    "thread_updated",
                    ServerEvent::ThreadUpdated {
                        thread: thread_after.clone(),
                    },
                ));
                outcome.events.push((
                    "queue_changed",
                    ServerEvent::QueueChanged {
                        thread_id: thread.thread_id.clone(),
                        queue_held: setup_blocked,
                        queued_turn_ids,
                    },
                ));
                outcome.data = json!({
                    "dispatch": if setup_blocked { "held_by_setup" } else { "queue_after_active" },
                    "turn_id": Value::Null,
                    "queued_turn_id": turn.turn_id,
                });
            }
            dispatch_policy::DispatchDecision::RestartActive { target_turn_id } => {
                let target = turns
                    .iter()
                    .find(|turn| turn.turn_id == target_turn_id)
                    .cloned()
                    .ok_or_else(|| {
                        CoreError::InvalidState(format!(
                            "turn `{target_turn_id}` is no longer active"
                        ))
                    })?;
                self.cancel_active_turn_for_restart(
                    transaction,
                    &thread.thread_id,
                    &target,
                    prepared_restart,
                    now,
                    &mut outcome,
                )
                .await?;

                let turn = build_turn(
                    &thread.thread_id,
                    ordinal,
                    TurnStatus::Preparing,
                    None,
                    None,
                    provider.clone(),
                    model.clone(),
                    effort.clone(),
                    params.message.clone(),
                    now,
                );
                insert_turn(transaction, &turn).await?;
                sqlx::query(
                    "UPDATE proj_threads SET status = 'preparing', completed_at = NULL, \
                     queue_held = 0, provider = ?, \
                     model = ?, reasoning_effort = ?, updated_at = ? WHERE thread_id = ?",
                )
                .bind(&provider)
                .bind(&model)
                .bind(&effort)
                .bind(now)
                .bind(&thread.thread_id)
                .execute(&mut **transaction)
                .await?;

                thread_after.status = ThreadStatus::Preparing;
                thread_after.completed_at = None;
                thread_after.queue_held = false;
                thread_after.provider = provider;
                thread_after.model = model;
                thread_after.reasoning_effort = effort;
                thread_after.updated_at = now;
                let cwd = thread_cwd(transaction, &thread_after).await?;

                outcome.events.push((
                    "turn_started",
                    ServerEvent::TurnStarted { turn: turn.clone() },
                ));
                outcome.events.push((
                    "thread_updated",
                    ServerEvent::ThreadUpdated {
                        thread: thread_after.clone(),
                    },
                ));
                outcome.actions.push(Action::Cancel {
                    turn_id: target.turn_id,
                });
                outcome.actions.push(Action::Dispatch {
                    thread: Box::new(thread_after.clone()),
                    turn: Box::new(turn.clone()),
                    cwd,
                    handoff,
                    host_restart_continuation: false,
                });
                outcome.data = json!({
                    "dispatch": "restart_active",
                    "turn_id": turn.turn_id,
                });
            }
        }
        if let Some(start) = pending_playbook_start {
            super::threads::merge_outcome_parts(&mut outcome, start);
        }
        if modes_changed {
            outcome.events.push((
                "thread_updated",
                ServerEvent::ThreadUpdated {
                    thread: thread_after,
                },
            ));
        }
        Ok(outcome)
    }
    pub(super) async fn plan_turn_cancel(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        thread_id: &str,
        turn_id: &str,
        hold_queue: bool,
        prepared: Option<PreparedTerminalOutputs>,
        now: i64,
    ) -> Result<Outcome, CoreError> {
        let thread = load_thread(transaction, thread_id)
            .await?
            .ok_or(CoreError::NotFound)?;
        let turn = load_turn(transaction, turn_id)
            .await?
            .ok_or(CoreError::NotFound)?;
        if turn.thread_id != thread_id {
            return Ok(Outcome::rejected(
                thread_id,
                format!("turn `{turn_id}` does not belong to thread `{thread_id}`"),
            ));
        }
        let mut outcome = Outcome::accepted(thread_id);

        if is_active(turn.status) {
            let PreparedTerminalOutputs {
                outputs,
                seal_failures,
                first_token_at,
            } = match prepared {
                Some(prepared) => prepared,
                None => {
                    self.prepare_terminal_outputs(thread_id, turn_id, TerminalSealMode::Prefix)
                        .await
                }
            };
            let cancelled = Storage::update_turn_outputs_in_tx(
                transaction,
                turn_id,
                TurnStatus::Cancelled,
                outputs.assistant_message.as_deref(),
                outputs.reasoning_summary.as_deref(),
                outputs.assistant_blob_sha256.as_deref(),
                &outputs.tool_calls,
                &outputs.items,
                None,
                turn.error_code.as_deref(),
                first_token_at,
                now,
            )
            .await?;

            let held = hold_queue || thread.queue_held;
            sqlx::query(
                "UPDATE proj_threads SET status = 'idle', completed_at = ?, queue_held = ?, \
                 updated_at = ? WHERE thread_id = ?",
            )
            .bind(now)
            .bind(if held { 1i64 } else { 0 })
            .bind(now)
            .bind(thread_id)
            .execute(&mut **transaction)
            .await?;
            outcome.actions.push(Action::Cancel {
                turn_id: turn_id.to_owned(),
            });

            let approvals = cancel_pending_approvals(transaction, thread_id, turn_id, now).await?;

            outcome
                .events
                .push(("turn_updated", ServerEvent::TurnUpdated { turn: cancelled }));
            if !seal_failures.is_empty() {
                outcome.events.push((
                    "activity",
                    ServerEvent::Activity {
                        activity: blob_seal_failed_activity(
                            thread_id,
                            turn_id,
                            &seal_failures,
                            now,
                        ),
                    },
                ));
            }

            // A cancelled turn leaves no live background task behind.
            for task in Storage::close_running_background_tasks_for_turn_in_tx(
                transaction,
                turn_id,
                BackgroundTaskStatus::Cancelled,
                now,
            )
            .await?
            {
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

            let closed_children = subagents::close_turn_child_runs(
                transaction,
                turn_id,
                SubagentStatus::Cancelled,
                now,
            )
            .await?;
            let activity = turn_interrupt_activity(
                thread_id,
                turn_id,
                &closed_children,
                TurnInterruptReason::UserStopped,
                now,
            );
            for run in closed_children {
                outcome.events.push((
                    "subagent_completed",
                    ServerEvent::SubagentCompleted {
                        thread_id: run.thread_id.clone(),
                        run,
                    },
                ));
            }
            outcome
                .events
                .push(("activity", ServerEvent::Activity { activity }));

            let mut dequeued = None;
            let mut wake_dispatch = None;
            // A staged message can never reach the cancelled turn, so it becomes an ordinary queued
            // turn before the queue is drained or held, instead of keeping a marker that points at
            // a finished turn.
            let staged = list_staged(transaction, thread_id, turn_id).await?;
            let demoted = demote_staged(transaction, thread_id, staged).await?;
            for turn in &demoted {
                outcome.events.push((
                    "turn_updated",
                    ServerEvent::TurnUpdated { turn: turn.clone() },
                ));
            }
            if !hold_queue {
                wake_dispatch = self
                    .dispatch_pending_provider_wake(
                        transaction,
                        thread_id,
                        now,
                        &mut outcome.actions,
                    )
                    .await?;
                if wake_dispatch.is_none() {
                    dequeued = auto_dequeue(transaction, thread_id, now).await?;
                }
            }
            for approval in &approvals {
                outcome.events.push((
                    "approval_resolved",
                    ServerEvent::ApprovalResolved {
                        approval: approval.clone(),
                    },
                ));
            }

            let thread_after = match (&wake_dispatch, &dequeued) {
                (Some(wake), _) => wake.thread.clone(),
                (None, Some((_, thread_after))) => thread_after.clone(),
                (None, None) => load_thread(transaction, thread_id)
                    .await?
                    .ok_or(CoreError::NotFound)?,
            };
            outcome.events.push((
                "thread_updated",
                ServerEvent::ThreadUpdated {
                    thread: thread_after.clone(),
                },
            ));
            if held || !demoted.is_empty() || dequeued.is_some() || wake_dispatch.is_some() {
                let queued_turn_ids = queued_ids(transaction, thread_id).await?;
                outcome.events.push((
                    "queue_changed",
                    ServerEvent::QueueChanged {
                        thread_id: thread_id.to_owned(),
                        queue_held: thread_after.queue_held,
                        queued_turn_ids,
                    },
                ));
            }
            if let Some(wake) = wake_dispatch {
                outcome.events.push((
                    "turn_started",
                    ServerEvent::TurnStarted {
                        turn: wake.turn.clone(),
                    },
                ));
                outcome.actions.push(Action::Dispatch {
                    thread: Box::new(wake.thread),
                    turn: Box::new(wake.turn),
                    cwd: wake.cwd,
                    handoff: None,
                    host_restart_continuation: false,
                });
            } else if let Some((next, thread_after)) = dequeued {
                let cwd = thread_cwd(transaction, &thread_after).await?;
                outcome.events.push((
                    "turn_started",
                    ServerEvent::TurnStarted { turn: next.clone() },
                ));
                outcome.actions.push(Action::Dispatch {
                    thread: Box::new(thread_after),
                    turn: Box::new(next),
                    cwd,
                    handoff: None,
                    host_restart_continuation: false,
                });
            }

            outcome.terminal_cleanup = Some(TerminalCleanup {
                thread_id: thread_id.to_owned(),
                cancelled_approvals: approvals,
            });
            outcome.data = json!({ "turn_id": turn_id, "status": "cancelled" });
        } else if turn.status == TurnStatus::Queued {
            let wake_key: Option<String> =
                sqlx::query_scalar("SELECT wake_key FROM proj_turns WHERE turn_id = ?")
                    .bind(turn_id)
                    .fetch_optional(&mut **transaction)
                    .await?
                    .flatten();
            if let Some(wake_key) = wake_key {
                outcome.actions.push(Action::CancelWake {
                    provider: turn.provider.clone(),
                    wake_key,
                });
            }
            sqlx::query(
                "UPDATE proj_turns SET queue_position = NULL, steer_when_ready_turn_id = NULL \
                 WHERE turn_id = ?",
            )
            .bind(turn_id)
            .execute(&mut **transaction)
            .await?;
            let cancelled = Storage::update_turn_outputs_in_tx(
                transaction,
                turn_id,
                TurnStatus::Cancelled,
                None,
                None,
                None,
                &[],
                &[],
                None,
                turn.error_code.as_deref(),
                None,
                now,
            )
            .await?;
            outcome.events.push((
                "turn_updated",
                ServerEvent::TurnUpdated {
                    turn: cancelled.clone(),
                },
            ));
            let queued_turn_ids = queued_ids(transaction, thread_id).await?;
            outcome.events.push((
                "queue_changed",
                ServerEvent::QueueChanged {
                    thread_id: thread_id.to_owned(),
                    queue_held: thread.queue_held,
                    queued_turn_ids,
                },
            ));
            outcome.data = json!({ "turn_id": cancelled.turn_id, "status": "cancelled" });
        } else {
            outcome.data = json!({ "turn_id": turn.turn_id, "status": turn.status.as_str() });
        }
        Ok(outcome)
    }
    /// Remove one queued turn from its thread without leaving a conversation record behind.
    ///
    /// Deleting is not cancelling: the queued message never ran, so its row is deleted in place
    /// (child approvals and waits cascade) and only the queue projection is published. No terminal
    /// turn is created or restored in the session history.
    pub(super) async fn plan_queued_turn_delete(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        thread_id: &str,
        turn_id: &str,
        _now: i64,
    ) -> Result<Outcome, CoreError> {
        let thread = load_thread(transaction, thread_id)
            .await?
            .ok_or(CoreError::NotFound)?;
        let turn = load_turn(transaction, turn_id)
            .await?
            .ok_or(CoreError::NotFound)?;
        if turn.thread_id != thread_id {
            return Ok(Outcome::rejected(
                thread_id,
                format!("turn `{turn_id}` does not belong to thread `{thread_id}`"),
            ));
        }
        let mut outcome = Outcome::accepted(thread_id);
        if turn.status != TurnStatus::Queued {
            outcome.data = json!({ "turn_id": turn_id, "status": turn.status.as_str() });
            return Ok(outcome);
        }

        sqlx::query(
            "DELETE FROM proj_turns WHERE turn_id = ? AND thread_id = ? AND status = 'queued'",
        )
        .bind(turn_id)
        .bind(thread_id)
        .execute(&mut **transaction)
        .await?;
        compact_ordinary_queue(transaction, thread_id).await?;
        outcome
            .events
            .push(queue_changed_event(transaction, thread_id, thread.queue_held).await?);
        outcome.data = json!({ "turn_id": turn_id, "status": "deleted" });
        Ok(outcome)
    }
    pub(super) async fn plan_queued_turn_cancel(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        thread_id: &str,
        turn_id: &str,
        now: i64,
    ) -> Result<Outcome, CoreError> {
        let thread = load_thread(transaction, thread_id)
            .await?
            .ok_or(CoreError::NotFound)?;
        let turn = load_turn(transaction, turn_id)
            .await?
            .ok_or(CoreError::NotFound)?;
        if turn.thread_id != thread_id {
            return Ok(Outcome::rejected(
                thread_id,
                format!("turn `{turn_id}` does not belong to thread `{thread_id}`"),
            ));
        }
        let mut outcome = Outcome::accepted(thread_id);
        if turn.status != TurnStatus::Queued {
            outcome.data = json!({ "turn_id": turn_id, "status": turn.status.as_str() });
            return Ok(outcome);
        }

        sqlx::query(
            "UPDATE proj_turns SET queue_position = NULL, steer_when_ready_turn_id = NULL \
             WHERE turn_id = ?",
        )
        .bind(turn_id)
        .execute(&mut **transaction)
        .await?;
        let cancelled = Storage::update_turn_outputs_in_tx(
            transaction,
            turn_id,
            TurnStatus::Cancelled,
            None,
            None,
            None,
            &[],
            &[],
            None,
            turn.error_code.as_deref(),
            None,
            now,
        )
        .await?;
        outcome.events.push((
            "turn_updated",
            ServerEvent::TurnUpdated {
                turn: cancelled.clone(),
            },
        ));
        let queued_turn_ids = queued_ids(transaction, thread_id).await?;
        outcome.events.push((
            "queue_changed",
            ServerEvent::QueueChanged {
                thread_id: thread_id.to_owned(),
                queue_held: thread.queue_held,
                queued_turn_ids,
            },
        ));
        outcome.data = json!({ "turn_id": cancelled.turn_id, "status": "cancelled" });
        Ok(outcome)
    }
    pub(super) async fn plan_queue_resume(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        thread_id: &str,
        now: i64,
    ) -> Result<Outcome, CoreError> {
        let thread = load_thread(transaction, thread_id)
            .await?
            .ok_or(CoreError::NotFound)?;
        if !workspace_is_active(transaction, &thread.workspace_id).await? {
            return Ok(Outcome::rejected_with(
                thread_id,
                ErrorCode::InvalidState,
                "a queue cannot be resumed on a workspace that is no longer active",
            ));
        }
        if load_workspace(transaction, &thread.workspace_id)
            .await?
            .is_some_and(|workspace| workspace.setup_gate == WorkspaceSetupGate::Waiting)
        {
            return Ok(Outcome::rejected_with(
                thread_id,
                ErrorCode::InvalidState,
                "the workspace setup is still running; skip or retry setup before resuming the queue",
            ));
        }
        sqlx::query("UPDATE proj_threads SET queue_held = 0, updated_at = ? WHERE thread_id = ?")
            .bind(now)
            .bind(thread_id)
            .execute(&mut **transaction)
            .await?;

        let turns = list_turns(transaction, thread_id).await?;
        let has_active = turns.iter().any(|turn| is_active(turn.status));
        let mut outcome = Outcome::accepted(thread_id);
        let mut wake_dispatch = None;
        let dequeued = if has_active {
            None
        } else {
            wake_dispatch = self
                .dispatch_pending_provider_wake(transaction, thread_id, now, &mut outcome.actions)
                .await?;
            if wake_dispatch.is_some() {
                None
            } else {
                auto_dequeue(transaction, thread_id, now).await?
            }
        };

        let queued_turn_ids = queued_ids(transaction, thread_id).await?;
        outcome.events.push((
            "queue_changed",
            ServerEvent::QueueChanged {
                thread_id: thread_id.to_owned(),
                queue_held: false,
                queued_turn_ids,
            },
        ));
        if let Some(wake) = wake_dispatch {
            outcome.events.push((
                "turn_started",
                ServerEvent::TurnStarted {
                    turn: wake.turn.clone(),
                },
            ));
            outcome.events.push((
                "thread_updated",
                ServerEvent::ThreadUpdated {
                    thread: wake.thread.clone(),
                },
            ));
            outcome.actions.push(Action::Dispatch {
                thread: Box::new(wake.thread),
                turn: Box::new(wake.turn),
                cwd: wake.cwd,
                handoff: None,
                host_restart_continuation: false,
            });
        } else if let Some((next, thread_after)) = dequeued {
            let cwd = thread_cwd(transaction, &thread_after).await?;
            outcome.events.push((
                "turn_started",
                ServerEvent::TurnStarted { turn: next.clone() },
            ));
            outcome.events.push((
                "thread_updated",
                ServerEvent::ThreadUpdated {
                    thread: thread_after.clone(),
                },
            ));
            outcome.actions.push(Action::Dispatch {
                thread: Box::new(thread_after),
                turn: Box::new(next),
                cwd,
                handoff: None,
                host_restart_continuation: false,
            });
        }
        outcome.data = json!({ "queue_held": false });
        Ok(outcome)
    }
    /// Edit the text and attachments of one ordinary queued turn.
    pub(super) async fn plan_queued_turn_edit(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        thread_id: &str,
        turn_id: &str,
        message: UserMessage,
        _now: i64,
    ) -> Result<Outcome, CoreError> {
        let Some(thread) = load_thread(transaction, thread_id).await? else {
            return Ok(Outcome::rejected_with(
                thread_id,
                ErrorCode::NotFound,
                format!("thread `{thread_id}` does not exist"),
            ));
        };
        if !workspace_is_active(transaction, &thread.workspace_id).await? {
            return Ok(Outcome::rejected_with(
                thread_id,
                ErrorCode::InvalidState,
                "queued turns cannot change on a workspace that is no longer active",
            ));
        }
        if message.text.trim().is_empty() {
            return Ok(Outcome::rejected_with(
                thread_id,
                ErrorCode::ValidationFailed,
                "message text must not be empty",
            ));
        }
        let Some(mut turn) = load_turn(transaction, turn_id).await? else {
            return Ok(Outcome::rejected_with(
                thread_id,
                ErrorCode::NotFound,
                format!("turn `{turn_id}` does not exist"),
            ));
        };
        if turn.thread_id != thread_id {
            return Ok(Outcome::rejected_with(
                thread_id,
                ErrorCode::ValidationFailed,
                format!("turn `{turn_id}` does not belong to thread `{thread_id}`"),
            ));
        }
        if turn.steer_when_ready_turn_id.is_some() {
            return Ok(Outcome::rejected_with(
                thread_id,
                ErrorCode::InvalidState,
                "a staged turn cannot be edited before it is steered",
            ));
        }
        if turn.status != TurnStatus::Queued {
            return Ok(Outcome::rejected_with(
                thread_id,
                ErrorCode::InvalidState,
                "only a queued turn can be edited",
            ));
        }
        if !attachments_belong_to_thread(&self.storage, thread_id, &message.attachments).await? {
            return Ok(Outcome::rejected_with(
                thread_id,
                ErrorCode::ValidationFailed,
                "every attachment must exist and belong to this thread",
            ));
        }

        sqlx::query("UPDATE proj_turns SET user_message_json = ? WHERE turn_id = ?")
            .bind(serde_json::to_string(&message)?)
            .bind(turn_id)
            .execute(&mut **transaction)
            .await?;
        turn.user_message = message;

        let mut outcome = Outcome::accepted(thread_id);
        outcome.events.push((
            "turn_updated",
            ServerEvent::TurnUpdated { turn: turn.clone() },
        ));
        outcome
            .events
            .push(queue_changed_event(transaction, thread_id, thread.queue_held).await?);
        outcome.data = serde_json::to_value(&turn)?;
        Ok(outcome)
    }
    /// Rewrite the dense positions of the thread's ordinary queued turns.
    pub(super) async fn plan_queued_turn_reorder(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        thread_id: &str,
        ordered_turn_ids: Vec<String>,
        _now: i64,
    ) -> Result<Outcome, CoreError> {
        let Some(thread) = load_thread(transaction, thread_id).await? else {
            return Ok(Outcome::rejected_with(
                thread_id,
                ErrorCode::NotFound,
                format!("thread `{thread_id}` does not exist"),
            ));
        };
        if !workspace_is_active(transaction, &thread.workspace_id).await? {
            return Ok(Outcome::rejected_with(
                thread_id,
                ErrorCode::InvalidState,
                "a queue cannot be reordered on a workspace that is no longer active",
            ));
        }
        let all_turns = list_turns(transaction, thread_id).await?;
        let ordinary = ordinary_queued_in_order(transaction, thread_id).await?;
        let expected: Vec<String> = ordered_turn_ids.clone();
        let mut seen = std::collections::HashSet::new();
        for turn_id in &ordered_turn_ids {
            if !seen.insert(turn_id.clone()) {
                return Ok(Outcome::rejected_with(
                    thread_id,
                    ErrorCode::ValidationFailed,
                    "a reordered queue may not repeat a turn",
                ));
            }
            let Some(turn) = all_turns.iter().find(|turn| &turn.turn_id == turn_id) else {
                return Ok(Outcome::rejected_with(
                    thread_id,
                    ErrorCode::ValidationFailed,
                    format!("turn `{turn_id}` does not belong to this queue"),
                ));
            };
            if turn.status != TurnStatus::Queued {
                return Ok(Outcome::rejected_with(
                    thread_id,
                    ErrorCode::InvalidState,
                    "only queued turns can be reordered",
                ));
            }
            if turn.steer_when_ready_turn_id.is_some() {
                return Ok(Outcome::rejected_with(
                    thread_id,
                    ErrorCode::InvalidState,
                    "a staged turn is not part of the ordinary queue",
                ));
            }
        }
        if expected.len() != ordinary.len() || seen.len() != ordinary.len() {
            return Ok(Outcome::rejected_with(
                thread_id,
                ErrorCode::ValidationFailed,
                "a reorder must list every ordinary queued turn exactly once",
            ));
        }

        let mut queued_turns = Vec::with_capacity(ordered_turn_ids.len());
        for (index, turn_id) in ordered_turn_ids.iter().enumerate() {
            let position = index as u32 + 1;
            sqlx::query("UPDATE proj_turns SET queue_position = ? WHERE turn_id = ?")
                .bind(i64::from(position))
                .bind(turn_id)
                .execute(&mut **transaction)
                .await?;
            let mut turn = ordinary
                .iter()
                .find(|turn| &turn.turn_id == turn_id)
                .cloned()
                .ok_or_else(|| {
                    CoreError::InvalidState("queue changed while reordering".to_owned())
                })?;
            turn.queue_position = Some(position);
            queued_turns.push(turn);
        }

        let mut outcome = Outcome::accepted(thread_id);
        for turn in &queued_turns {
            outcome.events.push((
                "turn_updated",
                ServerEvent::TurnUpdated { turn: turn.clone() },
            ));
        }
        outcome
            .events
            .push(queue_changed_event(transaction, thread_id, thread.queue_held).await?);
        outcome.data = serde_json::to_value(QueueReorderResult {
            thread_id: thread_id.to_owned(),
            queued_turns,
        })?;
        Ok(outcome)
    }
    /// Promote one ordinary queued turn into the thread's dispatch flow.
    pub(super) async fn plan_queued_turn_promote(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        thread_id: &str,
        turn_id: &str,
        prepared_restart: Option<PreparedTerminalOutputs>,
        now: i64,
    ) -> Result<Outcome, CoreError> {
        let Some(thread) = load_thread(transaction, thread_id).await? else {
            return Ok(Outcome::rejected_with(
                thread_id,
                ErrorCode::NotFound,
                format!("thread `{thread_id}` does not exist"),
            ));
        };
        if !workspace_is_active(transaction, &thread.workspace_id).await? {
            return Ok(Outcome::rejected_with(
                thread_id,
                ErrorCode::InvalidState,
                "a queued turn cannot be promoted on a workspace that is no longer active",
            ));
        }
        let Some(turn) = load_turn(transaction, turn_id).await? else {
            return Ok(Outcome::rejected_with(
                thread_id,
                ErrorCode::NotFound,
                format!("turn `{turn_id}` does not exist"),
            ));
        };
        if turn.thread_id != thread_id {
            return Ok(Outcome::rejected_with(
                thread_id,
                ErrorCode::ValidationFailed,
                format!("turn `{turn_id}` does not belong to thread `{thread_id}`"),
            ));
        }
        if turn.steer_when_ready_turn_id.is_some() || turn.status != TurnStatus::Queued {
            return Ok(Outcome::rejected_with(
                thread_id,
                ErrorCode::InvalidState,
                "only an ordinary queued turn can be promoted",
            ));
        }

        let turns = list_turns(transaction, thread_id).await?;
        let active = active_turn(&turns, |turn_id| self.supervisor.is_active(turn_id));
        let caps = self
            .providers
            .get(&turn.provider)
            .map(|adapter| adapter.capabilities())
            .unwrap_or_default();
        let request = DispatchRequest {
            requested: braid_protocol::domain::DispatchMode::SteerActive,
            intent: braid_protocol::domain::DeliveryIntent::Explicit,
            provider: Some(turn.provider.clone()),
            text: turn.user_message.text.clone(),
        };
        let decision = dispatch_policy::decide(active.as_ref(), &caps, &request, &thread.provider);
        let context_usage_invalidated =
            turn.provider != thread.provider || turn.model != thread.model;

        let mut outcome = Outcome::accepted(thread_id);
        match decision {
            dispatch_policy::DispatchDecision::SteerActive { target_turn_id } => {
                sqlx::query(
                    "UPDATE proj_turns SET status = 'completed', queue_position = NULL, \
                     finished_at = ? WHERE turn_id = ?",
                )
                .bind(now)
                .bind(turn_id)
                .execute(&mut **transaction)
                .await?;
                compact_ordinary_queue(transaction, thread_id).await?;
                let promoted = load_turn(transaction, turn_id)
                    .await?
                    .ok_or_else(|| CoreError::InvalidState("promoted turn vanished".to_owned()))?;
                outcome.events.push((
                    "turn_updated",
                    ServerEvent::TurnUpdated {
                        turn: promoted.clone(),
                    },
                ));
                outcome
                    .events
                    .push(queue_changed_event(transaction, thread_id, thread.queue_held).await?);
                let resolved_attachments = match self
                    .storage
                    .resolve_attachments(thread_id, &turn.user_message.attachments)
                    .await
                {
                    Ok(resolved) => resolved,
                    Err(CoreError::InvalidInput(message)) => {
                        return Ok(Outcome::rejected_with(
                            thread_id,
                            ErrorCode::ValidationFailed,
                            message,
                        ));
                    }
                    Err(error) => return Err(error),
                };
                outcome.actions.push(Action::Steer {
                    turn_id: target_turn_id,
                    input: SteerInput {
                        text: turn.user_message.text.clone(),
                        attachments: turn.user_message.attachments.clone(),
                        resolved_attachments,
                    },
                });
                outcome.data = serde_json::to_value(PromoteToSteerResult {
                    turn: promoted,
                    dispatch: PromoteDispatchOutcome::SteerActive,
                    queue_held: thread.queue_held,
                })?;
            }
            dispatch_policy::DispatchDecision::StageForReady { target_turn_id } => {
                sqlx::query(
                    "UPDATE proj_turns SET queue_position = NULL, steer_when_ready_turn_id = ? \
                     WHERE turn_id = ?",
                )
                .bind(&target_turn_id)
                .bind(turn_id)
                .execute(&mut **transaction)
                .await?;
                compact_ordinary_queue(transaction, thread_id).await?;
                let promoted = load_turn(transaction, turn_id)
                    .await?
                    .ok_or_else(|| CoreError::InvalidState("promoted turn vanished".to_owned()))?;
                outcome.events.push((
                    "turn_updated",
                    ServerEvent::TurnUpdated {
                        turn: promoted.clone(),
                    },
                ));
                outcome
                    .events
                    .push(queue_changed_event(transaction, thread_id, thread.queue_held).await?);
                outcome.data = serde_json::to_value(PromoteToSteerResult {
                    turn: promoted,
                    dispatch: PromoteDispatchOutcome::StageForReady,
                    queue_held: thread.queue_held,
                })?;
            }
            dispatch_policy::DispatchDecision::RestartActive { target_turn_id } => {
                if let Some(target) = turns
                    .iter()
                    .find(|item| item.turn_id == target_turn_id && is_active(item.status))
                    .cloned()
                {
                    self.cancel_active_turn_for_restart(
                        transaction,
                        thread_id,
                        &target,
                        prepared_restart,
                        now,
                        &mut outcome,
                    )
                    .await?;
                }
                sqlx::query(
                    "UPDATE proj_turns SET status = 'preparing', queue_position = NULL, \
                     steer_when_ready_turn_id = NULL WHERE turn_id = ?",
                )
                .bind(turn_id)
                .execute(&mut **transaction)
                .await?;
                sqlx::query(
                    "UPDATE proj_threads SET status = 'preparing', completed_at = NULL, \
                     provider = ?, model = ?, \
                     reasoning_effort = ?, updated_at = ? WHERE thread_id = ?",
                )
                .bind(&turn.provider)
                .bind(&turn.model)
                .bind(&turn.reasoning_effort)
                .bind(now)
                .bind(thread_id)
                .execute(&mut **transaction)
                .await?;
                if context_usage_invalidated {
                    Storage::update_thread_context_usage_in_tx(transaction, thread_id, None, now)
                        .await?;
                }
                compact_ordinary_queue(transaction, thread_id).await?;
                let promoted = load_turn(transaction, turn_id)
                    .await?
                    .ok_or_else(|| CoreError::InvalidState("promoted turn vanished".to_owned()))?;
                let thread_after = load_thread(transaction, thread_id)
                    .await?
                    .ok_or(CoreError::NotFound)?;
                let cwd = thread_cwd(transaction, &thread_after).await?;
                outcome.events.push((
                    "turn_started",
                    ServerEvent::TurnStarted {
                        turn: promoted.clone(),
                    },
                ));
                outcome.events.push((
                    "thread_updated",
                    ServerEvent::ThreadUpdated {
                        thread: thread_after.clone(),
                    },
                ));
                outcome
                    .events
                    .push(queue_changed_event(transaction, thread_id, thread.queue_held).await?);
                outcome.actions.push(Action::Cancel {
                    turn_id: target_turn_id,
                });
                outcome.actions.push(Action::Dispatch {
                    thread: Box::new(thread_after),
                    turn: Box::new(promoted.clone()),
                    cwd,
                    handoff: None,
                    host_restart_continuation: false,
                });
                outcome.data = serde_json::to_value(PromoteToSteerResult {
                    turn: promoted,
                    dispatch: PromoteDispatchOutcome::RestartActive,
                    queue_held: thread.queue_held,
                })?;
            }
            dispatch_policy::DispatchDecision::StartImmediately => {
                sqlx::query(
                    "UPDATE proj_turns SET status = 'preparing', queue_position = NULL, \
                     steer_when_ready_turn_id = NULL WHERE turn_id = ?",
                )
                .bind(turn_id)
                .execute(&mut **transaction)
                .await?;
                sqlx::query(
                    "UPDATE proj_threads SET status = 'preparing', completed_at = NULL, \
                     queue_held = 0, provider = ?, \
                     model = ?, reasoning_effort = ?, updated_at = ? WHERE thread_id = ?",
                )
                .bind(&turn.provider)
                .bind(&turn.model)
                .bind(&turn.reasoning_effort)
                .bind(now)
                .bind(thread_id)
                .execute(&mut **transaction)
                .await?;
                if context_usage_invalidated {
                    Storage::update_thread_context_usage_in_tx(transaction, thread_id, None, now)
                        .await?;
                }
                compact_ordinary_queue(transaction, thread_id).await?;
                let promoted = load_turn(transaction, turn_id)
                    .await?
                    .ok_or_else(|| CoreError::InvalidState("promoted turn vanished".to_owned()))?;
                let thread_after = load_thread(transaction, thread_id)
                    .await?
                    .ok_or(CoreError::NotFound)?;
                let cwd = thread_cwd(transaction, &thread_after).await?;
                outcome.events.push((
                    "turn_started",
                    ServerEvent::TurnStarted {
                        turn: promoted.clone(),
                    },
                ));
                outcome.events.push((
                    "thread_updated",
                    ServerEvent::ThreadUpdated {
                        thread: thread_after.clone(),
                    },
                ));
                outcome
                    .events
                    .push(queue_changed_event(transaction, thread_id, false).await?);
                outcome.actions.push(Action::Dispatch {
                    thread: Box::new(thread_after),
                    turn: Box::new(promoted.clone()),
                    cwd,
                    handoff: None,
                    host_restart_continuation: false,
                });
                outcome.data = serde_json::to_value(PromoteToSteerResult {
                    turn: promoted,
                    dispatch: PromoteDispatchOutcome::StartImmediately,
                    queue_held: false,
                })?;
            }
            dispatch_policy::DispatchDecision::QueueAfterActive => {
                compact_ordinary_queue(transaction, thread_id).await?;
                let promoted = load_turn(transaction, turn_id)
                    .await?
                    .ok_or_else(|| CoreError::InvalidState("promoted turn vanished".to_owned()))?;
                outcome.events.push((
                    "turn_updated",
                    ServerEvent::TurnUpdated {
                        turn: promoted.clone(),
                    },
                ));
                outcome
                    .events
                    .push(queue_changed_event(transaction, thread_id, thread.queue_held).await?);
                outcome.data = serde_json::to_value(PromoteToSteerResult {
                    turn: promoted,
                    dispatch: PromoteDispatchOutcome::QueueAfterActive,
                    queue_held: thread.queue_held,
                })?;
            }
        }
        Ok(outcome)
    }

    /// Cancels an active turn being superseded by `RestartActive`, preserving its in-flight
    /// outputs and closing its pending approvals and child runs before the replacement starts.
    async fn cancel_active_turn_for_restart(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        thread_id: &str,
        target: &Turn,
        prepared: Option<PreparedTerminalOutputs>,
        now: i64,
        outcome: &mut Outcome,
    ) -> Result<(), CoreError> {
        let PreparedTerminalOutputs {
            outputs,
            seal_failures,
            first_token_at,
        } = match prepared {
            Some(prepared) => prepared,
            None => {
                self.prepare_terminal_outputs(thread_id, &target.turn_id, TerminalSealMode::Prefix)
                    .await
            }
        };
        let cancelled = Storage::update_turn_outputs_in_tx(
            transaction,
            &target.turn_id,
            TurnStatus::Cancelled,
            outputs.assistant_message.as_deref(),
            outputs.reasoning_summary.as_deref(),
            outputs.assistant_blob_sha256.as_deref(),
            &outputs.tool_calls,
            &outputs.items,
            None,
            target.error_code.as_deref(),
            first_token_at,
            now,
        )
        .await?;
        let approvals =
            cancel_pending_approvals(transaction, thread_id, &target.turn_id, now).await?;
        let closed_children = subagents::close_turn_child_runs(
            transaction,
            &target.turn_id,
            SubagentStatus::Cancelled,
            now,
        )
        .await?;
        let activity = turn_interrupt_activity(
            thread_id,
            &target.turn_id,
            &closed_children,
            TurnInterruptReason::RestartActive,
            now,
        );
        outcome
            .events
            .push(("turn_updated", ServerEvent::TurnUpdated { turn: cancelled }));
        if !seal_failures.is_empty() {
            outcome.events.push((
                "activity",
                ServerEvent::Activity {
                    activity: blob_seal_failed_activity(
                        thread_id,
                        &target.turn_id,
                        &seal_failures,
                        now,
                    ),
                },
            ));
        }
        for run in closed_children {
            outcome.events.push((
                "subagent_completed",
                ServerEvent::SubagentCompleted {
                    thread_id: run.thread_id.clone(),
                    run,
                },
            ));
        }
        outcome
            .events
            .push(("activity", ServerEvent::Activity { activity }));
        for approval in &approvals {
            outcome.events.push((
                "approval_resolved",
                ServerEvent::ApprovalResolved {
                    approval: approval.clone(),
                },
            ));
        }
        outcome.terminal_cleanup = Some(TerminalCleanup {
            thread_id: thread_id.to_owned(),
            cancelled_approvals: approvals,
        });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn child(id: &str) -> SubagentRun {
        SubagentRun {
            subagent_id: id.to_owned(),
            ..Default::default()
        }
    }

    #[test]
    fn turn_interrupt_activity_words_zero_one_and_many_stopped_subagents() {
        let stopped = turn_interrupt_activity(
            "thread-1",
            "turn-1",
            &[],
            TurnInterruptReason::UserStopped,
            7,
        );
        assert!(matches!(stopped.kind, ActivityKind::System));
        assert_eq!(stopped.turn_id.as_deref(), Some("turn-1"));
        assert_eq!(stopped.created_at, 7);
        assert_eq!(stopped.summary, "Turn stopped by user.");
        assert_eq!(
            stopped.payload,
            json!({
                "reason": "turn_cancelled",
                "stopped_subagents": 0,
                "stopped_subagent_ids": [],
            })
        );

        let one = turn_interrupt_activity(
            "thread-1",
            "turn-1",
            &[child("ses_a")],
            TurnInterruptReason::UserStopped,
            8,
        );
        assert_eq!(
            one.summary,
            "Turn stopped by user; stopped 1 running subagent."
        );
        assert_eq!(one.payload["stopped_subagents"], json!(1));
        assert_eq!(one.payload["stopped_subagent_ids"], json!(["ses_a"]));

        let many = turn_interrupt_activity(
            "thread-1",
            "turn-2",
            &[child("ses_a"), child("ses_b")],
            TurnInterruptReason::RestartActive,
            9,
        );
        assert_eq!(
            many.summary,
            "Turn interrupted to run the next message; stopped 2 running subagents."
        );
        assert_eq!(
            many.payload,
            json!({
                "reason": "restart_active",
                "stopped_subagents": 2,
                "stopped_subagent_ids": ["ses_a", "ses_b"],
            })
        );

        let restart_without_children = turn_interrupt_activity(
            "thread-1",
            "turn-3",
            &[],
            TurnInterruptReason::RestartActive,
            10,
        );
        assert_eq!(
            restart_without_children.summary,
            "Turn interrupted to run the next message."
        );
    }

    fn summary(provider_id: &str, models: &[&str]) -> braid_protocol::host::ProviderSummary {
        braid_protocol::host::ProviderSummary {
            provider_id: provider_id.to_owned(),
            models: models
                .iter()
                .map(|model_id| braid_protocol::host::ModelDescriptor {
                    model_id: (*model_id).to_owned(),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        }
    }

    #[test]
    fn submit_model_falls_back_from_imported_placeholder_to_provider_default() {
        let catalog = || {
            vec![
                summary("other", &["other-model"]),
                summary("codex", &["gpt-5", "gpt-5-mini"]),
            ]
        };
        assert_eq!(
            resolve_submit_model(None, "imported", "codex", catalog),
            "gpt-5"
        );
        assert_eq!(resolve_submit_model(None, "", "codex", catalog), "gpt-5");
        assert_eq!(
            resolve_submit_model(Some("requested".to_owned()), "imported", "codex", catalog),
            "requested"
        );
        assert_eq!(
            resolve_submit_model(None, "gpt-5-mini", "codex", catalog),
            "gpt-5-mini"
        );

        let unknown = || vec![summary("other", &["other-model"])];
        assert_eq!(
            resolve_submit_model(None, "imported", "codex", unknown),
            "imported"
        );
    }
}
