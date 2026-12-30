use super::leader_tool_policy::{
    OrchestratorLeaderToolDecision, evaluate_orchestrator_leader_tool_approval,
};
use super::*;
use crate::sync::MutexRecovery;

use crate::ports::WaitOutcome;
use crate::storage::{TurnWaitStart, TurnWaitUpdate};
use braid_protocol::domain::{ContextUsage, PermissionMode, TurnWaitKind};

/// Minimum spacing between two persisted non-terminal progress events of the same tool call.
const TOOL_PROGRESS_PERSIST_INTERVAL_MS: i64 = 250;

/// Error code persisted when a provider reports a finished turn without any answer text.
const EMPTY_ANSWER_ERROR_CODE: &str = "empty_response";
/// Reader-facing reason for a terminal turn that streamed no answer.
const EMPTY_ANSWER_MESSAGE: &str = "The provider finished the turn without returning an answer.";
/// Normalized error code for a provider execution torn down because its workspace disappeared.
const PROVIDER_SHUTDOWN_ERROR_CODE: &str = "execution_shutdown";

/// Whether a background task's wake policy allows a provider wake for its current outcome.
fn wake_policy_allows_wake(policy: BackgroundTaskWakePolicy, status: BackgroundTaskStatus) -> bool {
    match policy {
        BackgroundTaskWakePolicy::Never | BackgroundTaskWakePolicy::NotifyOnly => false,
        BackgroundTaskWakePolicy::OnCompletion => matches!(
            status,
            BackgroundTaskStatus::Completed | BackgroundTaskStatus::Failed
        ),
        BackgroundTaskWakePolicy::OnFailure => status == BackgroundTaskStatus::Failed,
        BackgroundTaskWakePolicy::Unknown => true,
    }
}

/// Whether a task outcome keeps serving the provider-native OpenCode wake path instead of a
/// host-directed completion wake.
fn uses_provider_native_task_wake(task: &BackgroundTaskSummary, provider: &str) -> bool {
    task.source == BackgroundTaskSource::ProviderJob
        && task.kind == BackgroundTaskKind::ProviderJob
        && task.class == BackgroundTaskClass::Task
        && provider == "opencode"
        && matches!(
            task.status,
            BackgroundTaskStatus::Completed | BackgroundTaskStatus::Failed
        )
}

/// Whether a background task outcome is terminal for wake notification.
fn is_terminal_background_task_status(status: BackgroundTaskStatus) -> bool {
    matches!(
        status,
        BackgroundTaskStatus::Completed
            | BackgroundTaskStatus::Failed
            | BackgroundTaskStatus::Cancelled
    )
}

/// One provider-reported background-job update to project onto a provider-job task.
pub(super) struct ProviderJobUpdate {
    job_id: String,
    title: Option<String>,
    command: Option<String>,
    output_preview: Option<String>,
    status: BackgroundTaskStatus,
}

/// The descriptive fields of a provider job kept while it awaits admission.
struct ProviderJobDraft {
    job_id: String,
    title: Option<String>,
    command: Option<String>,
    output_preview: Option<String>,
}

/// Turn identity and provider carried by one tool event into task projection.
pub(super) struct ToolTurnScope<'a> {
    thread_id: &'a str,
    turn_id: &'a str,
    turn_ordinal: Option<i64>,
    provider: &'a str,
}

/// Target identifiers of one tool call projected as a background task.
struct ToolTaskScope<'a> {
    thread_id: &'a str,
    turn_id: &'a str,
    turn_ordinal: Option<i64>,
    provider: &'a str,
    tool_call_id: &'a str,
}

/// Task fields carried by one projection of a tool call.
struct ToolTaskProjection<'a> {
    candidate: Option<TaskCandidate>,
    progress: &'a ToolCallProgress,
    status: BackgroundTaskStatus,
    terminal: bool,
    output_blob_sha256: Option<String>,
}

/// Truncate a turn failure message to at most 8192 bytes without splitting a UTF-8 character.
fn truncate_error_message(message: &str) -> &str {
    const MAX_BYTES: usize = 8192;
    truncate_utf8(message, MAX_BYTES)
}

/// Truncate `value` to at most `max_bytes` without splitting a UTF-8 character.
fn truncate_utf8(value: &str, max_bytes: usize) -> &str {
    if value.len() <= max_bytes {
        return value;
    }
    let mut end = max_bytes;
    while !value.is_char_boundary(end) {
        end -= 1;
    }
    &value[..end]
}

/// Largest stored wait id, summary and reference entry the host projects from provider events.
const MAX_WAIT_ID_BYTES: usize = 128;
const MAX_WAIT_SUMMARY_BYTES: usize = 512;
const MAX_WAIT_REFERENCES: usize = 64;
const MAX_WAIT_REFERENCE_BYTES: usize = 256;

/// Bounded provider wait fields carried by one normalized wait start or update.
pub(super) struct WaitEventFields {
    wait_id: String,
    kind: TurnWaitKind,
    summary: String,
    references: Vec<String>,
    deadline_at: i64,
}

/// Bound provider-controlled wait fields so adapter text can never grow the row or wire frame.
fn bound_wait_fields(
    wait_id: &str,
    summary: &str,
    references: Vec<String>,
) -> Option<(String, String, Vec<String>)> {
    let wait_id = truncate_utf8(wait_id, MAX_WAIT_ID_BYTES).to_owned();
    if wait_id.is_empty() {
        return None;
    }
    let summary = truncate_utf8(summary, MAX_WAIT_SUMMARY_BYTES).to_owned();
    let references = references
        .into_iter()
        .take(MAX_WAIT_REFERENCES)
        .map(|reference| truncate_utf8(&reference, MAX_WAIT_REFERENCE_BYTES).to_owned())
        .collect();
    Some((wait_id, summary, references))
}

