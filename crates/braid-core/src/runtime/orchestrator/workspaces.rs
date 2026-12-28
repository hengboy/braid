use super::*;

/// Persisted reconciliation of a worktree whose checkout was removed outside Braid.
///
/// The caller owns the transaction and the event stream: this carries the cleaned workspace, the
/// turns it cancelled and the threads whose queue it released, plus the workspace notices and
/// cleanup actions to publish once the transaction commits. No Git call runs here, because the
/// checkout is already gone.
pub(super) struct RemovedWorkspaceCleanup {
    pub(super) workspace: Workspace,
    pub(super) cancelled_turns: Vec<Turn>,
    pub(super) threads: Vec<Thread>,
    pub(super) cancelled_approval_ids: Vec<String>,
    pub(super) notices: Vec<WorkspaceNotice>,
    pub(super) actions: Vec<Action>,
}

/// A checkout restored by a reopen request or by the automatic path in message submit.
pub(super) struct ReopenedWorkspace {
    pub(super) workspace: Workspace,
    pub(super) branch_recreated: bool,
    pub(super) branch_integrated: bool,
    pub(super) notices: Vec<WorkspaceNotice>,
    pub(super) actions: Vec<Action>,
}

/// A reopen failure that either belongs to the Git port or to storage.
///
/// Keeping the two apart lets the command layer surface the Git wire code while a storage failure
/// still aborts the command instead of being flattened into a generic rejection.
pub(super) enum ReopenFailure {
    Port(PortError),
    Core(CoreError),
}

impl From<PortError> for ReopenFailure {
    fn from(error: PortError) -> Self {
        Self::Port(error)
    }
}

impl From<CoreError> for ReopenFailure {
    fn from(error: CoreError) -> Self {
        Self::Core(error)
    }
}

impl From<sqlx::Error> for ReopenFailure {
    fn from(error: sqlx::Error) -> Self {
        Self::Core(CoreError::Storage(error))
    }
}

impl Actor {
    /// Validate a reopen outside the external Git and terminal calls.
    ///
    /// The caller holds a short validation transaction. The returned plan carries every value the
    /// detached Git work needs, so the write connection is released before `has_running_pty` or
    /// `reopen_worktree` run.
    pub(super) async fn prepare_workspace_reopen(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        project_id: &str,
        workspace: &Workspace,
        now: i64,
    ) -> Result<ReopenPrepare, ReopenFailure> {
        if workspace.project_id != project_id {
            return Err(PortError::validation_failed(
                "workspace does not belong to the requested project",
            )
            .into());
        }
        if workspace.kind != WorkspaceKind::Worktree {
            return Err(
                PortError::invalid_state("only an isolated worktree can be reopened").into(),
            );
        }
        match workspace.status {
            WorkspaceStatus::Active if Path::new(&workspace.worktree_path).is_dir() => {
                return Ok(ReopenPrepare::AlreadyActive(ReopenedWorkspace {
                    workspace: workspace.clone(),
                    branch_recreated: false,
                    branch_integrated: false,
                    notices: Vec::new(),
                    actions: Vec::new(),
                }));
            }
            WorkspaceStatus::Active | WorkspaceStatus::Cleaned => {}
            WorkspaceStatus::Archived | WorkspaceStatus::Unknown => {
                return Err(PortError::invalid_state(
                    "an archived or unknown workspace cannot be reopened",
                )
                .into());
            }
        }
        if turns_busy(transaction, &[workspace.workspace_id.as_str()]).await? {
            return Err(PortError::invalid_state(
                "a workspace with active or queued turns cannot be reopened",
            )
            .into());
        }
        let project =
            sqlx::query("SELECT root_path, default_branch FROM proj_projects WHERE project_id = ?")
                .bind(project_id)
                .fetch_optional(&mut **transaction)
                .await?;
        let Some(project) = project else {
            return Err(
                PortError::not_found(format!("project `{project_id}` does not exist")).into(),
            );
        };
        let repository_root: String = project.try_get("root_path")?;
        let default_branch: String = project.try_get("default_branch")?;
        Ok(ReopenPrepare::External(WorkspaceReopenPlan {
            project_id: project_id.to_owned(),
            workspace: workspace.clone(),
            repository_root,
            default_branch,
            now,
        }))
    }

    /// Run the terminal guard and Git reopen of one prepared reopen plan.
    pub(super) async fn run_prepared_workspace_reopen(
        ports: &RuntimePorts,
        plan: &WorkspaceReopenPlan,
    ) -> Result<crate::ports::WorktreeReopenOutcome, PortError> {
        if ports
            .quick_action
            .has_running_pty(&plan.workspace.workspace_id)
            .await?
        {
            return Err(PortError::invalid_state(
                "a workspace with a running terminal session cannot be reopened",
            ));
        }
        ports
            .git
            .reopen_worktree(WorktreeReopenRequest {
                project_id: plan.project_id.clone(),
                workspace_id: plan.workspace.workspace_id.clone(),
                repository_root: PathBuf::from(&plan.repository_root),
                worktree_path: PathBuf::from(&plan.workspace.worktree_path),
                branch_name: plan.workspace.branch_name.clone(),
                base_branch: plan
                    .workspace
                    .base_branch
                    .clone()
                    .filter(|branch| !branch.is_empty())
                    .or(Some(plan.default_branch.clone())),
            })
            .await
    }

    /// Apply a completed reopen inside a short commit transaction.
    pub(super) async fn apply_reopened_workspace(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        workspace: &Workspace,
        reopened: crate::ports::WorktreeReopenOutcome,
        now: i64,
    ) -> Result<ReopenedWorkspace, CoreError> {
        sqlx::query(
            "UPDATE proj_workspaces SET status = 'active', branch_name = ?, worktree_path = ?, \
             updated_at = ? WHERE workspace_id = ?",
        )
        .bind(&reopened.branch_name)
        .bind(reopened.worktree_path.to_string_lossy().into_owned())
        .bind(now)
        .bind(&workspace.workspace_id)
        .execute(&mut **transaction)
        .await?;

        let mut active = workspace.clone();
        active.status = WorkspaceStatus::Active;
        active.branch_name = reopened.branch_name;
        active.worktree_path = reopened.worktree_path.to_string_lossy().into_owned();
        active.updated_at = now;

        Ok(ReopenedWorkspace {
            notices: vec![WorkspaceNotice {
                workspace_id: active.workspace_id.clone(),
                event: ServerEvent::WorkspaceUpdated {
                    workspace: active.clone(),
                },
            }],
            actions: vec![Action::WatchWorkspace {
                workspace_id: active.workspace_id.clone(),
                path: PathBuf::from(&active.worktree_path),
            }],
            branch_recreated: reopened.branch_recreated,
            branch_integrated: reopened.branch_integrated,
            workspace: active,
        })
    }

    /// Apply a model-generated readable name to a placeholder worktree while its thread is idle.
    ///
    /// The Git port adds a numeric suffix when the branch or directory is taken. The workspace row
    /// and its watcher move together only after the Git rename succeeds; failures leave the
    /// placeholder in place so a later completed turn can try again.
    pub(super) async fn apply_generated_worktree_branch(
        &self,
        thread_id: &str,
        proposed_branch: &str,
    ) -> Result<(), CoreError> {
        let Some(thread) = self.storage.get_thread(thread_id).await? else {
            return Ok(());
        };
        if thread.status != ThreadStatus::Idle || thread.archived_at.is_some() {
            return Ok(());
        }
        let Some(workspace) = self.storage.get_workspace(&thread.workspace_id).await? else {
            return Ok(());
        };
        if workspace.kind != WorkspaceKind::Worktree
            || workspace.status != WorkspaceStatus::Active
            || !crate::worktree_naming::is_placeholder_branch_name(
                thread_id,
                &workspace.branch_name,
            )
        {
            return Ok(());
        }
        if self.bus.buffer_for(thread_id).is_some() {
            return Ok(());
        }
        let repository_root: Option<String> =
            sqlx::query_scalar("SELECT root_path FROM proj_projects WHERE project_id = ?")
                .bind(&workspace.project_id)
                .fetch_optional(self.storage.read_pool())
                .await?;
        let Some(repository_root) = repository_root else {
            return Ok(());
        };
        let renamed = match self
            .ports
            .git
            .rename_worktree(WorktreeRenameRequest {
                project_id: workspace.project_id.clone(),
                workspace_id: workspace.workspace_id.clone(),
                repository_root: PathBuf::from(repository_root),
                worktree_path: PathBuf::from(&workspace.worktree_path),
                branch_name: workspace.branch_name.clone(),
                proposed_branch: proposed_branch.to_owned(),
            })
            .await
        {
            Ok(renamed) => renamed,
            Err(error) => {
                tracing::warn!(
                    %thread_id,
                    workspace_id = %workspace.workspace_id,
                    %error,
                    "renaming a worktree failed"
                );
                return Ok(());
            }
        };
        self.persist_renamed_worktree(workspace, renamed, crate::now_ms())
            .await?;
        Ok(())
    }

    /// Persist one completed Git worktree rename and move its watcher to the new directory.
    ///
    /// The conditional update leaves a workspace that changed while Git was working untouched and
    /// still publishes nothing, so the database row and checkout remain the authority.
    pub(super) async fn persist_renamed_worktree(
        &self,
        workspace: Workspace,
        renamed: crate::ports::WorktreeRenameOutcome,
        now: i64,
    ) -> Result<(), CoreError> {
        let mut transaction = self.storage.begin_write().await?;
        let updated = sqlx::query(
            "UPDATE proj_workspaces SET branch_name = ?, worktree_path = ?, updated_at = ? \
             WHERE workspace_id = ? AND branch_name = ? AND status = 'active'",
        )
        .bind(&renamed.branch_name)
        .bind(renamed.worktree_path.to_string_lossy().into_owned())
        .bind(now)
        .bind(&workspace.workspace_id)
        .bind(&workspace.branch_name)
        .execute(&mut *transaction)
        .await?;
        if updated.rows_affected() == 0 {
            transaction.rollback().await?;
            return Ok(());
        }
        transaction.commit().await.map_err(CoreError::Storage)?;
        let mut active = workspace;
        active.branch_name = renamed.branch_name;
        active.worktree_path = renamed.worktree_path.to_string_lossy().into_owned();
        active.updated_at = now;
        self.publish_notices(vec![WorkspaceNotice {
            workspace_id: active.workspace_id.clone(),
            event: ServerEvent::WorkspaceUpdated {
                workspace: active.clone(),
            },
        }])
        .await;
        self.execute(vec![
            Action::UnwatchWorkspace {
                workspace_id: active.workspace_id.clone(),
            },
            Action::WatchWorkspace {
                workspace_id: active.workspace_id.clone(),
                path: PathBuf::from(&active.worktree_path),
            },
        ])
        .await;
        Ok(())
    }

