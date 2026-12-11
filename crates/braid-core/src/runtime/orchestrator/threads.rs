use super::*;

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
    /// Stamp a thread archived and commit its refreshed projection.
    ///
    /// A thread with a queued, preparing, running or approval-waiting turn is rejected without any
    /// mutation: archiving a live conversation would hide it from the listings that drive it.
    pub(super) async fn plan_thread_archive(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        thread_id: &str,
        now: i64,
    ) -> Result<Outcome, CoreError> {
        let Some(mut thread) = load_thread(transaction, thread_id).await? else {
            return Ok(thread_not_found(thread_id));
        };
        if thread_has_active_turns(transaction, thread_id).await? {
            return Ok(thread_lifecycle_busy(thread_id, "archived"));
        }
        sqlx::query("UPDATE proj_threads SET archived_at = ?, updated_at = ? WHERE thread_id = ?")
            .bind(now)
            .bind(now)
            .bind(thread_id)
            .execute(&mut **transaction)
            .await?;
        thread.archived_at = Some(now);
        thread.updated_at = now;
        let mut outcome = Outcome::accepted(thread_id);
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
    /// Stamp a thread's snooze wake time and commit its refreshed projection.
    ///
    /// The wake time must be strictly in the future and no more than ten years ahead, validated
    /// against the command's receipt time so a request the picker produced earlier cannot land in
    /// the past. An archived thread is rejected like the pin command, without any mutation.
    pub(super) async fn plan_thread_snooze(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        thread_id: &str,
        snoozed_until: i64,
        now: i64,
    ) -> Result<Outcome, CoreError> {
        if snoozed_until <= now || snoozed_until > now.saturating_add(MAX_SNOOZE_AHEAD_MS) {
            return Ok(Outcome::rejected_with(
                thread_id,
                ErrorCode::InvalidState,
                "a snooze must end strictly in the future and no more than ten years ahead",
            ));
        }
        let Some(mut thread) = load_thread(transaction, thread_id).await? else {
            return Ok(thread_not_found(thread_id));
        };
        if thread.archived_at.is_some() {
            return Ok(thread_arrangement_archived(thread_id, "snoozed"));
        }
        sqlx::query(
            "UPDATE proj_threads SET snoozed_until = ?, updated_at = ? WHERE thread_id = ?",
        )
        .bind(snoozed_until)
        .bind(now)
        .bind(thread_id)
        .execute(&mut **transaction)
        .await?;
        thread.snoozed_until = Some(snoozed_until);
        thread.updated_at = now;
        arrangement_accepted(thread)
    }
    /// Clear a thread's snooze wake time and commit its refreshed projection.
    pub(super) async fn plan_thread_wake(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        thread_id: &str,
        now: i64,
    ) -> Result<Outcome, CoreError> {
        let Some(mut thread) = load_thread(transaction, thread_id).await? else {
            return Ok(thread_not_found(thread_id));
        };
        sqlx::query(
            "UPDATE proj_threads SET snoozed_until = NULL, updated_at = ? WHERE thread_id = ?",
        )
        .bind(now)
        .bind(thread_id)
        .execute(&mut **transaction)
        .await?;
        thread.snoozed_until = None;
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
        if load_thread(transaction, thread_id).await?.is_none() {
            return Ok(thread_not_found(thread_id));
        }
        if thread_has_active_turns(transaction, thread_id).await? {
            return Ok(thread_lifecycle_busy(thread_id, "deleted"));
        }
        for statement in [
            "DELETE FROM proj_approvals WHERE thread_id = ?",
            "DELETE FROM proj_turns WHERE thread_id = ?",
            "DELETE FROM checkpoints WHERE thread_id = ?",
            "DELETE FROM proj_pull_requests WHERE thread_id = ?",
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
        let mut outcome = Outcome::accepted(thread_id);
        outcome.events.push((
            "thread_deleted",
            ServerEvent::ThreadDeleted {
                thread_id: thread_id.to_owned(),
            },
        ));
        outcome.data = json!({ "thread_id": thread_id });
        Ok(outcome)
    }
    /// Close the provider session of a thread that is about to be deleted.
    ///
    /// Best-effort: the delete transaction decides whether the command is accepted, so a failure or
    /// a busy thread here must not become a command error. A thread with an active or queued turn is
    /// skipped so its delete rejection leaves a usable session behind.
    pub(super) async fn close_thread_session_for_delete(&self, thread_id: &str) {
        let Ok(Some(thread)) = self.storage.get_thread(thread_id).await else {
            return;
        };
        let Some(session_id) = thread.provider_session_id.clone() else {
            return;
        };
        let busy = sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM proj_turns WHERE thread_id = ? \
             AND status IN ('preparing', 'running', 'waiting_approval', 'queued')",
        )
        .bind(thread_id)
        .fetch_one(self.storage.read_pool())
        .await;
        if !matches!(busy, Ok(0)) {
            return;
        }
        match self.providers.get(&thread.provider) {
            Some(adapter) => {
                if let Err(error) = adapter.close_session(&session_id).await {
                    tracing::warn!(
                        provider = %thread.provider,
                        %session_id,
                        %error,
                        "closing the deleted thread's provider session failed"
                    );
                }
            }
            None => tracing::warn!(
                provider = %thread.provider,
                %session_id,
                "no adapter registered to close the deleted thread's provider session"
            ),
        }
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
        let mut transaction = self.storage.write_pool().begin().await?;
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
    pub(super) async fn plan_thread_create(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        params: ThreadCreateParams,
        now: i64,
    ) -> Result<Outcome, CoreError> {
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
        let main_workspace = main_workspace_id(transaction, &params.project_id)
            .await?
            .ok_or_else(|| CoreError::InvalidState("project has no main workspace".to_owned()))?;

        // A project whose root directory is not present cannot host a worktree; an explicit
        // worktree request then fails closed instead of silently creating the thread on `main`.
        let root_usable = Path::new(&project_root).is_dir();
        let requested = params.workspace_mode.unwrap_or(WorkspaceMode::Auto);
        let requested_worktree = match requested {
            WorkspaceMode::Main => false,
            WorkspaceMode::Worktree => {
                if !root_usable {
                    return Ok(Outcome::rejected_with(
                        "",
                        ErrorCode::GitUnavailable,
                        format!(
                            "project `{}` is not a repository this host can isolate",
                            params.project_id
                        ),
                    ));
                }
                true
            }
            WorkspaceMode::Auto | WorkspaceMode::Unknown => root_usable && auto_worktree != 0,
        };
        // The hidden space always binds its single main workspace: its root is a shared scratch
        // directory, so an explicit worktree request never forks or fails a checkout there.
        let use_worktree = requested_worktree && hidden == 0;

        let thread_id = uuid::Uuid::now_v7().to_string();
        // A provider title or a locally derived reply title replaces this placeholder; until one
        // exists the thread keeps the literal placeholder instead of the user's first prompt.
        let title = if params.title.trim().is_empty() {
            super::NEW_THREAD_TITLE.to_owned()
        } else {
            params.title.clone()
        };
        let mut created_workspace: Option<Workspace> = None;
        let workspace_id = if use_worktree {
            let workspace_id = uuid::Uuid::now_v7().to_string();
            let checkout = match self
                .ports
                .git
                .create_worktree(WorktreeRequest {
                    project_id: params.project_id.clone(),
                    repository_root: PathBuf::from(&project_root),
                    base_branch: default_branch.clone(),
                    thread_id: thread_id.clone(),
                    branch_prefix: params.title.clone(),
                    workspace_id: workspace_id.clone(),
                })
                .await
            {
                Ok(checkout) => checkout,
                Err(error) => {
                    return Ok(Outcome::rejected_with("", error.code, error.message));
                }
            };
            let workspace = Workspace {
                workspace_id,
                project_id: params.project_id.clone(),
                kind: WorkspaceKind::Worktree,
                status: WorkspaceStatus::Active,
                branch_name: checkout.branch_name,
                worktree_path: checkout.worktree_path.to_string_lossy().to_string(),
                created_at: now,
                updated_at: now,
                base_branch: Some(default_branch.clone()),
            };
            sqlx::query(
                "INSERT INTO proj_workspaces \
                 (workspace_id, project_id, kind, status, branch_name, worktree_path, \
                  created_at, updated_at, base_branch) \
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
            )
            .bind(&workspace.workspace_id)
            .bind(&workspace.project_id)
            .bind(workspace.kind.as_str())
            .bind(workspace.status.as_str())
            .bind(&workspace.branch_name)
            .bind(&workspace.worktree_path)
            .bind(workspace.created_at)
            .bind(workspace.updated_at)
            .bind(&workspace.base_branch)
            .execute(&mut **transaction)
            .await?;
            created_workspace = Some(workspace.clone());
            workspace.workspace_id
        } else {
            main_workspace
        };

        let thread = Thread {
            thread_id,
            project_id: params.project_id,
            workspace_id,
            title,
            status: ThreadStatus::Idle,
            provider: params.provider,
            provider_session_id: None,
            model: params.model,
            reasoning_effort: params.reasoning_effort,
            permission_mode: params.permission_mode,
            interaction_mode: params.interaction_mode,
            queue_held: false,
            last_event_seq: 0,
            updated_at: now,
            archived_at: None,
            pinned_at: None,
            snoozed_until: None,
            forked_from_thread_id: None,
        };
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

        // Setup actions belong to the isolated checkout that was just created; a thread created on
        // `main` or attached to an existing worktree never re-triggers them.
        if let Some(workspace) = &created_workspace {
            self.apply_setup_actions(
                transaction,
                &thread,
                workspace,
                &project_root,
                &mut outcome,
                now,
            )
            .await?;
            // A fresh checkout starts with no pull request stack of its own, so the first read is
            // scheduled with the checkout instead of waiting for the first completed turn.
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
        Ok(outcome)
    }
    /// Move an unstarted thread into a fresh isolated worktree in place.
    ///
    /// A worktree chosen for a conversation that has not started belongs to that conversation, so
    /// the thread keeps its id, draft and provider posture instead of leaving an empty row behind.
    /// Only a thread without any turn may move: a started conversation's provider session and
    /// checkpoints belong to the checkout it ran in. A thread already on an active worktree is
    /// returned unchanged, so a repeated request cannot orphan a second checkout.
    pub(super) async fn plan_thread_isolate(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        thread_id: &str,
        now: i64,
    ) -> Result<Outcome, CoreError> {
        let Some(mut thread) = load_thread(transaction, thread_id).await? else {
            return Ok(thread_not_found(thread_id));
        };
        let turns: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM proj_turns WHERE thread_id = ?")
            .bind(thread_id)
            .fetch_one(&mut **transaction)
            .await?;
        if turns > 0 {
            return Ok(Outcome::rejected_with(
                thread_id,
                ErrorCode::InvalidState,
                "only a thread without turns can move into an isolated worktree",
            ));
        }
        let project = sqlx::query(
            "SELECT root_path, default_branch, hidden FROM proj_projects WHERE project_id = ?",
        )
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
        let default_branch: String = project.try_get("default_branch")?;
        let hidden: i64 = project.try_get("hidden")?;
        // The hidden space binds its single main workspace, so it has no checkout to isolate.
        if hidden != 0 {
            return Ok(Outcome::rejected_with(
                thread_id,
                ErrorCode::ValidationFailed,
                "the hidden space has no isolated worktree",
            ));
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
            return Ok(outcome);
        }
        if !Path::new(&project_root).is_dir() {
            return Ok(Outcome::rejected_with(
                thread_id,
                ErrorCode::GitUnavailable,
                format!(
                    "project `{}` is not a repository this host can isolate",
                    thread.project_id
                ),
            ));
        }

        let workspace_id = uuid::Uuid::now_v7().to_string();
        let checkout = match self
            .ports
            .git
            .create_worktree(WorktreeRequest {
                project_id: thread.project_id.clone(),
                repository_root: PathBuf::from(&project_root),
                base_branch: default_branch.clone(),
                thread_id: thread_id.to_owned(),
                branch_prefix: thread.title.clone(),
                workspace_id: workspace_id.clone(),
            })
            .await
        {
            Ok(checkout) => checkout,
            Err(error) => {
                return Ok(Outcome::rejected_with(thread_id, error.code, error.message));
            }
        };
        let workspace = Workspace {
            workspace_id,
            project_id: thread.project_id.clone(),
            kind: WorkspaceKind::Worktree,
            status: WorkspaceStatus::Active,
            branch_name: checkout.branch_name,
            worktree_path: checkout.worktree_path.to_string_lossy().to_string(),
            created_at: now,
            updated_at: now,
            base_branch: Some(default_branch),
        };
        sqlx::query(
            "INSERT INTO proj_workspaces \
             (workspace_id, project_id, kind, status, branch_name, worktree_path, \
              created_at, updated_at, base_branch) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&workspace.workspace_id)
        .bind(&workspace.project_id)
        .bind(workspace.kind.as_str())
        .bind(workspace.status.as_str())
        .bind(&workspace.branch_name)
        .bind(&workspace.worktree_path)
        .bind(workspace.created_at)
        .bind(workspace.updated_at)
        .bind(&workspace.base_branch)
        .execute(&mut **transaction)
        .await?;
        sqlx::query("UPDATE proj_threads SET workspace_id = ?, updated_at = ? WHERE thread_id = ?")
            .bind(&workspace.workspace_id)
            .bind(now)
            .bind(thread_id)
            .execute(&mut **transaction)
            .await?;
        thread.workspace_id = workspace.workspace_id.clone();
        thread.updated_at = now;

        let mut outcome = Outcome::accepted(thread_id);
        outcome.events.push((
            "thread_updated",
            ServerEvent::ThreadUpdated {
                thread: thread.clone(),
            },
        ));
        // The new checkout is announced to its threads after the commit, so the workbench learns
        // the branch badge without refetching the project's workspace projection.
        outcome.notices.push(WorkspaceNotice {
            workspace_id: workspace.workspace_id.clone(),
            event: ServerEvent::WorkspaceUpdated {
                workspace: workspace.clone(),
            },
        });
        outcome.data = serde_json::to_value(&thread)?;
        self.apply_setup_actions(
            transaction,
            &thread,
            &workspace,
            &project_root,
            &mut outcome,
            now,
        )
        .await?;
        self.outbox
            .enqueue_in_tx(
                transaction,
                "sync_pr",
                Some(&format!("thread:{}", thread.thread_id)),
                json!({ "thread_id": &thread.thread_id }),
                PR_SYNC_RETRIES,
            )
            .await?;
        Ok(outcome)
    }
    ///
    /// A trusted action starts its terminal immediately and announces the update; an untrusted or
    /// hash-changed action becomes a pending approval. Nothing here fails thread creation: a
    /// refused or unstartable setup action is recorded as a warning activity instead.
    pub(super) async fn apply_setup_actions(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        thread: &Thread,
        workspace: &Workspace,
        project_root: &str,
        outcome: &mut Outcome,
        now: i64,
    ) -> Result<(), CoreError> {
        let root = Path::new(&workspace.worktree_path);
        let config = parse_workspace_config(&workspace_config_path(root));
        let mut setup_actions = Vec::new();
        for warning in &config.warnings {
            outcome.events.push((
                "activity",
                ServerEvent::Activity {
                    activity: setup_warning_activity(thread, warning, now),
                },
            ));
        }
        if config.parse_failed {
            push_worktree_setup_card(thread, workspace, setup_actions, now, outcome)?;
            return Ok(());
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
                self.trust
                    .status(Path::new(project_root), action_id, &command_sha256),
                Ok(QuickActionTrustStatus::Trusted)
            );
            if trusted {
                let request = QuickActionSpawnRequest {
                    workspace_id: workspace.workspace_id.clone(),
                    worktree_path: root.to_path_buf(),
                    action_id: action_id.clone(),
                    commands: commands.clone(),
                };
                match self.ports.quick_action.spawn_action(request).await {
                    Ok(pty_session_id) => {
                        // A terminal that is no longer running cannot be reported as a running
                        // setup action; the card keeps its id while naming the output as gone.
                        let running = self
                            .ports
                            .quick_action
                            .has_running_pty(&workspace.workspace_id)
                            .await
                            .unwrap_or(false);
                        setup_actions.push(WorktreeSetupAction {
                            action_id: action_id.clone(),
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
                    Err(error) => {
                        setup_actions.push(WorktreeSetupAction {
                            action_id: action_id.clone(),
                            commands,
                            status: WorktreeSetupStatus::Failed,
                            pty_session_id: None,
                            output_available: false,
                            reason: Some(error.message.clone()),
                        });
                        let warning = TrustWarning {
                            action_id: action_id.clone(),
                            message: format!(
                                "setup action `{action_id}` could not start: {}",
                                error.message
                            ),
                        };
                        outcome.events.push((
                            "activity",
                            ServerEvent::Activity {
                                activity: setup_warning_activity(thread, &warning, now),
                            },
                        ));
                    }
                }
                continue;
            }
            setup_actions.push(WorktreeSetupAction {
                action_id: action_id.clone(),
                commands: commands.clone(),
                status: WorktreeSetupStatus::PendingApproval,
                pty_session_id: None,
                output_available: false,
                reason: None,
            });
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
        push_worktree_setup_card(thread, workspace, setup_actions, now, outcome)?;
        Ok(())
    }
}
