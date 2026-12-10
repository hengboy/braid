use super::*;

impl Actor {
    /// Validate a Quick Action request against its workspace and either run or request approval.
    ///
    /// Every guard runs before the terminal engine or the trust store is consulted, and a file that
    /// cannot be parsed or an action whose `cwd` left the workspace is refused without ever creating
    /// a pending approval.
    pub(super) async fn plan_quick_action_run(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        project_id: &str,
        workspace_id: &str,
        thread_id: Option<&str>,
        action_id: &str,
    ) -> Result<Outcome, CoreError> {
        let Some(workspace) = load_workspace(transaction, workspace_id).await? else {
            return Ok(Outcome::rejected_with(
                workspace_id,
                ErrorCode::NotFound,
                format!("workspace `{workspace_id}` does not exist"),
            ));
        };
        if workspace.project_id != project_id {
            return Ok(Outcome::rejected_with(
                workspace_id,
                ErrorCode::ValidationFailed,
                "workspace does not belong to the requested project",
            ));
        }
        if workspace.status != WorkspaceStatus::Active {
            return Ok(Outcome::rejected_with(
                workspace_id,
                ErrorCode::InvalidState,
                "Quick Actions can only run on an active workspace",
            ));
        }
        if let Some(thread_id) = thread_id {
            let Some(thread) = load_thread(transaction, thread_id).await? else {
                return Ok(Outcome::rejected_with(
                    workspace_id,
                    ErrorCode::NotFound,
                    format!("thread `{thread_id}` does not exist"),
                ));
            };
            if thread.workspace_id != workspace_id || thread.project_id != project_id {
                return Ok(Outcome::rejected_with(
                    workspace_id,
                    ErrorCode::ValidationFailed,
                    "thread does not belong to the requested workspace",
                ));
            }
        }

        let root = Path::new(&workspace.worktree_path);
        let config = parse_workspace_config(&workspace_config_path(root));
        if config.parse_failed {
            let message = config
                .warnings
                .first()
                .map(|warning| warning.message.clone())
                .unwrap_or_else(|| "workspace config is not valid".to_owned());
            return Ok(Outcome::rejected_with(
                workspace_id,
                ErrorCode::ValidationFailed,
                message,
            ));
        }
        // An action dropped because of its `cwd` is a refusal, not an unknown identifier.
        if let Some(warning) = config
            .warnings
            .iter()
            .find(|warning| warning.action_id == action_id)
        {
            return Ok(Outcome::rejected_with(
                workspace_id,
                ErrorCode::ValidationFailed,
                warning.message.clone(),
            ));
        }
        let commands: Vec<QuickActionCommand> = config
            .actions
            .iter()
            .filter(|command| command.action_id == action_id)
            .cloned()
            .collect();
        if commands.is_empty() {
            return Ok(Outcome::rejected_with(
                workspace_id,
                ErrorCode::NotFound,
                format!("action `{action_id}` is not declared"),
            ));
        }

        let project_root: String =
            sqlx::query_scalar("SELECT root_path FROM proj_projects WHERE project_id = ?")
                .bind(project_id)
                .fetch_optional(&mut **transaction)
                .await?
                .unwrap_or_default();
        let command_sha256 = canonical_sha256(action_id, &commands);
        let trusted = matches!(
            self.trust
                .status(Path::new(&project_root), action_id, &command_sha256),
            Ok(QuickActionTrustStatus::Trusted)
        );

        let outcome_thread = thread_id.unwrap_or(workspace_id);
        let mut outcome = Outcome::accepted(outcome_thread);
        if trusted {
            let request = QuickActionSpawnRequest {
                workspace_id: workspace_id.to_owned(),
                worktree_path: root.to_path_buf(),
                action_id: action_id.to_owned(),
                commands,
            };
            match self.ports.quick_action.spawn_action(request).await {
                Ok(pty_session_id) => {
                    push_action_event(
                        &mut outcome,
                        thread_id,
                        workspace_id,
                        "quick_actions_updated",
                        ServerEvent::QuickActionsUpdated {
                            workspace_id: workspace_id.to_owned(),
                        },
                    );
                    outcome.data = serde_json::to_value(QuickActionRunResult::Started {
                        workspace_id: workspace_id.to_owned(),
                        action_id: action_id.to_owned(),
                        pty_session_id,
                    })?;
                }
                Err(error) => {
                    return Ok(Outcome::rejected_with(
                        outcome_thread,
                        error.code,
                        error.message,
                    ));
                }
            }
            return Ok(outcome);
        }

        let record = ActionApprovalRecord {
            approval_id: uuid::Uuid::now_v7().to_string(),
            project_id: project_id.to_owned(),
            workspace_id: workspace_id.to_owned(),
            thread_id: thread_id.map(str::to_owned),
            action_id: action_id.to_owned(),
            canonical_commands_json: serde_json::to_string(&commands)?,
            command_sha256,
            status: ActionApprovalStatus::Pending,
            outcome: None,
            created_at: crate::now_ms(),
            resolved_at: None,
        };
        insert_action_approval(transaction, &record).await?;
        let approval = action_approval_to_wire(&record)?;
        outcome.data = serde_json::to_value(QuickActionRunResult::ApprovalRequired {
            workspace_id: workspace_id.to_owned(),
            approval: approval.clone(),
        })?;
        push_action_event(
            &mut outcome,
            thread_id,
            workspace_id,
            "action_approval_requested",
            ServerEvent::ActionApprovalRequested {
                approval,
                workspace_id: workspace_id.to_owned(),
                pty_session_id: None,
            },
        );
        Ok(outcome)
    }
}
