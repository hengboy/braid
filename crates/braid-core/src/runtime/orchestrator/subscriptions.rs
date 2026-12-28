use super::*;

/// Server-side bounded replay window shared by every thread subscription path.
const MAX_SUBSCRIBE_REPLAY_EVENTS: usize = 256;
/// Lower bound applied to a client-supplied turn window.
const MIN_SUBSCRIBE_TURNS: u32 = 20;
/// Upper bound applied to a client-supplied turn window.
const MAX_SUBSCRIBE_TURNS: u32 = 200;

/// Clamp a client-requested turn window into the supported subscription range.
pub(super) fn clamp_turn_limit(limit: Option<u32>) -> Option<u32> {
    limit.map(|limit| limit.clamp(MIN_SUBSCRIBE_TURNS, MAX_SUBSCRIBE_TURNS))
}

/// Read an authoritative subscription snapshot outside the serial actor.
///
/// The shared helper preserves the attach-before-read order, bounded replay (`256`) and the fresh
/// subscribe streaming-noise filter, and reads every durable list and the turn window from one
/// read-only transaction.
pub(super) async fn subscribe_snapshot(
    storage: &Storage,
    bus: &EventBus,
    thread_id: &str,
    last_seq: i64,
    turn_limit: Option<u32>,
) -> Result<ThreadSubscribeResult, CoreError> {
    let _subscribe_timer = crate::metrics::global().time_subscribe();
    let (mut live, snapshot) = bus
        .open_subscription_bounded_snapshot(
            storage,
            thread_id,
            last_seq,
            MAX_SUBSCRIBE_REPLAY_EVENTS,
            last_seq == 0,
            turn_limit,
        )
        .await?;
    let mut approvals = snapshot.approvals;
    for approval in &live.approvals {
        if !approvals
            .iter()
            .any(|known| known.approval_id == approval.approval_id)
        {
            approvals.push(approval.clone());
        }
    }
    approvals.sort_by(|left, right| {
        left.created_at
            .cmp(&right.created_at)
            .then_with(|| left.approval_id.cmp(&right.approval_id))
    });
    let hot = bus.hot_snapshot(thread_id).or(live.hot.clone());
    live.hot = hot.clone();
    let result = ThreadSubscribeResult {
        thread: snapshot.thread,
        turns: snapshot.turns,
        queued_turns: snapshot.queued_turns,
        approvals,
        committed_seq: live.committed_seq,
        hot,
        action_approvals: snapshot.action_approvals,
        attachments: snapshot.attachments,
        subagents: snapshot.subagents,
        activities: snapshot.activities,
        background_tasks: snapshot.background_tasks,
        replay_truncated: live.replay_truncated,
        turns_truncated: snapshot.turns_truncated,
        oldest_turn_ordinal: snapshot.oldest_turn_ordinal,
        agent_team_workers: snapshot.agent_team_workers,
        agent_team_policy: snapshot.agent_team_policy,
        agent_team_playbook_runs: snapshot.agent_team_playbook_runs,
        thread_artifacts: snapshot.thread_artifacts,
    };
    Ok(result)
}

