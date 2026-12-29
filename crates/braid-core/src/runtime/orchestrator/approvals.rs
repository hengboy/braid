use super::*;

async fn cancel_late_approval(
    transaction: &mut Transaction<'_, Sqlite>,
    approval: &mut Approval,
    decision: &ApprovalDecision,
    client_id: Option<String>,
    now: i64,
) -> Result<(), CoreError> {
    let mut late = decision.clone();
    late.outcome = ApprovalOutcome::Cancelled;
    sqlx::query(
        "UPDATE proj_approvals SET status = 'cancelled', decision_json = ?, \
         resolved_by_client = ?, resolved_at = ? WHERE approval_id = ?",
    )
    .bind(serde_json::to_string(&late)?)
    .bind(client_id.as_deref())
    .bind(now)
    .bind(&approval.approval_id)
    .execute(&mut **transaction)
    .await?;
    approval.status = ApprovalStatus::Cancelled;
    approval.decision = Some(late);
    approval.resolved_by_client = client_id;
    approval.resolved_at = Some(now);
    Ok(())
}

async fn resolve_approval(
    transaction: &mut Transaction<'_, Sqlite>,
    approval: &mut Approval,
    decision: &ApprovalDecision,
    client_id: Option<String>,
    now: i64,
) -> Result<ApprovalStatus, CoreError> {
    let status = resolved_status(decision.outcome);
    sqlx::query(
        "UPDATE proj_approvals SET status = ?, decision_json = ?, resolved_by_client = ?, \
         resolved_at = ? WHERE approval_id = ?",
    )
    .bind(status.as_str())
    .bind(serde_json::to_string(decision)?)
    .bind(client_id.as_deref())
    .bind(now)
    .bind(&approval.approval_id)
    .execute(&mut **transaction)
    .await?;
    approval.status = status;
    approval.decision = Some(decision.clone());
    approval.resolved_by_client = client_id;
    approval.resolved_at = Some(now);
    Ok(status)
}