    /// Start an explicit reopen command; Git and terminal work settles back to the actor.
    pub(super) async fn handle_workspace_reopen_command(
        &self,
        command_id: String,
        project_id: String,
        workspace_id: String,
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
            .preflight_workspace_reopen_command(&mut transaction, &project_id, &workspace_id, now)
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
                let keys = vec![Self::project_operation_key(&project_id)];
                if !self.reserve_operation(&command_id, &keys) {
                    let response = self
                        .reject_command(
                            &command_id,
                            &workspace_id,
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
                    let result = Self::run_prepared_workspace_reopen(&ports, &task_plan).await;
                    let _ = requests
                        .send(RuntimeRequest::WorkspaceReopenReady {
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

    async fn preflight_workspace_reopen_command(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        project_id: &str,
        workspace_id: &str,
        now: i64,
    ) -> Result<Preflight<WorkspaceReopenPlan>, CoreError> {
        let Some(workspace) = load_workspace(transaction, workspace_id).await? else {
            return Ok(Preflight::complete(Outcome::rejected_with(
                workspace_id,
                ErrorCode::NotFound,
                format!("workspace `{workspace_id}` does not exist"),
            )));
        };
        match self
            .prepare_workspace_reopen(transaction, project_id, &workspace, now)
            .await
        {
            Ok(ReopenPrepare::AlreadyActive(reopened)) => Ok(Preflight::complete(
                reopened_outcome(workspace_id, reopened)?,
            )),
            Ok(ReopenPrepare::External(plan)) => Ok(Preflight::External(plan)),
            Err(ReopenFailure::Port(error)) => Ok(Preflight::complete(Outcome::rejected_with(
                workspace_id,
                error.code,
                error.message,
            ))),
            Err(ReopenFailure::Core(error)) => Err(error),
        }
    }

    /// Commit an explicit reopen after its terminal and Git work completed.
    pub(super) async fn finish_workspace_reopen(
        &self,
        command_id: String,
        plan: WorkspaceReopenPlan,
        result: Result<crate::ports::WorktreeReopenOutcome, PortError>,
    ) -> Result<CommandResponse, CoreError> {
        let mut transaction = self.storage.begin_write().await?;
        let outcome = match result {
            Ok(reopened) => {
                let reopened = self
                    .apply_reopened_workspace(&mut transaction, &plan.workspace, reopened, plan.now)
                    .await?;
                reopened_outcome(&plan.workspace.workspace_id, reopened)?
            }
            Err(error) => {
                Outcome::rejected_with(&plan.workspace.workspace_id, error.code, error.message)
            }
        };
        self.commit_command_outcome(&command_id, transaction, outcome, plan.now)
            .await
    }

    /// Merge an isolated worktree into a target branch after every lifecycle guard passed.
    pub(super) async fn handle_workspace_merge_command(
        &self,
        command_id: String,
        project_id: String,
        workspace_id: String,
        merge_target_branch: Option<String>,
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
            .preflight_workspace_merge(
                &mut transaction,
                &project_id,
                &workspace_id,
                merge_target_branch,
                now,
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
                let keys = vec![Self::project_operation_key(&project_id)];
                if !self.reserve_operation(&command_id, &keys) {
                    let response = self
                        .reject_command(
                            &command_id,
                            &workspace_id,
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
                        .merge_worktree(crate::ports::WorktreeMergeRequest {
                            project_id: task_plan.project_id.clone(),
                            worktree_path: PathBuf::from(&task_plan.workspace.worktree_path),
                            merge_target_branch: task_plan.target_branch.clone(),
                        })
                        .await;
                    let _ = requests
                        .send(RuntimeRequest::WorkspaceMergeReady {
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

    async fn preflight_workspace_merge(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        project_id: &str,
        workspace_id: &str,
        merge_target_branch: Option<String>,
        now: i64,
    ) -> Result<Preflight<WorkspaceMergePlan>, CoreError> {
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
        if workspace.kind != WorkspaceKind::Worktree || workspace.status != WorkspaceStatus::Active
        {
            return Ok(Preflight::complete(Outcome::rejected_with(
                workspace_id,
                ErrorCode::InvalidState,
                "only an active isolated worktree can be merged",
            )));
        }
        let Some(main_workspace_id) = main_workspace_id(transaction, project_id).await? else {
            return Ok(Preflight::complete(Outcome::rejected_with(
                workspace_id,
                ErrorCode::InvalidState,
                "the project has no main workspace to validate",
            )));
        };
        if turns_busy(transaction, &[workspace_id, &main_workspace_id]).await? {
            return Ok(Preflight::complete(Outcome::rejected_with(
                workspace_id,
                ErrorCode::InvalidState,
                "a merge requires the source and main workspaces to have no active or queued turns",
            )));
        }
        let target_branch = merge_target_branch
            .or_else(|| workspace.base_branch.clone())
            .ok_or_else(|| CoreError::InvalidState("merge target branch is missing".to_owned()));
        let target_branch = match target_branch {
            Ok(branch) => branch,
            Err(_) => {
                return Ok(Preflight::complete(Outcome::rejected_with(
                    workspace_id,
                    ErrorCode::NotFound,
                    "the workspace has no base branch to merge into",
                )));
            }
        };
        if !valid_branch_name(&target_branch) {
            return Ok(Preflight::complete(Outcome::rejected_with(
                workspace_id,
                ErrorCode::ValidationFailed,
                format!("`{target_branch}` is not a valid branch name"),
            )));
        }
        Ok(Preflight::External(WorkspaceMergePlan {
            project_id: project_id.to_owned(),
            workspace,
            target_branch,
            now,
        }))
    }

    /// Commit a completed merge or record the conflict it reported.
    pub(super) async fn finish_workspace_merge(
        &self,
        command_id: String,
        plan: WorkspaceMergePlan,
        result: Result<crate::ports::WorktreeMergeOutcome, PortError>,
    ) -> Result<CommandResponse, CoreError> {
        let workspace_id = plan.workspace.workspace_id.clone();
        let mut transaction = self.storage.begin_write().await?;
        let outcome = match result {
            Err(error) => {
                if error.code != ErrorCode::WorktreeConflict {
                    return self
                        .commit_command_outcome(
                            &command_id,
                            transaction,
                            Outcome::rejected_with(&workspace_id, error.code, error.message),
                            plan.now,
                        )
                        .await;
                }
                sqlx::query(
                    "UPDATE proj_workspaces SET merge_conflict_target_branch = ?, \
                     merge_conflict_at = ?, updated_at = ? WHERE workspace_id = ?",
                )
                .bind(&plan.target_branch)
                .bind(plan.now)
                .bind(plan.now)
                .bind(&workspace_id)
                .execute(&mut *transaction)
                .await?;
                let mut conflicted = plan.workspace.clone();
                conflicted.updated_at = plan.now;
                conflicted.merge_conflict = Some(MergeConflict {
                    target_branch: plan.target_branch.clone(),
                    at: plan.now,
                });
                let mut outcome = Outcome::rejected_with(&workspace_id, error.code, error.message);
                outcome.notices.push(WorkspaceNotice {
                    workspace_id: workspace_id.clone(),
                    event: ServerEvent::WorkspaceUpdated {
                        workspace: conflicted,
                    },
                });
                outcome
            }
            Ok(merged) => {
                let Some(mut merged_workspace) =
                    load_workspace(&mut transaction, &workspace_id).await?
                else {
                    return self
                        .commit_command_outcome(
                            &command_id,
                            transaction,
                            Outcome::rejected_with(
                                &workspace_id,
                                ErrorCode::NotFound,
                                format!("workspace `{workspace_id}` does not exist"),
                            ),
                            plan.now,
                        )
                        .await;
                };
                // A successful merge is itself a workspace update: clear any conflict mark and
                // advance `updated_at` so the emitted `workspace.updated` event has a fresh
                // identity even when the merge changed no other workspace field.
                sqlx::query(
                    "UPDATE proj_workspaces SET merge_conflict_target_branch = NULL, \
                     merge_conflict_at = NULL, updated_at = ? WHERE workspace_id = ?",
                )
                .bind(plan.now)
                .bind(&workspace_id)
                .execute(&mut *transaction)
                .await?;
                merged_workspace.updated_at = plan.now;
                merged_workspace.merge_conflict = None;
                let mut outcome = Outcome::accepted(&workspace_id);
                outcome.notices.push(WorkspaceNotice {
                    workspace_id: workspace_id.clone(),
                    event: ServerEvent::WorkspaceUpdated {
                        workspace: merged_workspace.clone(),
                    },
                });
                outcome.data = serde_json::to_value(WorkspaceMergeResult {
                    workspace: merged_workspace,
                    target_branch: plan.target_branch.clone(),
                    merged_commit_sha: merged.merged_commit_sha,
                })?;
                let owner_thread: Option<String> = sqlx::query_scalar(
                    "SELECT thread_id FROM proj_threads WHERE workspace_id = ? \
                     ORDER BY updated_at, thread_id LIMIT 1",
                )
                .bind(&workspace_id)
                .fetch_optional(&mut *transaction)
                .await?;
                if let Some(thread_id) = owner_thread {
                    self.outbox
                        .enqueue_in_tx(
                            &mut transaction,
                            "sync_pr",
                            Some(&format!("thread:{thread_id}")),
                            json!({ "thread_id": thread_id }),
                            PR_SYNC_RETRIES,
                        )
                        .await?;
                }
                outcome
            }
        };
        self.commit_command_outcome(&command_id, transaction, outcome, plan.now)
            .await
    }

    /// Clear a recorded merge-conflict mark without touching the workspace lifecycle.
    pub(super) async fn plan_workspace_dismiss_merge_conflict(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        project_id: &str,
        workspace_id: &str,
        now: i64,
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
        let mut cleared = workspace.clone();
        if workspace.merge_conflict.is_some() {
            sqlx::query(
                "UPDATE proj_workspaces SET merge_conflict_target_branch = NULL, \
                 merge_conflict_at = NULL, updated_at = ? WHERE workspace_id = ?",
            )
            .bind(now)
            .bind(workspace_id)
            .execute(&mut **transaction)
            .await?;
            cleared.updated_at = now;
        }
        cleared.merge_conflict = None;
        let mut outcome = Outcome::accepted(workspace_id);
        outcome.notices.push(WorkspaceNotice {
            workspace_id: workspace_id.to_owned(),
            event: ServerEvent::WorkspaceUpdated {
                workspace: cleared.clone(),
            },
        });
        outcome.data = serde_json::to_value(cleared)?;
        Ok(outcome)
    }

    /// Commit every change in an isolated worktree, merge it into its base branch and clean up.
    pub(super) async fn handle_workspace_finish_command(
        &self,
        command_id: String,
        project_id: String,
        workspace_id: String,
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
            .preflight_workspace_finish(&mut transaction, &project_id, &workspace_id, now)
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
                let keys = vec![Self::project_operation_key(&project_id)];
                if !self.reserve_operation(&command_id, &keys) {
                    let response = self
                        .reject_command(
                            &command_id,
                            &workspace_id,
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
                    let result = run_workspace_finish_external(&ports, &task_plan).await;
                    let _ = requests
                        .send(RuntimeRequest::WorkspaceFinishReady {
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

    async fn preflight_workspace_finish(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        project_id: &str,
        workspace_id: &str,
        now: i64,
    ) -> Result<Preflight<WorkspaceFinishPlan>, CoreError> {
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
        if workspace.kind != WorkspaceKind::Worktree || workspace.status != WorkspaceStatus::Active
        {
            return Ok(Preflight::complete(Outcome::rejected_with(
                workspace_id,
                ErrorCode::InvalidState,
                "only an active isolated worktree can be finished",
            )));
        }
        let Some(main_workspace_id) = main_workspace_id(transaction, project_id).await? else {
            return Ok(Preflight::complete(Outcome::rejected_with(
                workspace_id,
                ErrorCode::InvalidState,
                "the project has no main workspace to validate",
            )));
        };
        if turns_busy(transaction, &[workspace_id, &main_workspace_id]).await? {
            return Ok(Preflight::complete(Outcome::rejected_with(
                workspace_id,
                ErrorCode::InvalidState,
                "a finish requires the source and main workspaces to have no active or queued turns",
            )));
        }
        let Some(target_branch) = workspace.base_branch.clone() else {
            return Ok(Preflight::complete(Outcome::rejected_with(
                workspace_id,
                ErrorCode::NotFound,
                "the workspace has no base branch to merge into",
            )));
        };
        if !valid_branch_name(&target_branch) {
            return Ok(Preflight::complete(Outcome::rejected_with(
                workspace_id,
                ErrorCode::ValidationFailed,
                format!("`{target_branch}` is not a valid branch name"),
            )));
        }
        let checkout_removed = checkout_is_removed(&workspace);
        let title: Option<String> = sqlx::query_scalar(
            "SELECT title FROM proj_threads WHERE workspace_id = ? \
             ORDER BY updated_at, thread_id LIMIT 1",
        )
        .bind(workspace_id)
        .fetch_optional(&mut **transaction)
        .await?;
        Ok(Preflight::External(WorkspaceFinishPlan {
            project_id: project_id.to_owned(),
            workspace,
            target_branch,
            message: finish_commit_message(title.as_deref().unwrap_or_default()),
            checkout_removed,
            now,
        }))
    }

    /// Commit a completed finish, a removed-checkout reconciliation or a conflict mark.
    pub(super) async fn finish_workspace_finish(
        &self,
        command_id: String,
        plan: WorkspaceFinishPlan,
        result: WorkspaceFinishExecution,
    ) -> Result<CommandResponse, CoreError> {
        let workspace_id = plan.workspace.workspace_id.clone();
        let mut transaction = self.storage.begin_write().await?;
        let outcome = match result {
            WorkspaceFinishExecution::Rejected(error) => {
                return self
                    .commit_command_outcome(
                        &command_id,
                        transaction,
                        Outcome::rejected_with(&workspace_id, error.code, error.message),
                        plan.now,
                    )
                    .await;
            }
            WorkspaceFinishExecution::Conflict(error) => {
                sqlx::query(
                    "UPDATE proj_workspaces SET merge_conflict_target_branch = ?, \
                     merge_conflict_at = ?, updated_at = ? WHERE workspace_id = ?",
                )
                .bind(&plan.target_branch)
                .bind(plan.now)
                .bind(plan.now)
                .bind(&workspace_id)
                .execute(&mut *transaction)
                .await?;
                let mut conflicted = plan.workspace.clone();
                conflicted.updated_at = plan.now;
                conflicted.merge_conflict = Some(MergeConflict {
                    target_branch: plan.target_branch.clone(),
                    at: plan.now,
                });
                let mut outcome = Outcome::rejected_with(&workspace_id, error.code, error.message);
                outcome.notices.push(WorkspaceNotice {
                    workspace_id: workspace_id.clone(),
                    event: ServerEvent::WorkspaceUpdated {
                        workspace: conflicted,
                    },
                });
                return self
                    .commit_command_outcome(&command_id, transaction, outcome, plan.now)
                    .await;
            }
            WorkspaceFinishExecution::Removed => {
                let cleanup = self
                    .clean_removed_workspace(&mut transaction, &plan.workspace, plan.now)
                    .await?;
                let mut outcome = Outcome::accepted(&workspace_id);
                for turn in &cleanup.cancelled_turns {
                    outcome.notices.push(WorkspaceNotice {
                        workspace_id: workspace_id.clone(),
                        event: ServerEvent::TurnUpdated { turn: turn.clone() },
                    });
                }
                for thread in &cleanup.threads {
                    outcome.notices.push(WorkspaceNotice {
                        workspace_id: workspace_id.clone(),
                        event: ServerEvent::ThreadUpdated {
                            thread: thread.clone(),
                        },
                    });
                    let queued_turn_ids = queued_ids(&mut transaction, &thread.thread_id).await?;
                    outcome.notices.push(WorkspaceNotice {
                        workspace_id: workspace_id.clone(),
                        event: ServerEvent::QueueChanged {
                            thread_id: thread.thread_id.clone(),
                            queue_held: thread.queue_held,
                            queued_turn_ids,
                        },
                    });
                }
                outcome.notices.extend(cleanup.notices);
                outcome.actions = cleanup.actions;
                outcome.data = serde_json::to_value(WorkspaceFinishResult {
                    workspace: cleanup.workspace,
                    target_branch: plan.target_branch.clone(),
                    committed: false,
                    commit_sha: None,
                    merged_commit_sha: String::new(),
                    cancelled_approval_ids: cleanup.cancelled_approval_ids,
                })?;
                return self
                    .commit_command_outcome(&command_id, transaction, outcome, plan.now)
                    .await;
            }
            WorkspaceFinishExecution::Finished(finished) => {
                let (mut outcome, cleaned, cancelled_approval_ids) = self
                    .clean_workspace_record(&mut transaction, &plan.workspace, plan.now)
                    .await?;
                let owner_thread: Option<String> = sqlx::query_scalar(
                    "SELECT thread_id FROM proj_threads WHERE workspace_id = ? \
                     ORDER BY updated_at, thread_id LIMIT 1",
                )
                .bind(&workspace_id)
                .fetch_optional(&mut *transaction)
                .await?;
                if let Some(thread_id) = owner_thread {
                    self.outbox
                        .enqueue_in_tx(
                            &mut transaction,
                            "sync_pr",
                            Some(&format!("thread:{thread_id}")),
                            json!({ "thread_id": thread_id }),
                            PR_SYNC_RETRIES,
                        )
                        .await?;
                }
                outcome.data = serde_json::to_value(WorkspaceFinishResult {
                    workspace: cleaned,
                    target_branch: plan.target_branch.clone(),
                    committed: finished.commit_sha.is_some(),
                    commit_sha: finished.commit_sha,
                    merged_commit_sha: finished.merged_commit_sha,
                    cancelled_approval_ids,
                })?;
                outcome
            }
        };
        self.commit_command_outcome(&command_id, transaction, outcome, plan.now)
            .await
    }

    /// Stage every change in a workspace checkout and commit it.
    pub(super) async fn handle_workspace_commit_command(
        &self,
        command_id: String,
        project_id: String,
        workspace_id: String,
        message: String,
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
            .preflight_workspace_commit(&mut transaction, &project_id, &workspace_id, &message, now)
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
                let keys = vec![Self::project_operation_key(&project_id)];
                if !self.reserve_operation(&command_id, &keys) {
                    let response = self
                        .reject_command(
                            &command_id,
                            &workspace_id,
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
                        .commit_workspace(crate::ports::WorkspaceCommitRequest {
                            project_id: task_plan.project_id.clone(),
                            worktree_path: PathBuf::from(&task_plan.workspace.worktree_path),
                            message: task_plan.message.clone(),
                        })
                        .await;
                    let _ = requests
                        .send(RuntimeRequest::WorkspaceCommitReady {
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

    async fn preflight_workspace_commit(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        project_id: &str,
        workspace_id: &str,
        message: &str,
        now: i64,
    ) -> Result<Preflight<WorkspaceCommitPlan>, CoreError> {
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
        if workspace.status != WorkspaceStatus::Active
            || !matches!(
                workspace.kind,
                WorkspaceKind::Worktree | WorkspaceKind::Main
            )
        {
            return Ok(Preflight::complete(Outcome::rejected_with(
                workspace_id,
                ErrorCode::InvalidState,
                "only an active workspace can be committed",
            )));
        }
        let message = message.trim();
        if message.is_empty() {
            return Ok(Preflight::complete(Outcome::rejected_with(
                workspace_id,
                ErrorCode::ValidationFailed,
                "commit message must not be empty",
            )));
        }
        if message.chars().count() > MAX_WORKSPACE_COMMIT_MESSAGE_CHARS {
            return Ok(Preflight::complete(Outcome::rejected_with(
                workspace_id,
                ErrorCode::ValidationFailed,
                format!(
                    "commit message must be at most {MAX_WORKSPACE_COMMIT_MESSAGE_CHARS} characters"
                ),
            )));
        }
        Ok(Preflight::External(WorkspaceCommitPlan {
            project_id: project_id.to_owned(),
            workspace,
            message: message.to_owned(),
            now,
        }))
    }

    /// Record the outcome of an explicit commit.
    pub(super) async fn finish_workspace_commit(
        &self,
        command_id: String,
        plan: WorkspaceCommitPlan,
        result: Result<crate::ports::WorkspaceCommitOutcome, PortError>,
    ) -> Result<CommandResponse, CoreError> {
        let workspace_id = plan.workspace.workspace_id.clone();
        let mut transaction = self.storage.begin_write().await?;
        let outcome = match result {
            Err(error) => Outcome::rejected_with(&workspace_id, error.code, error.message),
            Ok(committed) => {
                let Some(workspace) = load_workspace(&mut transaction, &workspace_id).await? else {
                    return self
                        .commit_command_outcome(
                            &command_id,
                            transaction,
                            Outcome::rejected_with(
                                &workspace_id,
                                ErrorCode::NotFound,
                                format!("workspace `{workspace_id}` does not exist"),
                            ),
                            plan.now,
                        )
                        .await;
                };
                let mut outcome = Outcome::accepted(&workspace_id);
                outcome.data = serde_json::to_value(WorkspaceCommitResult {
                    workspace,
                    commit_sha: committed.commit_sha,
                })?;
                outcome
            }
        };
        self.commit_command_outcome(&command_id, transaction, outcome, plan.now)
            .await
    }

    /// Push a workspace checkout's current branch.
    pub(super) async fn handle_workspace_push_command(
        &self,
        command_id: String,
        project_id: String,
        workspace_id: String,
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
            .preflight_workspace_push(&mut transaction, &project_id, &workspace_id, now)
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
                let keys = vec![Self::project_operation_key(&project_id)];
                if !self.reserve_operation(&command_id, &keys) {
                    let response = self
                        .reject_command(
                            &command_id,
                            &workspace_id,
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
                        .push_workspace(crate::ports::WorkspacePushRequest {
                            project_id: task_plan.project_id.clone(),
                            worktree_path: PathBuf::from(&task_plan.workspace.worktree_path),
                        })
                        .await;
                    let _ = requests
                        .send(RuntimeRequest::WorkspacePushReady {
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

    async fn preflight_workspace_push(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        project_id: &str,
        workspace_id: &str,
        now: i64,
    ) -> Result<Preflight<WorkspacePushPlan>, CoreError> {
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
        if workspace.status != WorkspaceStatus::Active
            || !matches!(
                workspace.kind,
                WorkspaceKind::Worktree | WorkspaceKind::Main
            )
        {
            return Ok(Preflight::complete(Outcome::rejected_with(
                workspace_id,
                ErrorCode::InvalidState,
                "only an active workspace can be pushed",
            )));
        }
        Ok(Preflight::External(WorkspacePushPlan {
            project_id: project_id.to_owned(),
            workspace,
            now,
        }))
    }

    /// Record the outcome of an explicit push.
    pub(super) async fn finish_workspace_push(
        &self,
        command_id: String,
        plan: WorkspacePushPlan,
        result: Result<crate::ports::WorkspacePushOutcome, PortError>,
    ) -> Result<CommandResponse, CoreError> {
        let workspace_id = plan.workspace.workspace_id.clone();
        let mut transaction = self.storage.begin_write().await?;
        let outcome = match result {
            Err(error) => Outcome::rejected_with(&workspace_id, error.code, error.message),
            Ok(pushed) => {
                let Some(workspace) = load_workspace(&mut transaction, &workspace_id).await? else {
                    return self
                        .commit_command_outcome(
                            &command_id,
                            transaction,
                            Outcome::rejected_with(
                                &workspace_id,
                                ErrorCode::NotFound,
                                format!("workspace `{workspace_id}` does not exist"),
                            ),
                            plan.now,
                        )
                        .await;
                };
                let mut outcome = Outcome::accepted(&workspace_id);
                outcome.data = serde_json::to_value(WorkspacePushResult {
                    workspace,
                    branch: pushed.branch,
                })?;
                outcome
            }
        };
        self.commit_command_outcome(&command_id, transaction, outcome, plan.now)
            .await
    }

    /// Release an isolated worktree after it has no live work.
    pub(super) async fn handle_workspace_clean_command(
        &self,
        command_id: String,
        project_id: String,
        workspace_id: String,
        force: bool,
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
            .preflight_workspace_clean(&mut transaction, &project_id, &workspace_id, force, now)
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
                let keys = vec![Self::project_operation_key(&project_id)];
                if !self.reserve_operation(&command_id, &keys) {
                    let response = self
                        .reject_command(
                            &command_id,
                            &workspace_id,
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
                    let result = run_workspace_clean_external(&ports, trust, &task_plan).await;
                    let _ = requests
                        .send(RuntimeRequest::WorkspaceCleanReady {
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

    async fn preflight_workspace_clean(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        project_id: &str,
        workspace_id: &str,
        force: bool,
        now: i64,
    ) -> Result<Preflight<WorkspaceCleanPlan>, CoreError> {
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
        if workspace.kind != WorkspaceKind::Worktree || workspace.status != WorkspaceStatus::Active
        {
            return Ok(Preflight::complete(Outcome::rejected_with(
                workspace_id,
                ErrorCode::InvalidState,
                "only an active isolated worktree can be cleaned",
            )));
        }
        if turns_busy(transaction, &[workspace_id]).await? {
            return Ok(Preflight::complete(Outcome::rejected_with(
                workspace_id,
                ErrorCode::InvalidState,
                "a workspace with active or queued turns cannot be cleaned",
            )));
        }
        let project_root: String =
            sqlx::query_scalar("SELECT root_path FROM proj_projects WHERE project_id = ?")
                .bind(project_id)
                .fetch_optional(&mut **transaction)
                .await?
                .unwrap_or_default();
        Ok(Preflight::External(WorkspaceCleanPlan {
            project_id: project_id.to_owned(),
            workspace,
            project_root,
            force,
            now,
        }))
    }

    /// Mark a cleaned workspace's record after its Git removal completed.
    pub(super) async fn finish_workspace_clean(
        &self,
        command_id: String,
        plan: WorkspaceCleanPlan,
        result: Result<(), PortError>,
    ) -> Result<CommandResponse, CoreError> {
        let mut transaction = self.storage.begin_write().await?;
        let outcome = match result {
            Err(error) => {
                Outcome::rejected_with(&plan.workspace.workspace_id, error.code, error.message)
            }
            Ok(()) => {
                let (mut outcome, cleaned, cancelled_approval_ids) = self
                    .clean_workspace_record(&mut transaction, &plan.workspace, plan.now)
                    .await?;
                outcome.data = serde_json::to_value(WorkspaceCleanResult {
                    workspace: cleaned,
                    cancelled_approval_ids,
                })?;
                outcome
            }
        };
        self.commit_command_outcome(&command_id, transaction, outcome, plan.now)
            .await
    }

    /// Mark a worktree cleaned, cancel its pending approvals and emit the cleanup actions.
    async fn clean_workspace_record(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        workspace: &Workspace,
        now: i64,
    ) -> Result<(Outcome, Workspace, Vec<String>), CoreError> {
        let workspace_id = workspace.workspace_id.as_str();
        sqlx::query(
            "UPDATE proj_workspaces SET status = 'cleaned', updated_at = ?, \
                     merge_conflict_target_branch = NULL, merge_conflict_at = NULL \
                     WHERE workspace_id = ?",
        )
        .bind(now)
        .bind(workspace_id)
        .execute(&mut **transaction)
        .await?;
        let mut cleaned = workspace.clone();
        cleaned.status = WorkspaceStatus::Cleaned;
        cleaned.updated_at = now;
        cleaned.merge_conflict = None;

        let sql = format!(
            "SELECT {ACTION_APPROVAL_COLUMNS} FROM proj_action_approvals \
             WHERE workspace_id = ? AND status = 'pending' ORDER BY created_at, approval_id"
        );
        let rows = sqlx::query(AssertSqlSafe(sql))
            .bind(workspace_id)
            .fetch_all(&mut **transaction)
            .await?;
        let mut cancelled_approval_ids = Vec::with_capacity(rows.len());
        let mut cancelled_events = Vec::with_capacity(rows.len());
        for row in &rows {
            let mut approval = action_approval_from_row(row)?;
            sqlx::query(
                "UPDATE proj_action_approvals SET status = 'cancelled', resolved_at = ? \
                 WHERE approval_id = ? AND status = 'pending'",
            )
            .bind(now)
            .bind(&approval.approval_id)
            .execute(&mut **transaction)
            .await?;
            approval.status = braid_protocol::domain::ActionApprovalStatus::Cancelled;
            approval.resolved_at = Some(now);
            cancelled_approval_ids.push(approval.approval_id.clone());
            cancelled_events.push(action_approval_to_wire(&approval)?);
        }

        let mut outcome = Outcome::accepted(workspace_id);
        outcome.notices.push(WorkspaceNotice {
            workspace_id: workspace_id.to_owned(),
            event: ServerEvent::WorkspaceUpdated {
                workspace: cleaned.clone(),
            },
        });
        for approval in cancelled_events {
            outcome.notices.push(WorkspaceNotice {
                workspace_id: workspace_id.to_owned(),
                event: ServerEvent::ActionApprovalResolved {
                    approval,
                    workspace_id: workspace_id.to_owned(),
                    pty_session_id: None,
                },
            });
        }
        outcome.actions.push(Action::UnwatchWorkspace {
            workspace_id: workspace_id.to_owned(),
        });
        outcome.actions.push(Action::PurgeExitedSessions {
            workspace_id: workspace_id.to_owned(),
        });
        Ok((outcome, cleaned, cancelled_approval_ids))
    }

    /// Validate a file/conversation restore before any Git or provider call.
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn handle_checkpoint_restore_command(
        &self,
        command_id: String,
        thread_id: String,
        target_turn_id: String,
        restore_mode: RestoreMode,
        checkpoint_id: Option<String>,
        confirm_skipped_files: bool,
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
            .preflight_checkpoint_restore(
                &mut transaction,
                &thread_id,
                &target_turn_id,
                restore_mode,
                checkpoint_id,
                confirm_skipped_files,
                now,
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
                    Self::project_operation_key(&plan.thread.project_id),
                    Self::thread_operation_key(&plan.thread.thread_id),
                ];
                if !self.reserve_operation(&command_id, &keys) {
                    let response = self
                        .reject_command(
                            &command_id,
                            &thread_id,
                            ErrorCode::InvalidState,
                            "the workspace is already running another operation".to_owned(),
                            now,
                        )
                        .await;
                    let _ = reply.send(response);
                    return;
                }
                let ports = self.ports.clone();
                let providers = self.providers.clone();
                let requests = self.requests.clone();
                let task_command_id = command_id.clone();
                let task_plan = plan.clone();
                tokio::spawn(async move {
                    let result =
                        run_checkpoint_restore_external(ports, providers, &task_plan).await;
                    let _ = requests
                        .send(RuntimeRequest::CheckpointRestoreReady {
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

    #[allow(clippy::too_many_arguments)]
    async fn preflight_checkpoint_restore(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        thread_id: &str,
        target_turn_id: &str,
        restore_mode: RestoreMode,
        checkpoint_id: Option<String>,
        confirm_skipped_files: bool,
        now: i64,
    ) -> Result<Preflight<CheckpointRestorePlan>, CoreError> {
        let Some(thread) = load_thread(transaction, thread_id).await? else {
            return Ok(Preflight::complete(Outcome::rejected_with(
                thread_id,
                ErrorCode::NotFound,
                format!("thread `{thread_id}` does not exist"),
            )));
        };
        let Some(target) = load_turn(transaction, target_turn_id).await? else {
            return Ok(Preflight::complete(Outcome::rejected_with(
                thread_id,
                ErrorCode::NotFound,
                format!("turn `{target_turn_id}` does not exist"),
            )));
        };
        if target.thread_id != thread_id {
            return Ok(Preflight::complete(Outcome::rejected_with(
                thread_id,
                ErrorCode::NotFound,
                format!("turn `{target_turn_id}` does not belong to thread `{thread_id}`"),
            )));
        }
        if !is_terminal(target.status) || target.rolled_back_at.is_some() {
            return Ok(Preflight::complete(Outcome::rejected_with(
                thread_id,
                ErrorCode::InvalidState,
                "only a terminal turn that was not rolled back can be restored",
            )));
        }

        let mut pre_rollback_id = None;
        let mut pre_rollback = None;
        let mut rollback_marker = uuid::Uuid::now_v7().to_string();
        let mut captured_max = None;
        if restore_mode == RestoreMode::FilesAndConversation {
            let explicit = match checkpoint_id.as_deref() {
                Some(id) => {
                    let Some(row) = load_checkpoint_by_id(transaction, id).await? else {
                        return Ok(Preflight::complete(Outcome::rejected_with(
                            thread_id,
                            ErrorCode::NotFound,
                            format!("checkpoint `{id}` does not exist"),
                        )));
                    };
                    if row.thread_id != thread_id
                        || row.turn_id != target_turn_id
                        || row.kind != CheckpointKind::Turn
                        || target.checkpoint_id.as_deref() != Some(id)
                    {
                        return Ok(Preflight::complete(Outcome::rejected_with(
                            thread_id,
                            ErrorCode::ValidationFailed,
                            "the named checkpoint is not the target turn's own baseline",
                        )));
                    }
                    Some(row)
                }
                None => None,
            };
            let Some(workspace) = load_workspace(transaction, &thread.workspace_id).await? else {
                return Ok(Preflight::complete(Outcome::rejected_with(
                    thread_id,
                    ErrorCode::RestoreBlocked,
                    "file restoration requires an active isolated worktree",
                )));
            };
            if workspace.kind != WorkspaceKind::Worktree
                || workspace.status != WorkspaceStatus::Active
                || thread_count_for_workspace(transaction, &workspace.workspace_id).await? != 1
            {
                return Ok(Preflight::complete(Outcome::rejected_with(
                    thread_id,
                    ErrorCode::RestoreBlocked,
                    "file restoration requires an active, exclusively owned worktree",
                )));
            }
            if thread_has_active_turns(transaction, thread_id).await? {
                return Ok(Preflight::complete(Outcome::rejected_with(
                    thread_id,
                    ErrorCode::InvalidState,
                    "a thread with an active or queued turn cannot be rolled back",
                )));
            }
            let resolved = match explicit {
                Some(row) => row,
                None => {
                    let Some(id) = target.checkpoint_id.as_deref() else {
                        return Ok(Preflight::complete(Outcome::rejected_with(
                            thread_id,
                            ErrorCode::NotFound,
                            format!("turn `{target_turn_id}` has no checkpoint to restore"),
                        )));
                    };
                    let Some(row) = load_checkpoint_by_id(transaction, id).await? else {
                        return Ok(Preflight::complete(Outcome::rejected_with(
                            thread_id,
                            ErrorCode::NotFound,
                            format!("checkpoint `{id}` does not exist"),
                        )));
                    };
                    if row.kind != CheckpointKind::Turn {
                        return Ok(Preflight::complete(Outcome::rejected_with(
                            thread_id,
                            ErrorCode::ValidationFailed,
                            "a hidden pre-rollback checkpoint cannot be restored directly",
                        )));
                    }
                    row
                }
            };
            let affected =
                skipped_paths_for_restore(transaction, thread_id, target.ordinal).await?;
            if !confirm_skipped_files && !affected.is_empty() {
                return Ok(Preflight::complete(confirmation_outcome(
                    thread_id, affected,
                )?));
            }
            let pre_id = uuid::Uuid::now_v7().to_string();
            let repository_root = project_root(transaction, &thread.project_id).await?;
            captured_max = max_turn_ordinal(transaction, thread_id).await?;
            pre_rollback = Some(RestoreFilesPlan {
                project_id: thread.project_id.clone(),
                thread_id: thread_id.to_owned(),
                worktree_path: PathBuf::from(&workspace.worktree_path),
                repository_root,
                commit_sha: resolved.commit_sha.clone(),
                affected,
            });
            pre_rollback_id = Some(pre_id.clone());
            rollback_marker = pre_id;
        } else {
            let active_workspace = load_workspace(transaction, &thread.workspace_id)
                .await?
                .is_some_and(|workspace| workspace.status == WorkspaceStatus::Active);
            if active_workspace && thread_has_active_turns(transaction, thread_id).await? {
                return Ok(Preflight::complete(Outcome::rejected_with(
                    thread_id,
                    ErrorCode::InvalidState,
                    "a thread with an active or queued turn cannot be rolled back",
                )));
            }
            if checkpoint_id.is_some() {
                return Ok(Preflight::complete(Outcome::rejected_with(
                    thread_id,
                    ErrorCode::ValidationFailed,
                    "a conversation-only restore may not name a checkpoint",
                )));
            }
        }
        let rolled_back: Vec<Turn> = list_turns(transaction, thread_id)
            .await?
            .into_iter()
            .filter(|turn| {
                turn.ordinal > target.ordinal
                    && turn.rolled_back_at.is_none()
                    && is_terminal(turn.status)
            })
            .collect();
        let current_provider_turns = rolled_back
            .iter()
            .filter(|turn| turn.provider == thread.provider)
            .count() as u64;
        Ok(Preflight::External(CheckpointRestorePlan {
            max_file_bytes: self.checkpoint_max_file_bytes,
            max_untracked: self.checkpoint_max_untracked,
            thread,
            target_turn_id: target_turn_id.to_owned(),
            restore_mode,
            confirm_skipped_files,
            pre_rollback_id,
            pre_rollback,
            captured_max,
            rollback_marker,
            rolled_back,
            current_provider_turns,
            now,
        }))
    }

    /// Commit a completed restore or surface the confirmation it still requires.
    pub(super) async fn finish_checkpoint_restore(
        &self,
        command_id: String,
        plan: CheckpointRestorePlan,
        result: CheckpointRestoreExecution,
    ) -> Result<CommandResponse, CoreError> {
        let thread_id = plan.thread.thread_id.clone();
        let mut transaction = self.storage.begin_write().await?;
        let outcome = match result {
            CheckpointRestoreExecution::Rejected(error) => port_rejection(&thread_id, error),
            CheckpointRestoreExecution::Confirmation(affected) => {
                confirmation_outcome(&thread_id, affected)?
            }
            CheckpointRestoreExecution::Ready { snapshot, rewind } => {
                if let (Some(files), Some(snapshot)) = (&plan.pre_rollback, snapshot) {
                    let pre_id = plan
                        .pre_rollback_id
                        .clone()
                        .expect("a file restore carries its pre-rollback id");
                    sqlx::query(
                        "INSERT INTO checkpoints \
                         (checkpoint_id, thread_id, turn_id, kind, git_ref, commit_sha, \
                          skipped_files_json, created_at, captured_max_turn_ordinal) \
                         VALUES (?, ?, ?, 'pre_rollback', ?, ?, ?, ?, ?)",
                    )
                    .bind(&pre_id)
                    .bind(&files.thread_id)
                    .bind(&plan.target_turn_id)
                    .bind(&snapshot.git_ref)
                    .bind(&snapshot.commit_sha)
                    .bind(serde_json::to_string(&snapshot.skipped_files)?)
                    .bind(plan.now)
                    .bind(plan.captured_max)
                    .execute(&mut *transaction)
                    .await?;
                }
                let mut rolled_back = Vec::new();
                for mut turn in plan.rolled_back.clone() {
                    sqlx::query(
                        "UPDATE proj_turns SET rolled_back_at = ?, rolled_back_by_checkpoint_id = ? \
                         WHERE turn_id = ?",
                    )
                    .bind(plan.now)
                    .bind(&plan.rollback_marker)
                    .bind(&turn.turn_id)
                    .execute(&mut *transaction)
                    .await?;
                    turn.rolled_back_at = Some(plan.now);
                    turn.rolled_back_by_checkpoint_id = Some(plan.rollback_marker.clone());
                    rolled_back.push(turn);
                }
                let rolled_back_turn_ids: Vec<String> = rolled_back
                    .iter()
                    .map(|turn| turn.turn_id.clone())
                    .collect();
                let had_session = plan.thread.provider_session_id.is_some();
                let had_context_usage = plan.thread.context_usage.is_some();
                let mut thread = plan.thread.clone();
                let mut warning = None;
                match rewind {
                    ProviderRewind::Cleared => {
                        clear_provider_session(&mut transaction, &thread_id, plan.now).await?;
                        thread.provider_session_id = None;
                        thread.context_usage = None;
                    }
                    ProviderRewind::Failed(message) => {
                        clear_provider_session(&mut transaction, &thread_id, plan.now).await?;
                        thread.provider_session_id = None;
                        thread.context_usage = None;
                        warning = Some(Activity {
                            activity_id: uuid::Uuid::now_v7().to_string(),
                            thread_id: thread_id.clone(),
                            turn_id: None,
                            kind: ActivityKind::System,
                            summary: "rewinding the provider session failed; the session was reset"
                                .to_owned(),
                            payload: json!({
                                "provider": thread.provider,
                                "error": message,
                            }),
                            created_at: plan.now,
                        });
                    }
                    ProviderRewind::Keep | ProviderRewind::Rewound => {}
                }
                let mut events: Vec<(&'static str, ServerEvent)> = vec![(
                    "checkpoint_restored",
                    ServerEvent::CheckpointRestored {
                        thread_id: thread_id.clone(),
                        restore_mode: plan.restore_mode,
                        rolled_back_turn_ids: rolled_back_turn_ids.clone(),
                        restored_turn_ids: Vec::new(),
                    },
                )];
                for turn in &rolled_back {
                    events.push((
                        "turn_updated",
                        ServerEvent::TurnUpdated { turn: turn.clone() },
                    ));
                }
                if (had_session && thread.provider_session_id.is_none())
                    || (had_context_usage && thread.context_usage.is_none())
                {
                    thread.updated_at = plan.now;
                    events.push((
                        "thread_updated",
                        ServerEvent::ThreadUpdated {
                            thread: thread.clone(),
                        },
                    ));
                }
                if let Some(activity) = warning {
                    events.push(("activity", ServerEvent::Activity { activity }));
                }
                let mut outcome = Outcome::accepted(&thread_id);
                outcome.events = events;
                outcome.data = serde_json::to_value(CheckpointRestoreResult {
                    confirmation_required: false,
                    affected_skipped_files: Vec::new(),
                    pre_rollback_checkpoint_id: plan.pre_rollback_id.clone(),
                    rolled_back_turn_ids,
                })?;
                outcome
            }
        };
        self.commit_command_outcome(&command_id, transaction, outcome, plan.now)
            .await
    }

    /// Validate an undo before its Git and provider work.
    pub(super) async fn handle_checkpoint_undo_command(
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
            .preflight_checkpoint_undo(&mut transaction, &thread_id, now)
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
                    Self::project_operation_key(&plan.thread.project_id),
                    Self::thread_operation_key(&plan.thread.thread_id),
                ];
                if !self.reserve_operation(&command_id, &keys) {
                    let response = self
                        .reject_command(
                            &command_id,
                            &thread_id,
                            ErrorCode::InvalidState,
                            "the workspace is already running another operation".to_owned(),
                            now,
                        )
                        .await;
                    let _ = reply.send(response);
                    return;
                }
                let ports = self.ports.clone();
                let providers = self.providers.clone();
                let requests = self.requests.clone();
                let task_command_id = command_id.clone();
                let task_plan = plan.clone();
                tokio::spawn(async move {
                    let result = run_checkpoint_undo_external(ports, providers, &task_plan).await;
                    let _ = requests
                        .send(RuntimeRequest::CheckpointUndoReady {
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

    async fn preflight_checkpoint_undo(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        thread_id: &str,
        now: i64,
    ) -> Result<Preflight<CheckpointUndoPlan>, CoreError> {
        let Some(thread) = load_thread(transaction, thread_id).await? else {
            return Ok(Preflight::complete(Outcome::rejected_with(
                thread_id,
                ErrorCode::NotFound,
                format!("thread `{thread_id}` does not exist"),
            )));
        };
        if thread_has_active_turns(transaction, thread_id).await? {
            return Ok(Preflight::complete(Outcome::rejected_with(
                thread_id,
                ErrorCode::InvalidState,
                "a thread with an active or queued turn cannot be rolled back",
            )));
        }
        let sql = format!(
            "SELECT {CHECKPOINT_COLUMNS} FROM checkpoints \
             WHERE thread_id = ? AND kind = 'pre_rollback' ORDER BY rowid DESC LIMIT 1"
        );
        let row = sqlx::query(AssertSqlSafe(sql))
            .bind(thread_id)
            .fetch_optional(&mut **transaction)
            .await?;
        let Some(pre_rollback) = row.as_ref().map(checkpoint_from_row).transpose()? else {
            return Ok(Preflight::complete(Outcome::rejected_with(
                thread_id,
                ErrorCode::InvalidState,
                "the thread has no rollback to undo",
            )));
        };
        let Some(anchor) = load_turn(transaction, &pre_rollback.turn_id).await? else {
            return Ok(Preflight::complete(Outcome::rejected_with(
                thread_id,
                ErrorCode::InvalidState,
                "the rollback anchor turn no longer exists",
            )));
        };
        if anchor.rolled_back_at.is_some() {
            return Ok(Preflight::complete(Outcome::rejected_with(
                thread_id,
                ErrorCode::InvalidState,
                "the rollback anchor has already been rolled back",
            )));
        }
        let captured_max = pre_rollback
            .captured_max_turn_ordinal
            .unwrap_or(anchor.ordinal);
        let turns = list_turns(transaction, thread_id).await?;
        if turns.iter().any(|turn| {
            turn.ordinal > captured_max
                || (turn.ordinal > anchor.ordinal && turn.rolled_back_at.is_none())
        }) {
            return Ok(Preflight::complete(Outcome::rejected_with(
                thread_id,
                ErrorCode::InvalidState,
                "the conversation moved past the rollback and cannot be undone",
            )));
        }
        let Some(workspace) = load_workspace(transaction, &thread.workspace_id).await? else {
            return Ok(Preflight::complete(Outcome::rejected_with(
                thread_id,
                ErrorCode::RestoreBlocked,
                "undoing a file rollback requires an active isolated worktree",
            )));
        };
        if workspace.kind != WorkspaceKind::Worktree
            || workspace.status != WorkspaceStatus::Active
            || thread_count_for_workspace(transaction, &workspace.workspace_id).await? != 1
        {
            return Ok(Preflight::complete(Outcome::rejected_with(
                thread_id,
                ErrorCode::RestoreBlocked,
                "undoing a file rollback requires an active, exclusively owned worktree",
            )));
        }
        let repository_root = project_root(transaction, &thread.project_id).await?;
        let skipped_files: Vec<String> =
            serde_json::from_str(&pre_rollback.skipped_files_json).unwrap_or_default();
        let restored_ids: Vec<String> = sqlx::query_scalar(
            "SELECT turn_id FROM proj_turns WHERE thread_id = ? AND rolled_back_by_checkpoint_id = ? \
             ORDER BY ordinal",
        )
        .bind(thread_id)
        .bind(&pre_rollback.checkpoint_id)
        .fetch_all(&mut **transaction)
        .await?;
        Ok(Preflight::External(CheckpointUndoPlan {
            project_id: thread.project_id.clone(),
            thread,
            pre_rollback,
            worktree_path: workspace.worktree_path,
            repository_root,
            skipped_files,
            restored_ids,
            max_file_bytes: self.checkpoint_max_file_bytes,
            now,
        }))
    }

    /// Commit an undo after its restore, session close and best-effort ref deletion.
    pub(super) async fn finish_checkpoint_undo(
        &self,
        command_id: String,
        plan: CheckpointUndoPlan,
        result: CheckpointUndoExecution,
    ) -> Result<CommandResponse, CoreError> {
        let thread_id = plan.thread.thread_id.clone();
        let mut transaction = self.storage.begin_write().await?;
        let outcome = match result {
            CheckpointUndoExecution::Rejected(error) => port_rejection(&thread_id, error),
            CheckpointUndoExecution::Ready { delete_error } => {
                sqlx::query(
                    "UPDATE proj_turns SET rolled_back_at = NULL, rolled_back_by_checkpoint_id = NULL \
                     WHERE thread_id = ? AND rolled_back_by_checkpoint_id = ?",
                )
                .bind(&thread_id)
                .bind(&plan.pre_rollback.checkpoint_id)
                .execute(&mut *transaction)
                .await?;
                let mut thread = plan.thread.clone();
                if thread.provider_session_id.is_some() {
                    clear_provider_session(&mut transaction, &thread_id, plan.now).await?;
                    thread.provider_session_id = None;
                    thread.context_usage = None;
                }
                thread.updated_at = plan.now;
                let mut events: Vec<(&'static str, ServerEvent)> = vec![(
                    "checkpoint_restored",
                    ServerEvent::CheckpointRestored {
                        thread_id: thread_id.clone(),
                        restore_mode: RestoreMode::FilesAndConversation,
                        rolled_back_turn_ids: Vec::new(),
                        restored_turn_ids: plan.restored_ids.clone(),
                    },
                )];
                if let Some(error) = delete_error {
                    events.push((
                        "activity",
                        ServerEvent::Activity {
                            activity: Activity {
                                activity_id: uuid::Uuid::now_v7().to_string(),
                                thread_id: thread_id.clone(),
                                turn_id: None,
                                kind: ActivityKind::System,
                                summary: "the restored checkpoint reference could not be deleted"
                                    .to_owned(),
                                payload: json!({
                                    "checkpoint_id": plan.pre_rollback.checkpoint_id,
                                    "error": error,
                                }),
                                created_at: plan.now,
                            },
                        },
                    ));
                }
                sqlx::query("UPDATE proj_turns SET checkpoint_id = NULL WHERE checkpoint_id = ?")
                    .bind(&plan.pre_rollback.checkpoint_id)
                    .execute(&mut *transaction)
                    .await?;
                sqlx::query("DELETE FROM checkpoints WHERE checkpoint_id = ?")
                    .bind(&plan.pre_rollback.checkpoint_id)
                    .execute(&mut *transaction)
                    .await?;
                let mut restored_turns = Vec::new();
                for turn_id in &plan.restored_ids {
                    if let Some(turn) = load_turn(&mut transaction, turn_id).await? {
                        restored_turns.push(turn);
                    }
                }
                for turn in restored_turns {
                    events.push(("turn_updated", ServerEvent::TurnUpdated { turn }));
                }
                events.push((
                    "thread_updated",
                    ServerEvent::ThreadUpdated {
                        thread: thread.clone(),
                    },
                ));
                let mut outcome = Outcome::accepted(&thread_id);
                outcome.events = events;
                outcome.data = serde_json::to_value(CheckpointUndoResult {
                    thread_id: thread_id.clone(),
                    restored_pre_rollback_checkpoint_id: plan.pre_rollback.checkpoint_id.clone(),
                    restored_turn_ids: plan.restored_ids.clone(),
                })?;
                outcome
            }
        };
        self.commit_command_outcome(&command_id, transaction, outcome, plan.now)
            .await
    }
}

/// The validated inputs of one explicit reopen.
#[derive(Clone)]
pub(super) struct WorkspaceReopenPlan {
    pub(super) project_id: String,
    pub(super) workspace: Workspace,
    pub(super) repository_root: String,
    pub(super) default_branch: String,
    pub(super) now: i64,
}

/// A reopen whose database preconditions passed before external work.
pub(super) enum ReopenPrepare {
    AlreadyActive(ReopenedWorkspace),
    External(WorkspaceReopenPlan),
}

/// Validated inputs of one workspace merge.
#[derive(Clone)]
pub(super) struct WorkspaceMergePlan {
    pub(super) project_id: String,
    pub(super) workspace: Workspace,
    pub(super) target_branch: String,
    pub(super) now: i64,
}

/// Validated inputs of one workspace clean.
#[derive(Clone)]
pub(super) struct WorkspaceCleanPlan {
    pub(super) project_id: String,
    pub(super) workspace: Workspace,
    pub(super) project_root: String,
    pub(super) force: bool,
    pub(super) now: i64,
}

/// Validated inputs of one workspace finish.
#[derive(Clone)]
pub(super) struct WorkspaceFinishPlan {
    pub(super) project_id: String,
    pub(super) workspace: Workspace,
    pub(super) target_branch: String,
    pub(super) message: String,
    pub(super) checkout_removed: bool,
    pub(super) now: i64,
}

/// Largest commit message the workspace commit command accepts.
const MAX_WORKSPACE_COMMIT_MESSAGE_CHARS: usize = 10_000;

/// Validated inputs of one explicit workspace commit.
#[derive(Clone)]
pub(super) struct WorkspaceCommitPlan {
    pub(super) project_id: String,
    pub(super) workspace: Workspace,
    pub(super) message: String,
    pub(super) now: i64,
}

/// Validated inputs of one explicit workspace push.
#[derive(Clone)]
pub(super) struct WorkspacePushPlan {
    pub(super) project_id: String,
    pub(super) workspace: Workspace,
    pub(super) now: i64,
}

/// Result of the external terminal and Git work of one finish.
pub(super) enum WorkspaceFinishExecution {
    Removed,
    Rejected(PortError),
    Conflict(PortError),
    Finished(crate::ports::WorktreeFinishOutcome),
}

async fn run_workspace_finish_external(
    ports: &RuntimePorts,
    plan: &WorkspaceFinishPlan,
) -> WorkspaceFinishExecution {
    match ports
        .quick_action
        .has_running_pty(&plan.workspace.workspace_id)
        .await
    {
        Ok(true) => {
            return WorkspaceFinishExecution::Rejected(PortError::invalid_state(
                "a workspace with a running terminal session cannot be finished",
            ));
        }
        Ok(false) => {}
        Err(error) => return WorkspaceFinishExecution::Rejected(error),
    }
    if plan.checkout_removed {
        return WorkspaceFinishExecution::Removed;
    }
    let finished = match ports
        .git
        .finish_worktree(crate::ports::WorktreeFinishRequest {
            project_id: plan.project_id.clone(),
            worktree_path: PathBuf::from(&plan.workspace.worktree_path),
            merge_target_branch: plan.target_branch.clone(),
            message: plan.message.clone(),
        })
        .await
    {
        Ok(finished) => finished,
        Err(error) if error.code == ErrorCode::WorktreeConflict => {
            return WorkspaceFinishExecution::Conflict(error);
        }
        Err(error) => return WorkspaceFinishExecution::Rejected(error),
    };
    if let Err(error) = ports
        .git
        .remove_worktree(
            &plan.project_id,
            Path::new(&plan.workspace.worktree_path),
            false,
        )
        .await
    {
        return WorkspaceFinishExecution::Rejected(error);
    }
    WorkspaceFinishExecution::Finished(finished)
}

async fn run_workspace_clean_external(
    ports: &RuntimePorts,
    trust: crate::trust::TrustStore,
    plan: &WorkspaceCleanPlan,
) -> Result<(), PortError> {
    if ports
        .quick_action
        .has_running_pty(&plan.workspace.workspace_id)
        .await?
    {
        return Err(PortError::invalid_state(
            "a workspace with a running terminal session cannot be cleaned",
        ));
    }
    let worktree_root = PathBuf::from(&plan.workspace.worktree_path);
    let primary_root = PathBuf::from(&plan.project_root);
    if !worktree_root.is_dir() {
        return ports
            .git
            .remove_worktree(
                &plan.project_id,
                Path::new(&plan.workspace.worktree_path),
                plan.force,
            )
            .await;
    }
    let worktree_config = crate::trust::workspace_config_path(&worktree_root);
    let primary_config = crate::trust::workspace_config_path(&primary_root);
    let config = tokio::task::spawn_blocking(move || {
        let path = if worktree_config.is_file() {
            worktree_config
        } else {
            primary_config
        };
        crate::trust::parse_workspace_config(&path)
    })
    .await
    .map_err(|error| {
        PortError::new(
            ErrorCode::Internal,
            format!("reading the workspace config failed: {error}"),
        )
    })?;
    if config.parse_failed {
        let message = config
            .warnings
            .first()
            .map(|warning| warning.message.clone())
            .unwrap_or_else(|| "workspace config is not valid".to_owned());
        return Err(PortError::new(ErrorCode::ValidationFailed, message));
    }
    if config.archive_action_ids.is_empty() {
        return ports
            .git
            .remove_worktree(
                &plan.project_id,
                Path::new(&plan.workspace.worktree_path),
                plan.force,
            )
            .await;
    }
    for warning in &config.warnings {
        if config
            .archive_action_ids
            .iter()
            .any(|action_id| action_id == &warning.action_id)
        {
            return Err(PortError::new(
                ErrorCode::ValidationFailed,
                format!(
                    "archive action `{}` is not usable: {}",
                    warning.action_id, warning.message
                ),
            ));
        }
    }
    for (action_id, commands) in config.commands_by_action(&config.archive_action_ids) {
        let digest = crate::trust::canonical_sha256(&action_id, &commands);
        let trusted = matches!(
            trust.status(Path::new(&plan.project_root), &action_id, &digest),
            Ok(QuickActionTrustStatus::Trusted)
        );
        if !trusted {
            return Err(PortError::new(
                ErrorCode::ValidationFailed,
                format!(
                    "archive action `{action_id}` is not trusted for this project; approve it \
                     before cleaning the workspace"
                ),
            ));
        }
        ports
            .quick_action
            .spawn_action(QuickActionSpawnRequest {
                workspace_id: plan.workspace.workspace_id.clone(),
                worktree_path: worktree_root.clone(),
                action_id: action_id.clone(),
                commands,
            })
            .await?;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
        loop {
            match ports
                .quick_action
                .has_running_pty(&plan.workspace.workspace_id)
                .await?
            {
                false => break,
                true if tokio::time::Instant::now() >= deadline => {
                    return Err(PortError::new(
                        ErrorCode::InvalidState,
                        format!("archive action `{action_id}` did not finish before clean"),
                    ));
                }
                true => tokio::time::sleep(Duration::from_millis(50)).await,
            }
        }
    }
    ports
        .git
        .remove_worktree(
            &plan.project_id,
            Path::new(&plan.workspace.worktree_path),
            plan.force,
        )
        .await
}

/// Validated inputs of a worktree setup retry.
#[derive(Clone)]
pub(super) struct WorkspaceSetupRetryPlan {
    pub(super) project_id: String,
    pub(super) workspace: Workspace,
    pub(super) thread: Thread,
    pub(super) project_root: String,
    pub(super) now: i64,
}

impl Actor {
    /// Skip a waiting setup gate, releasing the queued first turns of its workspace.
    pub(super) async fn plan_workspace_setup_skip(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        project_id: &str,
        workspace_id: &str,
        now: i64,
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
                "only an active workspace has a setup gate to skip",
            ));
        }
        let mut updated = workspace.clone();
        updated.setup_gate = WorkspaceSetupGate::Skipped;
        updated.updated_at = now;
        sqlx::query(
            "UPDATE proj_workspaces SET setup_gate = 'skipped', updated_at = ? \
             WHERE workspace_id = ?",
        )
        .bind(now)
        .bind(workspace_id)
        .execute(&mut **transaction)
        .await?;
        let released = release_setup_held_threads(transaction, workspace_id, now).await?;
        let mut outcome = Outcome::accepted(workspace_id);
        outcome.notices.push(WorkspaceNotice {
            workspace_id: workspace_id.to_owned(),
            event: ServerEvent::WorkspaceUpdated { workspace: updated },
        });
        for thread_id in &released {
            outcome.actions.push(Action::DrainThread {
                thread_id: thread_id.clone(),
            });
        }
        outcome.data = json!({
            "workspace_id": workspace_id,
            "setup_gate": "skipped",
            "released_thread_ids": released,
        });
        Ok(outcome)
    }

    /// Release a waiting setup gate once its setup terminal exits, publishing the update.
    pub(super) async fn settle_workspace_setup_gate(
        &self,
        workspace_id: &str,
    ) -> Result<bool, CoreError> {
        self.release_workspace_setup_gate(workspace_id, WorkspaceSetupGate::None, false)
            .await
    }

    /// Release every waiting setup gate left by a previous host process to avoid a deadlock.
    pub(super) async fn recover_workspace_setup_gates(&self) -> Result<usize, CoreError> {
        let workspace_ids: Vec<String> = sqlx::query_scalar(
            "SELECT workspace_id FROM proj_workspaces WHERE setup_gate = 'waiting'",
        )
        .fetch_all(self.storage.read_pool())
        .await?;
        let mut released = 0;
        for workspace_id in workspace_ids {
            if self
                .release_workspace_setup_gate(&workspace_id, WorkspaceSetupGate::None, true)
                .await?
            {
                released += 1;
            }
        }
        Ok(released)
    }

    async fn release_workspace_setup_gate(
        &self,
        workspace_id: &str,
        target: WorkspaceSetupGate,
        ignore_pending_approvals: bool,
    ) -> Result<bool, CoreError> {
        let now = crate::now_ms();
        let mut transaction = self.storage.begin_write().await?;
        let Some(workspace) = load_workspace(&mut transaction, workspace_id).await? else {
            transaction.rollback().await?;
            return Ok(false);
        };
        if workspace.setup_gate != WorkspaceSetupGate::Waiting {
            transaction.rollback().await?;
            return Ok(false);
        }
        if !ignore_pending_approvals {
            let pending: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM proj_action_approvals \
                 WHERE workspace_id = ? AND status = 'pending'",
            )
            .bind(workspace_id)
            .fetch_one(&mut *transaction)
            .await?;
            if pending > 0 {
                transaction.rollback().await?;
                return Ok(false);
            }
        }
        sqlx::query(
            "UPDATE proj_workspaces SET setup_gate = ?, updated_at = ? WHERE workspace_id = ?",
        )
        .bind(target.as_str())
        .bind(now)
        .bind(workspace_id)
        .execute(&mut *transaction)
        .await?;
        let released = release_setup_held_threads(&mut transaction, workspace_id, now).await?;
        let mut updated = workspace;
        updated.setup_gate = target;
        updated.updated_at = now;
        transaction.commit().await.map_err(CoreError::Storage)?;
        self.publish_notices(vec![WorkspaceNotice {
            workspace_id: workspace_id.to_owned(),
            event: ServerEvent::WorkspaceUpdated { workspace: updated },
        }])
        .await;
        for thread_id in released {
            if let Err(error) = self.drain_idle_thread_queue(&thread_id).await {
                tracing::warn!(
                    %thread_id,
                    %error,
                    "draining a setup-held thread failed"
                );
            }
        }
        Ok(true)
    }

    /// Start a setup retry whose config, trust and terminal work run off the actor loop.
    pub(super) async fn handle_workspace_setup_retry_command(
        &self,
        command_id: String,
        project_id: String,
        workspace_id: String,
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
            .preflight_workspace_setup_retry(&mut transaction, &project_id, &workspace_id, now)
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
                            &workspace_id,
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
                    let result = threads::prepare_setup_actions(
                        ports,
                        trust,
                        task_plan.thread.clone(),
                        task_plan.workspace.clone(),
                        task_plan.project_root.clone(),
                        task_plan.now,
                    )
                    .await;
                    let _ = requests
                        .send(RuntimeRequest::WorkspaceSetupRetryReady {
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

    async fn preflight_workspace_setup_retry(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        project_id: &str,
        workspace_id: &str,
        now: i64,
    ) -> Result<Preflight<WorkspaceSetupRetryPlan>, CoreError> {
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
        if workspace.kind != WorkspaceKind::Worktree || workspace.status != WorkspaceStatus::Active
        {
            return Ok(Preflight::complete(Outcome::rejected_with(
                workspace_id,
                ErrorCode::InvalidState,
                "only an active isolated worktree can retry setup",
            )));
        }
        let thread_id: Option<String> = sqlx::query_scalar(
            "SELECT thread_id FROM proj_threads WHERE workspace_id = ? AND archived_at IS NULL \
             ORDER BY updated_at DESC, thread_id LIMIT 1",
        )
        .bind(workspace_id)
        .fetch_optional(&mut **transaction)
        .await?;
        let Some(thread_id) = thread_id else {
            return Ok(Preflight::complete(Outcome::rejected_with(
                workspace_id,
                ErrorCode::InvalidState,
                "workspace has no thread to attach a setup retry to",
            )));
        };
        let Some(thread) = load_thread(transaction, &thread_id).await? else {
            return Ok(Preflight::complete(Outcome::rejected_with(
                workspace_id,
                ErrorCode::NotFound,
                format!("thread `{thread_id}` does not exist"),
            )));
        };
        let project_root: String =
            sqlx::query_scalar("SELECT root_path FROM proj_projects WHERE project_id = ?")
                .bind(project_id)
                .fetch_optional(&mut **transaction)
                .await?
                .unwrap_or_default();
        Ok(Preflight::External(WorkspaceSetupRetryPlan {
            project_id: project_id.to_owned(),
            workspace,
            thread,
            project_root,
            now,
        }))
    }

    /// Commit a setup retry after its setup actions ran off the actor loop.
    pub(super) async fn finish_workspace_setup_retry(
        &self,
        command_id: String,
        plan: WorkspaceSetupRetryPlan,
        result: Result<threads::PreparedSetupActions, CoreError>,
    ) -> Result<CommandResponse, CoreError> {
        let prepared = result?;
        let now = crate::now_ms();
        let mut transaction = self.storage.begin_write().await?;
        let Some(mut workspace) =
            load_workspace(&mut transaction, &plan.workspace.workspace_id).await?
        else {
            transaction.rollback().await?;
            return self
                .reject_command(
                    &command_id,
                    &plan.workspace.workspace_id,
                    ErrorCode::NotFound,
                    "workspace no longer exists".to_owned(),
                    now,
                )
                .await;
        };
        if workspace.status != WorkspaceStatus::Active {
            transaction.rollback().await?;
            return self
                .reject_command(
                    &command_id,
                    &plan.workspace.workspace_id,
                    ErrorCode::InvalidState,
                    "workspace is no longer active".to_owned(),
                    now,
                )
                .await;
        }
        let Some(thread) = load_thread(&mut transaction, &plan.thread.thread_id).await? else {
            transaction.rollback().await?;
            return self
                .reject_command(
                    &command_id,
                    &plan.workspace.workspace_id,
                    ErrorCode::NotFound,
                    "thread no longer exists".to_owned(),
                    now,
                )
                .await;
        };
        workspace.setup_gate = if prepared.gate_wait {
            WorkspaceSetupGate::Waiting
        } else {
            WorkspaceSetupGate::None
        };
        workspace.updated_at = now;
        sqlx::query(
            "UPDATE proj_workspaces SET setup_gate = ?, updated_at = ? WHERE workspace_id = ?",
        )
        .bind(workspace.setup_gate.as_str())
        .bind(now)
        .bind(&plan.workspace.workspace_id)
        .execute(&mut *transaction)
        .await?;
        let mut outcome = Outcome::accepted(&plan.workspace.workspace_id);
        outcome.notices.push(WorkspaceNotice {
            workspace_id: plan.workspace.workspace_id.clone(),
            event: ServerEvent::WorkspaceUpdated {
                workspace: workspace.clone(),
            },
        });
        threads::apply_prepared_setup_actions(
            &mut transaction,
            &thread,
            &workspace,
            prepared,
            &mut outcome,
            now,
        )
        .await?;
        if workspace.setup_gate != WorkspaceSetupGate::Waiting {
            for thread_id in
                release_setup_held_threads(&mut transaction, &plan.workspace.workspace_id, now)
                    .await?
            {
                outcome.actions.push(Action::DrainThread { thread_id });
            }
        }
        outcome.data = serde_json::to_value(&workspace)?;
        self.commit_command_outcome(&command_id, transaction, outcome, now)
            .await
    }
}

/// Clear the setup-induced queue hold of every thread attached to `workspace_id`.
async fn release_setup_held_threads(
    transaction: &mut Transaction<'_, Sqlite>,
    workspace_id: &str,
    now: i64,
) -> Result<Vec<String>, CoreError> {
    let held: Vec<String> = sqlx::query_scalar(
        "SELECT thread_id FROM proj_threads \
         WHERE workspace_id = ? AND archived_at IS NULL AND queue_held = 1",
    )
    .bind(workspace_id)
    .fetch_all(&mut **transaction)
    .await?;
    if !held.is_empty() {
        sqlx::query(
            "UPDATE proj_threads SET queue_held = 0, updated_at = ? \
             WHERE workspace_id = ? AND archived_at IS NULL AND queue_held = 1",
        )
        .bind(now)
        .bind(workspace_id)
        .execute(&mut **transaction)
        .await?;
    }
    Ok(held)
}

/// Validated inputs of one checkpoint restore.
#[derive(Clone)]
pub(super) struct CheckpointRestorePlan {
    pub(super) max_file_bytes: u64,
    pub(super) max_untracked: u64,
    pub(super) thread: Thread,
    pub(super) target_turn_id: String,
    pub(super) restore_mode: RestoreMode,
    pub(super) confirm_skipped_files: bool,
    pub(super) pre_rollback_id: Option<String>,
    pub(super) pre_rollback: Option<RestoreFilesPlan>,
    pub(super) captured_max: Option<i64>,
    pub(super) rollback_marker: String,
    pub(super) rolled_back: Vec<Turn>,
    pub(super) current_provider_turns: u64,
    pub(super) now: i64,
}

#[derive(Clone)]
pub(super) struct RestoreFilesPlan {
    project_id: String,
    thread_id: String,
    worktree_path: PathBuf,
    repository_root: PathBuf,
    commit_sha: String,
    affected: Vec<String>,
}

/// Outcome of the provider rewind attempt that belongs to a restore.
pub(super) enum ProviderRewind {
    Keep,
    Rewound,
    Cleared,
    Failed(String),
}

/// What the external phase of a restore produced.
pub(super) enum CheckpointRestoreExecution {
    Rejected(PortError),
    Confirmation(Vec<String>),
    Ready {
        snapshot: Option<CheckpointSnapshot>,
        rewind: ProviderRewind,
    },
}

/// Validated inputs of one rollback undo.
#[derive(Clone)]
pub(super) struct CheckpointUndoPlan {
    pub(super) thread: Thread,
    pub(super) pre_rollback: crate::storage::CheckpointInfo,
    pub(super) project_id: String,
    pub(super) worktree_path: String,
    pub(super) repository_root: PathBuf,
    pub(super) skipped_files: Vec<String>,
    pub(super) restored_ids: Vec<String>,
    pub(super) max_file_bytes: u64,
    pub(super) now: i64,
}

/// What the external phase of an undo produced.
pub(super) enum CheckpointUndoExecution {
    Rejected(PortError),
    Ready { delete_error: Option<String> },
}

async fn load_checkpoint_by_id(
    transaction: &mut Transaction<'_, Sqlite>,
    checkpoint_id: &str,
) -> Result<Option<crate::storage::CheckpointInfo>, CoreError> {
    let sql = format!("SELECT {CHECKPOINT_COLUMNS} FROM checkpoints WHERE checkpoint_id = ?");
    let row = sqlx::query(AssertSqlSafe(sql))
        .bind(checkpoint_id)
        .fetch_optional(&mut **transaction)
        .await?;
    row.as_ref().map(checkpoint_from_row).transpose()
}

async fn run_provider_rewind(
    providers: &Arc<dyn ProviderRegistry>,
    plan: &CheckpointRestorePlan,
) -> ProviderRewind {
    let Some(session) = plan.thread.provider_session_id.clone() else {
        return ProviderRewind::Keep;
    };
    if plan.rolled_back.is_empty() {
        return ProviderRewind::Keep;
    }
    let Some(provider) = providers.get(&plan.thread.provider) else {
        return ProviderRewind::Cleared;
    };
    if plan.current_provider_turns == 0 {
        return ProviderRewind::Keep;
    }
    match provider.rewind(&session, plan.current_provider_turns).await {
        Ok(()) => ProviderRewind::Rewound,
        Err(AdapterError::Unsupported(_)) => ProviderRewind::Cleared,
        Err(error) => {
            let _ = provider.close_session(&session).await;
            ProviderRewind::Failed(error.to_string())
        }
    }
}

async fn run_checkpoint_restore_external(
    ports: Arc<RuntimePorts>,
    providers: Arc<dyn ProviderRegistry>,
    plan: &CheckpointRestorePlan,
) -> CheckpointRestoreExecution {
    if let Some(files) = &plan.pre_rollback {
        let snapshot = match ports
            .git
            .create_checkpoint(CheckpointRequest {
                project_id: files.project_id.clone(),
                thread_id: files.thread_id.clone(),
                checkpoint_id: plan
                    .pre_rollback_id
                    .clone()
                    .expect("a file restore carries a pre-rollback id"),
                worktree_path: files.worktree_path.clone(),
                kind: CheckpointKind::PreRollback,
                max_file_bytes: plan.max_file_bytes,
                max_untracked: plan.max_untracked,
            })
            .await
        {
            Ok(snapshot) => snapshot,
            Err(error) => return CheckpointRestoreExecution::Rejected(error),
        };
        let restore = ports
            .git
            .restore_checkpoint(CheckpointRestoreRequest {
                project_id: files.project_id.clone(),
                worktree_path: files.worktree_path.clone(),
                commit_sha: files.commit_sha.clone(),
                confirm_skipped_files: plan.confirm_skipped_files,
                skipped_files: files.affected.clone(),
                max_file_bytes: plan.max_file_bytes,
            })
            .await;
        let restore = match restore {
            Ok(outcome) => outcome,
            Err(error) => {
                let _ = ports
                    .git
                    .delete_checkpoint(CheckpointDeletion {
                        project_id: files.project_id.clone(),
                        git_ref: snapshot.git_ref.clone(),
                        repository_root: files.repository_root.clone(),
                    })
                    .await;
                return CheckpointRestoreExecution::Rejected(error);
            }
        };
        if restore.requires_confirmation && !plan.confirm_skipped_files {
            let _ = ports
                .git
                .delete_checkpoint(CheckpointDeletion {
                    project_id: files.project_id.clone(),
                    git_ref: snapshot.git_ref.clone(),
                    repository_root: files.repository_root.clone(),
                })
                .await;
            return CheckpointRestoreExecution::Confirmation(restore.affected_skipped_files);
        }
        let rewind = run_provider_rewind(&providers, plan).await;
        CheckpointRestoreExecution::Ready {
            snapshot: Some(snapshot),
            rewind,
        }
    } else {
        let rewind = run_provider_rewind(&providers, plan).await;
        CheckpointRestoreExecution::Ready {
            snapshot: None,
            rewind,
        }
    }
}

async fn run_checkpoint_undo_external(
    ports: Arc<RuntimePorts>,
    providers: Arc<dyn ProviderRegistry>,
    plan: &CheckpointUndoPlan,
) -> CheckpointUndoExecution {
    if let Err(error) = ports
        .git
        .restore_checkpoint(CheckpointRestoreRequest {
            project_id: plan.project_id.clone(),
            worktree_path: PathBuf::from(&plan.worktree_path),
            commit_sha: plan.pre_rollback.commit_sha.clone(),
            confirm_skipped_files: true,
            skipped_files: plan.skipped_files.clone(),
            max_file_bytes: plan.max_file_bytes,
        })
        .await
    {
        return CheckpointUndoExecution::Rejected(error);
    }
    if let Some(session) = plan.thread.provider_session_id.clone()
        && let Some(provider) = providers.get(&plan.thread.provider)
    {
        let _ = provider.close_session(&session).await;
    }
    let delete_error = ports
        .git
        .delete_checkpoint(CheckpointDeletion {
            project_id: plan.project_id.clone(),
            git_ref: plan.pre_rollback.git_ref.clone(),
            repository_root: plan.repository_root.clone(),
        })
        .await
        .err()
        .map(|error| error.to_string());
    CheckpointUndoExecution::Ready { delete_error }
}

fn reopened_outcome(workspace_id: &str, reopened: ReopenedWorkspace) -> Result<Outcome, CoreError> {
    let mut outcome = Outcome::accepted(workspace_id);
    outcome.notices = reopened.notices;
    outcome.actions = reopened.actions;
    outcome.data = serde_json::to_value(WorkspaceReopenResult {
        workspace: reopened.workspace,
        branch_recreated: reopened.branch_recreated,
        branch_integrated: reopened.branch_integrated,
    })?;
    Ok(outcome)
}

impl Actor {
    /// Reconcile a worktree whose checkout was removed outside Braid.
    ///
    /// The caller holds the transaction and has already established that the active worktree's
    /// directory is gone. The workspace becomes `cleaned`, every thread bound to it becomes `idle`
    /// with an unheld queue, and every queued or staged turn is cancelled. The returned notices and
    /// actions must be published after the commit; no Git call runs here.
    pub(super) async fn clean_removed_workspace(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        workspace: &Workspace,
        now: i64,
    ) -> Result<RemovedWorkspaceCleanup, CoreError> {
        let (outcome, cleaned, cancelled_approval_ids) = self
            .clean_workspace_record(transaction, workspace, now)
            .await?;
        let thread_ids: Vec<String> = sqlx::query_scalar(
            "SELECT thread_id FROM proj_threads WHERE workspace_id = ? \
             ORDER BY updated_at, thread_id",
        )
        .bind(&workspace.workspace_id)
        .fetch_all(&mut **transaction)
        .await?;

        let mut cancelled_turns = Vec::new();
        let mut threads = Vec::with_capacity(thread_ids.len());
        for thread_id in &thread_ids {
            // A queued or staged turn can no longer reach a provider in a workspace that has no
            // checkout, so it becomes terminal instead of waiting in a queue that never drains.
            for turn in list_staged_or_queue(transaction, thread_id).await? {
                sqlx::query(
                    "UPDATE proj_turns SET queue_position = NULL, \
                     steer_when_ready_turn_id = NULL WHERE turn_id = ?",
                )
                .bind(&turn.turn_id)
                .execute(&mut **transaction)
                .await?;
                let cancelled = Storage::update_turn_outputs_in_tx(
                    transaction,
                    &turn.turn_id,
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
                cancelled_turns.push(cancelled);
            }
            sqlx::query(
                "UPDATE proj_threads SET status = 'idle', completed_at = ?, queue_held = 0, \
                 updated_at = ? WHERE thread_id = ?",
            )
            .bind(now)
            .bind(now)
            .bind(thread_id)
            .execute(&mut **transaction)
            .await?;
            if let Some(thread) = load_thread(transaction, thread_id).await? {
                threads.push(thread);
            }
        }

        Ok(RemovedWorkspaceCleanup {
            workspace: cleaned,
            cancelled_turns,
            threads,
            cancelled_approval_ids,
            notices: outcome.notices,
            actions: outcome.actions,
        })
    }

    /// Return a thread to its project's main workspace when a successfully completed turn removed
    /// its isolated worktree before the turn ended.
    ///
    /// The thread continues on the source branch instead of staying bound to a checkout that no
    /// longer exists. The old worktree record is cleaned and its watcher and terminals are released
    /// through the returned actions; the caller appends the returned events inside its transaction.
    pub(super) async fn return_removed_worktree_thread_to_main(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        thread_id: &str,
        now: i64,
    ) -> Result<Option<(Vec<(&'static str, ServerEvent)>, Vec<Action>)>, CoreError> {
        let Some(thread) = load_thread(transaction, thread_id).await? else {
            return Ok(None);
        };
        let Some(workspace) = load_workspace(transaction, &thread.workspace_id).await? else {
            return Ok(None);
        };
        if workspace.kind != WorkspaceKind::Worktree
            || workspace.status != WorkspaceStatus::Active
            || !checkout_is_removed(&workspace)
            || startup_checkout_parent_missing(&workspace)
        {
            return Ok(None);
        }
        let Some(main_id) = main_workspace_id(transaction, &thread.project_id).await? else {
            return Ok(None);
        };
        let Some(main) = load_workspace(transaction, &main_id).await? else {
            return Ok(None);
        };
        if !Path::new(&main.worktree_path).is_dir() {
            return Ok(None);
        }
        let thread_ids: Vec<String> =
            sqlx::query_scalar("SELECT thread_id FROM proj_threads WHERE workspace_id = ?")
                .bind(&workspace.workspace_id)
                .fetch_all(&mut **transaction)
                .await?;
        for id in &thread_ids {
            sqlx::query(
                "UPDATE proj_threads SET workspace_id = ?, updated_at = ? WHERE thread_id = ?",
            )
            .bind(&main_id)
            .bind(now)
            .bind(id)
            .execute(&mut **transaction)
            .await?;
        }
        let branch = main.branch_name.clone();
        let (outcome, cleaned, _) = self
            .clean_workspace_record(transaction, &workspace, now)
            .await?;
        let mut events: Vec<(&'static str, ServerEvent)> = Vec::new();
        for notice in outcome.notices {
            match notice.event {
                event @ ServerEvent::WorkspaceUpdated { .. } => {
                    events.push(("workspace_updated", event));
                }
                event @ ServerEvent::ActionApprovalResolved { .. } => {
                    events.push(("action_approval_resolved", event));
                }
                _ => {}
            }
        }
        events.push((
            "activity",
            ServerEvent::Activity {
                activity: Activity {
                    activity_id: uuid::Uuid::now_v7().to_string(),
                    thread_id: thread_id.to_owned(),
                    turn_id: None,
                    kind: ActivityKind::System,
                    summary: format!("Worktree removed; returned to main workspace {branch}"),
                    payload: json!({
                        "workspace_id": cleaned.workspace_id,
                        "main_workspace_id": main_id,
                        "branch": branch,
                    }),
                    created_at: now,
                },
            },
        ));
        Ok(Some((events, outcome.actions)))
    }
    /// Reconcile every active worktree whose checkout was removed outside Braid.
    ///
    /// The actor runs this after startup interruption reconciliation and before interrupted turns
    /// resume, so a resumed turn never dispatches into a workspace this pass cleaned. Each affected
    /// workspace commits in its own transaction and publishes its notices and actions afterwards.
    /// A workspace whose directory still exists is untouched, and a cleaned workspace is no longer in
    /// the active list, which makes the pass idempotent.
    pub(super) async fn reconcile_removed_workspaces(&self) -> Result<usize, CoreError> {
        let workspaces = self.storage.list_active_worktree_workspaces().await?;
        let mut reconciled = 0usize;
        for workspace in workspaces {
            if startup_checkout_parent_missing(&workspace) {
                tracing::warn!(
                    workspace_id = %workspace.workspace_id,
                    path = %workspace.worktree_path,
                    "skipping startup cleanup: checkout parent directory is unavailable"
                );
                continue;
            }
            if !checkout_is_removed(&workspace) {
                continue;
            }
            let now = crate::now_ms();
            // The repair target of each bound thread is the turn that owns its conversation. It is
            // resolved before the cleanup turns queued messages into cancelled rows, so a cancelled
            // message can never hide the newest turn that actually ran.
            let mut latest_owned_turns = Vec::new();
            for thread_id in self
                .storage
                .list_thread_ids_by_workspace(&workspace.workspace_id)
                .await?
            {
                if let Some(turn) = self
                    .storage
                    .list_turns(&thread_id)
                    .await?
                    .into_iter()
                    .rev()
                    .find(|turn| turn.status != TurnStatus::Queued)
                {
                    latest_owned_turns.push(turn.turn_id);
                }
            }
            let mut transaction = self.storage.begin_write().await?;
            let cleanup = self
                .clean_removed_workspace(&mut transaction, &workspace, now)
                .await?;
            let mut events: Vec<(&'static str, ServerEvent)> = Vec::new();
            for turn in &cleanup.cancelled_turns {
                events.push((
                    "turn_updated",
                    ServerEvent::TurnUpdated { turn: turn.clone() },
                ));
            }
            // A row persisted by a build that predates the removal code keeps its pre-dispatch
            // classification even though its provider did start before the checkout vanished.
            for turn_id in &latest_owned_turns {
                let Some(mut turn) = load_turn(&mut transaction, turn_id).await? else {
                    continue;
                };
                if turn.status != TurnStatus::Failed
                    || turn.error_code.as_deref() != Some("workspace_missing")
                    || turn.started_at.is_none()
                {
                    continue;
                }
                sqlx::query(
                    "UPDATE proj_turns SET error_code = 'workspace_removed' WHERE turn_id = ?",
                )
                .bind(&turn.turn_id)
                .execute(&mut *transaction)
                .await?;
                turn.error_code = Some("workspace_removed".to_owned());
                events.push(("turn_updated", ServerEvent::TurnUpdated { turn }));
            }
            for thread in &cleanup.threads {
                events.push((
                    "thread_updated",
                    ServerEvent::ThreadUpdated {
                        thread: thread.clone(),
                    },
                ));
                let queued_turn_ids = queued_ids(&mut transaction, &thread.thread_id).await?;
                events.push((
                    "queue_changed",
                    ServerEvent::QueueChanged {
                        thread_id: thread.thread_id.clone(),
                        queue_held: thread.queue_held,
                        queued_turn_ids,
                    },
                ));
            }
            match cleanup.threads.first() {
                Some(thread) => {
                    self.finalize(transaction, &thread.thread_id, &events, None, now)
                        .await?;
                }
                // A workspace with no thread has no stream for the events, but its own row update
                // still has to become durable before the notices are published.
                None => transaction.commit().await?,
            }
            self.publish_notices(cleanup.notices).await;
            self.execute(cleanup.actions).await;
            reconciled += 1;
        }
        Ok(reconciled)
    }
}

/// One commit subject for a finished worktree, derived from the owning thread's title.
///
/// Collapsing whitespace keeps a multiline or padded title a single subject line, and a titleless
/// worktree still gets a readable fallback.
fn finish_commit_message(title: &str) -> String {
    let subject = title.split_whitespace().collect::<Vec<_>>().join(" ");
    let subject = if subject.is_empty() {
        "finish worktree".to_owned()
    } else {
        subject
    };
    let mut message = format!("braid: {subject}");
    if message.chars().count() > 120 {
        message = message.chars().take(120).collect();
    }
    message
}