impl Actor {
    /// Snapshot a thread the way a subscription must observe it.
    ///
    /// Delegates to the shared read-only helper; the actor is no longer involved on the normal
    /// `RuntimeHandle::submit` path, and this fallback remains only for a direct command request.
    pub(super) async fn subscribe_thread_result(
        &self,
        thread_id: &str,
        last_seq: i64,
    ) -> Result<ThreadSubscribeResult, CoreError> {
        subscribe_snapshot(&self.storage, &self.bus, thread_id, last_seq, None).await
    }
    /// Read one run and the items a client is missing, keyed by the run's monotonic cursor.
    pub(super) async fn subagent_history_result(
        &self,
        thread_id: &str,
        subagent_id: &str,
        after_sequence: Option<i64>,
    ) -> Result<SubagentHistoryResult, CoreError> {
        let run = self
            .storage
            .get_subagent(subagent_id)
            .await?
            .filter(|run| run.thread_id == thread_id)
            .ok_or(CoreError::NotFound)?;
        let items = self
            .storage
            .list_subagent_items(subagent_id, after_sequence)
            .await?;
        Ok(SubagentHistoryResult { run, items })
    }
    /// Load a run that a child control may act on: it must belong to the thread, still be running
    /// and have a live parent turn this host supervises.
    pub(super) async fn live_subagent_run(
        &self,
        thread_id: &str,
        subagent_id: &str,
    ) -> Result<(SubagentRun, String), CoreError> {
        let run = self
            .storage
            .get_subagent(subagent_id)
            .await?
            .filter(|run| run.thread_id == thread_id)
            .ok_or(CoreError::NotFound)?;
        let turn_id = run
            .parent_turn_id
            .clone()
            .filter(|turn_id| self.supervisor.is_active(turn_id));
        match turn_id {
            Some(turn_id) if !subagents::run_is_terminal(run.status) => Ok((run, turn_id)),
            _ => Err(CoreError::InvalidState(format!(
                "subagent run `{subagent_id}` is no longer actionable"
            ))),
        }
    }
    /// Begin a subagent child control; provider I/O runs detached and settles back to the actor.
    pub(super) async fn handle_subagent_control_command(
        &self,
        command_id: String,
        thread_id: String,
        subagent_id: String,
        text: Option<String>,
        reply: oneshot::Sender<Result<CommandResponse, CoreError>>,
    ) {
        let now = crate::now_ms();
        if let Ok(Some(data)) = self.storage.command_receipt(&command_id).await {
            let _ = reply.send(Ok(CommandResponse {
                command_id,
                status: CommandStatus::AlreadyAccepted,
                data,
                error: None,
            }));
            return;
        }
        let validation = match self.live_subagent_run(&thread_id, &subagent_id).await {
            Ok((run, turn_id)) => {
                let unsupported = if text.is_some() {
                    !run.capabilities.steer
                } else {
                    !run.capabilities.cancel
                };
                if unsupported {
                    let action = if text.is_some() { "steer" } else { "cancel" };
                    Err(CoreError::InvalidState(format!(
                        "subagent {action} is unsupported for run `{subagent_id}`"
                    )))
                } else {
                    Ok(turn_id)
                }
            }
            Err(error) => Err(error),
        };
        match validation {
            Ok(turn_id) => {
                let supervisor = self.supervisor.clone();
                let requests = self.requests.clone();
                let task_command_id = command_id.clone();
                let task_thread_id = thread_id.clone();
                let task_subagent_id = subagent_id.clone();
                let task_text = text.clone();
                tokio::spawn(async move {
                    let result = if let Some(text) = task_text.as_deref() {
                        supervisor
                            .steer_subagent(&turn_id, &task_subagent_id, text)
                            .await
                    } else {
                        supervisor
                            .cancel_subagent(&turn_id, &task_subagent_id)
                            .await
                    };
                    let _ = requests
                        .send(RuntimeRequest::SubagentControlReady {
                            command_id: task_command_id,
                            thread_id: task_thread_id,
                            subagent_id: task_subagent_id,
                            text: task_text,
                            result,
                            reply,
                        })
                        .await;
                });
            }
            Err(error) => {
                let run_result = match error {
                    CoreError::NotFound => Err(CoreError::NotFound),
                    CoreError::InvalidState(message) => Err(CoreError::InvalidState(message)),
                    other => {
                        let _ = reply.send(Err(other));
                        return;
                    }
                };
                let response = self
                    .respond_control_outcome(&command_id, thread_id, &subagent_id, run_result, now)
                    .await;
                let _ = reply.send(response);
            }
        }
    }

    /// Load a background task that a cancel command may act on: it must belong to the thread and
    /// be running with `can_cancel`. The task outlives its owning turn, so the turn does not need
    /// to be supervised.
    pub(super) async fn live_background_task(
        &self,
        thread_id: &str,
        task_id: &str,
    ) -> Result<BackgroundTaskSummary, CoreError> {
        let task = self
            .storage
            .get_background_task(task_id)
            .await?
            .filter(|task| task.thread_id == thread_id)
            .ok_or(CoreError::NotFound)?;
        if task.status != BackgroundTaskStatus::Running || !task.can_cancel {
            return Err(CoreError::InvalidState(format!(
                "background task `{task_id}` cannot be cancelled"
            )));
        }
        Ok(task)
    }

