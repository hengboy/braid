use super::*;

/// Outcome of beginning a fork command before any provider session I/O.
enum ForkBegin {
    Respond(CommandResponse),
    Forking {
        provider: String,
        adapter: Arc<dyn ProviderAdapter>,
        session_id: String,
        cwd: std::path::PathBuf,
    },
}

impl Actor {
    /// Begin a fork command; provider session fork runs detached and settles back to the actor.
    pub(super) async fn handle_thread_fork_command(
        &self,
        command_id: String,
        thread_id: String,
        reply: oneshot::Sender<Result<CommandResponse, CoreError>>,
    ) {
        let now = crate::now_ms();
        match self.begin_thread_fork(&command_id, &thread_id, now).await {
            Ok(ForkBegin::Respond(response)) => {
                let _ = reply.send(Ok(response));
            }
            Ok(ForkBegin::Forking {
                provider,
                adapter,
                session_id,
                cwd,
            }) => {
                let requests = self.requests.clone();
                let task_command_id = command_id.clone();
                let task_thread_id = thread_id.clone();
                tokio::spawn(async move {
                    let result = adapter.fork_session(&session_id, &cwd).await.map(Some);
                    let _ = requests
                        .send(RuntimeRequest::ThreadForkReady {
                            command_id: task_command_id,
                            thread_id: task_thread_id,
                            now,
                            provider,
                            result,
                            reply,
                        })
                        .await;
                });
            }
            Err(error) => {
                let _ = reply.send(Err(error));
            }
        }
    }

    async fn begin_thread_fork(
        &self,
        command_id: &str,
        thread_id: &str,
        now: i64,
    ) -> Result<ForkBegin, CoreError> {
        if let Some(data) = self.storage.command_receipt(command_id).await? {
            return Ok(ForkBegin::Respond(CommandResponse {
                command_id: command_id.to_owned(),
                status: CommandStatus::AlreadyAccepted,
                data,
                error: None,
            }));
        }
        let Some(source) = self.storage.get_thread(thread_id).await? else {
            return Ok(ForkBegin::Respond(fork_refusal(
                command_id,
                ErrorCode::NotFound,
                format!("thread `{thread_id}` does not exist and cannot be forked"),
            )));
        };
        if let Some(response) = self.fork_preconditions(&source).await? {
            return Ok(ForkBegin::Respond(fork_refusal(
                command_id, response.0, response.1,
            )));
        }
        let Some(adapter) = self.providers.get(&source.provider) else {
            return Ok(ForkBegin::Respond(fork_refusal(
                command_id,
                ErrorCode::Unsupported,
                format!(
                    "provider `{}` is not available here, so this conversation cannot be forked",
                    source.provider
                ),
            )));
        };
        if !adapter.capabilities().supports_session_fork {
            return Ok(ForkBegin::Respond(fork_refusal(
                command_id,
                ErrorCode::Unsupported,
                format!(
                    "provider `{}` does not support forking this conversation",
                    source.provider
                ),
            )));
        }
        match source.provider_session_id.clone() {
            Some(session_id) => {
                let Some(workspace) = self.storage.get_workspace(&source.workspace_id).await?
                else {
                    return Ok(ForkBegin::Respond(fork_refusal(
                        command_id,
                        ErrorCode::InvalidState,
                        "the source workspace no longer exists, so this conversation cannot be forked"
                            .to_owned(),
                    )));
                };
                Ok(ForkBegin::Forking {
                    provider: source.provider,
                    adapter,
                    session_id,
                    cwd: std::path::PathBuf::from(workspace.worktree_path),
                })
            }
            None => {
                let response = self
                    .complete_thread_fork(command_id, thread_id, now, source.provider, Ok(None))
                    .await?;
                Ok(ForkBegin::Respond(response))
            }
        }
    }

    /// Complete a fork once its provider session result has settled.
    pub(super) async fn finish_thread_fork(
        &self,
        command_id: String,
        thread_id: String,
        now: i64,
        provider: String,
        result: Result<Option<String>, AdapterError>,
    ) -> Result<CommandResponse, CoreError> {
        self.complete_thread_fork(&command_id, &thread_id, now, provider, result)
            .await
    }

