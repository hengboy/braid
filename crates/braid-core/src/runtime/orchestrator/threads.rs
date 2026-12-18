use super::*;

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
        for turn_id in &active_turns {
            self.supervisor.request_cancel(turn_id);
        }

        // A cancelled worker finishes its provider cancel handshake and removes its slot before
        // any late process could be spawned; the cleanup above already killed its process tree.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(6);
        while active_turns
            .iter()
            .any(|turn_id| self.supervisor.is_active(turn_id))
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
            outcome.events.push((
                "background_task_updated",
                ServerEvent::BackgroundTaskUpdated { task },
            ));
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
            outcome.status = CommandStatus::Rejected;
            outcome.error = Some(ErrorBody {
                code: ErrorCode::InvalidState,
                message,
                detail: Some(detail.to_string()),
            });
            outcome.data = json!({});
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
        let Some(thread) = load_thread(transaction, thread_id).await? else {
            return Ok(thread_not_found(thread_id));
        };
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
        if let Some(workspace) = load_workspace(transaction, &workspace_id).await? {
            let session_runtime_root = self
                .storage
                .data_dir()
                .join(crate::isolation::SESSION_RUNTIME_DIR);
            crate::isolation::seed_session_defaults(
                transaction,
                &thread.thread_id,
                &workspace_id,
                Path::new(&workspace.worktree_path),
                &session_runtime_root,
                &self.isolation,
                now,
            )
            .await?;
        }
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
            default_branch,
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
    pub(super) default_branch: String,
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
    warnings: Vec<TrustWarning>,
    parse_failed: bool,
    items: Vec<PreparedSetupAction>,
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
        forked_from_thread_id: None,
        queued_count: 0,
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
    let base_branch = plan
        .selected_base_branch
        .clone()
        .unwrap_or_else(|| plan.default_branch.clone());
    let checkout = match ports
        .git
        .create_worktree(WorktreeRequest {
            project_id: plan.params.project_id.clone(),
            repository_root: PathBuf::from(&plan.project_root),
            base_branch: base_branch.clone(),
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
    let workspace = Workspace {
        workspace_id,
        project_id: plan.params.project_id.clone(),
        kind: WorkspaceKind::Worktree,
        status: WorkspaceStatus::Active,
        branch_name: checkout.branch_name,
        worktree_path: checkout.worktree_path.to_string_lossy().to_string(),
        created_at: plan.now,
        updated_at: plan.now,
        base_branch: Some(base_branch.clone()),
        merge_conflict: None,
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
            base_branch: plan.default_branch.clone(),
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
    let workspace = Workspace {
        workspace_id: plan.workspace_id.clone(),
        project_id: plan.project_id.clone(),
        kind: WorkspaceKind::Worktree,
        status: WorkspaceStatus::Active,
        branch_name: checkout.branch_name,
        worktree_path: checkout.worktree_path.to_string_lossy().to_string(),
        created_at: plan.now,
        updated_at: plan.now,
        base_branch: Some(plan.default_branch.clone()),
        merge_conflict: None,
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
    let config_path = workspace_config_path(Path::new(&workspace.worktree_path));
    let config = tokio::task::spawn_blocking(move || parse_workspace_config(&config_path))
        .await
        .map_err(|error| {
            CoreError::InvalidState(format!("reading the workspace config failed: {error}"))
        })?;
    let mut prepared = PreparedSetupActions {
        warnings: config.warnings.clone(),
        parse_failed: config.parse_failed,
        items: Vec::new(),
    };
    if config.parse_failed {
        return Ok(prepared);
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
    for warning in &prepared.warnings {
        outcome.events.push((
            "activity",
            ServerEvent::Activity {
                activity: setup_warning_activity(thread, warning, now),
            },
        ));
    }
    if prepared.parse_failed {
        push_worktree_setup_card(thread, workspace, Vec::new(), now, outcome)?;
        return Ok(());
    }
    let mut setup_actions = Vec::new();
    for item in prepared.items {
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
    push_worktree_setup_card(thread, workspace, setup_actions, now, outcome)?;
    Ok(())
}

/// Session workspace isolation commands: access scope reads, path grants and isolation switches.
impl Actor {
    pub(super) async fn plan_access_scope_get(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        thread_id: &str,
    ) -> Result<Outcome, CoreError> {
        let scope = crate::isolation::load_access_scope(transaction, thread_id).await?;
        let mut outcome = Outcome::accepted(thread_id);
        outcome.data = serde_json::to_value(&scope)?;
        Ok(outcome)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn plan_path_grant_add(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        thread_id: &str,
        path: String,
        access_mode: braid_protocol::domain::PathAccessMode,
        scope: braid_protocol::domain::PathGrantScope,
        source: braid_protocol::domain::PathGrantSource,
        now: i64,
    ) -> Result<Outcome, CoreError> {
        let Some(thread) = load_thread(transaction, thread_id).await? else {
            return Ok(thread_not_found(thread_id));
        };
        let Some(workspace) = load_workspace(transaction, &thread.workspace_id).await? else {
            return Ok(thread_not_found(thread_id));
        };
        let session_runtime_root = self
            .storage
            .data_dir()
            .join(crate::isolation::SESSION_RUNTIME_DIR);
        let grant = crate::isolation::NewPathGrant {
            path,
            is_directory: false,
            access_mode,
            scope,
            source,
            source_turn_id: None,
        };
        match crate::isolation::insert_path_grant(
            transaction,
            thread_id,
            &thread.workspace_id,
            Path::new(&workspace.worktree_path),
            &self.isolation,
            &session_runtime_root,
            grant,
            now,
        )
        .await
        {
            Ok(scope) => {
                let mut outcome = Outcome::accepted(thread_id);
                outcome.events.push((
                    "thread_access_scope_updated",
                    ServerEvent::ThreadAccessScopeUpdated {
                        scope: scope.clone(),
                    },
                ));
                outcome.data = serde_json::to_value(&scope)?;
                Ok(outcome)
            }
            Err(CoreError::InvalidInput(message)) => Ok(Outcome::rejected_with(
                thread_id,
                ErrorCode::ValidationFailed,
                message,
            )),
            Err(CoreError::NotFound) => Ok(thread_not_found(thread_id)),
            Err(other) => Err(other),
        }
    }

    pub(super) async fn plan_path_grant_update_mode(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        thread_id: &str,
        grant_id: &str,
        access_mode: braid_protocol::domain::PathAccessMode,
        now: i64,
    ) -> Result<Outcome, CoreError> {
        match crate::isolation::update_grant_mode(
            transaction,
            thread_id,
            grant_id,
            access_mode,
            now,
        )
        .await
        {
            Ok(scope) => {
                let mut outcome = Outcome::accepted(thread_id);
                outcome.events.push((
                    "thread_access_scope_updated",
                    ServerEvent::ThreadAccessScopeUpdated {
                        scope: scope.clone(),
                    },
                ));
                outcome.data = serde_json::to_value(&scope)?;
                Ok(outcome)
            }
            Err(CoreError::NotFound) => Ok(Outcome::rejected_with(
                thread_id,
                ErrorCode::NotFound,
                format!("path grant `{grant_id}` does not exist"),
            )),
            Err(other) => Err(other),
        }
    }

    pub(super) async fn plan_path_grant_revoke(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        thread_id: &str,
        grant_id: &str,
        now: i64,
    ) -> Result<Outcome, CoreError> {
        match crate::isolation::revoke_grant(transaction, thread_id, grant_id, now).await {
            Ok(scope) => {
                let mut outcome = Outcome::accepted(thread_id);
                outcome.events.push((
                    "thread_access_scope_updated",
                    ServerEvent::ThreadAccessScopeUpdated {
                        scope: scope.clone(),
                    },
                ));
                outcome.data = serde_json::to_value(&scope)?;
                Ok(outcome)
            }
            Err(CoreError::NotFound) => Ok(Outcome::rejected_with(
                thread_id,
                ErrorCode::NotFound,
                format!("path grant `{grant_id}` does not exist"),
            )),
            Err(other) => Err(other),
        }
    }

    pub(super) async fn plan_isolation_update(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        thread_id: &str,
        isolation_mode: Option<braid_protocol::domain::SessionIsolationMode>,
        ssh_agent_access: Option<bool>,
        capabilities: Option<Vec<SessionCapability>>,
        now: i64,
    ) -> Result<Outcome, CoreError> {
        if isolation_mode.is_none() && ssh_agent_access.is_none() && capabilities.is_none() {
            return Ok(Outcome::rejected_with(
                thread_id,
                ErrorCode::ValidationFailed,
                "thread_isolation_update needs isolation_mode, ssh_agent_access or capabilities",
            ));
        }
        match crate::isolation::set_isolation_state(
            transaction,
            thread_id,
            isolation_mode,
            ssh_agent_access,
            capabilities,
            now,
        )
        .await
        {
            Ok(scope) => {
                let mut outcome = Outcome::accepted(thread_id);
                outcome.events.push((
                    "thread_access_scope_updated",
                    ServerEvent::ThreadAccessScopeUpdated {
                        scope: scope.clone(),
                    },
                ));
                outcome.data = serde_json::to_value(&scope)?;
                Ok(outcome)
            }
            Err(CoreError::NotFound) => Ok(thread_not_found(thread_id)),
            Err(other) => Err(other),
        }
    }

    pub(super) async fn plan_path_preflight_check(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        thread_id: &Option<String>,
        requested_provider: Option<&str>,
        path: &str,
    ) -> Result<Outcome, CoreError> {
        let session_runtime_root = self
            .storage
            .data_dir()
            .join(crate::isolation::SESSION_RUNTIME_DIR);
        let Some(thread_id) = thread_id.as_deref().filter(|id| !id.is_empty()) else {
            let result =
                crate::isolation::preflight_host(path, &self.isolation, &session_runtime_root);
            let mut outcome = Outcome::accepted(String::new());
            outcome.data = serde_json::to_value(&result)?;
            return Ok(outcome);
        };
        let Some(thread) = load_thread(transaction, thread_id).await? else {
            return Ok(thread_not_found(thread_id));
        };
        let Some(workspace) = load_workspace(transaction, &thread.workspace_id).await? else {
            return Ok(thread_not_found(thread_id));
        };
        let scope = crate::isolation::load_access_scope(transaction, thread_id).await?;
        let effective_provider =
            crate::isolation::effective_preflight_provider(&thread.provider, requested_provider);
        let result = crate::isolation::preflight_for_provider(
            path,
            Path::new(&workspace.worktree_path),
            &scope,
            &self.isolation,
            &session_runtime_root,
            effective_provider,
        );
        let mut outcome = Outcome::accepted(thread_id);
        outcome.data = serde_json::to_value(&result)?;
        Ok(outcome)
    }

    pub(super) async fn plan_quick_grant_presets_list(&self) -> Result<Outcome, CoreError> {
        let home = crate::isolation::home_directory();
        let presets = crate::isolation::quick_presets(&self.isolation, home.as_deref());
        let mut outcome = Outcome::accepted(String::new());
        outcome.data = serde_json::to_value(&presets)?;
        Ok(outcome)
    }

    pub(super) async fn plan_host_access_scope_defaults_get(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
    ) -> Result<Outcome, CoreError> {
        let mut defaults = crate::isolation::load_host_access_scope_defaults(transaction).await?;
        defaults.locked = self.isolation.access_scope_defaults_locked;
        let mut outcome = Outcome::accepted(String::new());
        outcome.data = serde_json::to_value(&defaults)?;
        Ok(outcome)
    }

    pub(super) async fn plan_host_access_scope_defaults_update(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        grants: Vec<braid_protocol::domain::AccessScopeDefaultGrant>,
        capabilities: Vec<SessionCapability>,
        expected_revision: u64,
        now: i64,
    ) -> Result<Outcome, CoreError> {
        let session_runtime_root = self
            .storage
            .data_dir()
            .join(crate::isolation::SESSION_RUNTIME_DIR);
        match crate::isolation::replace_host_access_scope_defaults(
            transaction,
            &self.isolation,
            &session_runtime_root,
            grants,
            capabilities,
            expected_revision,
            now,
        )
        .await
        {
            Ok(defaults) => {
                let mut outcome = Outcome::accepted(String::new());
                outcome
                    .host_events
                    .push(ServerEvent::HostAccessScopeDefaultsUpdated {
                        defaults: defaults.clone(),
                    });
                outcome.data = serde_json::to_value(&defaults)?;
                Ok(outcome)
            }
            Err(crate::isolation::HostAccessScopeDefaultsError::Locked) => {
                Ok(Outcome::rejected_with(
                    "",
                    ErrorCode::Forbidden,
                    "host access scope defaults are locked",
                ))
            }
            Err(crate::isolation::HostAccessScopeDefaultsError::Conflict { current }) => {
                Ok(Outcome::rejected_with(
                    "",
                    ErrorCode::Conflict,
                    format!("host access scope defaults conflict: current revision {current}"),
                ))
            }
            Err(crate::isolation::HostAccessScopeDefaultsError::Invalid(message)) => Ok(
                Outcome::rejected_with("", ErrorCode::ValidationFailed, message),
            ),
            Err(crate::isolation::HostAccessScopeDefaultsError::Core(error)) => Err(error),
        }
    }
}
