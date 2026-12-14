use super::*;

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
            let mut late = decision.clone();
            late.outcome = ApprovalOutcome::Cancelled;
            sqlx::query(
                "UPDATE proj_approvals SET status = 'cancelled', decision_json = ?, \
                 resolved_by_client = ?, resolved_at = ? WHERE approval_id = ?",
            )
            .bind(serde_json::to_string(&late)?)
            .bind(client_id.as_deref())
            .bind(now)
            .bind(approval_id)
            .execute(&mut **transaction)
            .await?;
            approval.status = ApprovalStatus::Cancelled;
            approval.decision = Some(late);
            approval.resolved_by_client = client_id;
            approval.resolved_at = Some(now);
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
        let status = resolved_status(decision.outcome);
        sqlx::query(
            "UPDATE proj_approvals SET status = ?, decision_json = ?, resolved_by_client = ?, \
             resolved_at = ? WHERE approval_id = ?",
        )
        .bind(status.as_str())
        .bind(serde_json::to_string(&decision)?)
        .bind(client_id.as_deref())
        .bind(now)
        .bind(approval_id)
        .execute(&mut **transaction)
        .await?;
        approval.status = status;
        approval.decision = Some(decision.clone());
        approval.resolved_by_client = client_id;
        approval.resolved_at = Some(now);

        sqlx::query(
            "UPDATE proj_turns SET status = 'running' \
             WHERE turn_id = ? AND status = 'waiting_approval'",
        )
        .bind(&approval.turn_id)
        .execute(&mut **transaction)
        .await?;
        sqlx::query(
            "UPDATE proj_threads SET status = 'working', updated_at = ? WHERE thread_id = ?",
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
        outcome.actions.push(Action::ResolveApproval {
            request_id,
            kind,
            decision,
        });
        outcome.data = json!({
            "status": reply_status,
            "already_resolved": false,
        });
        Ok(outcome)
    }
    /// Resolve one persisted Quick Action approval.
    ///
    /// The order is fixed: a missing row, an already resolved row, a denial, the workspace and
    /// `cwd` guards, the spawn and only then the trust store and the approval row. A failure at any
    /// point before the spawn therefore leaves the approval `pending` with no terminal and no trust
    /// record, and `allow_once` never writes the trust store at all.
    pub(super) async fn plan_action_approval_respond(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        approval_id: &str,
        decision: ActionApprovalOutcome,
        now: i64,
    ) -> Result<Outcome, CoreError> {
        let sql = format!(
            "SELECT {ACTION_APPROVAL_COLUMNS} FROM proj_action_approvals WHERE approval_id = ?"
        );
        let row = sqlx::query(AssertSqlSafe(sql))
            .bind(approval_id)
            .fetch_optional(&mut **transaction)
            .await?;
        let Some(row) = row else {
            return Ok(Outcome::rejected_with(
                "",
                ErrorCode::NotFound,
                format!("approval `{approval_id}` does not exist"),
            ));
        };
        let approval = action_approval_from_row(&row)?;
        let thread_id = approval.thread_id.clone();
        let outcome_thread = thread_id
            .clone()
            .unwrap_or_else(|| approval.workspace_id.clone());
        if approval.status != ActionApprovalStatus::Pending {
            return Ok(Outcome::rejected_with(
                outcome_thread,
                ErrorCode::ApprovalAlreadyResolved,
                "the approval is no longer pending",
            ));
        }

        match decision {
            ActionApprovalOutcome::Denied => {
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
                Ok(outcome)
            }
            ActionApprovalOutcome::AllowOnce | ActionApprovalOutcome::TrustAlways => {
                let Some(workspace) = load_workspace(transaction, &approval.workspace_id).await?
                else {
                    return Ok(Outcome::rejected_with(
                        outcome_thread,
                        ErrorCode::NotFound,
                        format!("workspace `{}` does not exist", approval.workspace_id),
                    ));
                };
                if workspace.status != WorkspaceStatus::Active {
                    return Ok(Outcome::rejected_with(
                        outcome_thread,
                        ErrorCode::InvalidState,
                        "the approval's workspace is no longer active",
                    ));
                }
                let root = Path::new(&workspace.worktree_path);
                let commands: Vec<QuickActionCommand> =
                    serde_json::from_str(&approval.canonical_commands_json)?;
                // The snapshot is replayed exactly as approved, even when the config file changed;
                // only the symlink/escape guard is re-evaluated so a swapped directory still fails.
                for command in &commands {
                    if let Err(warning) = validate_action_cwd(root, &command.cwd) {
                        return Ok(Outcome::rejected_with(
                            outcome_thread,
                            ErrorCode::ValidationFailed,
                            warning.message,
                        ));
                    }
                }

                let request = QuickActionSpawnRequest {
                    workspace_id: workspace.workspace_id.clone(),
                    worktree_path: root.to_path_buf(),
                    action_id: approval.action_id.clone(),
                    commands,
                };
                let pty_session_id = match self.ports.quick_action.spawn_action(request).await {
                    Ok(session_id) => session_id,
                    Err(error) => {
                        return Ok(Outcome::rejected_with(
                            outcome_thread,
                            error.code,
                            error.message,
                        ));
                    }
                };

                let mut resolved = approval.clone();
                if decision == ActionApprovalOutcome::TrustAlways {
                    let project_root: String = sqlx::query_scalar(
                        "SELECT root_path FROM proj_projects WHERE project_id = ?",
                    )
                    .bind(&approval.project_id)
                    .fetch_optional(&mut **transaction)
                    .await?
                    .unwrap_or_default();
                    if let Err(error) = self.trust.trust(
                        Path::new(&project_root),
                        &approval.action_id,
                        &approval.command_sha256,
                    ) {
                        // The terminal was already started for this approval, so a failed trust
                        // write tears it down instead of leaving an untracked session running.
                        let _ = self.ports.quick_action.close_session(&pty_session_id).await;
                        return Ok(Outcome::rejected_with(
                            outcome_thread,
                            ErrorCode::Internal,
                            format!("the trust store could not be written: {error}"),
                        ));
                    }
                    resolved.status = ActionApprovalStatus::TrustedAlways;
                } else {
                    resolved.status = ActionApprovalStatus::AllowedOnce;
                }
                resolved.outcome = Some(decision);
                resolved.resolved_at = Some(now);
                update_action_approval(transaction, &resolved).await?;

                let wire = action_approval_to_wire(&resolved)?;
                let mut outcome = Outcome::accepted(outcome_thread);
                outcome.data = serde_json::to_value(ActionApprovalRespondResult {
                    approval: wire.clone(),
                    workspace_id: workspace.workspace_id.clone(),
                    pty_session_id: Some(pty_session_id.clone()),
                })?;
                push_action_event(
                    &mut outcome,
                    thread_id.as_deref(),
                    &workspace.workspace_id,
                    "action_approval_resolved",
                    ServerEvent::ActionApprovalResolved {
                        approval: wire,
                        workspace_id: workspace.workspace_id.clone(),
                        pty_session_id: Some(pty_session_id),
                    },
                );
                Ok(outcome)
            }
            ActionApprovalOutcome::Unknown => Ok(Outcome::rejected_with(
                outcome_thread,
                ErrorCode::ValidationFailed,
                "unknown approval outcome",
            )),
        }
    }
}