    async fn complete_thread_fork(
        &self,
        command_id: &str,
        thread_id: &str,
        now: i64,
        provider: String,
        result: Result<Option<String>, AdapterError>,
    ) -> Result<CommandResponse, CoreError> {
        let forked_session = match result {
            Ok(forked) => forked,
            Err(AdapterError::Unsupported(message)) => {
                return Ok(fork_refusal(
                    command_id,
                    ErrorCode::Unsupported,
                    format!("provider `{provider}` cannot fork this session: {message}"),
                ));
            }
            Err(error) => {
                return Ok(fork_refusal(
                    command_id,
                    ErrorCode::InvalidState,
                    format!("the provider session could not be forked: {error}"),
                ));
            }
        };

        let mut transaction = self.storage.begin_write().await?;
        // Re-check the guards under the writer so a source that started moving after the read is
        // still refused without writing any row.
        let Some(current) = load_thread(&mut transaction, thread_id).await? else {
            return Ok(fork_refusal(
                command_id,
                ErrorCode::NotFound,
                format!("thread `{thread_id}` does not exist and cannot be forked"),
            ));
        };
        let Some(current_workspace) =
            load_workspace(&mut transaction, &current.workspace_id).await?
        else {
            return Ok(fork_refusal(
                command_id,
                ErrorCode::InvalidState,
                "the source workspace no longer exists, so this conversation cannot be forked"
                    .to_owned(),
            ));
        };
        if current.status != ThreadStatus::Idle || current_workspace.kind != WorkspaceKind::Main {
            return Ok(fork_refusal(
                command_id,
                ErrorCode::InvalidState,
                "forks require an idle thread on a shared main workspace".to_owned(),
            ));
        }
        let locked_active: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM proj_turns WHERE thread_id = ? \
             AND status IN ('queued', 'preparing', 'running', 'waiting_approval')",
        )
        .bind(thread_id)
        .fetch_one(&mut *transaction)
        .await?;
        if locked_active > 0 {
            return Ok(fork_refusal(
                command_id,
                ErrorCode::InvalidState,
                "a thread with a queued, running or approval-waiting turn cannot be forked"
                    .to_owned(),
            ));
        }
        let turn_sql = format!(
            "SELECT {TURN_COLUMNS} FROM proj_turns WHERE thread_id = ? AND status = 'completed' \
             ORDER BY ordinal, turn_id"
        );
        let rows = sqlx::query(AssertSqlSafe(turn_sql))
            .bind(thread_id)
            .fetch_all(&mut *transaction)
            .await?;
        let completed: Vec<Turn> = rows
            .iter()
            .map(turn_from_row)
            .collect::<Result<Vec<_>, _>>()?;
        if completed.is_empty() {
            return Ok(fork_refusal(
                command_id,
                ErrorCode::InvalidState,
                "a thread needs at least one completed turn before it can be forked".to_owned(),
            ));
        }

        let target = Thread {
            thread_id: uuid::Uuid::now_v7().to_string(),
            project_id: current.project_id.clone(),
            workspace_id: current.workspace_id.clone(),
            title: format!("{} (fork)", current.title),
            status: ThreadStatus::Idle,
            provider: current.provider.clone(),
            provider_session_id: forked_session,
            model: current.model.clone(),
            reasoning_effort: current.reasoning_effort.clone(),
            permission_mode: current.permission_mode,
            interaction_mode: current.interaction_mode,
            queue_held: false,
            last_event_seq: 0,
            updated_at: now,
            archived_at: None,
            pinned_at: None,
            completed_at: None,
            forked_from_thread_id: Some(current.thread_id.clone()),
            context_usage: None,
            queued_count: 0,
            team_mode: current.team_mode,
            promoted_to_orchestrator_after_turn_id: None,
            promoted_discussion_rounds: None,
        };
        insert_thread(&mut transaction, &target).await?;
        let mut copied_attachments: HashMap<String, String> = HashMap::new();
        for turn in &completed {
            for attachment_id in &turn.user_message.attachments {
                if copied_attachments.contains_key(attachment_id) {
                    continue;
                }
                let Some(record) = self.storage.get_attachment(attachment_id).await? else {
                    continue;
                };
                if record.thread_id.as_deref() != Some(thread_id) {
                    continue;
                }
                let copied_id =
                    copy_fork_attachment(&mut transaction, &target.thread_id, &record).await?;
                copied_attachments.insert(attachment_id.clone(), copied_id);
            }
        }
        for (index, turn) in completed.iter().enumerate() {
            let mut copied_turn = turn.clone();
            for attachment_id in &mut copied_turn.user_message.attachments {
                if let Some(copied_id) = copied_attachments.get(attachment_id) {
                    *attachment_id = copied_id.clone();
                }
            }
            insert_forked_turn(
                &mut transaction,
                &target.thread_id,
                index as i64 + 1,
                &copied_turn,
            )
            .await?;
        }

