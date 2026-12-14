use super::*;

impl Actor {
    pub(super) async fn handle_agent(
        &self,
        turn_id: String,
        event: NormalizedAgentEvent,
    ) -> Result<(), CoreError> {
        let Some(turn) = self.storage.get_turn(&turn_id).await? else {
            return Ok(());
        };
        if matches!(turn.status, TurnStatus::Cancelled | TurnStatus::Interrupted) {
            return Ok(());
        }
        let thread_id = turn.thread_id.clone();
        let now = crate::now_ms();
        match event {
            NormalizedAgentEvent::TurnStarted {
                provider_session_id,
            } => {
                self.agent_turn_started(turn, provider_session_id, now)
                    .await
            }
            NormalizedAgentEvent::TitleSuggested { title } => {
                let title = handoff::normalize_title(&title);
                if title.is_empty() {
                    return Ok(());
                }
                self.rename_thread(thread_id.clone(), title, true, None)
                    .await
            }
            NormalizedAgentEvent::TextDelta { text, segment_id } => {
                self.push_delta(&thread_id, &text, segment_id.as_deref(), false, now)
                    .await
            }
            NormalizedAgentEvent::ReasoningDelta { text, segment_id } => {
                self.push_delta(&thread_id, &text, segment_id.as_deref(), true, now)
                    .await
            }
            NormalizedAgentEvent::ToolStarted {
                tool_call_id,
                name,
                input,
            } => {
                self.agent_tool_started(&thread_id, &turn_id, tool_call_id, name, input, now)
                    .await
            }
            NormalizedAgentEvent::ToolInput {
                tool_call_id,
                input,
            } => {
                self.agent_tool_input(&thread_id, &turn_id, tool_call_id, input, now)
                    .await
            }
            NormalizedAgentEvent::ToolOutput {
                tool_call_id,
                chunk,
            } => {
                self.agent_tool_output(&thread_id, tool_call_id, chunk, now)
                    .await
            }
            NormalizedAgentEvent::ToolCompleted {
                tool_call_id,
                status,
                output_preview,
                exit_code,
                metadata,
            } => {
                let completion = ToolCompletion {
                    status,
                    output_preview,
                    exit_code,
                    metadata,
                };
                self.agent_tool_completed(&thread_id, &turn_id, tool_call_id, completion, now)
                    .await
            }
            NormalizedAgentEvent::ApprovalRequested {
                request_id,
                kind,
                request,
            } => {
                self.agent_approval_requested(&thread_id, &turn_id, request_id, kind, request, now)
                    .await
            }
            NormalizedAgentEvent::SubagentStarted {
                subagent_id,
                parent_tool_call_id,
                title,
                prompt,
                capabilities,
            } => {
                self.agent_subagent_started(
                    &turn,
                    subagent_id,
                    parent_tool_call_id,
                    title,
                    prompt,
                    capabilities,
                    now,
                )
                .await
            }
            NormalizedAgentEvent::SubagentProgress {
                subagent_id,
                progress,
            } => {
                self.agent_subagent_progress(&subagent_id, progress, now)
                    .await
            }
            NormalizedAgentEvent::SubagentItem {
                subagent_id,
                kind,
                text,
                blob_sha256,
            } => {
                self.agent_subagent_item(&thread_id, &subagent_id, kind, text, blob_sha256, now)
                    .await
            }
            NormalizedAgentEvent::SubagentCompleted {
                subagent_id,
                status,
                result_preview,
                error_code,
            } => {
                self.agent_subagent_completed(&subagent_id, status, result_preview, error_code, now)
                    .await
            }
            NormalizedAgentEvent::ChildApprovalRequested {
                subagent_id,
                request_id,
                kind,
                request,
            } => {
                self.agent_child_approval_requested(
                    &thread_id,
                    &turn_id,
                    subagent_id,
                    request_id,
                    kind,
                    request,
                    now,
                )
                .await
            }
            NormalizedAgentEvent::ContextCompacted {
                before_tokens,
                after_tokens,
                failed,
                reason,
            } => {
                self.agent_context_compacted(
                    &thread_id,
                    &turn_id,
                    ContextCompactionPayload {
                        before_tokens,
                        after_tokens,
                        failed,
                        reason,
                    },
                    now,
                )
                .await
            }
            NormalizedAgentEvent::TurnCompleted { usage } => {
                self.agent_turn_completed(turn, usage, now).await
            }
            NormalizedAgentEvent::TurnFailed {
                error_code,
                message,
            } => self.agent_turn_failed(turn, error_code, message, now).await,
            NormalizedAgentEvent::AuthRequired { message } => {
                self.agent_auth_required(turn, message, now).await
            }
            NormalizedAgentEvent::Unknown => Ok(()),
        }
    }
    pub(super) async fn agent_turn_started(
        &self,
        turn: Turn,
        provider_session_id: Option<String>,
        now: i64,
    ) -> Result<(), CoreError> {
        let thread_id = turn.thread_id.clone();
        let turn_id = turn.turn_id.clone();
        let mut updated = turn;
        updated.status = TurnStatus::Running;
        if updated.started_at.is_none() {
            updated.started_at = Some(now);
        }

        let mut transaction = self.storage.write_pool().begin().await?;
        sqlx::query(
            "UPDATE proj_turns SET status = 'running', started_at = COALESCE(started_at, ?) \
             WHERE turn_id = ?",
        )
        .bind(now)
        .bind(&turn_id)
        .execute(&mut *transaction)
        .await?;
        sqlx::query(
            "UPDATE proj_threads SET status = 'working', \
             provider_session_id = COALESCE(?, provider_session_id), updated_at = ? \
             WHERE thread_id = ?",
        )
        .bind(provider_session_id.as_deref())
        .bind(now)
        .bind(&thread_id)
        .execute(&mut *transaction)
        .await?;

        let current_thread = load_thread(&mut transaction, &thread_id)
            .await?
            .ok_or(CoreError::NotFound)?;
        let staged = list_staged(&mut transaction, &thread_id, &turn_id).await?;
        let mut events = vec![("turn_started", ServerEvent::TurnStarted { turn: updated })];
        let mut actions = Vec::new();
        let mut staged_turns = staged.into_iter();
        // Only the first staged message joins the turn that just became ready; the remaining ones
        // can no longer be steered, so they rejoin the ordinary queue without a stage marker.
        if let Some(mut promoted) = staged_turns.next() {
            sqlx::query(
                "UPDATE proj_turns SET status = 'completed', steer_when_ready_turn_id = NULL, \
                 finished_at = ? WHERE turn_id = ?",
            )
            .bind(now)
            .bind(&promoted.turn_id)
            .execute(&mut *transaction)
            .await?;
            promoted.status = TurnStatus::Completed;
            promoted.steer_when_ready_turn_id = None;
            promoted.finished_at = Some(now);
            let resolved_attachments = match self
                .storage
                .resolve_attachments(&thread_id, &promoted.user_message.attachments)
                .await
            {
                Ok(resolved) => resolved,
                Err(error) => {
                    tracing::warn!(
                        turn_id = %promoted.turn_id,
                        %error,
                        "resolving staged-turn attachments failed"
                    );
                    Vec::new()
                }
            };
            actions.push(Action::Steer {
                turn_id: turn_id.clone(),
                input: SteerInput {
                    text: promoted.user_message.text.clone(),
                    attachments: promoted.user_message.attachments.clone(),
                    resolved_attachments,
                },
            });
            events.push(("turn_updated", ServerEvent::TurnUpdated { turn: promoted }));
        }
        let demoted = demote_staged(&mut transaction, &thread_id, staged_turns.collect()).await?;
        for turn in demoted {
            events.push(("turn_updated", ServerEvent::TurnUpdated { turn }));
        }
        events.push((
            "thread_updated",
            ServerEvent::ThreadUpdated {
                thread: current_thread.clone(),
            },
        ));
        if !actions.is_empty() {
            let queued_turn_ids = queued_ids(&mut transaction, &thread_id).await?;
            events.push((
                "queue_changed",
                ServerEvent::QueueChanged {
                    thread_id: thread_id.clone(),
                    queue_held: current_thread.queue_held,
                    queued_turn_ids,
                },
            ));
        }
        self.finalize(transaction, &thread_id, &events, None, now)
            .await?;
        self.execute(actions).await;
        Ok(())
    }
    pub(super) async fn push_delta(
        &self,
        thread_id: &str,
        text: &str,
        segment_id: Option<&str>,
        reasoning: bool,
        now: i64,
    ) -> Result<(), CoreError> {
        let Some(buffer) = self.bus.buffer_for(thread_id) else {
            return Ok(());
        };
        let (event, checkpoint) = {
            let mut guard = buffer.lock().await;
            let event = if reasoning {
                guard.push_reasoning_segment(text, segment_id, now).await?
            } else {
                guard.push_text_segment(text, segment_id, now).await?
            };
            let checkpoint = guard.checkpoint_if_due(now).await?;
            (event, checkpoint)
        };
        self.bus.broadcast(EventEnvelope {
            seq: 0,
            stream_id: thread_stream_id(thread_id),
            event,
        });
        if let Some(checkpoint) = checkpoint {
            let transaction = self.storage.write_pool().begin().await?;
            self.finalize(
                transaction,
                thread_id,
                &[("checkpoint", checkpoint)],
                None,
                now,
            )
            .await?;
        }
        Ok(())
    }
    pub(super) async fn agent_tool_started(
        &self,
        thread_id: &str,
        turn_id: &str,
        tool_call_id: String,
        name: String,
        input: Value,
        now: i64,
    ) -> Result<(), CoreError> {
        let progress = if let Some(buffer) = self.bus.buffer_for(thread_id) {
            let mut guard = buffer.lock().await;
            guard.tool_started_with_input(&tool_call_id, &name, &input, now)
        } else {
            let classified = classify(&name, &input);
            ToolCallProgress {
                tool_call_id,
                name,
                status: ToolCallStatus::Running,
                output_preview: None,
                blob_sha256: None,
                category: Some(classified.category),
                title: classified.title,
                input: classified.display_input,
                input_truncated: classified.input_truncated,
                started_at: Some(now),
                finished_at: None,
                exit_code: None,
                metadata: classified.metadata,
            }
        };
        let event = ServerEvent::ToolProgress {
            thread_id: thread_id.to_owned(),
            turn_id: turn_id.to_owned(),
            progress,
        };
        let transaction = self.storage.write_pool().begin().await?;
        self.finalize(
            transaction,
            thread_id,
            &[("tool_progress", event)],
            None,
            now,
        )
        .await
    }
    pub(super) async fn agent_tool_input(
        &self,
        thread_id: &str,
        turn_id: &str,
        tool_call_id: String,
        input: Value,
        now: i64,
    ) -> Result<(), CoreError> {
        let Some(buffer) = self.bus.buffer_for(thread_id) else {
            return Ok(());
        };
        let progress = {
            let mut guard = buffer.lock().await;
            guard.tool_input(&tool_call_id, &input)
        };
        let Some(progress) = progress else {
            return Ok(());
        };
        let event = ServerEvent::ToolProgress {
            thread_id: thread_id.to_owned(),
            turn_id: turn_id.to_owned(),
            progress,
        };
        let transaction = self.storage.write_pool().begin().await?;
        self.finalize(
            transaction,
            thread_id,
            &[("tool_progress", event)],
            None,
            now,
        )
        .await
    }
    pub(super) async fn agent_tool_output(
        &self,
        thread_id: &str,
        tool_call_id: String,
        chunk: String,
        now: i64,
    ) -> Result<(), CoreError> {
        let Some(buffer) = self.bus.buffer_for(thread_id) else {
            return Ok(());
        };
        let event = {
            let mut guard = buffer.lock().await;
            guard.push_tool_output(&tool_call_id, &chunk).await?
        };
        if let Some(event) = event {
            let transaction = self.storage.write_pool().begin().await?;
            self.finalize(
                transaction,
                thread_id,
                &[("tool_progress", event)],
                None,
                now,
            )
            .await?;
        }
        Ok(())
    }
    pub(super) async fn agent_tool_completed(
        &self,
        thread_id: &str,
        turn_id: &str,
        tool_call_id: String,
        completion: ToolCompletion,
        now: i64,
    ) -> Result<(), CoreError> {
        let ToolCompletion {
            status,
            output_preview,
            exit_code,
            metadata,
        } = completion;
        let Some(buffer) = self.bus.buffer_for(thread_id) else {
            return Ok(());
        };
        let (progress, checkpoint) = {
            let mut guard = buffer.lock().await;
            if let Some(preview) = output_preview
                .as_deref()
                .filter(|preview| !preview.is_empty())
            {
                // An adapter may report a tool's result only in its terminal frame; route it
                // through the buffer so the preview, and any spilled blob, reaches the client.
                guard.push_completion_output(&tool_call_id, preview).await?;
            }
            guard.tool_completed_with_evidence(
                &tool_call_id,
                status,
                exit_code,
                metadata.clone(),
                now,
            );
            let progress = guard
                .snapshot()
                .active_tools
                .into_iter()
                .find(|tool| tool.tool_call_id == tool_call_id)
                .unwrap_or(ToolCallProgress {
                    tool_call_id,
                    name: String::new(),
                    status,
                    output_preview,
                    blob_sha256: None,
                    category: None,
                    title: None,
                    input: None,
                    input_truncated: None,
                    started_at: None,
                    finished_at: Some(now),
                    exit_code,
                    metadata,
                });
            let checkpoint = guard.checkpoint_if_due(now).await?;
            (progress, checkpoint)
        };
        let progress_event = ServerEvent::ToolProgress {
            thread_id: thread_id.to_owned(),
            turn_id: turn_id.to_owned(),
            progress,
        };
        let mut events = vec![("tool_progress", progress_event)];
        if let Some(checkpoint) = checkpoint {
            events.push(("checkpoint", checkpoint));
        }
        let transaction = self.storage.write_pool().begin().await?;
        self.finalize(transaction, thread_id, &events, None, now)
            .await
    }
    pub(super) async fn agent_approval_requested(
        &self,
        thread_id: &str,
        turn_id: &str,
        request_id: String,
        kind: ApprovalKind,
        request: ApprovalRequest,
        now: i64,
    ) -> Result<(), CoreError> {
        let approval_id = format!("{turn_id}:{request_id}");
        let approval = Approval {
            approval_id: approval_id.clone(),
            thread_id: thread_id.to_owned(),
            turn_id: turn_id.to_owned(),
            subagent_id: None,
            kind,
            status: ApprovalStatus::Pending,
            request: request.clone(),
            decision: None,
            resolved_by_client: None,
            created_at: now,
            resolved_at: None,
        };
        let mut transaction = self.storage.write_pool().begin().await?;
        sqlx::query(
            "INSERT INTO proj_approvals \
             (approval_id, thread_id, turn_id, kind, status, request_json, created_at) \
             VALUES (?, ?, ?, ?, 'pending', ?, ?)",
        )
        .bind(&approval_id)
        .bind(thread_id)
        .bind(turn_id)
        .bind(kind.as_str())
        .bind(serde_json::to_string(&request)?)
        .bind(now)
        .execute(&mut *transaction)
        .await?;
        sqlx::query("UPDATE proj_turns SET status = 'waiting_approval' WHERE turn_id = ?")
            .bind(turn_id)
            .execute(&mut *transaction)
            .await?;
        sqlx::query(
            "UPDATE proj_threads SET status = 'waiting_approval', updated_at = ? \
             WHERE thread_id = ?",
        )
        .bind(now)
        .bind(thread_id)
        .execute(&mut *transaction)
        .await?;
        let thread_after = load_thread(&mut transaction, thread_id)
            .await?
            .ok_or(CoreError::NotFound)?;
        self.finalize(
            transaction,
            thread_id,
            &[
                (
                    "approval_requested",
                    ServerEvent::ApprovalRequested {
                        approval: approval.clone(),
                    },
                ),
                (
                    "thread_updated",
                    ServerEvent::ThreadUpdated {
                        thread: thread_after,
                    },
                ),
            ],
            None,
            now,
        )
        .await?;
        self.bus.insert_pending_approval(&approval);
        if approval.kind == ApprovalKind::UserInputQuestion
            && let Some(buffer) = self.bus.buffer_for(thread_id)
        {
            let mut guard = buffer.lock().await;
            if guard.turn_id() == turn_id {
                guard.record_user_question_requested(&approval, now);
            }
        }
        Ok(())
    }
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn agent_subagent_started(
        &self,
        turn: &Turn,
        subagent_id: String,
        parent_tool_call_id: Option<String>,
        title: String,
        prompt: String,
        capabilities: SubagentCapabilities,
        now: i64,
    ) -> Result<(), CoreError> {
        let mut transaction = self.storage.write_pool().begin().await?;
        // A provider-native child session can be reused by a follow-up launch after it reported a
        // terminal state. The same run is reopened for the new round instead of inserting a second
        // row, so its ordered items and cursor stay continuous.
        let run = match Storage::get_subagent_in_tx(&mut transaction, &subagent_id).await? {
            Some(mut run) => {
                run.status = SubagentStatus::Running;
                run.progress = None;
                run.result_preview = None;
                run.error_code = None;
                run.finished_at = None;
                Storage::update_subagent_run_in_tx(&mut transaction, &run).await?;
                run
            }
            None => {
                let run = SubagentRun {
                    subagent_id,
                    thread_id: turn.thread_id.clone(),
                    parent_turn_id: Some(turn.turn_id.clone()),
                    parent_tool_call_id,
                    provider: turn.provider.clone(),
                    model: turn.model.clone(),
                    title,
                    prompt,
                    status: SubagentStatus::Running,
                    progress: None,
                    result_preview: None,
                    error_code: None,
                    started_at: now,
                    finished_at: None,
                    capabilities,
                    item_count: 0,
                    last_sequence: 0,
                };
                Storage::insert_subagent_run_in_tx(&mut transaction, &run).await?;
                run
            }
        };
        self.finalize(
            transaction,
            &run.thread_id,
            &[(
                "subagent_started",
                ServerEvent::SubagentStarted { run: run.clone() },
            )],
            None,
            now,
        )
        .await?;
        if let Some(buffer) = self.bus.buffer_for(&run.thread_id) {
            let mut guard = buffer.lock().await;
            if guard.turn_id() == turn.turn_id {
                guard.record_subagent_started(&run.subagent_id, now);
            }
        }
        Ok(())
    }
    pub(super) async fn agent_subagent_progress(
        &self,
        subagent_id: &str,
        progress: String,
        _now: i64,
    ) -> Result<(), CoreError> {
        let mut transaction = self.storage.write_pool().begin().await?;
        let Some(mut run) = Storage::get_subagent_in_tx(&mut transaction, subagent_id).await?
        else {
            return Ok(());
        };
        if subagents::run_is_terminal(run.status) {
            return Ok(());
        }
        run.progress = Some(progress);
        Storage::update_subagent_run_in_tx(&mut transaction, &run).await?;
        transaction.commit().await?;
        Ok(())
    }
    pub(super) async fn agent_subagent_item(
        &self,
        thread_id: &str,
        subagent_id: &str,
        kind: SubagentItemKind,
        text: String,
        blob_sha256: Option<String>,
        now: i64,
    ) -> Result<(), CoreError> {
        let mut transaction = self.storage.write_pool().begin().await?;
        let Some(mut run) = Storage::get_subagent_in_tx(&mut transaction, subagent_id).await?
        else {
            return Ok(());
        };
        if subagents::run_is_terminal(run.status) {
            return Ok(());
        }
        let mut cursor = SubagentCursor::resume(run.item_count, run.last_sequence);
        let (ordinal, sequence) = cursor.advance();
        let (bounded, cut_now) = subagents::bounded_item_text(&text);
        let blob_sha256 = match blob_sha256 {
            Some(digest) => Some(digest),
            None if cut_now => Some(self.blobs.put(text.as_bytes()).await?),
            None => None,
        };
        let item = SubagentItem {
            item_id: uuid::Uuid::now_v7().to_string(),
            ordinal,
            sequence,
            kind,
            text: bounded,
            text_truncated: cut_now,
            blob_sha256,
            created_at: now,
        };
        Storage::insert_subagent_item_in_tx(&mut transaction, subagent_id, &item).await?;
        run.item_count = cursor.item_count();
        run.last_sequence = cursor.last_sequence();
        Storage::update_subagent_run_in_tx(&mut transaction, &run).await?;
        self.finalize(
            transaction,
            thread_id,
            &[(
                "subagent_delta",
                ServerEvent::SubagentDelta {
                    thread_id: thread_id.to_owned(),
                    subagent_id: subagent_id.to_owned(),
                    item: item.clone(),
                },
            )],
            None,
            now,
        )
        .await?;
        Ok(())
    }
    pub(super) async fn agent_subagent_completed(
        &self,
        subagent_id: &str,
        status: SubagentStatus,
        result_preview: Option<String>,
        error_code: Option<String>,
        now: i64,
    ) -> Result<(), CoreError> {
        let mut transaction = self.storage.write_pool().begin().await?;
        let Some(mut run) = Storage::get_subagent_in_tx(&mut transaction, subagent_id).await?
        else {
            return Ok(());
        };
        if subagents::run_is_terminal(run.status) {
            return Ok(());
        }
        let resolved_preview = if let Some(preview) = result_preview
            .map(|text| text.trim().to_owned())
            .filter(|text| !text.is_empty())
        {
            Some(preview)
        } else if status == SubagentStatus::Completed {
            let rows: Vec<(String, String)> = sqlx::query_as(
                "SELECT kind, text FROM proj_subagent_items \
                 WHERE subagent_id = ? \
                 ORDER BY ordinal ASC, sequence ASC",
            )
            .bind(subagent_id)
            .fetch_all(&mut *transaction)
            .await?;
            let mut joined = String::new();
            let mut prev_was_message = false;
            for (kind, text) in rows {
                if kind == "message" {
                    if !joined.is_empty()
                        && !prev_was_message
                        && !joined.ends_with('\n')
                        && !text.starts_with('\n')
                    {
                        joined.push_str("\n\n");
                    }
                    joined.push_str(&text);
                    prev_was_message = true;
                } else {
                    prev_was_message = false;
                }
            }
            let trimmed = joined.trim();
            if trimmed.is_empty() {
                None
            } else {
                const MAX_PREVIEW_BYTES: usize = 1600;
                if trimmed.len() <= MAX_PREVIEW_BYTES {
                    Some(trimmed.to_owned())
                } else {
                    let mut end = MAX_PREVIEW_BYTES;
                    while end > 0 && !trimmed.is_char_boundary(end) {
                        end -= 1;
                    }
                    Some(format!("{}…", &trimmed[..end]))
                }
            }
        } else {
            None
        };
        run.status = status;
        run.progress = None;
        run.result_preview = resolved_preview;
        run.error_code = error_code;
        run.finished_at = Some(now);
        Storage::update_subagent_run_in_tx(&mut transaction, &run).await?;
        let thread_id = run.thread_id.clone();
        self.finalize(
            transaction,
            &thread_id,
            &[(
                "subagent_completed",
                ServerEvent::SubagentCompleted {
                    thread_id: thread_id.clone(),
                    run: run.clone(),
                },
            )],
            None,
            now,
        )
        .await?;
        Ok(())
    }
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn agent_child_approval_requested(
        &self,
        thread_id: &str,
        turn_id: &str,
        subagent_id: String,
        request_id: String,
        kind: ApprovalKind,
        request: ApprovalRequest,
        now: i64,
    ) -> Result<(), CoreError> {
        let approval_id = format!("{turn_id}:{request_id}");
        let approval = Approval {
            approval_id: approval_id.clone(),
            thread_id: thread_id.to_owned(),
            turn_id: turn_id.to_owned(),
            subagent_id: Some(subagent_id),
            kind,
            status: ApprovalStatus::Pending,
            request: request.clone(),
            decision: None,
            resolved_by_client: None,
            created_at: now,
            resolved_at: None,
        };
        let mut transaction = self.storage.write_pool().begin().await?;
        sqlx::query(
            "INSERT INTO proj_approvals \
             (approval_id, thread_id, turn_id, subagent_id, kind, status, request_json, created_at) \
             VALUES (?, ?, ?, ?, ?, 'pending', ?, ?)",
        )
        .bind(&approval_id)
        .bind(thread_id)
        .bind(turn_id)
        .bind(approval.subagent_id.as_deref())
        .bind(kind.as_str())
        .bind(serde_json::to_string(&request)?)
        .bind(now)
        .execute(&mut *transaction)
        .await?;
        self.finalize(
            transaction,
            thread_id,
            &[(
                "approval_requested",
                ServerEvent::ApprovalRequested {
                    approval: approval.clone(),
                },
            )],
            None,
            now,
        )
        .await?;
        self.bus.insert_pending_approval(&approval);
        if approval.kind == ApprovalKind::UserInputQuestion
            && let Some(buffer) = self.bus.buffer_for(thread_id)
        {
            let mut guard = buffer.lock().await;
            if guard.turn_id() == turn_id {
                guard.record_user_question_requested(&approval, now);
            }
        }
        Ok(())
    }
    /// Persist one provider context compaction as a timeline divider.
    ///
    /// The divider is an activity rather than a tool row, so it never appears in tool category
    /// counts while still reaching the timeline with its token counts or failure reason.
    pub(super) async fn agent_context_compacted(
        &self,
        thread_id: &str,
        turn_id: &str,
        payload: ContextCompactionPayload,
        now: i64,
    ) -> Result<(), CoreError> {
        let activity = Activity {
            activity_id: uuid::Uuid::now_v7().to_string(),
            thread_id: thread_id.to_owned(),
            turn_id: Some(turn_id.to_owned()),
            kind: ActivityKind::ContextCompaction,
            summary: if payload.failed {
                "Context compaction failed".to_owned()
            } else {
                "Context compacted".to_owned()
            },
            payload: serde_json::to_value(payload)?,
            created_at: now,
        };
        let transaction = self.storage.write_pool().begin().await?;
        self.finalize(
            transaction,
            thread_id,
            &[("activity", ServerEvent::Activity { activity })],
            None,
            now,
        )
        .await
    }
    pub(super) async fn agent_turn_completed(
        &self,
        turn: Turn,
        usage: Option<braid_protocol::domain::TurnUsage>,
        now: i64,
    ) -> Result<(), CoreError> {
        let thread_id = turn.thread_id.clone();
        let turn_id = turn.turn_id.clone();
        // The hot buffer holds the only copy of the streamed text, reasoning, overflow digest and
        // tool calls, so snapshot it before the transaction opens and persist that same snapshot in
        // the row the completion event carries.
        let mut outputs = self.snapshot_outputs(&thread_id, &turn_id).await;
        outputs.assistant_blob_sha256 = self.complete_text_digest(&outputs).await?;

        let mut transaction = self.storage.write_pool().begin().await?;
        // A cancel, failure or credential abort can make the turn terminal after this completion
        // frame was queued. Claiming the completion with a guarded update detects that: a stale
        // frame then keeps the first terminal outcome, its outputs and its event stream instead of
        // flipping the row again and promoting or dispatching a successor for a turn that already
        // finished.
        let claimed = sqlx::query(
            "UPDATE proj_turns SET status = 'completed', finished_at = ? \
             WHERE turn_id = ? AND status NOT IN ('cancelled', 'interrupted', 'failed', 'completed')",
        )
        .bind(now)
        .bind(&turn_id)
        .execute(&mut *transaction)
        .await?;
        if claimed.rows_affected() == 0 {
            return Ok(());
        }
        let completed = Storage::update_turn_outputs_in_tx(
            &mut transaction,
            &turn_id,
            TurnStatus::Completed,
            outputs.assistant_message.as_deref(),
            outputs.reasoning_summary.as_deref(),
            outputs.assistant_blob_sha256.as_deref(),
            &outputs.tool_calls,
            &outputs.items,
            usage.as_ref(),
            None,
            now,
        )
        .await?;

        let current_thread = load_thread(&mut transaction, &thread_id)
            .await?
            .ok_or(CoreError::NotFound)?;
        let staged = list_staged(&mut transaction, &thread_id, &turn_id).await?;
        // A child the provider never reported as finished must not outlive its terminal parent.
        let closed_children = subagents::close_turn_child_runs(
            &mut transaction,
            &turn_id,
            SubagentStatus::Cancelled,
            now,
        )
        .await?;
        let mut events = vec![(
            "turn_completed",
            ServerEvent::TurnCompleted { turn: completed },
        )];
        for run in closed_children {
            events.push((
                "subagent_completed",
                ServerEvent::SubagentCompleted {
                    thread_id: run.thread_id.clone(),
                    run,
                },
            ));
        }
        let mut actions = Vec::new();
        let mut staged_turns = staged.into_iter();

        if let Some(mut promoted) = staged_turns.next() {
            sqlx::query(
                "UPDATE proj_turns SET status = 'preparing', steer_when_ready_turn_id = NULL, \
                 queue_position = NULL WHERE turn_id = ?",
            )
            .bind(&promoted.turn_id)
            .execute(&mut *transaction)
            .await?;
            sqlx::query(
                "UPDATE proj_threads SET status = 'preparing', updated_at = ? WHERE thread_id = ?",
            )
            .bind(now)
            .bind(&thread_id)
            .execute(&mut *transaction)
            .await?;
            promoted.status = TurnStatus::Preparing;
            promoted.steer_when_ready_turn_id = None;
            promoted.queue_position = None;
            // Whatever could not be handed to the promoted turn becomes an ordinary queued turn,
            // because a finished target can no longer receive a staged message.
            let demoted =
                demote_staged(&mut transaction, &thread_id, staged_turns.collect()).await?;

            let thread_after = load_thread(&mut transaction, &thread_id)
                .await?
                .ok_or(CoreError::NotFound)?;
            let cwd = thread_cwd(&mut transaction, &thread_after).await?;
            let queued_turn_ids = queued_ids(&mut transaction, &thread_id).await?;
            events.push((
                "turn_started",
                ServerEvent::TurnStarted {
                    turn: promoted.clone(),
                },
            ));
            events.push((
                "thread_updated",
                ServerEvent::ThreadUpdated {
                    thread: thread_after.clone(),
                },
            ));
            for turn in demoted {
                events.push(("turn_updated", ServerEvent::TurnUpdated { turn }));
            }
            events.push((
                "queue_changed",
                ServerEvent::QueueChanged {
                    thread_id: thread_id.clone(),
                    queue_held: thread_after.queue_held,
                    queued_turn_ids,
                },
            ));
            actions.push(Action::Dispatch {
                thread: Box::new(thread_after),
                turn: Box::new(promoted),
                cwd,
                handoff: None,
            });
        } else if current_thread.status == ThreadStatus::AuthRequired {
            // A missing credential outlives the turn, so the thread stays actionable instead of
            // silently draining its queue.
        } else if !current_thread.queue_held {
            if let Some((next, thread_after)) =
                auto_dequeue(&mut transaction, &thread_id, now).await?
            {
                let cwd = thread_cwd(&mut transaction, &thread_after).await?;
                events.push((
                    "turn_started",
                    ServerEvent::TurnStarted { turn: next.clone() },
                ));
                events.push((
                    "thread_updated",
                    ServerEvent::ThreadUpdated {
                        thread: thread_after.clone(),
                    },
                ));
                actions.push(Action::Dispatch {
                    thread: Box::new(thread_after),
                    turn: Box::new(next),
                    cwd,
                    handoff: None,
                });
            } else {
                sqlx::query(
                    "UPDATE proj_threads SET status = 'idle', updated_at = ? WHERE thread_id = ?",
                )
                .bind(now)
                .bind(&thread_id)
                .execute(&mut *transaction)
                .await?;
                let thread_after = load_thread(&mut transaction, &thread_id)
                    .await?
                    .ok_or(CoreError::NotFound)?;
                events.push((
                    "thread_updated",
                    ServerEvent::ThreadUpdated {
                        thread: thread_after,
                    },
                ));
            }
        } else {
            sqlx::query(
                "UPDATE proj_threads SET status = 'idle', updated_at = ? WHERE thread_id = ?",
            )
            .bind(now)
            .bind(&thread_id)
            .execute(&mut *transaction)
            .await?;
            let thread_after = load_thread(&mut transaction, &thread_id)
                .await?
                .ok_or(CoreError::NotFound)?;
            events.push((
                "thread_updated",
                ServerEvent::ThreadUpdated {
                    thread: thread_after,
                },
            ));
        }

        self.finalize(transaction, &thread_id, &events, None, now)
            .await?;
        self.bus.remove_buffer(&thread_id);
        self.execute(actions).await;
        Ok(())
    }

