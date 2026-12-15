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
    /// Reopen a cleaned isolated workspace or adopt the checkout an earlier attempt created.
    ///
    /// The caller owns the transaction. The checkout is restored before any turn is inserted, so a
    /// rejected reopen leaves no message, no turn and no state change. An existing active checkout
    /// is returned unchanged, which makes retries and double clicks harmless.
    pub(super) async fn reopen_workspace(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        project_id: &str,
        workspace: &Workspace,
        now: i64,
    ) -> Result<ReopenedWorkspace, ReopenFailure> {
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
                return Ok(ReopenedWorkspace {
                    workspace: workspace.clone(),
                    branch_recreated: false,
                    branch_integrated: false,
                    notices: Vec::new(),
                    actions: Vec::new(),
                });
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
        if self
            .ports
            .quick_action
            .has_running_pty(&workspace.workspace_id)
            .await?
        {
            return Err(PortError::invalid_state(
                "a workspace with a running terminal session cannot be reopened",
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

        let reopened = self
            .ports
            .git
            .reopen_worktree(WorktreeReopenRequest {
                project_id: project_id.to_owned(),
                workspace_id: workspace.workspace_id.clone(),
                repository_root: PathBuf::from(repository_root),
                worktree_path: PathBuf::from(&workspace.worktree_path),
                branch_name: workspace.branch_name.clone(),
                base_branch: workspace
                    .base_branch
                    .clone()
                    .filter(|branch| !branch.is_empty())
                    .or(Some(default_branch)),
            })
            .await?;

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

        let notices = vec![WorkspaceNotice {
            workspace_id: active.workspace_id.clone(),
            event: ServerEvent::WorkspaceUpdated {
                workspace: active.clone(),
            },
        }];
        let actions = vec![Action::WatchWorkspace {
            workspace_id: active.workspace_id.clone(),
            path: PathBuf::from(&active.worktree_path),
        }];
        Ok(ReopenedWorkspace {
            workspace: active,
            branch_recreated: reopened.branch_recreated,
            branch_integrated: reopened.branch_integrated,
            notices,
            actions,
        })
    }

    /// Restore a cleaned workspace through the explicit command.
    pub(super) async fn plan_workspace_reopen(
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
        match self
            .reopen_workspace(transaction, project_id, &workspace, now)
            .await
        {
            Ok(reopened) => {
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
            Err(ReopenFailure::Port(error)) => Ok(Outcome::rejected_with(
                workspace_id,
                error.code,
                error.message,
            )),
            Err(ReopenFailure::Core(error)) => Err(error),
        }
    }

    /// Merge an isolated worktree into a target branch after every lifecycle guard passed.
    pub(super) async fn plan_workspace_merge(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        project_id: &str,
        workspace_id: &str,
        merge_target_branch: Option<String>,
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
        if workspace.kind != WorkspaceKind::Worktree || workspace.status != WorkspaceStatus::Active
        {
            return Ok(Outcome::rejected_with(
                workspace_id,
                ErrorCode::InvalidState,
                "only an active isolated worktree can be merged",
            ));
        }
        let Some(main_workspace_id) = main_workspace_id(transaction, project_id).await? else {
            return Ok(Outcome::rejected_with(
                workspace_id,
                ErrorCode::InvalidState,
                "the project has no main workspace to validate",
            ));
        };
        if turns_busy(transaction, &[workspace_id, &main_workspace_id]).await? {
            return Ok(Outcome::rejected_with(
                workspace_id,
                ErrorCode::InvalidState,
                "a merge requires the source and main workspaces to have no active or queued turns",
            ));
        }
        let target_branch = merge_target_branch
            .or_else(|| workspace.base_branch.clone())
            .ok_or_else(|| CoreError::InvalidState("merge target branch is missing".to_owned()));
        let target_branch = match target_branch {
            Ok(branch) => branch,
            Err(_) => {
                return Ok(Outcome::rejected_with(
                    workspace_id,
                    ErrorCode::NotFound,
                    "the workspace has no base branch to merge into",
                ));
            }
        };
        if !valid_branch_name(&target_branch) {
            return Ok(Outcome::rejected_with(
                workspace_id,
                ErrorCode::ValidationFailed,
                format!("`{target_branch}` is not a valid branch name"),
            ));
        }

        let outcome = self
            .ports
            .git
            .merge_worktree(crate::ports::WorktreeMergeRequest {
                project_id: project_id.to_owned(),
                worktree_path: PathBuf::from(&workspace.worktree_path),
                merge_target_branch: target_branch.clone(),
            })
            .await;
        let merged = match outcome {
            Ok(merged) => merged,
            Err(error) => {
                if error.code != ErrorCode::WorktreeConflict {
                    return Ok(Outcome::rejected_with(
                        workspace_id,
                        error.code,
                        error.message,
                    ));
                }
                // The merge stays aborted, so the rejected attempt leaves no conflict in the
                // repository. Recording the target branch and its time on the source workspace
                // lets clients show the conflict the operator still has to resolve.
                sqlx::query(
                    "UPDATE proj_workspaces SET merge_conflict_target_branch = ?, \
                     merge_conflict_at = ? WHERE workspace_id = ?",
                )
                .bind(&target_branch)
                .bind(now)
                .bind(workspace_id)
                .execute(&mut **transaction)
                .await?;
                let mut conflicted = workspace.clone();
                conflicted.merge_conflict = Some(MergeConflict {
                    target_branch: target_branch.clone(),
                    at: now,
                });
                let mut outcome = Outcome::rejected_with(workspace_id, error.code, error.message);
                outcome.notices.push(WorkspaceNotice {
                    workspace_id: workspace_id.to_owned(),
                    event: ServerEvent::WorkspaceUpdated {
                        workspace: conflicted,
                    },
                });
                return Ok(outcome);
            }
        };
        let mut merged_workspace = workspace.clone();
        if workspace.merge_conflict.is_some() {
            sqlx::query(
                "UPDATE proj_workspaces SET merge_conflict_target_branch = NULL, \
                 merge_conflict_at = NULL, updated_at = ? WHERE workspace_id = ?",
            )
            .bind(now)
            .bind(workspace_id)
            .execute(&mut **transaction)
            .await?;
            merged_workspace.updated_at = now;
            merged_workspace.merge_conflict = None;
        }
        let result = WorkspaceMergeResult {
            workspace: merged_workspace.clone(),
            target_branch,
            merged_commit_sha: merged.merged_commit_sha,
        };
        let mut outcome = Outcome::accepted(workspace_id);
        outcome.notices.push(WorkspaceNotice {
            workspace_id: workspace_id.to_owned(),
            event: ServerEvent::WorkspaceUpdated {
                workspace: merged_workspace,
            },
        });
        outcome.data = serde_json::to_value(result)?;
        // Merging moves the branch a pull request tracks, so the transaction that records the merge
        // also refreshes the stack of the thread that owns the source checkout.
        let owner_thread: Option<String> = sqlx::query_scalar(
            "SELECT thread_id FROM proj_threads WHERE workspace_id = ? \
             ORDER BY updated_at, thread_id LIMIT 1",
        )
        .bind(workspace_id)
        .fetch_optional(&mut **transaction)
        .await?;
        if let Some(thread_id) = owner_thread {
            self.outbox
                .enqueue_in_tx(
                    transaction,
                    "sync_pr",
                    Some(&format!("thread:{thread_id}")),
                    json!({ "thread_id": thread_id }),
                    PR_SYNC_RETRIES,
                )
                .await?;
        }
        Ok(outcome)
    }

    /// Clear a recorded merge-conflict mark without touching the workspace lifecycle.
    ///
    /// The mark only says the last merge attempt was rejected, so dismissing it is idempotent: a
    /// workspace with no mark is returned unchanged and still answers as accepted.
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
    ///
    /// Every guard that can fail without touching disk runs before the Git port commits anything,
    /// and the cleanup bookkeeping is shared with `workspace_clean`. A commit that merges cleanly
    /// is followed by an unforced removal because the source tree is clean by then.
    pub(super) async fn plan_workspace_finish(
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
        if workspace.kind != WorkspaceKind::Worktree || workspace.status != WorkspaceStatus::Active
        {
            return Ok(Outcome::rejected_with(
                workspace_id,
                ErrorCode::InvalidState,
                "only an active isolated worktree can be finished",
            ));
        }
        let Some(main_workspace_id) = main_workspace_id(transaction, project_id).await? else {
            return Ok(Outcome::rejected_with(
                workspace_id,
                ErrorCode::InvalidState,
                "the project has no main workspace to validate",
            ));
        };
        if turns_busy(transaction, &[workspace_id, &main_workspace_id]).await? {
            return Ok(Outcome::rejected_with(
                workspace_id,
                ErrorCode::InvalidState,
                "a finish requires the source and main workspaces to have no active or queued turns",
            ));
        }
        // Checking the terminal before the commit keeps a merge from landing and then failing to
        // remove the checkout it came from.
        match self.ports.quick_action.has_running_pty(workspace_id).await {
            Ok(true) => {
                return Ok(Outcome::rejected_with(
                    workspace_id,
                    ErrorCode::InvalidState,
                    "a workspace with a running terminal session cannot be finished",
                ));
            }
            Ok(false) => {}
            Err(error) => {
                return Ok(Outcome::rejected_with(
                    workspace_id,
                    error.code,
                    error.message,
                ));
            }
        }
        let Some(target_branch) = workspace.base_branch.clone() else {
            return Ok(Outcome::rejected_with(
                workspace_id,
                ErrorCode::NotFound,
                "the workspace has no base branch to merge into",
            ));
        };
        if !valid_branch_name(&target_branch) {
            return Ok(Outcome::rejected_with(
                workspace_id,
                ErrorCode::ValidationFailed,
                format!("`{target_branch}` is not a valid branch name"),
            ));
        }
        // A checkout removed outside Braid cannot be committed, merged or removed again. The
        // removal is the terminal state, so the record is reconciled and no Git call runs.
        if checkout_is_removed(&workspace) {
            let cleanup = self
                .clean_removed_workspace(transaction, &workspace, now)
                .await?;
            let mut outcome = Outcome::accepted(workspace_id);
            // A workspace command has no thread stream of its own, so every thread-scoped update
            // travels as a workspace notice and reaches the threads that actually live here.
            for turn in &cleanup.cancelled_turns {
                outcome.notices.push(WorkspaceNotice {
                    workspace_id: workspace_id.to_owned(),
                    event: ServerEvent::TurnUpdated { turn: turn.clone() },
                });
            }
            for thread in &cleanup.threads {
                outcome.notices.push(WorkspaceNotice {
                    workspace_id: workspace_id.to_owned(),
                    event: ServerEvent::ThreadUpdated {
                        thread: thread.clone(),
                    },
                });
                let queued_turn_ids = queued_ids(transaction, &thread.thread_id).await?;
                outcome.notices.push(WorkspaceNotice {
                    workspace_id: workspace_id.to_owned(),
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
                target_branch,
                committed: false,
                commit_sha: None,
                merged_commit_sha: String::new(),
                cancelled_approval_ids: cleanup.cancelled_approval_ids,
            })?;
            return Ok(outcome);
        }
        let title: Option<String> = sqlx::query_scalar(
            "SELECT title FROM proj_threads WHERE workspace_id = ? \
             ORDER BY updated_at, thread_id LIMIT 1",
        )
        .bind(workspace_id)
        .fetch_optional(&mut **transaction)
        .await?;
        let message = finish_commit_message(title.as_deref().unwrap_or_default());

        let finished = match self
            .ports
            .git
            .finish_worktree(crate::ports::WorktreeFinishRequest {
                project_id: project_id.to_owned(),
                worktree_path: PathBuf::from(&workspace.worktree_path),
                merge_target_branch: target_branch.clone(),
                message,
            })
            .await
        {
            Ok(finished) => finished,
            Err(error) => {
                if error.code != ErrorCode::WorktreeConflict {
                    return Ok(Outcome::rejected_with(
                        workspace_id,
                        error.code,
                        error.message,
                    ));
                }
                // Finishing commits and then merges, and the conflicting merge stays aborted, so
                // the commit and the checkout survive. The rejected attempt is recorded on the
                // still-active workspace exactly like a rejected standalone merge.
                sqlx::query(
                    "UPDATE proj_workspaces SET merge_conflict_target_branch = ?, \
                     merge_conflict_at = ? WHERE workspace_id = ?",
                )
                .bind(&target_branch)
                .bind(now)
                .bind(workspace_id)
                .execute(&mut **transaction)
                .await?;
                let mut conflicted = workspace.clone();
                conflicted.merge_conflict = Some(MergeConflict {
                    target_branch: target_branch.clone(),
                    at: now,
                });
                let mut outcome = Outcome::rejected_with(workspace_id, error.code, error.message);
                outcome.notices.push(WorkspaceNotice {
                    workspace_id: workspace_id.to_owned(),
                    event: ServerEvent::WorkspaceUpdated {
                        workspace: conflicted,
                    },
                });
                return Ok(outcome);
            }
        };

        if let Err(error) = self
            .ports
            .git
            .remove_worktree(project_id, Path::new(&workspace.worktree_path), false)
            .await
        {
            return Ok(Outcome::rejected_with(
                workspace_id,
                error.code,
                error.message,
            ));
        }

        let (mut outcome, cleaned, cancelled_approval_ids) = self
            .clean_workspace_record(transaction, &workspace, now)
            .await?;
        // Finishing moves the branch a pull request tracks, so the transaction that records the
        // merge also refreshes the stack of the thread that owns the source checkout.
        let owner_thread: Option<String> = sqlx::query_scalar(
            "SELECT thread_id FROM proj_threads WHERE workspace_id = ? \
             ORDER BY updated_at, thread_id LIMIT 1",
        )
        .bind(workspace_id)
        .fetch_optional(&mut **transaction)
        .await?;
        if let Some(thread_id) = owner_thread {
            self.outbox
                .enqueue_in_tx(
                    transaction,
                    "sync_pr",
                    Some(&format!("thread:{thread_id}")),
                    json!({ "thread_id": thread_id }),
                    PR_SYNC_RETRIES,
                )
                .await?;
        }
        outcome.data = serde_json::to_value(WorkspaceFinishResult {
            workspace: cleaned,
            target_branch,
            committed: finished.commit_sha.is_some(),
            commit_sha: finished.commit_sha,
            merged_commit_sha: finished.merged_commit_sha,
            cancelled_approval_ids,
        })?;
        Ok(outcome)
    }
    /// Release an isolated worktree after it has no live work.
    pub(super) async fn plan_workspace_clean(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        project_id: &str,
        workspace_id: &str,
        force: bool,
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
        if workspace.kind != WorkspaceKind::Worktree || workspace.status != WorkspaceStatus::Active
        {
            return Ok(Outcome::rejected_with(
                workspace_id,
                ErrorCode::InvalidState,
                "only an active isolated worktree can be cleaned",
            ));
        }
        if turns_busy(transaction, &[workspace_id]).await? {
            return Ok(Outcome::rejected_with(
                workspace_id,
                ErrorCode::InvalidState,
                "a workspace with active or queued turns cannot be cleaned",
            ));
        }
        match self.ports.quick_action.has_running_pty(workspace_id).await {
            Ok(true) => {
                return Ok(Outcome::rejected_with(
                    workspace_id,
                    ErrorCode::InvalidState,
                    "a workspace with a running terminal session cannot be cleaned",
                ));
            }
            Ok(false) => {}
            Err(error) => {
                return Ok(Outcome::rejected_with(
                    workspace_id,
                    error.code,
                    error.message,
                ));
            }
        }

        if let Err(error) = self
            .ports
            .git
            .remove_worktree(project_id, Path::new(&workspace.worktree_path), force)
            .await
        {
            return Ok(Outcome::rejected_with(
                workspace_id,
                error.code,
                error.message,
            ));
        }

        let (mut outcome, cleaned, cancelled_approval_ids) = self
            .clean_workspace_record(transaction, &workspace, now)
            .await?;
        outcome.data = serde_json::to_value(WorkspaceCleanResult {
            workspace: cleaned,
            cancelled_approval_ids,
        })?;
        Ok(outcome)
    }

    /// Mark a worktree cleaned, cancel its pending approvals and emit the cleanup actions.
    ///
    /// The caller has already removed the checkout (or merged it away) and holds the transaction.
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
                    now,
                )
                .await?;
                cancelled_turns.push(cancelled);
            }
            sqlx::query(
                "UPDATE proj_threads SET status = 'idle', queue_held = 0, updated_at = ? \
                 WHERE thread_id = ?",
            )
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
            let mut transaction = self.storage.write_pool().begin().await?;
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
    /// Guard a restore, align the worktree and soft-roll back the conversation.
    ///
    /// Every pre-flight check runs before the first disk, database or provider mutation, and an
    /// unconfirmed request returns the affected skipped paths with no side effect at all. A file
    /// restore first captures a hidden `pre_rollback` snapshot so the operation stays undoable even
    /// after the worktree has moved on.
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn plan_checkpoint_restore(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        thread_id: &str,
        target_turn_id: &str,
        restore_mode: RestoreMode,
        checkpoint_id: Option<String>,
        confirm_skipped_files: bool,
        now: i64,
    ) -> Result<Outcome, CoreError> {
        let Some(mut thread) = load_thread(transaction, thread_id).await? else {
            return Ok(Outcome::rejected_with(
                thread_id,
                ErrorCode::NotFound,
                format!("thread `{thread_id}` does not exist"),
            ));
        };
        let Some(target) = load_turn(transaction, target_turn_id).await? else {
            return Ok(Outcome::rejected_with(
                thread_id,
                ErrorCode::NotFound,
                format!("turn `{target_turn_id}` does not exist"),
            ));
        };
        if target.thread_id != thread_id {
            return Ok(Outcome::rejected_with(
                thread_id,
                ErrorCode::NotFound,
                format!("turn `{target_turn_id}` does not belong to thread `{thread_id}`"),
            ));
        }
        if !is_terminal(target.status) || target.rolled_back_at.is_some() {
            return Ok(Outcome::rejected_with(
                thread_id,
                ErrorCode::InvalidState,
                "only a terminal turn that was not rolled back can be restored",
            ));
        }

        let mut pre_rollback_checkpoint_id = None;
        let mut rollback_marker = uuid::Uuid::now_v7().to_string();
        if restore_mode == RestoreMode::FilesAndConversation {
            // A named checkpoint is validated before the workspace guard so a caller naming an
            // absent or foreign snapshot gets that exact classification; the implicit baseline is
            // resolved only after the workspace is known to permit file restoration.
            let explicit = match checkpoint_id.as_deref() {
                Some(id) => {
                    let Some(row) = self.storage.get_checkpoint(id).await? else {
                        return Ok(Outcome::rejected_with(
                            thread_id,
                            ErrorCode::NotFound,
                            format!("checkpoint `{id}` does not exist"),
                        ));
                    };
                    if row.thread_id != thread_id
                        || row.turn_id != target_turn_id
                        || row.kind != CheckpointKind::Turn
                        || target.checkpoint_id.as_deref() != Some(id)
                    {
                        return Ok(Outcome::rejected_with(
                            thread_id,
                            ErrorCode::ValidationFailed,
                            "the named checkpoint is not the target turn's own baseline",
                        ));
                    }
                    Some(row)
                }
                None => None,
            };
            let Some(workspace) = load_workspace(transaction, &thread.workspace_id).await? else {
                return Ok(Outcome::rejected_with(
                    thread_id,
                    ErrorCode::RestoreBlocked,
                    "file restoration requires an active isolated worktree",
                ));
            };
            if workspace.kind != WorkspaceKind::Worktree
                || workspace.status != WorkspaceStatus::Active
                || thread_count_for_workspace(transaction, &workspace.workspace_id).await? != 1
            {
                return Ok(Outcome::rejected_with(
                    thread_id,
                    ErrorCode::RestoreBlocked,
                    "file restoration requires an active, exclusively owned worktree",
                ));
            }

            if thread_has_active_turns(transaction, thread_id).await? {
                return Ok(Outcome::rejected_with(
                    thread_id,
                    ErrorCode::InvalidState,
                    "a thread with an active or queued turn cannot be rolled back",
                ));
            }

            let resolved = match explicit {
                Some(row) => row,
                None => {
                    let Some(id) = target.checkpoint_id.as_deref() else {
                        return Ok(Outcome::rejected_with(
                            thread_id,
                            ErrorCode::NotFound,
                            format!("turn `{target_turn_id}` has no checkpoint to restore"),
                        ));
                    };
                    let Some(row) = self.storage.get_checkpoint(id).await? else {
                        return Ok(Outcome::rejected_with(
                            thread_id,
                            ErrorCode::NotFound,
                            format!("checkpoint `{id}` does not exist"),
                        ));
                    };
                    if row.kind != CheckpointKind::Turn {
                        return Ok(Outcome::rejected_with(
                            thread_id,
                            ErrorCode::ValidationFailed,
                            "a hidden pre-rollback checkpoint cannot be restored directly",
                        ));
                    }
                    row
                }
            };

            let affected =
                skipped_paths_for_restore(transaction, thread_id, target.ordinal).await?;
            if !confirm_skipped_files && !affected.is_empty() {
                return confirmation_outcome(thread_id, affected);
            }

            let pre_id = uuid::Uuid::now_v7().to_string();
            let repository_root = project_root(transaction, &thread.project_id).await?;
            let snapshot = match self
                .ports
                .git
                .create_checkpoint(CheckpointRequest {
                    project_id: thread.project_id.clone(),
                    thread_id: thread_id.to_owned(),
                    checkpoint_id: pre_id.clone(),
                    worktree_path: workspace.worktree_path.clone().into(),
                    kind: CheckpointKind::PreRollback,
                    max_file_bytes: self.checkpoint_max_file_bytes,
                    max_untracked: self.checkpoint_max_untracked,
                })
                .await
            {
                Ok(snapshot) => snapshot,
                Err(error) => return Ok(port_rejection(thread_id, error)),
            };
            let restore = self
                .ports
                .git
                .restore_checkpoint(CheckpointRestoreRequest {
                    project_id: thread.project_id.clone(),
                    worktree_path: workspace.worktree_path.clone().into(),
                    commit_sha: resolved.commit_sha.clone(),
                    confirm_skipped_files,
                    skipped_files: affected.clone(),
                    max_file_bytes: self.checkpoint_max_file_bytes,
                })
                .await;
            let restore = match restore {
                Ok(outcome) => outcome,
                Err(error) => {
                    let _ = self
                        .ports
                        .git
                        .delete_checkpoint(CheckpointDeletion {
                            project_id: thread.project_id.clone(),
                            git_ref: snapshot.git_ref.clone(),
                            repository_root: repository_root.clone(),
                        })
                        .await;
                    return Ok(port_rejection(thread_id, error));
                }
            };
            if restore.requires_confirmation && !confirm_skipped_files {
                let _ = self
                    .ports
                    .git
                    .delete_checkpoint(CheckpointDeletion {
                        project_id: thread.project_id.clone(),
                        git_ref: snapshot.git_ref.clone(),
                        repository_root,
                    })
                    .await;
                return confirmation_outcome(thread_id, restore.affected_skipped_files);
            }

            let captured_max = max_turn_ordinal(transaction, thread_id).await?;
            sqlx::query(
                "INSERT INTO checkpoints \
                 (checkpoint_id, thread_id, turn_id, kind, git_ref, commit_sha, \
                  skipped_files_json, created_at, captured_max_turn_ordinal) \
                 VALUES (?, ?, ?, 'pre_rollback', ?, ?, ?, ?, ?)",
            )
            .bind(&pre_id)
            .bind(thread_id)
            .bind(target_turn_id)
            .bind(&snapshot.git_ref)
            .bind(&snapshot.commit_sha)
            .bind(serde_json::to_string(&snapshot.skipped_files)?)
            .bind(now)
            .bind(captured_max)
            .execute(&mut **transaction)
            .await?;
            pre_rollback_checkpoint_id = Some(pre_id.clone());
            rollback_marker = pre_id;
        } else {
            // A workspace that can no longer dispatch turns freezes its queue, so a conversation
            // rollback there cannot race a turn that is about to start; an active workspace still
            // rejects an active or queued turn outright.
            let active_workspace = load_workspace(transaction, &thread.workspace_id)
                .await?
                .is_some_and(|workspace| workspace.status == WorkspaceStatus::Active);
            if active_workspace && thread_has_active_turns(transaction, thread_id).await? {
                return Ok(Outcome::rejected_with(
                    thread_id,
                    ErrorCode::InvalidState,
                    "a thread with an active or queued turn cannot be rolled back",
                ));
            }
            if checkpoint_id.is_some() {
                return Ok(Outcome::rejected_with(
                    thread_id,
                    ErrorCode::ValidationFailed,
                    "a conversation-only restore may not name a checkpoint",
                ));
            }
        }

        let turns = list_turns(transaction, thread_id).await?;
        let mut rolled_back = Vec::new();
        for mut turn in turns {
            if turn.ordinal <= target.ordinal
                || turn.rolled_back_at.is_some()
                || !is_terminal(turn.status)
            {
                continue;
            }
            sqlx::query(
                "UPDATE proj_turns SET rolled_back_at = ?, rolled_back_by_checkpoint_id = ? \
                 WHERE turn_id = ?",
            )
            .bind(now)
            .bind(&rollback_marker)
            .bind(&turn.turn_id)
            .execute(&mut **transaction)
            .await?;
            turn.rolled_back_at = Some(now);
            turn.rolled_back_by_checkpoint_id = Some(rollback_marker.clone());
            rolled_back.push(turn);
        }
        let rolled_back_turn_ids: Vec<String> = rolled_back
            .iter()
            .map(|turn| turn.turn_id.clone())
            .collect();

        // A provider switch leaves the session holding only the turns it ran, so a rollback
        // rewinds the newly rolled-back terminal turns of the current provider alone.
        let current_provider_turns = rolled_back
            .iter()
            .filter(|turn| turn.provider == thread.provider)
            .count() as u64;

        let had_session = thread.provider_session_id.is_some();
        let mut warning = None;
        if let Some(session) = thread.provider_session_id.clone()
            && !rolled_back_turn_ids.is_empty()
        {
            match self.providers.get(&thread.provider) {
                Some(provider) => {
                    if current_provider_turns > 0 {
                        match provider.rewind(&session, current_provider_turns).await {
                            Ok(()) => {}
                            Err(AdapterError::Unsupported(_)) => {
                                clear_provider_session(transaction, thread_id, now).await?;
                                thread.provider_session_id = None;
                            }
                            Err(error) => {
                                let _ = provider.close_session(&session).await;
                                clear_provider_session(transaction, thread_id, now).await?;
                                thread.provider_session_id = None;
                                warning = Some(Activity {
                                    activity_id: uuid::Uuid::now_v7().to_string(),
                                    thread_id: thread_id.to_owned(),
                                    turn_id: None,
                                    kind: ActivityKind::System,
                                    summary:
                                        "rewinding the provider session failed; the session was reset"
                                            .to_owned(),
                                    payload: json!({
                                        "provider": thread.provider,
                                        "error": error.to_string(),
                                    }),
                                    created_at: now,
                                });
                            }
                        }
                    }
                }
                None => {
                    clear_provider_session(transaction, thread_id, now).await?;
                    thread.provider_session_id = None;
                }
            }
        }

        let mut events: Vec<(&'static str, ServerEvent)> = vec![(
            "checkpoint_restored",
            ServerEvent::CheckpointRestored {
                thread_id: thread_id.to_owned(),
                restore_mode,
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
        if had_session && thread.provider_session_id.is_none() {
            thread.updated_at = now;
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

        let mut outcome = Outcome::accepted(thread_id);
        outcome.events = events;
        outcome.data = serde_json::to_value(CheckpointRestoreResult {
            confirmation_required: false,
            affected_skipped_files: Vec::new(),
            pre_rollback_checkpoint_id,
            rolled_back_turn_ids,
        })?;
        Ok(outcome)
    }
    /// Undo the latest file rollback of a thread, restoring its hidden baseline.
    pub(super) async fn plan_checkpoint_undo(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        thread_id: &str,
        now: i64,
    ) -> Result<Outcome, CoreError> {
        let Some(mut thread) = load_thread(transaction, thread_id).await? else {
            return Ok(Outcome::rejected_with(
                thread_id,
                ErrorCode::NotFound,
                format!("thread `{thread_id}` does not exist"),
            ));
        };
        if thread_has_active_turns(transaction, thread_id).await? {
            return Ok(Outcome::rejected_with(
                thread_id,
                ErrorCode::InvalidState,
                "a thread with an active or queued turn cannot be rolled back",
            ));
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
            return Ok(Outcome::rejected_with(
                thread_id,
                ErrorCode::InvalidState,
                "the thread has no rollback to undo",
            ));
        };
        let Some(anchor) = load_turn(transaction, &pre_rollback.turn_id).await? else {
            return Ok(Outcome::rejected_with(
                thread_id,
                ErrorCode::InvalidState,
                "the rollback anchor turn no longer exists",
            ));
        };
        if anchor.rolled_back_at.is_some() {
            return Ok(Outcome::rejected_with(
                thread_id,
                ErrorCode::InvalidState,
                "the rollback anchor has already been rolled back",
            ));
        }
        let captured_max = pre_rollback
            .captured_max_turn_ordinal
            .unwrap_or(anchor.ordinal);
        let turns = list_turns(transaction, thread_id).await?;
        if turns.iter().any(|turn| {
            turn.ordinal > captured_max
                || (turn.ordinal > anchor.ordinal && turn.rolled_back_at.is_none())
        }) {
            return Ok(Outcome::rejected_with(
                thread_id,
                ErrorCode::InvalidState,
                "the conversation moved past the rollback and cannot be undone",
            ));
        }

        let Some(workspace) = load_workspace(transaction, &thread.workspace_id).await? else {
            return Ok(Outcome::rejected_with(
                thread_id,
                ErrorCode::RestoreBlocked,
                "undoing a file rollback requires an active isolated worktree",
            ));
        };
        if workspace.kind != WorkspaceKind::Worktree
            || workspace.status != WorkspaceStatus::Active
            || thread_count_for_workspace(transaction, &workspace.workspace_id).await? != 1
        {
            return Ok(Outcome::rejected_with(
                thread_id,
                ErrorCode::RestoreBlocked,
                "undoing a file rollback requires an active, exclusively owned worktree",
            ));
        }

        let repository_root = project_root(transaction, &thread.project_id).await?;
        let pre_rollback_skipped: Vec<String> =
            serde_json::from_str(&pre_rollback.skipped_files_json).unwrap_or_default();
        if let Err(error) = self
            .ports
            .git
            .restore_checkpoint(CheckpointRestoreRequest {
                project_id: thread.project_id.clone(),
                worktree_path: workspace.worktree_path.clone().into(),
                commit_sha: pre_rollback.commit_sha.clone(),
                confirm_skipped_files: true,
                skipped_files: pre_rollback_skipped,
                max_file_bytes: self.checkpoint_max_file_bytes,
            })
            .await
        {
            return Ok(port_rejection(thread_id, error));
        }

        let restored_ids: Vec<String> = sqlx::query_scalar(
            "SELECT turn_id FROM proj_turns WHERE thread_id = ? AND rolled_back_by_checkpoint_id = ? \
             ORDER BY ordinal",
        )
        .bind(thread_id)
        .bind(&pre_rollback.checkpoint_id)
        .fetch_all(&mut **transaction)
        .await?;
        sqlx::query(
            "UPDATE proj_turns SET rolled_back_at = NULL, rolled_back_by_checkpoint_id = NULL \
             WHERE thread_id = ? AND rolled_back_by_checkpoint_id = ?",
        )
        .bind(thread_id)
        .bind(&pre_rollback.checkpoint_id)
        .execute(&mut **transaction)
        .await?;
        if let Some(session) = thread.provider_session_id.clone() {
            if let Some(provider) = self.providers.get(&thread.provider) {
                let _ = provider.close_session(&session).await;
            }
            clear_provider_session(transaction, thread_id, now).await?;
            thread.provider_session_id = None;
        }
        thread.updated_at = now;

        let mut events: Vec<(&'static str, ServerEvent)> = vec![(
            "checkpoint_restored",
            ServerEvent::CheckpointRestored {
                thread_id: thread_id.to_owned(),
                restore_mode: RestoreMode::FilesAndConversation,
                rolled_back_turn_ids: Vec::new(),
                restored_turn_ids: restored_ids.clone(),
            },
        )];
        // The conversation and file state are already restored, so the consumed reference is a
        // best-effort cleanup: a Git failure surfaces as a warning instead of rejecting a result
        // whose effects are committed.
        if let Err(error) = self
            .ports
            .git
            .delete_checkpoint(CheckpointDeletion {
                project_id: thread.project_id.clone(),
                git_ref: pre_rollback.git_ref.clone(),
                repository_root,
            })
            .await
        {
            events.push((
                "activity",
                ServerEvent::Activity {
                    activity: Activity {
                        activity_id: uuid::Uuid::now_v7().to_string(),
                        thread_id: thread_id.to_owned(),
                        turn_id: None,
                        kind: ActivityKind::System,
                        summary: "the restored checkpoint reference could not be deleted"
                            .to_owned(),
                        payload: json!({
                            "checkpoint_id": pre_rollback.checkpoint_id,
                            "error": error.to_string(),
                        }),
                        created_at: now,
                    },
                },
            ));
        }
        sqlx::query("UPDATE proj_turns SET checkpoint_id = NULL WHERE checkpoint_id = ?")
            .bind(&pre_rollback.checkpoint_id)
            .execute(&mut **transaction)
            .await?;
        sqlx::query("DELETE FROM checkpoints WHERE checkpoint_id = ?")
            .bind(&pre_rollback.checkpoint_id)
            .execute(&mut **transaction)
            .await?;

        let mut restored_turns = Vec::new();
        for turn_id in &restored_ids {
            if let Some(turn) = load_turn(transaction, turn_id).await? {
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

        let mut outcome = Outcome::accepted(thread_id);
        outcome.events = events;
        outcome.data = serde_json::to_value(CheckpointUndoResult {
            thread_id: thread_id.to_owned(),
            restored_pre_rollback_checkpoint_id: pre_rollback.checkpoint_id,
            restored_turn_ids: restored_ids,
        })?;
        Ok(outcome)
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