        let source_activity = Activity {
            activity_id: uuid::Uuid::now_v7().to_string(),
            thread_id: thread_id.to_owned(),
            turn_id: None,
            kind: ActivityKind::Fork,
            summary: format!("Conversation forked to {}", target.title),
            payload: json!({ "target_thread_id": target.thread_id }),
            created_at: now,
        };
        let source_event = ServerEvent::Activity {
            activity: source_activity,
        };
        let target_event = ServerEvent::ThreadCreated {
            thread: target.clone(),
        };
        let source_seq =
            append_event(&mut transaction, thread_id, "activity", &source_event, now).await?;
        sqlx::query(
            "UPDATE proj_threads SET last_event_seq = ?, updated_at = ? WHERE thread_id = ?",
        )
        .bind(source_seq)
        .bind(now)
        .bind(thread_id)
        .execute(&mut *transaction)
        .await?;
        let target_seq = append_event(
            &mut transaction,
            &target.thread_id,
            "thread_created",
            &target_event,
            now,
        )
        .await?;
        sqlx::query(
            "UPDATE proj_threads SET last_event_seq = ?, updated_at = ? WHERE thread_id = ?",
        )
        .bind(target_seq)
        .bind(now)
        .bind(&target.thread_id)
        .execute(&mut *transaction)
        .await?;

        let data = serde_json::to_value(&target)?;
        sqlx::query(
            "INSERT INTO command_receipts (command_id, accepted_at, result_json) \
             VALUES (?, ?, ?)",
        )
        .bind(command_id)
        .bind(now)
        .bind(serde_json::to_string(&data)?)
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;

        for (stream_thread, seq, event) in [
            (thread_id.to_owned(), source_seq, source_event),
            (target.thread_id.clone(), target_seq, target_event),
        ] {
            let envelope = EventEnvelope {
                seq,
                stream_id: thread_stream_id(&stream_thread),
                event,
                hook_event_id: None,
            };
            self.bus.set_committed_seq(&stream_thread, seq);
            self.bus.broadcast(envelope);
        }
        Ok(CommandResponse {
            command_id: command_id.to_owned(),
            status: CommandStatus::Accepted,
            data,
            error: None,
        })
    }
    /// Read-only fork eligibility that must hold before the provider is asked to fork a session.
    pub(super) async fn fork_preconditions(
        &self,
        source: &Thread,
    ) -> Result<Option<(ErrorCode, String)>, CoreError> {
        let Some(workspace) = self.storage.get_workspace(&source.workspace_id).await? else {
            return Ok(Some((
                ErrorCode::InvalidState,
                "the source workspace no longer exists, so this conversation cannot be forked"
                    .to_owned(),
            )));
        };
        if workspace.kind != WorkspaceKind::Main {
            return Ok(Some((
                ErrorCode::InvalidState,
                "forks require a shared main workspace; an isolated worktree cannot be forked"
                    .to_owned(),
            )));
        }
        if source.status != ThreadStatus::Idle {
            return Ok(Some((
                ErrorCode::InvalidState,
                "forks require an idle thread; finish or cancel the active turn first".to_owned(),
            )));
        }
        let turns = self.storage.list_turns(&source.thread_id).await?;
        if turns.iter().any(|turn| {
            matches!(
                turn.status,
                TurnStatus::Queued
                    | TurnStatus::Preparing
                    | TurnStatus::Running
                    | TurnStatus::WaitingApproval
            )
        }) {
            return Ok(Some((
                ErrorCode::InvalidState,
                "a thread with a queued, running or approval-waiting turn cannot be forked"
                    .to_owned(),
            )));
        }
        if !turns
            .iter()
            .any(|turn| turn.status == TurnStatus::Completed)
        {
            return Ok(Some((
                ErrorCode::InvalidState,
                "a thread needs at least one completed turn before it can be forked".to_owned(),
            )));
        }
        Ok(None)
    }
}
