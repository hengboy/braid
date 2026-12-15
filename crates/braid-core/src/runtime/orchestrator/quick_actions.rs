use super::*;

/// Validated inputs of one Quick Action run.
#[derive(Clone)]
pub(super) struct QuickActionRunPlan {
    pub(super) project_id: String,
    pub(super) workspace_id: String,
    pub(super) thread_id: Option<String>,
    pub(super) outcome_thread: String,
    pub(super) action_id: String,
    pub(super) workspace: Workspace,
    pub(super) project_root: String,
}

/// Result of reading the workspace config and starting or requesting the action.
pub(super) enum QuickActionRunExecution {
    Rejected(Box<Outcome>),
    Spawned {
        pty_session_id: String,
    },
    ApprovalRequired {
        commands: Vec<QuickActionCommand>,
        command_sha256: String,
    },
}

impl Actor {
    /// Validate a Quick Action request against its workspace and either run or request approval.
    ///
    /// Database guards run in a short transaction; config, trust and terminal I/O run detached, so
    /// a slow terminal engine never holds the writer or the serial actor loop.
    pub(super) async fn handle_quick_action_run_command(
        &self,
        command_id: String,
        project_id: String,
        workspace_id: String,
        thread_id: Option<String>,
        action_id: String,
        reply: oneshot::Sender<Result<CommandResponse, CoreError>>,
    ) {
        let now = crate::now_ms();
        match self.receipt_response(&command_id).await {
            Ok(Some(response)) => {
                let _ = reply.send(Ok(response));
                return;
            }
            Ok(None) => {}
            Err(error) => {
                let _ = reply.send(Err(error));
                return;
            }
        }
        if self.command_in_flight(&command_id) {
            let _ = reply.send(Ok(CommandResponse {
                command_id,
                status: CommandStatus::Rejected,
                data: Value::Null,
                error: Some(ErrorBody {
                    code: ErrorCode::InvalidState,
                    message: "the command is still being applied".to_owned(),
                    detail: None,
                }),
            }));
            return;
        }
        let mut transaction = match self.storage.begin_write().await {
            Ok(transaction) => transaction,
            Err(error) => {
                let _ = reply.send(Err(error));
                return;
            }
        };
        let preflight = match self
            .preflight_quick_action_run(
                &mut transaction,
                &project_id,
                &workspace_id,
                thread_id.as_deref(),
                &action_id,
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
                if !self.reserve_operation(&command_id, &[]) {
                    let response = self
                        .reject_command(
                            &command_id,
                            &workspace_id,
                            ErrorCode::InvalidState,
                            "the command is still being applied".to_owned(),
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
                    let result = run_quick_action_external(ports, trust, task_plan.clone()).await;
                    let _ = requests
                        .send(RuntimeRequest::QuickActionRunReady {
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

    async fn preflight_quick_action_run(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        project_id: &str,
        workspace_id: &str,
        thread_id: Option<&str>,
        action_id: &str,
    ) -> Result<Preflight<QuickActionRunPlan>, CoreError> {
        let Some(workspace) = load_workspace(transaction, workspace_id).await? else {
            return Ok(Preflight::complete(Outcome::rejected_with(
                workspace_id,
                ErrorCode::NotFound,
                format!("workspace `{workspace_id}` does not exist"),
            )));
        };
        if workspace.project_id != project_id {
            return Ok(Preflight::complete(Outcome::rejected_with(
                workspace_id,
                ErrorCode::ValidationFailed,
                "workspace does not belong to the requested project",
            )));
        }
        if workspace.status != WorkspaceStatus::Active {
            return Ok(Preflight::complete(Outcome::rejected_with(
                workspace_id,
                ErrorCode::InvalidState,
                "Quick Actions can only run on an active workspace",
            )));
        }
        if let Some(thread_id) = thread_id {
            let Some(thread) = load_thread(transaction, thread_id).await? else {
                return Ok(Preflight::complete(Outcome::rejected_with(
                    workspace_id,
                    ErrorCode::NotFound,
                    format!("thread `{thread_id}` does not exist"),
                )));
            };
            if thread.workspace_id != workspace_id || thread.project_id != project_id {
                return Ok(Preflight::complete(Outcome::rejected_with(
                    workspace_id,
                    ErrorCode::ValidationFailed,
                    "thread does not belong to the requested workspace",
                )));
            }
        }
        let project_root: String =
            sqlx::query_scalar("SELECT root_path FROM proj_projects WHERE project_id = ?")
                .bind(project_id)
                .fetch_optional(&mut **transaction)
                .await?
                .unwrap_or_default();
        Ok(Preflight::External(QuickActionRunPlan {
            project_id: project_id.to_owned(),
            workspace_id: workspace_id.to_owned(),
            thread_id: thread_id.map(str::to_owned),
            outcome_thread: thread_id.unwrap_or(workspace_id).to_owned(),
            action_id: action_id.to_owned(),
            workspace,
            project_root,
        }))
    }

    /// Commit a Quick Action result after its config, trust and terminal work completed.
    pub(super) async fn finish_quick_action_run(
        &self,
        command_id: String,
        plan: QuickActionRunPlan,
        result: QuickActionRunExecution,
    ) -> Result<CommandResponse, CoreError> {
        let now = crate::now_ms();
        let mut transaction = self.storage.begin_write().await?;
        let outcome = match result {
            QuickActionRunExecution::Rejected(outcome) => *outcome,
            QuickActionRunExecution::Spawned { pty_session_id } => {
                let mut outcome = Outcome::accepted(&plan.outcome_thread);
                push_action_event(
                    &mut outcome,
                    plan.thread_id.as_deref(),
                    &plan.workspace_id,
                    "quick_actions_updated",
                    ServerEvent::QuickActionsUpdated {
                        workspace_id: plan.workspace_id.clone(),
                    },
                );
                outcome.data = serde_json::to_value(QuickActionRunResult::Started {
                    workspace_id: plan.workspace_id.clone(),
                    action_id: plan.action_id.clone(),
                    pty_session_id,
                })?;
                outcome
            }
            QuickActionRunExecution::ApprovalRequired {
                commands,
                command_sha256,
            } => {
                let record = ActionApprovalRecord {
                    approval_id: uuid::Uuid::now_v7().to_string(),
                    project_id: plan.project_id.clone(),
                    workspace_id: plan.workspace_id.clone(),
                    thread_id: plan.thread_id.clone(),
                    action_id: plan.action_id.clone(),
                    canonical_commands_json: serde_json::to_string(&commands)?,
                    command_sha256,
                    status: ActionApprovalStatus::Pending,
                    outcome: None,
                    created_at: now,
                    resolved_at: None,
                };
                insert_action_approval(&mut transaction, &record).await?;
                let approval = action_approval_to_wire(&record)?;
                let mut outcome = Outcome::accepted(&plan.outcome_thread);
                outcome.data = serde_json::to_value(QuickActionRunResult::ApprovalRequired {
                    workspace_id: plan.workspace_id.clone(),
                    approval: approval.clone(),
                })?;
                push_action_event(
                    &mut outcome,
                    plan.thread_id.as_deref(),
                    &plan.workspace_id,
                    "action_approval_requested",
                    ServerEvent::ActionApprovalRequested {
                        approval,
                        workspace_id: plan.workspace_id.clone(),
                        pty_session_id: None,
                    },
                );
                outcome
            }
        };
        self.commit_command_outcome(&command_id, transaction, outcome, now)
            .await
    }
}

async fn run_quick_action_external(
    ports: Arc<RuntimePorts>,
    trust: crate::trust::TrustStore,
    plan: QuickActionRunPlan,
) -> QuickActionRunExecution {
    let root = Path::new(&plan.workspace.worktree_path);
    let config_path = workspace_config_path(root);
    let config = tokio::task::spawn_blocking(move || parse_workspace_config(&config_path))
        .await
        .unwrap_or_default();
    if config.parse_failed {
        let message = config
            .warnings
            .first()
            .map(|warning| warning.message.clone())
            .unwrap_or_else(|| "workspace config is not valid".to_owned());
        return QuickActionRunExecution::Rejected(Box::new(Outcome::rejected_with(
            &plan.outcome_thread,
            ErrorCode::ValidationFailed,
            message,
        )));
    }
    if let Some(warning) = config
        .warnings
        .iter()
        .find(|warning| warning.action_id == plan.action_id)
    {
        return QuickActionRunExecution::Rejected(Box::new(Outcome::rejected_with(
            &plan.outcome_thread,
            ErrorCode::ValidationFailed,
            warning.message.clone(),
        )));
    }
    let commands: Vec<QuickActionCommand> = config
        .actions
        .iter()
        .filter(|command| command.action_id == plan.action_id)
        .cloned()
        .collect();
    if commands.is_empty() {
        return QuickActionRunExecution::Rejected(Box::new(Outcome::rejected_with(
            &plan.outcome_thread,
            ErrorCode::NotFound,
            format!("action `{}` is not declared", plan.action_id),
        )));
    }
    let command_sha256 = canonical_sha256(&plan.action_id, &commands);
    let trusted = matches!(
        trust.status(
            Path::new(&plan.project_root),
            &plan.action_id,
            &command_sha256
        ),
        Ok(QuickActionTrustStatus::Trusted)
    );
    if trusted {
        let request = QuickActionSpawnRequest {
            workspace_id: plan.workspace_id.clone(),
            worktree_path: root.to_path_buf(),
            action_id: plan.action_id.clone(),
            commands,
        };
        return match ports.quick_action.spawn_action(request).await {
            Ok(pty_session_id) => QuickActionRunExecution::Spawned { pty_session_id },
            Err(error) => QuickActionRunExecution::Rejected(Box::new(Outcome::rejected_with(
                &plan.outcome_thread,
                error.code,
                error.message,
            ))),
        };
    }
    QuickActionRunExecution::ApprovalRequired {
        commands,
        command_sha256,
    }
}