    /// Begin a background task cancellation; provider I/O runs detached and settles to the actor.
    pub(super) async fn handle_background_task_cancel_command(
        &self,
        command_id: String,
        thread_id: String,
        task_id: String,
        reply: oneshot::Sender<Result<CommandResponse, CoreError>>,
    ) {
        if let Ok(Some(data)) = self.storage.command_receipt(&command_id).await {
            let _ = reply.send(Ok(CommandResponse {
                command_id,
                status: CommandStatus::AlreadyAccepted,
                data,
                error: None,
            }));
            return;
        }
        match self.live_background_task(&thread_id, &task_id).await {
            Ok(task) => {
                let resolution = match self.storage.get_turn(&task.turn_id).await {
                    Ok(Some(turn)) => self.providers.get(&turn.provider).ok_or_else(|| {
                        CoreError::InvalidState(format!(
                            "provider `{}` is not available to cancel background task `{task_id}`",
                            turn.provider
                        ))
                    }),
                    Ok(None) => Err(CoreError::NotFound),
                    Err(error) => Err(error),
                };
                let adapter = match resolution {
                    Ok(adapter) => adapter,
                    Err(error) => {
                        let response = self
                            .finish_background_task_cancel(
                                command_id,
                                thread_id,
                                task_id,
                                Err(error),
                            )
                            .await;
                        let _ = reply.send(response);
                        return;
                    }
                };
                let handle = crate::ports::TurnHandle {
                    thread_id: task.thread_id.clone(),
                    turn_id: task.turn_id.clone(),
                    provider_session_id: None,
                };
                let requests = self.requests.clone();
                tokio::spawn(async move {
                    let result = adapter
                        .cancel_background_task(&handle, &task_id)
                        .await
                        .map_err(crate::runtime::supervisor::background_task_cancel_error);
                    let _ = requests
                        .send(RuntimeRequest::BackgroundTaskCancelReady {
                            command_id,
                            thread_id,
                            task_id,
                            result,
                            reply,
                        })
                        .await;
                });
            }
            Err(error) => {
                let response = self
                    .finish_background_task_cancel(command_id, thread_id, task_id, Err(error))
                    .await;
                let _ = reply.send(response);
            }
        }
    }

    /// Commit the settled background task cancellation and answer with the updated summary.
    pub(super) async fn finish_background_task_cancel(
        &self,
        command_id: String,
        thread_id: String,
        task_id: String,
        result: Result<(), CoreError>,
    ) -> Result<CommandResponse, CoreError> {
        let now = crate::now_ms();
        if let Err(error) = result {
            let (code, message) = match error {
                CoreError::NotFound => (
                    ErrorCode::NotFound,
                    format!("background task `{task_id}` not found"),
                ),
                CoreError::InvalidState(message) => (ErrorCode::InvalidState, message),
                CoreError::Provider(message) => (ErrorCode::ProviderError, message),
                other => return Err(other),
            };
            let outcome = Outcome::rejected_with(thread_id, code, message);
            let receipt = serde_json::to_string(&outcome.data)?;
            let transaction = self.storage.begin_write().await?;
            self.finalize(
                transaction,
                &outcome.thread_id,
                &[],
                Some((&command_id, &receipt)),
                now,
            )
            .await?;
            return Ok(CommandResponse {
                command_id,
                status: outcome.status,
                data: outcome.data,
                error: outcome.error,
            });
        }
        let mut transaction = self.storage.begin_write().await?;
        let task = Storage::get_background_task_in_tx(&mut transaction, &task_id)
            .await?
            .filter(|task| task.thread_id == thread_id);
        let Some(mut task) = task else {
            drop(transaction);
            let outcome = Outcome::rejected_with(
                thread_id,
                ErrorCode::NotFound,
                format!("background task `{task_id}` not found"),
            );
            let receipt = serde_json::to_string(&outcome.data)?;
            let transaction = self.storage.begin_write().await?;
            self.finalize(
                transaction,
                &outcome.thread_id,
                &[],
                Some((&command_id, &receipt)),
                now,
            )
            .await?;
            return Ok(CommandResponse {
                command_id,
                status: outcome.status,
                data: outcome.data,
                error: outcome.error,
            });
        };
        if task.status != BackgroundTaskStatus::Running || !task.can_cancel {
            drop(transaction);
            let outcome = Outcome::rejected_with(
                thread_id,
                ErrorCode::InvalidState,
                format!("background task `{task_id}` is no longer running"),
            );
            let receipt = serde_json::to_string(&outcome.data)?;
            let transaction = self.storage.begin_write().await?;
            self.finalize(
                transaction,
                &outcome.thread_id,
                &[],
                Some((&command_id, &receipt)),
                now,
            )
            .await?;
            return Ok(CommandResponse {
                command_id,
                status: outcome.status,
                data: outcome.data,
                error: outcome.error,
            });
        }
        task.status = BackgroundTaskStatus::Cancelled;
        task.can_cancel = false;
        task.finished_at = Some(now);
        task.updated_at = now;
        Storage::upsert_background_task_in_tx(&mut transaction, &task).await?;
        let event_task = task.clone();
        let notify_task =
            (task.wake_policy == BackgroundTaskWakePolicy::OnCompletion).then(|| task.clone());
        let data = json!({ "task": task });
        let receipt = serde_json::to_string(&data)?;
        self.finalize(
            transaction,
            &thread_id,
            &[(
                "background_task_updated",
                ServerEvent::BackgroundTaskUpdated { task: event_task },
            )],
            Some((&command_id, &receipt)),
            now,
        )
        .await?;
        self.clear_provider_managed_background_task(&task_id);
        self.take_pending_background_job(&task_id);
        if let Some(notify_task) = notify_task {
            self.enqueue_background_task_notify_wake(&notify_task, now, true)
                .await?;
        }
        Ok(CommandResponse {
            command_id,
            status: CommandStatus::Accepted,
            data,
            error: None,
        })
    }