impl Actor {
    pub(super) async fn handle_agent(
        &self,
        turn_id: String,
        event: NormalizedAgentEvent,
    ) -> Result<(), CoreError> {
        if matches!(
            event,
            NormalizedAgentEvent::TextDelta { .. }
                | NormalizedAgentEvent::ReasoningDelta { .. }
                | NormalizedAgentEvent::ToolOutput { .. }
        ) {
            return self.handle_streaming_agent(&turn_id, event).await;
        }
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
                self.agent_tool_started(&turn, tool_call_id, name, input, now)
                    .await
            }
            NormalizedAgentEvent::ToolInput {
                tool_call_id,
                input,
            } => {
                self.agent_tool_input(
                    ToolTurnScope {
                        thread_id: &thread_id,
                        turn_id: &turn_id,
                        turn_ordinal: Some(turn.ordinal),
                        provider: &turn.provider,
                    },
                    tool_call_id,
                    input,
                    now,
                )
                .await
            }
            NormalizedAgentEvent::ToolOutput {
                tool_call_id,
                chunk,
            } => {
                self.agent_tool_output(
                    ToolTurnScope {
                        thread_id: &thread_id,
                        turn_id: &turn_id,
                        turn_ordinal: Some(turn.ordinal),
                        provider: &turn.provider,
                    },
                    tool_call_id,
                    chunk,
                    now,
                )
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
                self.agent_tool_completed(
                    ToolTurnScope {
                        thread_id: &thread_id,
                        turn_id: &turn_id,
                        turn_ordinal: Some(turn.ordinal),
                        provider: &turn.provider,
                    },
                    tool_call_id,
                    completion,
                    now,
                )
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
                    &turn.provider,
                    &turn.model,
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
            NormalizedAgentEvent::ContextUsageUpdated {
                used_tokens,
                window_tokens,
            } => {
                self.agent_context_usage_updated(
                    &thread_id,
                    &turn.provider,
                    &turn.model,
                    used_tokens,
                    window_tokens,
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
            NormalizedAgentEvent::BackgroundJobStreamClosed { job_id } => {
                Box::pin(self.agent_background_job_stream_closed(&turn, job_id, now)).await
            }
            NormalizedAgentEvent::BackgroundJobUpdated {
                job_id,
                title,
                command,
                output_preview,
                status,
            } => {
                self.agent_background_job_updated(
                    &turn,
                    ProviderJobUpdate {
                        job_id,
                        title,
                        command,
                        output_preview,
                        status,
                    },
                    now,
                )
                .await
            }
            NormalizedAgentEvent::WaitStarted {
                wait_id,
                kind,
                summary,
                references,
                deadline_at,
            } => {
                self.agent_wait_started(
                    turn,
                    WaitEventFields {
                        wait_id,
                        kind,
                        summary,
                        references,
                        deadline_at,
                    },
                    now,
                )
                .await
            }
            NormalizedAgentEvent::WaitUpdated {
                wait_id,
                kind,
                summary,
                references,
                deadline_at,
            } => {
                self.agent_wait_updated(
                    turn,
                    WaitEventFields {
                        wait_id,
                        kind,
                        summary,
                        references,
                        deadline_at,
                    },
                    now,
                )
                .await
            }
            NormalizedAgentEvent::WakeRequested {
                wake_key,
                provider_session_id,
            } => {
                self.agent_wake_requested(turn, wake_key, provider_session_id, now)
                    .await
            }
            NormalizedAgentEvent::WaitEnded { wait_id, outcome } => {
                self.agent_wait_ended(turn, wait_id, outcome, now).await
            }
            NormalizedAgentEvent::Unknown => Ok(()),
        }
    }

    /// Handle one high-frequency streaming event from the in-memory active-turn table.
    ///
    /// A cache hit performs no SQLite query and no JSON decode; only a rare late event whose turn
    /// is absent from the table falls back to one lightweight `thread_id, status, ordinal` read.
    async fn handle_streaming_agent(
        &self,
        turn_id: &str,
        event: NormalizedAgentEvent,
    ) -> Result<(), CoreError> {
        let Some(meta) = self.active_turn_meta_or_query(turn_id).await? else {
            return Ok(());
        };
        if is_terminal(meta.status) {
            return Ok(());
        }
        let now = crate::now_ms();
        match event {
            NormalizedAgentEvent::TextDelta { text, segment_id } => {
                self.push_delta(&meta.thread_id, &text, segment_id.as_deref(), false, now)
                    .await
            }
            NormalizedAgentEvent::ReasoningDelta { text, segment_id } => {
                self.push_delta(&meta.thread_id, &text, segment_id.as_deref(), true, now)
                    .await
            }
            NormalizedAgentEvent::ToolOutput {
                tool_call_id,
                chunk,
            } => {
                self.agent_tool_output(
                    ToolTurnScope {
                        thread_id: &meta.thread_id,
                        turn_id,
                        turn_ordinal: Some(meta.ordinal),
                        provider: &meta.provider,
                    },
                    tool_call_id,
                    chunk,
                    now,
                )
                .await
            }
            _ => Ok(()),
        }
    }

    async fn active_turn_meta_or_query(
        &self,
        turn_id: &str,
    ) -> Result<Option<ActiveTurnMeta>, CoreError> {
        if let Some(meta) = self.active_turns.lock_or_recover().get(turn_id).cloned() {
            return Ok(Some(meta));
        }
        crate::metrics::global().record_delta_sql_query();
        let row = sqlx::query(
            "SELECT thread_id, status, ordinal, provider FROM proj_turns WHERE turn_id = ?",
        )
        .bind(turn_id)
        .fetch_optional(self.storage.read_pool())
        .await?;
        let Some(row) = row else {
            return Ok(None);
        };
        Ok(Some(ActiveTurnMeta {
            thread_id: row.try_get("thread_id")?,
            ordinal: row.try_get("ordinal")?,
            status: crate::runtime::parse_turn_status(&row.try_get::<String, _>("status")?),
            generation: 0,
            provider: row.try_get("provider")?,
        }))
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

        let mut transaction = self.storage.begin_write().await?;
        sqlx::query(
            "UPDATE proj_turns SET status = 'running', started_at = COALESCE(started_at, ?) \
             WHERE turn_id = ?",
        )
        .bind(now)
        .bind(&turn_id)
        .execute(&mut *transaction)
        .await?;
        sqlx::query(
            "UPDATE proj_threads SET status = 'working', completed_at = NULL, \
             provider_session_id = COALESCE(?, provider_session_id), updated_at = ? \
             WHERE thread_id = ?",
        )
        .bind(provider_session_id.as_deref())
        .bind(now)
        .bind(&thread_id)
        .execute(&mut *transaction)
        .await?;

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
        // Re-read after staged promotion/demotion so the emitted thread row carries a fresh count.
        let current_thread = load_thread(&mut transaction, &thread_id)
            .await?
            .ok_or(CoreError::NotFound)?;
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
            hook_event_id: None,
        });
        if let Some(checkpoint) = checkpoint {
            let transaction = self.storage.begin_write().await?;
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
        turn: &Turn,
        tool_call_id: String,
        name: String,
        input: Value,
        now: i64,
    ) -> Result<(), CoreError> {
        let thread_id = turn.thread_id.as_str();
        let turn_id = turn.turn_id.as_str();
        let turn_ordinal = Some(turn.ordinal);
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
        let candidate = background_tasks::classify_tool_call(&progress.name, &input);
        let mut transaction = self.storage.begin_write().await?;
        let task = self
            .project_background_tool(
                &mut transaction,
                ToolTaskScope {
                    thread_id,
                    turn_id,
                    turn_ordinal,
                    provider: &turn.provider,
                    tool_call_id: &progress.tool_call_id,
                },
                ToolTaskProjection {
                    candidate,
                    progress: &progress,
                    status: BackgroundTaskStatus::Running,
                    terminal: false,
                    output_blob_sha256: None,
                },
                now,
            )
            .await?;
        let mut events = vec![(
            "tool_progress",
            ServerEvent::ToolProgress {
                thread_id: thread_id.to_owned(),
                turn_id: turn_id.to_owned(),
                progress,
            },
        )];
        if let Some(task) = task {
            events.push((
                "background_task_updated",
                ServerEvent::BackgroundTaskUpdated { task },
            ));
        }
        self.finalize(transaction, thread_id, &events, None, now)
            .await
    }
    pub(super) async fn agent_tool_input(
        &self,
        scope: ToolTurnScope<'_>,
        tool_call_id: String,
        input: Value,
        now: i64,
    ) -> Result<(), CoreError> {
        let ToolTurnScope {
            thread_id,
            turn_id,
            turn_ordinal,
            provider,
        } = scope;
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
        let candidate = background_tasks::classify_tool_call(&progress.name, &input);
        let mut transaction = self.storage.begin_write().await?;
        let task = self
            .project_background_tool(
                &mut transaction,
                ToolTaskScope {
                    thread_id,
                    turn_id,
                    turn_ordinal,
                    provider,
                    tool_call_id: &progress.tool_call_id,
                },
                ToolTaskProjection {
                    candidate,
                    progress: &progress,
                    status: BackgroundTaskStatus::Running,
                    terminal: false,
                    output_blob_sha256: None,
                },
                now,
            )
            .await?;
        let mut events = vec![(
            "tool_progress",
            ServerEvent::ToolProgress {
                thread_id: thread_id.to_owned(),
                turn_id: turn_id.to_owned(),
                progress,
            },
        )];
        if let Some(task) = task {
            events.push((
                "background_task_updated",
                ServerEvent::BackgroundTaskUpdated { task },
            ));
        }
        self.finalize(transaction, thread_id, &events, None, now)
            .await
    }
    pub(super) async fn agent_tool_output(
        &self,
        scope: ToolTurnScope<'_>,
        tool_call_id: String,
        chunk: String,
        now: i64,
    ) -> Result<(), CoreError> {
        let ToolTurnScope {
            thread_id,
            turn_id,
            turn_ordinal,
            provider,
        } = scope;
        let Some(buffer) = self.bus.buffer_for(thread_id) else {
            return Ok(());
        };
        let event = {
            let mut guard = buffer.lock().await;
            guard.push_tool_output(&tool_call_id, &chunk).await?
        };
        let Some(event) = event else {
            return Ok(());
        };
        if !self.tool_progress_update_due(thread_id, &tool_call_id, now) {
            // Coalesced streaming output still reaches connected clients immediately; the hot
            // snapshot already holds the newest preview, and the next due/terminal commit persists.
            self.bus.broadcast(EventEnvelope {
                seq: 0,
                stream_id: thread_stream_id(thread_id),
                event,
                hook_event_id: None,
            });
            return Ok(());
        }
        let mut transaction = self.storage.begin_write().await?;
        let task = if self.background_update_due(&tool_call_id, now) {
            match &event {
                ServerEvent::ToolProgress { progress, .. } => {
                    self.project_background_tool(
                        &mut transaction,
                        ToolTaskScope {
                            thread_id,
                            turn_id,
                            turn_ordinal,
                            provider,
                            tool_call_id: &progress.tool_call_id,
                        },
                        ToolTaskProjection {
                            candidate: None,
                            progress,
                            status: BackgroundTaskStatus::Running,
                            terminal: false,
                            output_blob_sha256: None,
                        },
                        now,
                    )
                    .await?
                }
                _ => None,
            }
        } else {
            None
        };
        let mut events = vec![("tool_progress", event)];
        if let Some(task) = task {
            events.push((
                "background_task_updated",
                ServerEvent::BackgroundTaskUpdated { task },
            ));
        }
        self.finalize(transaction, thread_id, &events, None, now)
            .await
    }
    pub(super) async fn agent_tool_completed(
        &self,
        scope: ToolTurnScope<'_>,
        tool_call_id: String,
        completion: ToolCompletion,
        now: i64,
    ) -> Result<(), CoreError> {
        let ToolTurnScope {
            thread_id,
            turn_id,
            turn_ordinal,
            provider,
        } = scope;
        let ToolCompletion {
            status,
            output_preview,
            exit_code,
            metadata,
        } = completion;
        let Some(buffer) = self.bus.buffer_for(thread_id) else {
            return Ok(());
        };
        let (mut progress, checkpoint, pending_seal) = {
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
            let pending_seal = guard.take_tool_output_seal(&tool_call_id);
            let progress = guard
                .snapshot()
                .active_tools
                .into_iter()
                .find(|tool| tool.tool_call_id == tool_call_id)
                .unwrap_or(ToolCallProgress {
                    tool_call_id: tool_call_id.clone(),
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
            (progress, checkpoint, pending_seal)
        };
        let mut seal_failures = Vec::new();
        if let Some(pending) = pending_seal {
            match pending.seal().await {
                Ok(digest) => {
                    let mut guard = buffer.lock().await;
                    guard.apply_tool_output_seal(&tool_call_id, &digest);
                    if let Some(updated) = guard
                        .snapshot()
                        .active_tools
                        .into_iter()
                        .find(|tool| tool.tool_call_id == tool_call_id)
                    {
                        progress = updated;
                    }
                }
                Err(error) => {
                    tracing::warn!(
                        thread_id = %thread_id,
                        turn_id = %turn_id,
                        tool_call_id = %tool_call_id,
                        %error,
                        "sealing tool output blob failed"
                    );
                    seal_failures.push(format!("tool {tool_call_id}: {error}"));
                }
            }
        }
        self.clear_tool_progress_update(thread_id, &tool_call_id);
        // A command result above the inline cap stays addressable through the blob store even when
        // the hot buffer never spilled it; a spilled result already carries its digest.
        let mut output_blob_sha256 = progress.blob_sha256.clone();
        if output_blob_sha256.is_none()
            && let Some(preview) = progress
                .output_preview
                .as_deref()
                .filter(|preview| preview.len() > background_tasks::INLINE_OUTPUT_CAP_BYTES)
        {
            output_blob_sha256 = Some(self.blobs.put(preview.as_bytes()).await?);
        }
        let mut transaction = self.storage.begin_write().await?;
        let task = self
            .project_background_tool(
                &mut transaction,
                ToolTaskScope {
                    thread_id,
                    turn_id,
                    turn_ordinal,
                    provider,
                    tool_call_id: &progress.tool_call_id,
                },
                ToolTaskProjection {
                    candidate: None,
                    progress: &progress,
                    status: background_tasks::status_for_tool(status),
                    terminal: true,
                    output_blob_sha256,
                },
                now,
            )
            .await?;
        let mut events = vec![(
            "tool_progress",
            ServerEvent::ToolProgress {
                thread_id: thread_id.to_owned(),
                turn_id: turn_id.to_owned(),
                progress,
            },
        )];
        if !seal_failures.is_empty() {
            events.push((
                "activity",
                ServerEvent::Activity {
                    activity: blob_seal_failed_activity(thread_id, turn_id, &seal_failures, now),
                },
            ));
        }
        if let Some(checkpoint) = checkpoint {
            events.push(("checkpoint", checkpoint));
        }
        if let Some(task) = task {
            events.push((
                "background_task_updated",
                ServerEvent::BackgroundTaskUpdated { task },
            ));
        }
        self.finalize(transaction, thread_id, &events, None, now)
            .await?;
        Ok(())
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
        if kind == ApprovalKind::ToolApproval {
            let mut thread_transaction = self.storage.begin_write().await?;
            let auto_decision = load_thread(&mut thread_transaction, thread_id)
                .await?
                .filter(|thread| {
                    thread.team_mode == ThreadTeamMode::Orchestrator
                        && thread.permission_mode == PermissionMode::FullAccess
                })
                .map(|_| evaluate_orchestrator_leader_tool_approval(&request));
            drop(thread_transaction);
            if let Some(decision) = auto_decision {
                let outcome = match decision {
                    OrchestratorLeaderToolDecision::AutoApprove => {
                        tracing::info!(
                            %thread_id,
                            %turn_id,
                            %request_id,
                            tool = request.tool_name.as_deref().unwrap_or("unknown"),
                            "host auto-approved an allowed Orchestrator leader tool request"
                        );
                        ApprovalOutcome::Approved
                    }
                    OrchestratorLeaderToolDecision::AutoDeny => {
                        tracing::warn!(
                            %thread_id,
                            %turn_id,
                            %request_id,
                            tool = request.tool_name.as_deref().unwrap_or("unknown"),
                            "host auto-denied a non-allowlisted Orchestrator leader tool request"
                        );
                        ApprovalOutcome::Denied
                    }
                };
                self.router.resolve(
                    &request_id,
                    ApprovalDecision {
                        outcome,
                        modified_input: None,
                        answer: None,
                        answers: None,
                        answers_grouped: None,
                    },
                );
                return Ok(());
            }
        }
        let approval = Approval {
            approval_id: approval_id.clone(),
            thread_id: thread_id.to_owned(),
            turn_id: turn_id.to_owned(),
            subagent_id: None,
            agent_team_worker_id: None,
            kind,
            status: ApprovalStatus::Pending,
            request: request.clone(),
            decision: None,
            resolved_by_client: None,
            created_at: now,
            resolved_at: None,
        };
        let mut transaction = self.storage.begin_write().await?;
        sqlx::query(
            "INSERT INTO proj_approvals \
             (approval_id, thread_id, turn_id, agent_team_worker_id, kind, status, request_json, created_at) \
             VALUES (?, ?, ?, ?, ?, 'pending', ?, ?)",
        )
        .bind(&approval_id)
        .bind(thread_id)
        .bind(turn_id)
        .bind(approval.agent_team_worker_id.as_deref())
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
            "UPDATE proj_threads SET status = 'waiting_approval', completed_at = NULL, \
             updated_at = ? WHERE thread_id = ?",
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
        if let Some(buffer) = self.bus.buffer_for(thread_id) {
            let mut guard = buffer.lock().await;
            if guard.turn_id() == turn_id {
                guard.mark_first_token(now);
                if approval.kind == ApprovalKind::UserInputQuestion {
                    guard.record_user_question_requested(&approval, now);
                }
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
        let mut transaction = self.storage.begin_write().await?;
        // A provider-native child session can be reused by a follow-up launch after it reported a
        // terminal state. The same run is reopened for the new round instead of inserting a second
        // row, so its ordered items and cursor stay continuous.
        let run = match Storage::get_subagent_in_tx(&mut transaction, &subagent_id).await? {
            Some(mut run) => {
                run.status = SubagentStatus::Running;
                // A follow-up round or an exact child-identity calibration can name a different
                // launching tool call than the FIFO pairing first recorded.
                run.parent_tool_call_id = parent_tool_call_id.clone();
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
                    changed_files: Vec::new(),
                    browser_session_id: None,
                    browser_run_id: None,
                    isolated_browser_only: false,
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
        let mut transaction = self.storage.begin_write().await?;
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
        let mut transaction = self.storage.begin_write().await?;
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
        let mut transaction = self.storage.begin_write().await?;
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
            agent_team_worker_id: None,
            kind,
            status: ApprovalStatus::Pending,
            request: request.clone(),
            decision: None,
            resolved_by_client: None,
            created_at: now,
            resolved_at: None,
        };
        let mut transaction = self.storage.begin_write().await?;
        sqlx::query(
            "INSERT INTO proj_approvals \
             (approval_id, thread_id, turn_id, subagent_id, agent_team_worker_id, kind, status, \
              request_json, created_at) \
             VALUES (?, ?, ?, ?, ?, ?, 'pending', ?, ?)",
        )
        .bind(&approval_id)
        .bind(thread_id)
        .bind(turn_id)
        .bind(approval.subagent_id.as_deref())
        .bind(approval.agent_team_worker_id.as_deref())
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
        turn_provider: &str,
        turn_model: &str,
        payload: ContextCompactionPayload,
        now: i64,
    ) -> Result<(), CoreError> {
        let compacted_usage = if payload.failed {
            None
        } else {
            payload.after_tokens
        };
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
        let mut transaction = self.storage.begin_write().await?;
        let mut events: Vec<(&'static str, ServerEvent)> =
            vec![("activity", ServerEvent::Activity { activity })];
        if let Some(after_tokens) = compacted_usage
            && let Some(thread) = load_thread(&mut transaction, thread_id).await?
            && thread.provider == turn_provider
            && thread.model == turn_model
            && let Some(current) = thread.context_usage
            && current.window_tokens > 0
            && current.used_tokens != after_tokens
        {
            let usage = ContextUsage {
                used_tokens: after_tokens,
                window_tokens: current.window_tokens,
            };
            Storage::update_thread_context_usage_in_tx(
                &mut transaction,
                thread_id,
                Some(&usage),
                now,
            )
            .await?;
            let thread_after = load_thread(&mut transaction, thread_id)
                .await?
                .ok_or(CoreError::NotFound)?;
            events.push((
                "thread_updated",
                ServerEvent::ThreadUpdated {
                    thread: thread_after,
                },
            ));
        }
        self.finalize(transaction, thread_id, &events, None, now)
            .await
    }

    /// Persist the latest context-window occupancy reported by the main turn's provider.
    pub(super) async fn agent_context_usage_updated(
        &self,
        thread_id: &str,
        turn_provider: &str,
        turn_model: &str,
        used_tokens: u64,
        window_tokens: u64,
        now: i64,
    ) -> Result<(), CoreError> {
        if window_tokens == 0 {
            return Ok(());
        }
        let usage = ContextUsage {
            used_tokens,
            window_tokens,
        };
        let mut transaction = self.storage.begin_write().await?;
        let Some(thread) = load_thread(&mut transaction, thread_id).await? else {
            return Ok(());
        };
        // A provider/model switch can leave the replaced turn streaming briefly; its late usage
        // belongs to the old tool and must not overwrite the new selection's projection.
        if thread.provider != turn_provider || thread.model != turn_model {
            return Ok(());
        }
        if thread.context_usage.as_ref() == Some(&usage) {
            return Ok(());
        }
        Storage::update_thread_context_usage_in_tx(&mut transaction, thread_id, Some(&usage), now)
            .await?;
        let thread_after = load_thread(&mut transaction, thread_id)
            .await?
            .ok_or(CoreError::NotFound)?;
        self.finalize(
            transaction,
            thread_id,
            &[(
                "thread_updated",
                ServerEvent::ThreadUpdated {
                    thread: thread_after,
                },
            )],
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
        // A completion frame that streamed no answer is a provider failure, not a finished turn:
        // reasoning and tool evidence alone would otherwise mark the run Done with nothing to read.
        // Deciding before the terminal seal lets the failure path own the single terminal transition.
        // A worktree removed during the turn is the exception: the provider is torn down with the
        // checkout, so its tool evidence is the completed delivery and the thread returns to main.
        if self.turn_streamed_no_answer(&thread_id, &turn_id).await == Some(true)
            && !self.thread_checkout_removed(&thread_id).await?
        {
            return self
                .agent_turn_failed(
                    turn,
                    EMPTY_ANSWER_ERROR_CODE.to_owned(),
                    EMPTY_ANSWER_MESSAGE.to_owned(),
                    now,
                )
                .await;
        }
        // The hot buffer holds the only copy of the streamed text, reasoning, staged overflow and
        // tool calls. Sealing detaches the staging streams, syncs outside the buffer lock and
        // applies the digests once, so a completed answer is never read back and rewritten.
        let PreparedTerminalOutputs {
            outputs,
            seal_failures,
            first_token_at,
        } = self
            .prepare_terminal_outputs(&thread_id, &turn_id, TerminalSealMode::Completed)
            .await;

        let mut transaction = self.storage.begin_write().await?;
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
            first_token_at,
            now,
        )
        .await?;

        let mut actions = Vec::new();
        let mut recovery_events = Vec::new();
        if let Some((events, recovery_actions)) = self
            .return_removed_worktree_thread_to_main(&mut transaction, &thread_id, now)
            .await?
        {
            recovery_events = events;
            actions.extend(recovery_actions);
        }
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
        // A running background task outlives its owning turn: completion does not close it.
        let mut events = vec![(
            "turn_completed",
            ServerEvent::TurnCompleted { turn: completed },
        )];
        events.extend(recovery_events);
        if !seal_failures.is_empty() {
            events.push((
                "activity",
                ServerEvent::Activity {
                    activity: blob_seal_failed_activity(&thread_id, &turn_id, &seal_failures, now),
                },
            ));
        }
        for run in closed_children {
            events.push((
                "subagent_completed",
                ServerEvent::SubagentCompleted {
                    thread_id: run.thread_id.clone(),
                    run,
                },
            ));
        }
        let mut staged_turns = staged.into_iter();

        if let Some(mut promoted) = staged_turns.next() {
            sqlx::query(
                "UPDATE proj_turns SET status = 'preparing', steer_when_ready_turn_id = NULL, \
                 queue_position = NULL WHERE turn_id = ?",
            )
            .bind(&promoted.turn_id)
            .execute(&mut *transaction)
            .await?;
            if promoted.provider != current_thread.provider
                || promoted.model != current_thread.model
            {
                sqlx::query(
                    "UPDATE proj_threads SET status = 'preparing', completed_at = NULL, \
                     provider = ?, model = ?, context_usage_json = NULL, updated_at = ? \
                     WHERE thread_id = ?",
                )
                .bind(&promoted.provider)
                .bind(&promoted.model)
                .bind(now)
                .bind(&thread_id)
                .execute(&mut *transaction)
                .await?;
            } else {
                sqlx::query(
                    "UPDATE proj_threads SET status = 'preparing', completed_at = NULL, \
                     updated_at = ? WHERE thread_id = ?",
                )
                .bind(now)
                .bind(&thread_id)
                .execute(&mut *transaction)
                .await?;
            }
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
                host_restart_continuation: false,
            });
        } else if current_thread.status == ThreadStatus::AuthRequired {
            // A missing credential outlives the turn, so the thread stays actionable instead of
            // silently draining its queue.
        } else if !current_thread.queue_held {
            if let Some(dispatched) = self
                .dispatch_pending_provider_wake(&mut transaction, &thread_id, now, &mut actions)
                .await?
            {
                events.push((
                    "turn_started",
                    ServerEvent::TurnStarted {
                        turn: dispatched.turn.clone(),
                    },
                ));
                events.push((
                    "thread_updated",
                    ServerEvent::ThreadUpdated {
                        thread: dispatched.thread.clone(),
                    },
                ));
                actions.push(Action::Dispatch {
                    thread: Box::new(dispatched.thread),
                    turn: Box::new(dispatched.turn),
                    cwd: dispatched.cwd,
                    handoff: None,
                    host_restart_continuation: false,
                });
            } else if let Some((next, thread_after)) =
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
                    host_restart_continuation: false,
                });
            } else {
                sqlx::query(
                    "UPDATE proj_threads SET status = 'idle', completed_at = ?, updated_at = ? \
                     WHERE thread_id = ?",
                )
                .bind(now)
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
                "UPDATE proj_threads SET status = 'idle', completed_at = ?, updated_at = ? \
                 WHERE thread_id = ?",
            )
            .bind(now)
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
        self.clear_thread_tool_progress_updates(&thread_id);
        // A completed turn keeps its pending provider-job candidates so an in-flight job can still
        // be admitted after the turn ends; only the per-turn provider-managed ownership is released.
        self.clear_provider_managed_tasks_for_turn(&turn_id);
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
        // OpenCode shuts down a session when the agent removes the worktree it was running in.
        // That teardown is the last step of an intentional delivery, so finish the turn instead of
        // reporting the provider shutdown as a failure.
        if checkout_removed && error_code == PROVIDER_SHUTDOWN_ERROR_CODE {
            tracing::info!(
                thread_id = %thread_id,
                turn_id = %turn_id,
                "provider shut down after its worktree was removed; completing the turn"
            );
            return Box::pin(self.agent_turn_completed(turn, None, now)).await;
        }
        let error_code =
            Self::effective_error_code(workspace.as_ref(), turn.started_at.is_some(), error_code);
        tracing::warn!(
            thread_id = %thread_id,
            turn_id = %turn_id,
            error_code = %error_code,
            message = %message,
            "agent turn failed"
        );
        let PreparedTerminalOutputs {
            outputs,
            seal_failures,
            first_token_at,
        } = self
            .prepare_terminal_outputs(&thread_id, &turn_id, TerminalSealMode::Prefix)
            .await;

        let mut transaction = self.storage.begin_write().await?;
        // One terminal transition per turn: a cancel, credential abort or earlier failure may have
        // committed after this frame was queued. The guarded update claims the failure atomically,
        // so a stale frame keeps the first terminal outcome, its outputs and its event stream.
        let claimed = sqlx::query(
            "UPDATE proj_turns SET status = 'failed', finished_at = ? \
             WHERE turn_id = ? AND status NOT IN ('cancelled', 'interrupted', 'failed', 'completed')",
        )
        .bind(now)
        .bind(&turn_id)
        .execute(&mut *transaction)
        .await?;
        if claimed.rows_affected() == 0 {
            return Ok(());
        }
        Storage::update_turn_outputs_in_tx(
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
            first_token_at,
            now,
        )
        .await?;
        let failed = Storage::set_turn_error_message_in_tx(
            &mut transaction,
            &turn_id,
            Some(truncate_error_message(&message)),
        )
        .await?;
        let approvals =
            cancel_pending_approvals(&mut transaction, &thread_id, &turn_id, now).await?;
        let mut events = vec![("turn_updated", ServerEvent::TurnUpdated { turn: failed })];
        if !seal_failures.is_empty() {
            events.push((
                "activity",
                ServerEvent::Activity {
                    activity: blob_seal_failed_activity(&thread_id, &turn_id, &seal_failures, now),
                },
            ));
        }
        // A running background task outlives its owning failed turn: failure does not close it.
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
                "UPDATE proj_threads SET status = 'error', completed_at = NULL, queue_held = 1, \
                 updated_at = ? WHERE thread_id = ?",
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
        // A failed turn keeps its pending provider-job candidates so an in-flight job can still
        // be admitted after the turn ends; only the per-turn provider-managed ownership is released.
        self.clear_provider_managed_tasks_for_turn(&turn_id);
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
    /// Continue the main session for a provider wake execution that started after its source turn.
    ///
    /// The source turn stays immutable. The host validates the wake against the thread's current
    /// provider session and workspace and deduplicates by wake key. A wake that arrives while
    /// another turn owns the thread stays in memory as a pending continuation (never as a queued
    /// turn), and a wake dispatched immediately opens one hidden preparing turn whose provider
    /// execution is attached through `attach_wake` without a synthetic user prompt.
    pub(super) async fn agent_wake_requested(
        &self,
        source_turn: Turn,
        wake_key: String,
        provider_session_id: String,
        now: i64,
    ) -> Result<(), CoreError> {
        let thread_id = source_turn.thread_id.clone();
        let wake_key = truncate_utf8(&wake_key, 256).to_owned();
        if wake_key.is_empty() {
            return Ok(());
        }
        if self.has_pending_provider_wake_key(&wake_key) {
            return Ok(());
        }
        let mut transaction = self.storage.begin_write().await?;
        let Some(thread) = load_thread(&mut transaction, &thread_id).await? else {
            return Ok(());
        };
        // A repeated provider wake for the same execution is inert, whether its turn is pending,
        // preparing, running or already finished.
        let duplicate: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM proj_turns WHERE wake_key = ?")
                .bind(&wake_key)
                .fetch_one(&mut *transaction)
                .await?;
        if duplicate > 0 {
            return Ok(());
        }
        let workspace = load_workspace(&mut transaction, &thread.workspace_id).await?;
        let session_current = thread.provider == source_turn.provider
            && thread.provider_session_id.as_deref() == Some(provider_session_id.as_str());
        let usable = thread.archived_at.is_none()
            && workspace
                .as_ref()
                .is_some_and(|workspace| workspace.status == WorkspaceStatus::Active)
            && session_current;
        if !usable {
            tracing::info!(
                %thread_id,
                source_turn_id = %source_turn.turn_id,
                %provider_session_id,
                "background wake ignored for an unavailable thread, workspace or replaced session"
            );
            let provider = source_turn.provider.clone();
            drop(transaction);
            self.execute(vec![Action::CancelWake { provider, wake_key }])
                .await;
            return Ok(());
        }
        let tasks = self
            .storage
            .list_background_tasks_by_thread(&thread_id)
            .await?;
        let allowed = tasks.iter().any(|task| {
            task.turn_id == source_turn.turn_id
                && task.source == BackgroundTaskSource::ProviderJob
                && task.kind == BackgroundTaskKind::ProviderJob
                && task.class == BackgroundTaskClass::Task
                && task.wake_policy == BackgroundTaskWakePolicy::OnCompletion
                && wake_policy_allows_wake(task.wake_policy, task.status)
        });
        if !allowed {
            tracing::info!(
                %thread_id,
                source_turn_id = %source_turn.turn_id,
                "background wake ignored without an armed terminal provider-job task"
            );
            let provider = source_turn.provider.clone();
            drop(transaction);
            self.execute(vec![Action::CancelWake { provider, wake_key }])
                .await;
            return Ok(());
        }
        let turns = list_turns(&mut transaction, &thread_id).await?;
        let active = active_turn(&turns, |turn_id| self.supervisor.is_active(turn_id));
        if active.is_some() {
            // Keep the wake hidden in runtime memory until the active turn releases the thread;
            // no queued turn row or queue event is ever created for an implicit continuation.
            transaction.rollback().await?;
            self.insert_pending_provider_wake(PendingProviderWake {
                source_turn,
                wake_key,
                provider_session_id,
            });
            return Ok(());
        }
        let ordinal = turns.iter().map(|turn| turn.ordinal).max().unwrap_or(0) + 1;
        let message = UserMessage {
            text: String::new(),
            attachments: Vec::new(),
        };
        let mut turn = build_turn(
            &thread_id,
            ordinal,
            TurnStatus::Preparing,
            None,
            None,
            source_turn.provider.clone(),
            source_turn.model.clone(),
            source_turn.reasoning_effort.clone(),
            message,
            now,
        );
        turn.origin = Some(TurnOrigin::BackgroundWake);
        turn.wake_of_turn_id = Some(source_turn.turn_id.clone());
        insert_turn(&mut transaction, &turn).await?;
        sqlx::query("UPDATE proj_turns SET wake_key = ? WHERE turn_id = ?")
            .bind(&wake_key)
            .bind(&turn.turn_id)
            .execute(&mut *transaction)
            .await?;
        sqlx::query(
            "UPDATE proj_threads SET status = 'preparing', completed_at = NULL, updated_at = ? \
             WHERE thread_id = ?",
        )
        .bind(now)
        .bind(&thread_id)
        .execute(&mut *transaction)
        .await?;
        let thread_after = load_thread(&mut transaction, &thread_id)
            .await?
            .ok_or(CoreError::NotFound)?;
        let cwd = thread_cwd(&mut transaction, &thread_after).await?;
        let events = vec![
            (
                "turn_started",
                ServerEvent::TurnStarted { turn: turn.clone() },
            ),
            (
                "thread_updated",
                ServerEvent::ThreadUpdated {
                    thread: thread_after.clone(),
                },
            ),
        ];
        self.finalize(transaction, &thread_id, &events, None, now)
            .await?;
        self.execute(vec![Action::Dispatch {
            thread: Box::new(thread_after),
            turn: Box::new(turn),
            cwd,
            handoff: None,
            host_restart_continuation: false,
        }])
        .await;
        Ok(())
    }

    /// Create one host-directed continuation turn for an armed terminal background task.
    ///
    /// The turn is an ordinary provider turn (`start_turn`, never `attach_wake`). It queues at the
    /// tail of the thread's ordinary queue when another turn is active or the queue is held, and
    /// dispatches immediately otherwise. A task's deterministic wake key makes repeated terminal
    /// projections inert. OpenCode provider jobs in class `task` that complete or fail keep the
    /// provider-native wake path instead unless `force` marks the stream-closed fallback.
    pub(super) fn enqueue_background_task_notify_wake<'a>(
        &'a self,
        task: &'a BackgroundTaskSummary,
        now: i64,
        force: bool,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), CoreError>> + Send + 'a>>
    {
        Box::pin(async move {
            if task.wake_policy != BackgroundTaskWakePolicy::OnCompletion
                || !is_terminal_background_task_status(task.status)
            {
                return Ok(());
            }
            let thread_id = task.thread_id.clone();
            let finished_at = task.finished_at.unwrap_or(task.updated_at);
            let wake_key = truncate_utf8(
                &format!("background-task-notify:{}:{finished_at}", task.task_id),
                256,
            )
            .to_owned();
            let mut transaction = self.storage.begin_write().await?;
            let Some(thread) = load_thread(&mut transaction, &thread_id).await? else {
                return Ok(());
            };
            let workspace = load_workspace(&mut transaction, &thread.workspace_id).await?;
            if thread.archived_at.is_some()
                || !workspace
                    .as_ref()
                    .is_some_and(|workspace| workspace.status == WorkspaceStatus::Active)
            {
                tracing::info!(
                    %thread_id,
                    task_id = %task.task_id,
                    "background task notify wake ignored for an archived thread or inactive workspace"
                );
                return Ok(());
            }
            let Some(source_turn) = load_turn(&mut transaction, &task.turn_id).await? else {
                tracing::info!(
                    %thread_id,
                    task_id = %task.task_id,
                    source_turn_id = %task.turn_id,
                    "background task notify wake ignored because its source turn is unavailable"
                );
                return Ok(());
            };
            if thread.provider != source_turn.provider {
                tracing::info!(
                    %thread_id,
                    task_id = %task.task_id,
                    source_turn_id = %source_turn.turn_id,
                    "background task notify wake ignored because the thread provider changed"
                );
                return Ok(());
            }
            let provider_native_wake = uses_provider_native_task_wake(task, &source_turn.provider);
            if !force && provider_native_wake {
                return Ok(());
            }
            // A repeated terminal projection for the same finished task is inert.
            let duplicate: i64 =
                sqlx::query_scalar("SELECT COUNT(*) FROM proj_turns WHERE wake_key = ?")
                    .bind(&wake_key)
                    .fetch_one(&mut *transaction)
                    .await?;
            if duplicate > 0 {
                return Ok(());
            }
            let turns = list_turns(&mut transaction, &thread_id).await?;
            let active = active_turn(&turns, |turn_id| self.supervisor.is_active(turn_id));
            let ordinal = turns.iter().map(|turn| turn.ordinal).max().unwrap_or(0) + 1;
            let exit_code_suffix = task
                .exit_code
                .map(|code| format!(" (exit code {code})"))
                .unwrap_or_default();
            let output_suffix = task
                .output_preview
                .as_deref()
                .filter(|output| !output.is_empty())
                .map(|output| format!("\n{output}"))
                .unwrap_or_default();
            let message = UserMessage {
                text: format!(
                    "Background task finished: {}\nStatus: {}{exit_code_suffix}{output_suffix}",
                    task.title,
                    task.status.as_str(),
                ),
                attachments: Vec::new(),
            };
            if active.is_some() || thread.queue_held {
                // Directed wakes are ordinary queued work: the tail position keeps them behind every
                // user turn already queued for the thread.
                let queue_position = next_queue_position(&mut transaction, &thread_id).await?;
                let mut turn = build_turn(
                    &thread_id,
                    ordinal,
                    TurnStatus::Queued,
                    Some(queue_position),
                    None,
                    source_turn.provider.clone(),
                    source_turn.model.clone(),
                    source_turn.reasoning_effort.clone(),
                    message,
                    now,
                );
                turn.origin = Some(TurnOrigin::DirectedWake);
                turn.wake_of_turn_id = Some(task.turn_id.clone());
                insert_turn(&mut transaction, &turn).await?;
                sqlx::query("UPDATE proj_turns SET wake_key = ? WHERE turn_id = ?")
                    .bind(&wake_key)
                    .bind(&turn.turn_id)
                    .execute(&mut *transaction)
                    .await?;
                let thread_after = load_thread(&mut transaction, &thread_id)
                    .await?
                    .ok_or(CoreError::NotFound)?;
                let queued_turn_ids = queued_ids(&mut transaction, &thread_id).await?;
                let events = vec![
                    ("turn_queued", ServerEvent::TurnQueued { turn }),
                    (
                        "thread_updated",
                        ServerEvent::ThreadUpdated {
                            thread: thread_after.clone(),
                        },
                    ),
                    (
                        "queue_changed",
                        ServerEvent::QueueChanged {
                            thread_id: thread_id.clone(),
                            queue_held: thread_after.queue_held,
                            queued_turn_ids,
                        },
                    ),
                ];
                self.finalize(transaction, &thread_id, &events, None, now)
                    .await?;
                return Ok(());
            }
            let mut turn = build_turn(
                &thread_id,
                ordinal,
                TurnStatus::Preparing,
                None,
                None,
                source_turn.provider.clone(),
                source_turn.model.clone(),
                source_turn.reasoning_effort.clone(),
                message,
                now,
            );
            turn.origin = Some(TurnOrigin::DirectedWake);
            turn.wake_of_turn_id = Some(task.turn_id.clone());
            insert_turn(&mut transaction, &turn).await?;
            sqlx::query("UPDATE proj_turns SET wake_key = ? WHERE turn_id = ?")
                .bind(&wake_key)
                .bind(&turn.turn_id)
                .execute(&mut *transaction)
                .await?;
            sqlx::query(
                "UPDATE proj_threads SET status = 'preparing', completed_at = NULL, updated_at = ? \
             WHERE thread_id = ?",
            )
            .bind(now)
            .bind(&thread_id)
            .execute(&mut *transaction)
            .await?;
            let thread_after = load_thread(&mut transaction, &thread_id)
                .await?
                .ok_or(CoreError::NotFound)?;
            let cwd = thread_cwd(&mut transaction, &thread_after).await?;
            let events = vec![
                (
                    "turn_started",
                    ServerEvent::TurnStarted { turn: turn.clone() },
                ),
                (
                    "thread_updated",
                    ServerEvent::ThreadUpdated {
                        thread: thread_after.clone(),
                    },
                ),
            ];
            self.finalize(transaction, &thread_id, &events, None, now)
                .await?;
            self.dispatch_action(thread_after, turn, cwd, None, false, None)
                .await;
            Ok(())
        })
    }

    /// Handle a provider job whose event stream closed before its terminal update.
    ///
    /// The converged `Failed` update already persisted an armed task; no provider wake execution
    /// can attach to it, so the host forces the directed notification wake instead.
    async fn agent_background_job_stream_closed(
        &self,
        turn: &Turn,
        job_id: String,
        now: i64,
    ) -> Result<(), CoreError> {
        let Some(task) = self.storage.get_background_task(&job_id).await? else {
            return Ok(());
        };
        if task.thread_id != turn.thread_id
            || task.turn_id != turn.turn_id
            || task.wake_policy != BackgroundTaskWakePolicy::OnCompletion
            || !is_terminal_background_task_status(task.status)
        {
            return Ok(());
        }
        self.enqueue_background_task_notify_wake(&task, now, true)
            .await
    }

    /// Persist a started background wait and publish the refreshed turn projection.
    pub(super) async fn agent_wait_started(
        &self,
        turn: Turn,
        fields: WaitEventFields,
        now: i64,
    ) -> Result<(), CoreError> {
        if is_terminal(turn.status) {
            return Ok(());
        }
        let Some((wait_id, summary, references)) =
            bound_wait_fields(&fields.wait_id, &fields.summary, fields.references)
        else {
            return Ok(());
        };
        let turn_id = turn.turn_id;
        let thread_id = turn.thread_id;
        let mut transaction = self.storage.begin_write().await?;
        Storage::start_turn_wait_in_tx(
            &mut transaction,
            &turn_id,
            &thread_id,
            &TurnWaitStart {
                wait_id: &wait_id,
                kind: fields.kind,
                summary: &summary,
                references: &references,
                started_at: now,
                deadline_at: fields.deadline_at,
            },
        )
        .await?;
        self.finalize_wait_turn_updated(transaction, &thread_id, &turn_id, now)
            .await
    }

    /// Refresh one live background wait, ignoring an update for a wait that already ended.
    pub(super) async fn agent_wait_updated(
        &self,
        turn: Turn,
        fields: WaitEventFields,
        now: i64,
    ) -> Result<(), CoreError> {
        if is_terminal(turn.status) {
            return Ok(());
        }
        let Some((wait_id, summary, references)) =
            bound_wait_fields(&fields.wait_id, &fields.summary, fields.references)
        else {
            return Ok(());
        };
        let turn_id = turn.turn_id;
        let thread_id = turn.thread_id;
        let mut transaction = self.storage.begin_write().await?;
        let affected = Storage::update_turn_wait_in_tx(
            &mut transaction,
            TurnWaitUpdate {
                turn_id: &turn_id,
                wait_id: &wait_id,
                kind: fields.kind,
                summary: &summary,
                references: &references,
                deadline_at: fields.deadline_at,
                now,
            },
        )
        .await?;
        if !affected {
            return Ok(());
        }
        self.finalize_wait_turn_updated(transaction, &thread_id, &turn_id, now)
            .await
    }

    /// Close one live background wait with its outcome and publish the refreshed turn projection.
    pub(super) async fn agent_wait_ended(
        &self,
        turn: Turn,
        wait_id: String,
        outcome: WaitOutcome,
        now: i64,
    ) -> Result<(), CoreError> {
        if is_terminal(turn.status) {
            return Ok(());
        }
        let wait_id = truncate_utf8(&wait_id, MAX_WAIT_ID_BYTES);
        if wait_id.is_empty() {
            return Ok(());
        }
        let turn_id = turn.turn_id;
        let thread_id = turn.thread_id;
        let mut transaction = self.storage.begin_write().await?;
        let affected = Storage::end_turn_wait_in_tx(
            &mut transaction,
            &turn_id,
            wait_id,
            outcome.as_str(),
            now,
        )
        .await?;
        if !affected {
            return Ok(());
        }
        self.finalize_wait_turn_updated(transaction, &thread_id, &turn_id, now)
            .await
    }

    async fn finalize_wait_turn_updated(
        &self,
        mut transaction: Transaction<'_, Sqlite>,
        thread_id: &str,
        turn_id: &str,
        now: i64,
    ) -> Result<(), CoreError> {
        let Some(turn) = load_turn(&mut transaction, turn_id).await? else {
            return Ok(());
        };
        let events = [("turn_updated", ServerEvent::TurnUpdated { turn })];
        self.finalize(transaction, thread_id, &events, None, now)
            .await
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
        let PreparedTerminalOutputs {
            outputs,
            seal_failures,
            first_token_at,
        } = self
            .prepare_terminal_outputs(&thread_id, &turn_id, TerminalSealMode::Prefix)
            .await;

        let mut transaction = self.storage.begin_write().await?;
        Storage::update_turn_outputs_in_tx(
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
            first_token_at,
            now,
        )
        .await?;
        let failed = Storage::set_turn_error_message_in_tx(
            &mut transaction,
            &turn_id,
            Some(truncate_error_message(&message)),
        )
        .await?;
        sqlx::query(
            "UPDATE proj_threads SET status = 'auth_required', completed_at = NULL, queue_held = 1, \
             updated_at = ? WHERE thread_id = ?",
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
        if !seal_failures.is_empty() {
            events.push((
                "activity",
                ServerEvent::Activity {
                    activity: blob_seal_failed_activity(&thread_id, &turn_id, &seal_failures, now),
                },
            ));
        }
        // Credentials are gone, so nothing running under the turn can finish on its own.
        let closed_tasks = Storage::close_running_background_tasks_for_turn_in_tx(
            &mut transaction,
            &turn_id,
            BackgroundTaskStatus::Failed,
            now,
        )
        .await?;
        // Non-forced terminal wakes are already dispatched by the built-in
        // `background_task.finished` subscriber inside the same commit; only a task whose outcome
        // would take the provider-native OpenCode wake path needs this forced host wake.
        let notify_tasks: Vec<BackgroundTaskSummary> = closed_tasks
            .iter()
            .filter(|task| {
                task.wake_policy == BackgroundTaskWakePolicy::OnCompletion
                    && uses_provider_native_task_wake(task, &provider)
            })
            .cloned()
            .collect();
        for task in closed_tasks {
            events.push((
                "background_task_updated",
                ServerEvent::BackgroundTaskUpdated { task },
            ));
        }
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
        self.clear_background_state_for_turn(&turn_id);
        for task in notify_tasks {
            self.enqueue_background_task_notify_wake(&task, now, true)
                .await?;
        }
        self.release_terminal_state(TerminalCleanup {
            thread_id,
            cancelled_approvals: approvals,
        });
        Ok(())
    }
    /// Project one provider-reported background job onto a `provider_job` task.
    ///
    /// A job that reports a status other than `Running` reaches a terminal status on the same
    /// commit, so a subscriber never observes a live job under a finished turn. A job without an
    /// existing row is admitted only after [`background_tasks::PROVIDER_JOB_ADMISSION_MS`]: a
    /// running job stays an in-memory candidate until its promotion timer fires, a short completion
    /// or cancellation leaves no row, and a failure is always kept.
    pub(super) async fn agent_background_job_updated(
        &self,
        turn: &Turn,
        update: ProviderJobUpdate,
        now: i64,
    ) -> Result<(), CoreError> {
        let ProviderJobUpdate {
            job_id,
            title,
            command,
            output_preview,
            status,
        } = update;
        let thread_id = turn.thread_id.clone();
        let provider = turn.provider.clone();
        let existing = self.storage.get_background_task(&job_id).await?;
        let elapsed_ms = self
            .pending_background_job(&job_id)
            .map_or(0, |candidate| now.saturating_sub(candidate.started_at));
        match background_tasks::provider_job_admission(existing.is_some(), elapsed_ms, status) {
            background_tasks::ProviderJobAdmission::UpdateExisting => {
                let existing = existing.ok_or(CoreError::Internal(
                    "existing background task vanished".to_owned(),
                ))?;
                self.update_existing_background_job(
                    existing,
                    turn,
                    command,
                    status,
                    output_preview,
                    now,
                )
                .await
            }
            background_tasks::ProviderJobAdmission::KeepPending => {
                self.keep_pending_background_job(
                    turn,
                    &provider,
                    ProviderJobDraft {
                        job_id,
                        title,
                        command,
                        output_preview,
                    },
                    now,
                )
                .await
            }
            background_tasks::ProviderJobAdmission::PersistTerminal => {
                let candidate = self.take_pending_background_job(&job_id);
                let had_candidate = candidate.is_some();
                let notify_on_completion = candidate
                    .as_ref()
                    .is_some_and(|candidate| candidate.notify_on_completion);
                let started_at = candidate
                    .as_ref()
                    .map_or(now, |candidate| candidate.started_at);
                let candidate_title = candidate.as_ref().map(|candidate| candidate.title.clone());
                let bounded_preview = match output_preview {
                    Some(preview) => {
                        let (bounded, cut) = background_tasks::bounded_output(&preview);
                        (Some(bounded), cut)
                    }
                    None => (
                        candidate
                            .as_ref()
                            .and_then(|candidate| candidate.output_preview.clone()),
                        false,
                    ),
                };
                let title = if title.is_none() && command.is_none() {
                    candidate_title.unwrap_or_else(|| background_tasks::job_title(None, None))
                } else {
                    background_tasks::job_title(title.as_deref(), command.as_deref())
                };
                let command = command
                    .map(|command| background_tasks::bounded_command(&command).0)
                    .or_else(|| {
                        candidate
                            .as_ref()
                            .and_then(|candidate| candidate.command.clone())
                    });
                let cwd = match candidate
                    .as_ref()
                    .and_then(|candidate| candidate.cwd.clone())
                {
                    Some(cwd) => Some(cwd),
                    None => self.background_workspace_cwd(&thread_id).await,
                };
                let is_service = command
                    .as_deref()
                    .and_then(|command| background_tasks::classify_command_text(command, None))
                    .is_some_and(|candidate| candidate.class == BackgroundTaskClass::Service);
                let class = if is_service {
                    BackgroundTaskClass::Service
                } else {
                    BackgroundTaskClass::Task
                };
                let wake_policy = if notify_on_completion {
                    BackgroundTaskWakePolicy::OnCompletion
                } else {
                    BackgroundTaskWakePolicy::NotifyOnly
                };
                let service_url = if is_service {
                    bounded_preview
                        .0
                        .as_deref()
                        .and_then(background_tasks::service_url_from_output)
                } else {
                    None
                };
                let mut task = BackgroundTaskSummary {
                    task_id: job_id,
                    thread_id: thread_id.clone(),
                    turn_id: turn.turn_id.clone(),
                    turn_ordinal: Some(turn.ordinal),
                    kind: BackgroundTaskKind::ProviderJob,
                    source: BackgroundTaskSource::ProviderJob,
                    status,
                    title,
                    badge: Some("Background".to_owned()),
                    command,
                    cwd,
                    output_preview: bounded_preview.0,
                    output_blob_sha256: None,
                    output_truncated: bounded_preview.1
                        || candidate
                            .as_ref()
                            .is_some_and(|candidate| candidate.output_truncated),
                    exit_code: None,
                    returned_to_session: true,
                    can_cancel: false,
                    class,
                    wake_policy,
                    service_ready: service_url.is_some(),
                    service_url,
                    started_at,
                    finished_at: Some(now),
                    updated_at: now,
                };
                task.can_cancel = self.can_cancel_background_task(&provider, &task);
                let mut transaction = self.storage.begin_write().await?;
                // The hook is consumed inside the task's writing transaction, so the persisted
                // wake policy and the task row record the same armed decision.
                if !had_candidate {
                    task.wake_policy = self
                        .internal_hooks
                        .consume_background_notify_policy(&thread_id, &turn.turn_id)
                        .unwrap_or(task.wake_policy);
                }
                Storage::upsert_background_task_in_tx(&mut transaction, &task).await?;
                self.finalize(
                    transaction,
                    &thread_id,
                    &[(
                        "background_task_updated",
                        ServerEvent::BackgroundTaskUpdated { task },
                    )],
                    None,
                    now,
                )
                .await?;
                Ok(())
            }
            background_tasks::ProviderJobAdmission::Drop => {
                self.take_pending_background_job(&job_id);
                Ok(())
            }
        }
    }

    /// Keep a running provider job as an in-memory candidate until admission.
    async fn keep_pending_background_job(
        &self,
        turn: &Turn,
        provider: &str,
        job: ProviderJobDraft,
        now: i64,
    ) -> Result<(), CoreError> {
        let ProviderJobDraft {
            job_id,
            title,
            command,
            output_preview,
        } = job;
        let thread_id = turn.thread_id.clone();
        let (bounded_preview, preview_cut) = match output_preview {
            Some(preview) => {
                let (bounded, cut) = background_tasks::bounded_output(&preview);
                (Some(bounded), cut)
            }
            None => (None, false),
        };
        if let Some(mut candidate) = self.pending_background_job(&job_id) {
            if let Some(preview) = bounded_preview {
                candidate.output_preview = Some(preview);
            }
            candidate.output_truncated |= preview_cut;
            if title.is_some() || command.is_some() {
                candidate.title = background_tasks::job_title(title.as_deref(), command.as_deref());
            }
            if let Some(command) = command {
                candidate.command = Some(background_tasks::bounded_command(&command).0);
            }
            if candidate.cwd.is_none() {
                candidate.cwd = self.background_workspace_cwd(&thread_id).await;
            }
            candidate.updated_at = now;
            self.store_pending_background_job(candidate);
            return Ok(());
        }
        let title = background_tasks::job_title(title.as_deref(), command.as_deref());
        let command = command.map(|command| background_tasks::bounded_command(&command).0);
        let cwd = self.background_workspace_cwd(&thread_id).await;
        let notify_on_completion = self
            .internal_hooks
            .consume_background_notify(&thread_id, &turn.turn_id);
        let timer = self.arm_background_job_timer(
            &job_id,
            Duration::from_millis(background_tasks::PROVIDER_JOB_ADMISSION_MS as u64),
        );
        self.store_pending_background_job(PendingBackgroundJob {
            job_id,
            thread_id,
            turn_id: turn.turn_id.clone(),
            turn_ordinal: Some(turn.ordinal),
            provider: provider.to_owned(),
            title,
            badge: Some("Background".to_owned()),
            command,
            cwd,
            output_preview: bounded_preview,
            output_truncated: preview_cut,
            started_at: now,
            updated_at: now,
            notify_on_completion,
            timer,
        });
        Ok(())
    }

    /// Update an existing task row from a provider job frame, preserving its projected identity.
    async fn update_existing_background_job(
        &self,
        existing: BackgroundTaskSummary,
        turn: &Turn,
        command: Option<String>,
        status: BackgroundTaskStatus,
        output_preview: Option<String>,
        now: i64,
    ) -> Result<(), CoreError> {
        let thread_id = turn.thread_id.as_str();
        let provider = turn.provider.as_str();
        let pending = self.take_pending_background_job(&existing.task_id);
        let pending_armed = pending
            .as_ref()
            .is_some_and(|candidate| candidate.notify_on_completion);
        let job_command = command
            .or_else(|| pending.and_then(|candidate| candidate.command))
            .or_else(|| existing.command.clone());
        let workspace_cwd = if existing.cwd.is_none() {
            self.background_workspace_cwd(thread_id).await
        } else {
            None
        };
        let (preview, preview_cut) = match output_preview {
            Some(preview) => {
                let (bounded, cut) = background_tasks::bounded_output(&preview);
                (Some(bounded), cut)
            }
            None => (None, false),
        };
        let mut task = existing;
        // A cancelled task keeps its outcome even if a provider frame arrives late.
        if task.status != BackgroundTaskStatus::Cancelled {
            task.status = status;
        }
        if let Some(preview) = preview {
            task.output_preview = Some(preview);
        }
        task.output_truncated |= preview_cut;
        let is_service = job_command
            .as_deref()
            .and_then(|command| background_tasks::classify_command_text(command, None))
            .is_some_and(|candidate| candidate.class == BackgroundTaskClass::Service);
        let armed = task.wake_policy == BackgroundTaskWakePolicy::OnCompletion || pending_armed;
        if is_service {
            task.class = BackgroundTaskClass::Service;
            if let Some(url) = task
                .output_preview
                .as_deref()
                .and_then(background_tasks::service_url_from_output)
            {
                task.service_url = Some(url);
                task.service_ready = true;
            }
        } else {
            task.class = BackgroundTaskClass::Task;
            task.service_url = None;
            task.service_ready = false;
        }
        task.wake_policy = if armed {
            BackgroundTaskWakePolicy::OnCompletion
        } else {
            BackgroundTaskWakePolicy::NotifyOnly
        };
        if task.cwd.is_none() {
            task.cwd = workspace_cwd;
        }
        task.updated_at = now;
        if task.status != BackgroundTaskStatus::Running {
            task.finished_at = task.finished_at.or(Some(now));
            task.returned_to_session = true;
        }
        task.can_cancel = self.can_cancel_background_task(provider, &task);
        let task_id = task.task_id.clone();
        let running = task.status == BackgroundTaskStatus::Running;
        let mut transaction = self.storage.begin_write().await?;
        Storage::upsert_background_task_in_tx(&mut transaction, &task).await?;
        self.finalize(
            transaction,
            thread_id,
            &[(
                "background_task_updated",
                ServerEvent::BackgroundTaskUpdated { task },
            )],
            None,
            now,
        )
        .await?;
        if running {
            self.mark_provider_managed_background_task(&task_id, &turn.turn_id);
        } else {
            self.clear_provider_managed_background_task(&task_id);
        }
        Ok(())
    }

    /// Admit one pending provider job after its admission timer fires.
    pub(super) async fn promote_background_job(&self, job_id: String) -> Result<(), CoreError> {
        let Some(mut candidate) = self.pending_background_job(&job_id) else {
            return Ok(());
        };
        // A job may outlive the turn that started it: admit it while the turn is active or after
        // it finished cleanly (completed/failed), but drop it if the turn is gone, cancelled,
        // interrupted or belongs to another thread.
        let turn_admits_job = match self.storage.get_turn(&candidate.turn_id).await? {
            Some(turn) => {
                turn.thread_id == candidate.thread_id
                    && (is_active(turn.status)
                        || matches!(turn.status, TurnStatus::Completed | TurnStatus::Failed))
            }
            None => false,
        };
        if !turn_admits_job {
            self.take_pending_background_job(&job_id);
            return Ok(());
        }
        if let Some(taken) = self.take_pending_background_job(&job_id) {
            candidate = taken;
        }
        // A tool frame that created the row while the candidate was pending owns the projection.
        if self
            .storage
            .get_background_task(&candidate.job_id)
            .await?
            .is_some()
        {
            return Ok(());
        }
        let now = crate::now_ms();
        let provider = candidate.provider.clone();
        let thread_id = candidate.thread_id.clone();
        let is_service = candidate
            .command
            .as_deref()
            .and_then(|command| background_tasks::classify_command_text(command, None))
            .is_some_and(|candidate| candidate.class == BackgroundTaskClass::Service);
        let class = if is_service {
            BackgroundTaskClass::Service
        } else {
            BackgroundTaskClass::Task
        };
        let wake_policy = if candidate.notify_on_completion {
            BackgroundTaskWakePolicy::OnCompletion
        } else {
            BackgroundTaskWakePolicy::NotifyOnly
        };
        let service_url = if is_service {
            candidate
                .output_preview
                .as_deref()
                .and_then(background_tasks::service_url_from_output)
        } else {
            None
        };
        let mut task = BackgroundTaskSummary {
            task_id: candidate.job_id,
            thread_id,
            turn_id: candidate.turn_id,
            turn_ordinal: candidate.turn_ordinal,
            kind: BackgroundTaskKind::ProviderJob,
            source: BackgroundTaskSource::ProviderJob,
            status: BackgroundTaskStatus::Running,
            title: candidate.title,
            badge: candidate.badge,
            command: candidate.command,
            cwd: candidate.cwd,
            output_preview: candidate.output_preview,
            output_blob_sha256: None,
            output_truncated: candidate.output_truncated,
            exit_code: None,
            returned_to_session: false,
            can_cancel: false,
            class,
            wake_policy,
            service_ready: service_url.is_some(),
            service_url,
            started_at: candidate.started_at,
            finished_at: None,
            updated_at: now,
        };
        task.can_cancel = self.can_cancel_background_task(&provider, &task);
        let thread_id = task.thread_id.clone();
        let task_id = task.task_id.clone();
        let turn_id = task.turn_id.clone();
        let mut transaction = self.storage.begin_write().await?;
        Storage::upsert_background_task_in_tx(&mut transaction, &task).await?;
        self.finalize(
            transaction,
            &thread_id,
            &[(
                "background_task_updated",
                ServerEvent::BackgroundTaskUpdated { task },
            )],
            None,
            now,
        )
        .await?;
        self.mark_provider_managed_background_task(&task_id, &turn_id);
        Ok(())
    }

    /// Whether the owning provider adapter can cancel this task.
    fn can_cancel_background_task(&self, provider: &str, task: &BackgroundTaskSummary) -> bool {
        task.status == BackgroundTaskStatus::Running
            && self
                .providers
                .get(provider)
                .is_some_and(|adapter| adapter.can_cancel_background_task(task))
    }

    fn is_provider_managed_background_task(&self, task_id: &str) -> bool {
        self.provider_managed_tasks
            .lock_or_recover()
            .contains_key(task_id)
    }

    fn mark_provider_managed_background_task(&self, task_id: &str, turn_id: &str) {
        self.provider_managed_tasks
            .lock_or_recover()
            .insert(task_id.to_owned(), turn_id.to_owned());
    }

    pub(super) fn clear_provider_managed_background_task(&self, task_id: &str) {
        self.provider_managed_tasks
            .lock_or_recover()
            .remove(task_id);
    }

    fn pending_background_job(&self, job_id: &str) -> Option<PendingBackgroundJob> {
        self.pending_background_jobs
            .lock_or_recover()
            .get(job_id)
            .cloned()
    }

    fn store_pending_background_job(&self, candidate: PendingBackgroundJob) {
        self.pending_background_jobs
            .lock_or_recover()
            .insert(candidate.job_id.clone(), candidate);
    }

    pub(super) fn take_pending_background_job(&self, job_id: &str) -> Option<PendingBackgroundJob> {
        let candidate = self
            .pending_background_jobs
            .lock_or_recover()
            .remove(job_id);
        if let Some(candidate) = &candidate {
            candidate.timer.abort();
        }
        candidate
    }

    pub(super) fn clear_all_pending_background_jobs(&self) {
        let drained: Vec<PendingBackgroundJob> = {
            let mut pending = self.pending_background_jobs.lock_or_recover();
            pending.drain().map(|(_, candidate)| candidate).collect()
        };
        for candidate in drained {
            candidate.timer.abort();
        }
    }

    /// Abort and drop pending provider-job candidates owned by a turn that was cancelled or
    /// aborted. Completed and failed turns keep their candidates until admission or termination.
    pub(super) fn clear_pending_background_jobs_for_turn(&self, turn_id: &str) {
        let mut pending = self.pending_background_jobs.lock_or_recover();
        pending.retain(|_, candidate| {
            if candidate.turn_id == turn_id {
                candidate.timer.abort();
                false
            } else {
                true
            }
        });
    }

    /// Abort and drop pending provider-job candidates owned by a deleted thread.
    pub(super) fn clear_pending_background_jobs_for_thread(&self, thread_id: &str) {
        let mut pending = self.pending_background_jobs.lock_or_recover();
        pending.retain(|_, candidate| {
            if candidate.thread_id == thread_id {
                candidate.timer.abort();
                false
            } else {
                true
            }
        });
    }

    /// Release provider-managed task ownership recorded for a turn that ended.
    pub(super) fn clear_provider_managed_tasks_for_turn(&self, turn_id: &str) {
        self.provider_managed_tasks
            .lock_or_recover()
            .retain(|_, owner| owner != turn_id);
    }

    /// Release all in-memory background task supervision owned by a turn that ended abruptly.
    pub(super) fn clear_background_state_for_turn(&self, turn_id: &str) {
        self.clear_pending_background_jobs_for_turn(turn_id);
        self.clear_provider_managed_tasks_for_turn(turn_id);
    }

    fn arm_background_job_timer(&self, job_id: &str, delay: Duration) -> tokio::task::AbortHandle {
        let requests = self.requests.clone();
        let job_id = job_id.to_owned();
        tokio::spawn(async move {
            tokio::time::sleep(delay).await;
            let _ = requests
                .send(RuntimeRequest::PromoteBackgroundJob { job_id })
                .await;
        })
        .abort_handle()
    }

    /// Persist and return the projection of one tool call as a background task.
    ///
    /// A candidate on `started`/`input` creates or refreshes the row; an output or terminal frame
    /// carries no candidate and only updates an existing row, never inserting one.
    async fn project_background_tool(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        scope: ToolTaskScope<'_>,
        projection: ToolTaskProjection<'_>,
        now: i64,
    ) -> Result<Option<BackgroundTaskSummary>, CoreError> {
        let ToolTaskScope {
            thread_id,
            turn_id,
            turn_ordinal,
            provider,
            tool_call_id,
        } = scope;
        let ToolTaskProjection {
            candidate,
            progress,
            status,
            terminal,
            output_blob_sha256,
        } = projection;
        let existing = Storage::get_background_task_in_tx(transaction, tool_call_id).await?;
        let is_new_task = existing.is_none();
        if is_new_task && candidate.is_none() {
            return Ok(None);
        }
        // A provider-job candidate created before its tool frame may have consumed the turn's
        // hook: inherit that decision once instead of consuming a second hook or discarding the
        // candidate's armed marker below.
        let pending = if is_new_task {
            self.take_pending_background_job(tool_call_id)
        } else {
            None
        };
        let candidate_cwd = candidate
            .as_ref()
            .and_then(|candidate| candidate.cwd.clone());
        let workspace_cwd =
            if candidate_cwd.is_none() && existing.as_ref().is_none_or(|task| task.cwd.is_none()) {
                self.background_workspace_cwd(thread_id).await
            } else {
                None
            };
        let mut task = existing.unwrap_or_else(|| BackgroundTaskSummary {
            task_id: tool_call_id.to_owned(),
            thread_id: thread_id.to_owned(),
            turn_id: turn_id.to_owned(),
            turn_ordinal,
            kind: BackgroundTaskKind::LongRunningCommand,
            source: BackgroundTaskSource::ProviderTool,
            status,
            title: background_tasks::bounded_title(&progress.name),
            badge: None,
            command: None,
            cwd: None,
            output_preview: None,
            output_blob_sha256: None,
            output_truncated: false,
            exit_code: None,
            returned_to_session: false,
            can_cancel: false,
            class: BackgroundTaskClass::Task,
            wake_policy: BackgroundTaskWakePolicy::NotifyOnly,
            service_url: None,
            service_ready: false,
            started_at: progress.started_at.unwrap_or(now),
            finished_at: None,
            updated_at: now,
        });
        if let Some(candidate) = candidate {
            task.kind = candidate.kind;
            task.badge = candidate.badge;
            task.title = candidate.title;
            if candidate.command.is_some() {
                task.command = candidate.command;
            }
            if candidate.cwd.is_some() {
                task.cwd = candidate.cwd;
            }
            task.class = candidate.class;
            if is_new_task {
                let armed = match &pending {
                    Some(pending) => pending.notify_on_completion,
                    None => self
                        .internal_hooks
                        .consume_background_notify(thread_id, turn_id),
                };
                task.wake_policy = if armed {
                    BackgroundTaskWakePolicy::OnCompletion
                } else {
                    candidate.wake_policy
                };
            }
        }
        if task.kind == BackgroundTaskKind::LocalService {
            task.class = BackgroundTaskClass::Service;
        }
        if task.class == BackgroundTaskClass::Unknown {
            task.class = BackgroundTaskClass::Task;
        }
        if task.cwd.is_none() {
            task.cwd = workspace_cwd;
        }
        if task.turn_ordinal.is_none() {
            task.turn_ordinal = turn_ordinal;
        }
        if let Some(preview) = progress.output_preview.as_deref() {
            let (bounded, cut) = background_tasks::bounded_output(preview);
            task.output_preview = Some(bounded);
            task.output_truncated |= cut;
        }
        if task.class == BackgroundTaskClass::Service
            && let Some(preview) = progress.output_preview.as_deref()
            && let Some(url) = background_tasks::service_url_from_output(preview)
        {
            task.service_url = Some(url);
            task.service_ready = true;
        }
        if let Some(blob) = progress.blob_sha256.clone() {
            task.output_blob_sha256 = Some(blob);
            task.output_truncated = true;
        }
        if let Some(blob) = output_blob_sha256 {
            task.output_blob_sha256 = Some(blob);
            task.output_truncated = true;
        }
        // A task whose lifecycle a provider job owns is not closed by a tool completion frame: the
        // provider reports its terminal status itself. A task already cancelled stays cancelled.
        // A service detached by shell backgrounding (`nohup ... &`, `cmd &`) keeps running after
        // the foreground shell returns: the shell exit only reports that the launch was accepted.
        let provider_managed = self.is_provider_managed_background_task(&task.task_id);
        let preserve_provider_status = provider_managed && terminal;
        let shell_detached_service = task.class == BackgroundTaskClass::Service
            && task
                .command
                .as_deref()
                .is_some_and(background_tasks::command_is_shell_backgrounded);
        let preserve_detached_running = terminal
            && shell_detached_service
            && matches!(
                status,
                BackgroundTaskStatus::Running | BackgroundTaskStatus::Completed
            );
        if task.status != BackgroundTaskStatus::Cancelled
            && !preserve_provider_status
            && !preserve_detached_running
        {
            task.status = status;
        }
        task.updated_at = now;
        if terminal && !preserve_provider_status && !preserve_detached_running {
            task.finished_at = Some(task.finished_at.unwrap_or(now));
            task.returned_to_session = true;
            task.exit_code = progress.exit_code.or(task.exit_code);
        }
        task.can_cancel = self.can_cancel_background_task(provider, &task);
        Storage::upsert_background_task_in_tx(transaction, &task).await?;
        if task.status != BackgroundTaskStatus::Running {
            self.clear_provider_managed_background_task(&task.task_id);
        }
        self.mark_background_task_update(&task.task_id, now, terminal);
        Ok(Some(task))
    }

    /// Whether a streamed output event of a tool call may be persisted at `now`.
    ///
    /// Non-terminal progress is coalesced to one write per 250 ms per `(thread_id, tool_call_id)`;
    /// terminal tool completion and turn terminal states always write directly.
    fn tool_progress_update_due(&self, thread_id: &str, tool_call_id: &str, now: i64) -> bool {
        let key = (thread_id.to_owned(), tool_call_id.to_owned());
        let mut updates = self.tool_progress_updates.lock_or_recover();
        match updates.get(&key) {
            Some(last) if now.saturating_sub(*last) < TOOL_PROGRESS_PERSIST_INTERVAL_MS => false,
            _ => {
                updates.insert(key, now);
                true
            }
        }
    }

    fn clear_tool_progress_update(&self, thread_id: &str, tool_call_id: &str) {
        self.tool_progress_updates
            .lock_or_recover()
            .remove(&(thread_id.to_owned(), tool_call_id.to_owned()));
    }

    fn clear_thread_tool_progress_updates(&self, thread_id: &str) {
        self.tool_progress_updates
            .lock_or_recover()
            .retain(|(owner, _), _| owner != thread_id);
    }

    /// Whether a streamed output update of `task_id` may be persisted at `now`.
    fn background_update_due(&self, task_id: &str, now: i64) -> bool {
        let mut updates = self.background_task_updates.lock_or_recover();
        match updates.get(task_id) {
            Some(last)
                if now.saturating_sub(*last) < background_tasks::STREAM_UPDATE_THROTTLE_MS =>
            {
                false
            }
            _ => {
                updates.insert(task_id.to_owned(), now);
                true
            }
        }
    }

    /// Record the last write of a task, releasing a finished task from the throttle map.
    fn mark_background_task_update(&self, task_id: &str, now: i64, terminal: bool) {
        let mut updates = self.background_task_updates.lock_or_recover();
        if terminal {
            updates.remove(task_id);
        } else {
            updates.insert(task_id.to_owned(), now);
        }
    }

    /// The checkout of a thread, used when a tool input declares no working directory.
    async fn background_workspace_cwd(&self, thread_id: &str) -> Option<String> {
        let thread = self.storage.get_thread(thread_id).await.ok().flatten()?;
        self.storage
            .get_workspace(&thread.workspace_id)
            .await
            .ok()
            .flatten()
            .map(|workspace| workspace.worktree_path)
    }

    /// Seal the terminating turn's staged streams and capture its durable outputs.
    ///
    /// The memory snapshot is read under the buffer lock, the filesystem seal runs sequentially
    /// with no lock held so a snapshot or cancel never waits for fsync, and the resulting digests
    /// are applied before the outputs are captured. A buffer that belongs to a later turn of the
    /// same thread is ignored: only the terminating turn's own output may become its durable
    /// record. Sealed output digests are `completed` full-answer or prefix-only depending on
    /// `mode`; a seal failure leaves the digest absent and reports a reason for a system activity.
    pub(super) async fn prepare_terminal_outputs(
        &self,
        thread_id: &str,
        turn_id: &str,
        mode: TerminalSealMode,
    ) -> PreparedTerminalOutputs {
        let Some(buffer) = self.bus.buffer_for(thread_id) else {
            return PreparedTerminalOutputs::default();
        };
        let handles = {
            let mut guard = buffer.lock().await;
            if guard.turn_id() != turn_id {
                return PreparedTerminalOutputs::default();
            }
            guard.prepare_terminal_seal(mode)
        };
        let outcome = handles.seal().await;
        let seal_failures = outcome.failures();
        let mut guard = buffer.lock().await;
        if guard.turn_id() != turn_id {
            return PreparedTerminalOutputs::default();
        }
        guard.apply_terminal_seal(&outcome);
        PreparedTerminalOutputs {
            outputs: BufferedOutputs {
                assistant_message: non_empty(guard.assistant_text()),
                reasoning_summary: non_empty(guard.reasoning_text()),
                assistant_blob_sha256: guard.overflow_blob_sha256().map(str::to_owned),
                tool_calls: guard.tool_calls(),
                items: guard.items(),
            },
            seal_failures,
            first_token_at: guard.first_token_at(),
        }
    }
    /// Persist the partial outputs of every active turn before the host stops.
    ///
    /// Shutdown keeps the turn row active so the next host process still reconciles it as
    /// interrupted and resumes it. Saving the hot buffer first means that resume can keep the
    /// output produced before the exit instead of clearing it.
    pub(super) async fn persist_active_turn_outputs(&self) -> Result<(), CoreError> {
        let turns = self.storage.list_unfinished_turns().await?;
        for (thread_id, turn_id) in turns {
            let Some(buffer) = self.bus.buffer_for(&thread_id) else {
                continue;
            };
            let matches = buffer.lock().await.turn_id() == turn_id;
            if !matches {
                continue;
            }
            let prepared = self
                .prepare_terminal_outputs(&thread_id, &turn_id, TerminalSealMode::Prefix)
                .await;
            let outputs = &prepared.outputs;
            self.storage
                .persist_turn_progress_outputs(
                    &turn_id,
                    crate::storage::TurnProgressOutputs {
                        assistant_message: outputs.assistant_message.as_deref(),
                        reasoning_summary: outputs.reasoning_summary.as_deref(),
                        assistant_blob_sha256: outputs.assistant_blob_sha256.as_deref(),
                        tool_calls: &outputs.tool_calls,
                        items: &outputs.items,
                        first_token_at: prepared.first_token_at,
                    },
                )
                .await?;
        }
        Ok(())
    }
    /// Whether the thread's active worktree checkout is missing.
    async fn thread_checkout_removed(&self, thread_id: &str) -> Result<bool, CoreError> {
        let Some(thread) = self.storage.get_thread(thread_id).await? else {
            return Ok(false);
        };
        let Some(workspace) = self.storage.get_workspace(&thread.workspace_id).await? else {
            return Ok(false);
        };
        Ok(checkout_is_removed(&workspace))
    }

    /// Whether this turn's live buffer proves the provider streamed no answer text.
    ///
    /// `None` means the buffer cannot answer for this turn (already released, or owned by a later
    /// turn), so the caller keeps the terminal outcome it already has instead of inventing a
    /// failure from missing state.
    pub(super) async fn turn_streamed_no_answer(
        &self,
        thread_id: &str,
        turn_id: &str,
    ) -> Option<bool> {
        let buffer = self.bus.buffer_for(thread_id)?;
        let guard = buffer.lock().await;
        if guard.turn_id() != turn_id {
            return None;
        }
        Some(!guard.streamed_answer_text())
    }
    /// Release the in-memory state of a turn whose terminal cleanup already committed.
    pub(super) fn release_terminal_state(&self, cleanup: TerminalCleanup) {
        self.release_approval_waiters(&cleanup.thread_id, &cleanup.cancelled_approvals);
        self.clear_thread_tool_progress_updates(&cleanup.thread_id);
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