impl Actor {
    pub(super) async fn plan_approval_respond(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        thread_id: &str,
        approval_id: &str,
        decision: ApprovalDecision,
        client_id: Option<String>,
        now: i64,
    ) -> Result<Outcome, CoreError> {
        let mut approval = load_approval(transaction, approval_id)
            .await?
            .ok_or(CoreError::NotFound)?;
        if approval.thread_id != thread_id {
            return Ok(Outcome::rejected(
                thread_id,
                format!("approval `{approval_id}` does not belong to thread `{thread_id}`"),
            ));
        }
        if approval.status != ApprovalStatus::Pending {
            let mut outcome = Outcome::accepted(approval.thread_id.clone());
            outcome.status = CommandStatus::AlreadyAccepted;
            outcome.data = json!({
                "status": approval.status.as_str(),
                "already_resolved": true,
            });
            return Ok(outcome);
        }

        // A child approval that arrives after its run already ended can never reach a live provider
        // transport, so it is recorded as cancelled and the finished run keeps its state and items.
        if let Some(subagent_id) = approval.subagent_id.clone()
            && let Some(run) = Storage::get_subagent_in_tx(transaction, &subagent_id).await?
            && subagents::run_is_terminal(run.status)
        {
            cancel_late_approval(transaction, &mut approval, &decision, client_id, now).await?;
            let mut outcome = Outcome::accepted(approval.thread_id.clone());
            outcome.data = json!({
                "status": "cancelled",
                "no_longer_actionable": true,
                "subagent_id": subagent_id,
            });
            outcome.events.push((
                "approval_resolved",
                ServerEvent::ApprovalResolved { approval },
            ));
            return Ok(outcome);
        }

        let kind = approval.kind;
        let submission = if kind == ApprovalKind::UserInputQuestion {
            match question_submission(&approval.request.payload, &decision) {
                Some(submission) => Some(submission),
                None => {
                    return Ok(Outcome::rejected_with(
                        thread_id,
                        ErrorCode::ValidationFailed,
                        "every required question needs a non-blank answer before it can be \
                         resolved",
                    ));
                }
            }
        } else {
            None
        };
        if let Some(agent_team_worker_id) = approval.agent_team_worker_id.clone() {
            let worker =
                super::agent_team::load_agent_team_worker_in_tx(transaction, &agent_team_worker_id)
                    .await?;
            let actionable = worker
                .as_ref()
                .is_some_and(|worker| !agent_team_worker_is_terminal(worker.status));
            if !actionable {
                cancel_late_approval(transaction, &mut approval, &decision, client_id, now).await?;
                let mut outcome = Outcome::accepted(approval.thread_id.clone());
                outcome.data = json!({
                    "status": "cancelled",
                    "no_longer_actionable": true,
                    "agent_team_worker_id": agent_team_worker_id,
                });
                outcome.events.push((
                    "approval_resolved",
                    ServerEvent::ApprovalResolved { approval },
                ));
                return Ok(outcome);
            }
            let status =
                resolve_approval(transaction, &mut approval, &decision, client_id, now).await?;

            let request_id = approval_id
                .split_once(':')
                .map(|(_, request)| request.to_owned())
                .unwrap_or_else(|| approval_id.to_owned());
            let reply_status = match status {
                ApprovalStatus::Denied => "denied",
                ApprovalStatus::Answered => "answered",
                _ => "approved",
            };
            let mut outcome = Outcome::accepted(approval.thread_id.clone());
            outcome.events.push((
                "approval_resolved",
                ServerEvent::ApprovalResolved {
                    approval: approval.clone(),
                },
            ));
            if let Some(mut worker) = worker
                && worker.status == AgentTeamWorkerStatus::WaitingApproval
            {
                let affected = sqlx::query(
                    "UPDATE proj_agent_team_workers SET status = 'running' \
                     WHERE worker_id = ? AND status = 'waiting_approval'",
                )
                .bind(&agent_team_worker_id)
                .execute(&mut **transaction)
                .await?
                .rows_affected();
                if affected > 0 {
                    worker.status = AgentTeamWorkerStatus::Running;
                    outcome.events.push((
                        "agent_team_worker_updated",
                        ServerEvent::AgentTeamWorkerUpdated {
                            worker: Box::new(worker.clone()),
                        },
                    ));
                }
                let turn_sql = format!(
                    "SELECT {} FROM proj_agent_team_worker_turns \
                     WHERE worker_id = ? AND status = 'waiting_approval' \
                     ORDER BY ordinal DESC LIMIT 1",
                    crate::storage::agent_team::AGENT_TEAM_WORKER_TURN_COLUMNS
                );
                if let Some(row) = sqlx::query(AssertSqlSafe(turn_sql))
                    .bind(&agent_team_worker_id)
                    .fetch_optional(&mut **transaction)
                    .await?
                {
                    let mut turn =
                        crate::storage::agent_team::agent_team_worker_turn_from_row(&row)?;
                    turn.status = braid_protocol::domain::TurnStatus::Running;
                    crate::storage::agent_team::write_agent_team_worker_turn_on(
                        transaction,
                        &turn,
                        true,
                    )
                    .await?;
                    outcome.events.push((
                        "agent_team_worker_turn_updated",
                        ServerEvent::AgentTeamWorkerTurnUpdated { turn },
                    ));
                }
            }
            outcome.actions.push(Action::AgentTeamRespondApproval {
                worker_id: agent_team_worker_id.clone(),
                request_id,
                decision,
            });
            outcome.data = json!({
                "status": reply_status,
                "already_resolved": false,
                "agent_team_worker_id": agent_team_worker_id,
            });
            return Ok(outcome);
        }
        let status =
            resolve_approval(transaction, &mut approval, &decision, client_id, now).await?;

        sqlx::query(
            "UPDATE proj_turns SET status = 'running' \
             WHERE turn_id = ? AND status = 'waiting_approval'",
        )
        .bind(&approval.turn_id)
        .execute(&mut **transaction)
        .await?;
        sqlx::query(
            "UPDATE proj_threads SET status = 'working', completed_at = NULL, updated_at = ? \
             WHERE thread_id = ?",
        )
        .bind(now)
        .bind(&approval.thread_id)
        .execute(&mut **transaction)
        .await?;

        let request_id = approval_id
            .split_once(':')
            .map(|(_, request)| request.to_owned())
            .unwrap_or_else(|| approval_id.to_owned());
        let reply_status = match status {
            ApprovalStatus::Denied => "denied",
            ApprovalStatus::Answered => "answered",
            _ => "approved",
        };
        let thread_after = load_thread(transaction, &approval.thread_id)
            .await?
            .ok_or(CoreError::NotFound)?;
        let mut outcome = Outcome::accepted(approval.thread_id.clone());
        if decision.outcome == ApprovalOutcome::Answered
            && let Some(submission) = submission.as_ref()
        {
            let activity = user_question_activity(&approval, submission, now);
            if let Some(buffer) = self.bus.buffer_for(&approval.thread_id) {
                let mut guard = buffer.lock().await;
                if guard.turn_id() == approval.turn_id {
                    guard.record_user_question_resolved(
                        &approval.approval_id,
                        activity.payload.clone(),
                        now,
                    );
                }
            }
            outcome
                .events
                .push(("activity", ServerEvent::Activity { activity }));
        }
        outcome.events.push((
            "approval_resolved",
            ServerEvent::ApprovalResolved { approval },
        ));
        outcome.events.push((
            "thread_updated",
            ServerEvent::ThreadUpdated {
                thread: thread_after,
            },
        ));
        if matches!(
            kind,
            ApprovalKind::ToolApproval | ApprovalKind::UserInputQuestion
        ) {
            outcome.actions.push(Action::ResolveApproval {
                request_id,
                kind,
                decision,
            });
        }
        outcome.data = json!({
            "status": reply_status,
            "already_resolved": false,
        });
        Ok(outcome)
    }
    /// Start a persisted Quick Action approval response, moving terminal and trust I/O detached.
    pub(super) async fn handle_action_approval_respond_command(
        &self,
        command_id: String,
        approval_id: String,
        decision: ActionApprovalOutcome,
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
            .preflight_action_approval_respond(&mut transaction, &approval_id, decision, now)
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
                let keys = vec![Self::approval_operation_key(&approval_id)];
                if !self.reserve_operation(&command_id, &keys) {
                    let response = self
                        .reject_command(
                            &command_id,
                            &plan.outcome_thread,
                            ErrorCode::InvalidState,
                            "the approval is already being applied".to_owned(),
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
                    let result =
                        run_action_approval_external(ports, trust, task_plan.clone()).await;
                    let _ = requests
                        .send(RuntimeRequest::ActionApprovalRespondReady {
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

    async fn preflight_action_approval_respond(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        approval_id: &str,
        decision: ActionApprovalOutcome,
        now: i64,
    ) -> Result<Preflight<ActionApprovalRespondPlan>, CoreError> {
        let sql = format!(
            "SELECT {ACTION_APPROVAL_COLUMNS} FROM proj_action_approvals WHERE approval_id = ?"
        );
        let row = sqlx::query(AssertSqlSafe(sql))
            .bind(approval_id)
            .fetch_optional(&mut **transaction)
            .await?;
        let Some(row) = row else {
            return Ok(Preflight::complete(Outcome::rejected_with(
                "",
                ErrorCode::NotFound,
                format!("approval `{approval_id}` does not exist"),
            )));
        };
        let approval = action_approval_from_row(&row)?;
        let thread_id = approval.thread_id.clone();
        let outcome_thread = thread_id
            .clone()
            .unwrap_or_else(|| approval.workspace_id.clone());
        if approval.status != ActionApprovalStatus::Pending {
            return Ok(Preflight::complete(Outcome::rejected_with(
                outcome_thread,
                ErrorCode::ApprovalAlreadyResolved,
                "the approval is no longer pending",
            )));
        }
        if decision == ActionApprovalOutcome::Unknown {
            return Ok(Preflight::complete(Outcome::rejected_with(
                outcome_thread,
                ErrorCode::ValidationFailed,
                "unknown approval outcome",
            )));
        }
        if decision == ActionApprovalOutcome::Denied {
            let mut resolved = approval.clone();
            resolved.status = ActionApprovalStatus::Denied;
            resolved.outcome = Some(ActionApprovalOutcome::Denied);
            resolved.resolved_at = Some(now);
            update_action_approval(transaction, &resolved).await?;
            let wire = action_approval_to_wire(&resolved)?;
            let mut outcome = Outcome::accepted(outcome_thread);
            outcome.data = serde_json::to_value(ActionApprovalRespondResult {
                approval: wire.clone(),
                workspace_id: approval.workspace_id.clone(),
                pty_session_id: None,
            })?;
            push_action_event(
                &mut outcome,
                thread_id.as_deref(),
                &approval.workspace_id,
                "action_approval_resolved",
                ServerEvent::ActionApprovalResolved {
                    approval: wire,
                    workspace_id: approval.workspace_id.clone(),
                    pty_session_id: None,
                },
            );
            return Ok(Preflight::complete(outcome));
        }
        let Some(workspace) = load_workspace(transaction, &approval.workspace_id).await? else {
            return Ok(Preflight::complete(Outcome::rejected_with(
                outcome_thread,
                ErrorCode::NotFound,
                format!("workspace `{}` does not exist", approval.workspace_id),
            )));
        };
        if workspace.status != WorkspaceStatus::Active {
            return Ok(Preflight::complete(Outcome::rejected_with(
                outcome_thread,
                ErrorCode::InvalidState,
                "the approval's workspace is no longer active",
            )));
        }
        let commands: Vec<QuickActionCommand> =
            serde_json::from_str(&approval.canonical_commands_json)?;
        let project_root: String =
            sqlx::query_scalar("SELECT root_path FROM proj_projects WHERE project_id = ?")
                .bind(&approval.project_id)
                .fetch_optional(&mut **transaction)
                .await?
                .unwrap_or_default();
        Ok(Preflight::External(ActionApprovalRespondPlan {
            approval,
            workspace,
            project_root,
            commands,
            thread_id,
            outcome_thread,
            decision,
            now,
        }))
    }

    /// Commit an approval response after any terminal and trust work completed.
    pub(super) async fn finish_action_approval_respond(
        &self,
        command_id: String,
        plan: ActionApprovalRespondPlan,
        result: ActionApprovalRespondExecution,
    ) -> Result<CommandResponse, CoreError> {
        let mut transaction = self.storage.begin_write().await?;
        let outcome = match result {
            ActionApprovalRespondExecution::Rejected(outcome) => *outcome,
            ActionApprovalRespondExecution::Spawned {
                pty_session_id,
                status,
            } => {
                let mut resolved = plan.approval.clone();
                resolved.status = status;
                resolved.outcome = Some(plan.decision);
                resolved.resolved_at = Some(plan.now);
                update_action_approval(&mut transaction, &resolved).await?;
                let wire = action_approval_to_wire(&resolved)?;
                let mut outcome = Outcome::accepted(&plan.outcome_thread);
                outcome.data = serde_json::to_value(ActionApprovalRespondResult {
                    approval: wire.clone(),
                    workspace_id: plan.workspace.workspace_id.clone(),
                    pty_session_id: Some(pty_session_id.clone()),
                })?;
                push_action_event(
                    &mut outcome,
                    plan.thread_id.as_deref(),
                    &plan.workspace.workspace_id,
                    "action_approval_resolved",
                    ServerEvent::ActionApprovalResolved {
                        approval: wire,
                        workspace_id: plan.workspace.workspace_id.clone(),
                        pty_session_id: Some(pty_session_id),
                    },
                );
                outcome
            }
        };
        self.commit_command_outcome(&command_id, transaction, outcome, plan.now)
            .await
    }
}

/// Validated inputs of one Quick Action approval response.
#[derive(Clone)]
pub(super) struct ActionApprovalRespondPlan {
    pub(super) approval: ActionApprovalRecord,
    pub(super) workspace: Workspace,
    pub(super) project_root: String,
    pub(super) commands: Vec<QuickActionCommand>,
    pub(super) thread_id: Option<String>,
    pub(super) outcome_thread: String,
    pub(super) decision: ActionApprovalOutcome,
    pub(super) now: i64,
}

/// What the external phase of an approval response produced.
pub(super) enum ActionApprovalRespondExecution {
    Rejected(Box<Outcome>),
    Spawned {
        pty_session_id: String,
        status: ActionApprovalStatus,
    },
}

async fn run_action_approval_external(
    ports: Arc<RuntimePorts>,
    trust: crate::trust::TrustStore,
    plan: ActionApprovalRespondPlan,
) -> ActionApprovalRespondExecution {
    let root = Path::new(&plan.workspace.worktree_path);
    let root_owned = root.to_path_buf();
    let commands = plan.commands.clone();
    let validation = tokio::task::spawn_blocking(move || {
        for command in &commands {
            if let Err(warning) = validate_action_cwd(&root_owned, &command.cwd) {
                return Err(warning.message);
            }
        }
        Ok(())
    })
    .await
    .unwrap_or_else(|error| Err(format!("validating the action cwd failed: {error}")));
    if let Err(message) = validation {
        return ActionApprovalRespondExecution::Rejected(Box::new(Outcome::rejected_with(
            &plan.outcome_thread,
            ErrorCode::ValidationFailed,
            message,
        )));
    }
    let request = QuickActionSpawnRequest {
        workspace_id: plan.workspace.workspace_id.clone(),
        worktree_path: root.to_path_buf(),
        action_id: plan.approval.action_id.clone(),
        commands: plan.commands.clone(),
    };
    let pty_session_id = match ports.quick_action.spawn_action(request).await {
        Ok(session_id) => session_id,
        Err(error) => {
            return ActionApprovalRespondExecution::Rejected(Box::new(Outcome::rejected_with(
                &plan.outcome_thread,
                error.code,
                error.message,
            )));
        }
    };
    let status = if plan.decision == ActionApprovalOutcome::TrustAlways {
        let trust_path = trust;
        let project_root = PathBuf::from(&plan.project_root);
        let action_id = plan.approval.action_id.clone();
        let sha = plan.approval.command_sha256.clone();
        let trusted =
            tokio::task::spawn_blocking(move || trust_path.trust(&project_root, &action_id, &sha))
                .await;
        let trusted = match trusted {
            Ok(result) => result,
            Err(error) => Err(CoreError::InvalidState(format!(
                "the trust write task failed: {error}"
            ))),
        };
        if let Err(error) = trusted {
            let _ = ports.quick_action.close_session(&pty_session_id).await;
            return ActionApprovalRespondExecution::Rejected(Box::new(Outcome::rejected_with(
                &plan.outcome_thread,
                ErrorCode::Internal,
                format!("the trust store could not be written: {error}"),
            )));
        }
        ActionApprovalStatus::TrustedAlways
    } else {
        ActionApprovalStatus::AllowedOnce
    };
    ActionApprovalRespondExecution::Spawned {
        pty_session_id,
        status,
    }
}