    /// Commit the settled child control result and answer with the run's current projection.
    pub(super) async fn finish_subagent_control(
        &self,
        command_id: String,
        thread_id: String,
        subagent_id: String,
        text: Option<String>,
        result: Result<(), CoreError>,
    ) -> Result<CommandResponse, CoreError> {
        let now = crate::now_ms();
        let run_result = match result {
            Ok(()) => {
                if let Some(text) = text.as_deref() {
                    let trimmed = text.trim();
                    if !trimmed.is_empty() {
                        let _ = self
                            .agent_subagent_item(
                                &thread_id,
                                &subagent_id,
                                braid_protocol::SubagentItemKind::User,
                                trimmed.to_owned(),
                                None,
                                now,
                            )
                            .await;
                    }
                }
                self.storage
                    .get_subagent(&subagent_id)
                    .await?
                    .filter(|run| run.thread_id == thread_id)
                    .ok_or(CoreError::NotFound)
            }
            Err(error) => Err(error),
        };
        self.respond_control_outcome(&command_id, thread_id, &subagent_id, run_result, now)
            .await
    }

    async fn respond_control_outcome(
        &self,
        command_id: &str,
        thread_id: String,
        subagent_id: &str,
        result: Result<SubagentRun, CoreError>,
        now: i64,
    ) -> Result<CommandResponse, CoreError> {
        let outcome = match result {
            Ok(run) => {
                let mut outcome = Outcome::accepted(thread_id);
                outcome.data = serde_json::to_value(run)?;
                outcome
            }
            Err(CoreError::NotFound) => Outcome::rejected_with(
                thread_id,
                ErrorCode::NotFound,
                format!("subagent run `{subagent_id}` not found"),
            ),
            Err(CoreError::InvalidState(message)) => {
                Outcome::rejected_with(thread_id, ErrorCode::InvalidState, message)
            }
            Err(error) => return Err(error),
        };
        let receipt = serde_json::to_string(&outcome.data)?;
        let transaction = self.storage.begin_write().await?;
        self.finalize(
            transaction,
            &outcome.thread_id,
            &[],
            Some((command_id, &receipt)),
            now,
        )
        .await?;
        Ok(CommandResponse {
            command_id: command_id.to_owned(),
            status: outcome.status,
            data: outcome.data,
            error: outcome.error,
        })
    }
}