    /// The code a failed turn reports.
    ///
    /// A provider names its own transport failures, so a directory that disappeared mid-turn
    /// arrives as an opaque code such as `unknown`. When the thread's workspace no longer exists,
    /// that state is the actionable cause, so the turn keeps one stable code for it: an active
    /// worktree whose checkout was removed mid-turn is `workspace_removed`, while a checkout that
    /// was already gone before the provider started keeps `workspace_missing`.
    fn effective_error_code(
        workspace: Option<&Workspace>,
        started: bool,
        error_code: String,
    ) -> String {
        const MISSING: &str = "workspace_missing";
        const REMOVED: &str = "workspace_removed";
        let Some(workspace) = workspace else {
            return error_code;
        };
        if Path::new(&workspace.worktree_path).is_dir() {
            return error_code;
        }
        if checkout_is_removed(workspace) && started {
            REMOVED.to_owned()
        } else {
            MISSING.to_owned()
        }
    }

    pub(super) async fn agent_turn_failed(
        &self,
        turn: Turn,
        error_code: String,
        message: String,
        now: i64,
    ) -> Result<(), CoreError> {
        // One terminal transition per turn: a failure that follows an auth abort or a completion
        // must not rewrite the outputs the first transition persisted.
        if is_terminal(turn.status) {
            return Ok(());
        }
        let thread_id = turn.thread_id.clone();
        let turn_id = turn.turn_id.clone();
        // The workspace decides both the reported code and whether the failure is the removal of
        // the checkout, so it is read once for the whole transition.
        let workspace = match self.storage.get_thread(&thread_id).await {
            Ok(Some(thread)) => self.storage.get_workspace(&thread.workspace_id).await?,
            _ => None,
        };
        let checkout_removed = workspace.as_ref().is_some_and(checkout_is_removed);
        let error_code =
            Self::effective_error_code(workspace.as_ref(), turn.started_at.is_some(), error_code);
        tracing::warn!(
            thread_id = %thread_id,
            turn_id = %turn_id,
            error_code = %error_code,
            message = %message,
            "agent turn failed"
        );
        let outputs = self.snapshot_outputs(&thread_id, &turn_id).await;

        let mut transaction = self.storage.write_pool().begin().await?;
        let failed = Storage::update_turn_outputs_in_tx(
            &mut transaction,
            &turn_id,
            TurnStatus::Failed,
            outputs.assistant_message.as_deref(),
            outputs.reasoning_summary.as_deref(),
            outputs.assistant_blob_sha256.as_deref(),
            &outputs.tool_calls,
            &outputs.items,
            None,
            Some(&error_code),
            now,
        )
        .await?;
        let approvals =
            cancel_pending_approvals(&mut transaction, &thread_id, &turn_id, now).await?;
        let mut events = vec![("turn_updated", ServerEvent::TurnUpdated { turn: failed })];
        let mut removed = None;
        if checkout_removed {
            // A checkout that disappeared outside Braid is terminal for its workspace: the failed
            // turn keeps its buffered outputs, the record is cleaned and the thread becomes
            // actionable instead of holding a queue nothing can drain.
            let workspace = workspace.as_ref().ok_or(CoreError::NotFound)?;
            let cleanup = self
                .clean_removed_workspace(&mut transaction, workspace, now)
                .await?;
            for turn in &cleanup.cancelled_turns {
                events.push((
                    "turn_updated",
                    ServerEvent::TurnUpdated { turn: turn.clone() },
                ));
            }
            let summary = if turn.started_at.is_some() {
                "Workspace removed during the turn; the checkout is no longer available."
            } else {
                "Workspace directory is missing; the turn could not start."
            };
            events.push((
                "activity",
                ServerEvent::Activity {
                    activity: Activity {
                        activity_id: uuid::Uuid::now_v7().to_string(),
                        thread_id: thread_id.clone(),
                        turn_id: Some(turn_id.clone()),
                        kind: ActivityKind::System,
                        summary: summary.to_owned(),
                        payload: json!({
                            "workspace_id": cleanup.workspace.workspace_id,
                            "error_code": error_code,
                        }),
                        created_at: now,
                    },
                },
            ));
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
            removed = Some(cleanup);
        } else {
            sqlx::query(
                "UPDATE proj_threads SET status = 'error', queue_held = 1, updated_at = ? \
                 WHERE thread_id = ?",
            )
            .bind(now)
            .bind(&thread_id)
            .execute(&mut *transaction)
            .await?;
            // A staged message can never reach a failed turn, so it becomes an ordinary queued turn
            // instead of keeping a marker that points at a finished turn.
            let staged = list_staged(&mut transaction, &thread_id, &turn_id).await?;
            let demoted = demote_staged(&mut transaction, &thread_id, staged).await?;
            let thread_after = load_thread(&mut transaction, &thread_id)
                .await?
                .ok_or(CoreError::NotFound)?;
            let queued_turn_ids = queued_ids(&mut transaction, &thread_id).await?;
            for turn in demoted {
                events.push(("turn_updated", ServerEvent::TurnUpdated { turn }));
            }
            events.push((
                "thread_updated",
                ServerEvent::ThreadUpdated {
                    thread: thread_after,
                },
            ));
            // The queue stays held for this terminal transition, emitted once whether or not a
            // staged message had to be demoted into it.
            events.push((
                "queue_changed",
                ServerEvent::QueueChanged {
                    thread_id: thread_id.clone(),
                    queue_held: true,
                    queued_turn_ids,
                },
            ));
        }
        for approval in &approvals {
            events.push((
                "approval_resolved",
                ServerEvent::ApprovalResolved {
                    approval: approval.clone(),
                },
            ));
        }
        // A child still running under a failed turn is closed with the same commit.
        let closed_children = subagents::close_turn_child_runs(
            &mut transaction,
            &turn_id,
            SubagentStatus::Failed,
            now,
        )
        .await?;
        for run in closed_children {
            events.push((
                "subagent_completed",
                ServerEvent::SubagentCompleted {
                    thread_id: run.thread_id.clone(),
                    run,
                },
            ));
        }
        self.finalize(transaction, &thread_id, &events, None, now)
            .await?;
        if let Some(cleanup) = removed {
            self.publish_notices(cleanup.notices).await;
            self.execute(cleanup.actions).await;
        }
        self.release_terminal_state(TerminalCleanup {
            thread_id,
            cancelled_approvals: approvals,
        });
        Ok(())
    }
    pub(super) async fn agent_auth_required(
        &self,
        turn: Turn,
        message: String,
        now: i64,
    ) -> Result<(), CoreError> {
        // One terminal transition per turn: an auth abort after another terminal outcome must not
        // rewrite that outcome's persisted outputs.
        if is_terminal(turn.status) {
            return Ok(());
        }
        let thread_id = turn.thread_id.clone();
        let turn_id = turn.turn_id.clone();
        let provider = turn.provider.clone();
        let outputs = self.snapshot_outputs(&thread_id, &turn_id).await;

        let mut transaction = self.storage.write_pool().begin().await?;
        let failed = Storage::update_turn_outputs_in_tx(
            &mut transaction,
            &turn_id,
            TurnStatus::Failed,
            outputs.assistant_message.as_deref(),
            outputs.reasoning_summary.as_deref(),
            outputs.assistant_blob_sha256.as_deref(),
            &outputs.tool_calls,
            &outputs.items,
            None,
            Some("auth_required"),
            now,
        )
        .await?;
        sqlx::query(
            "UPDATE proj_threads SET status = 'auth_required', queue_held = 1, updated_at = ? \
             WHERE thread_id = ?",
        )
        .bind(now)
        .bind(&thread_id)
        .execute(&mut *transaction)
        .await?;
        let approvals =
            cancel_pending_approvals(&mut transaction, &thread_id, &turn_id, now).await?;
        // No staged message can reach a turn that lost its credentials, so it rejoins the queue
        // without a marker that would point at a finished turn.
        let staged = list_staged(&mut transaction, &thread_id, &turn_id).await?;
        let demoted = demote_staged(&mut transaction, &thread_id, staged).await?;
        let thread_after = load_thread(&mut transaction, &thread_id)
            .await?
            .ok_or(CoreError::NotFound)?;
        let queued_turn_ids = queued_ids(&mut transaction, &thread_id).await?;

        let mut events = vec![("turn_updated", ServerEvent::TurnUpdated { turn: failed })];
        for turn in demoted {
            events.push(("turn_updated", ServerEvent::TurnUpdated { turn }));
        }
        for approval in &approvals {
            events.push((
                "approval_resolved",
                ServerEvent::ApprovalResolved {
                    approval: approval.clone(),
                },
            ));
        }
        events.push((
            "thread_updated",
            ServerEvent::ThreadUpdated {
                thread: thread_after,
            },
        ));
        events.push((
            "queue_changed",
            ServerEvent::QueueChanged {
                thread_id: thread_id.clone(),
                queue_held: true,
                queued_turn_ids,
            },
        ));
        events.push((
            "auth_required",
            ServerEvent::AuthRequired {
                thread_id: thread_id.clone(),
                provider: provider.clone(),
                message: message.clone(),
            },
        ));
        events.push((
            "activity",
            ServerEvent::Activity {
                activity: Activity {
                    activity_id: uuid::Uuid::now_v7().to_string(),
                    thread_id: thread_id.clone(),
                    turn_id: Some(turn_id.clone()),
                    kind: ActivityKind::AuthRequired,
                    summary: format!("{provider} requires authentication before it can continue"),
                    payload: json!({ "provider": provider, "message": message }),
                    created_at: now,
                },
            },
        ));
        // A credential abort also ends any child run it left live.
        let closed_children = subagents::close_turn_child_runs(
            &mut transaction,
            &turn_id,
            SubagentStatus::Failed,
            now,
        )
        .await?;
        for run in closed_children {
            events.push((
                "subagent_completed",
                ServerEvent::SubagentCompleted {
                    thread_id: run.thread_id.clone(),
                    run,
                },
            ));
        }
        self.finalize(transaction, &thread_id, &events, None, now)
            .await?;
        self.release_terminal_state(TerminalCleanup {
            thread_id,
            cancelled_approvals: approvals,
        });
        Ok(())
    }
    /// Capture the durable outputs of a thread's hot buffer before a terminal transaction opens.
    ///
    /// The snapshot is taken while the turn is still live so the transaction writes the same text,
    /// reasoning, overflow digest and tool calls that the final event will carry. A buffer that
    /// belongs to a later turn of the same thread is ignored: only the terminating turn's own
    /// output may become its durable record.
    pub(super) async fn snapshot_outputs(&self, thread_id: &str, turn_id: &str) -> BufferedOutputs {
        let Some(buffer) = self.bus.buffer_for(thread_id) else {
            return BufferedOutputs::default();
        };
        let guard = buffer.lock().await;
        if guard.turn_id() != turn_id {
            return BufferedOutputs::default();
        }
        BufferedOutputs {
            assistant_message: non_empty(guard.assistant_text()),
            reasoning_summary: non_empty(guard.reasoning_text()),
            assistant_blob_sha256: guard.overflow_blob_sha256().map(str::to_owned),
            tool_calls: guard.tool_calls(),
            items: guard.items(),
        }
    }
    /// Digest addressing a completed turn's whole assistant answer.
    ///
    /// A stream that overflowed the hot buffer keeps only its newest trailing window in memory while
    /// `assistant_blob_sha256` names the prefix that already left it. Recomposing both and storing
    /// the result makes the persisted digest resolve to the complete answer instead of just the
    /// older part. A stream that never overflowed has no blob and keeps none.
    pub(super) async fn complete_text_digest(
        &self,
        outputs: &BufferedOutputs,
    ) -> Result<Option<String>, CoreError> {
        let Some(prefix) = outputs.assistant_blob_sha256.as_deref() else {
            return Ok(None);
        };
        let mut full = match self.blobs.get(prefix).await {
            Ok(bytes) => bytes,
            // A missing predecessor only loses history that is no longer reachable; the answer
            // written now still stays addressable.
            Err(CoreError::NotFound) => Vec::new(),
            Err(error) => return Err(error),
        };
        if let Some(trailing) = outputs.assistant_message.as_deref() {
            full.extend_from_slice(trailing.as_bytes());
        }
        Ok(Some(self.blobs.put(&full).await?))
    }
    /// Release the in-memory state of a turn whose terminal cleanup already committed.
    pub(super) fn release_terminal_state(&self, cleanup: TerminalCleanup) {
        self.release_approval_waiters(&cleanup.thread_id, &cleanup.cancelled_approvals);
        self.bus.remove_buffer(&cleanup.thread_id);
    }
    /// Drop the waiters and mirror entries of approvals that can no longer be resolved.
    pub(super) fn release_approval_waiters(&self, thread_id: &str, cancelled: &[Approval]) {
        for approval in cancelled {
            // A waiter is registered under the provider's request id, while the persisted approval
            // id prefixes it with the turn; both forms must stop being pending.
            let request_id = approval
                .approval_id
                .split_once(':')
                .map(|(_, request)| request)
                .unwrap_or(&approval.approval_id);
            if !self.router.cancel(request_id) {
                tracing::debug!(
                    approval_id = %approval.approval_id,
                    "cancelled approval no longer had a waiting turn"
                );
            }
        }
        let ids: Vec<String> = cancelled
            .iter()
            .map(|approval| approval.approval_id.clone())
            .collect();
        self.bus.remove_pending_approvals(thread_id, &ids);
    }
}
