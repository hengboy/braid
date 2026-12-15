//! At-most-once supervision of live provider turns.
//!
//! Long-lived agent work is never retried through the outbox: a turn either finishes, fails or is
//! cancelled inside this supervisor, and a host restart converts whatever survived into an
//! interrupted turn before any connection is accepted. The supervisor owns the adapter handles,
//! forwards normalised events to the runtime sink, and bridges persisted approval decisions back to
//! the turn that is blocked on them.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};

use braid_protocol::domain::{
    Approval, ApprovalDecision, ApprovalKind, ApprovalOutcome, ApprovalRequest, ApprovalStatus,
    BackgroundTaskStatus, ServerEvent, SubagentStatus, Thread, Turn, TurnStatus,
};
use braid_protocol::rpc::EventEnvelope;
use serde_json::Value;
use sqlx::{AssertSqlSafe, Row, Sqlite};
use tokio::sync::{Mutex as AsyncMutex, mpsc};
use tokio::task::JoinHandle;

use crate::blob_store::BlobStore;
use crate::error::CoreError;
use crate::ports::{
    AdapterError, NEW_SESSION_STEPS_INSTRUCTION, NormalizedAgentEvent, ProviderAdapter,
    ProviderRegistry, SteerAck, SteerInput, TurnContext, UserInputAnswers,
};
use crate::runtime::RuntimeSink;
use crate::runtime::approval_router::ApprovalRouter;
use crate::runtime::event_bus::{EventBus, thread_stream_id};
use crate::runtime::hot_buffer::{ActiveTurnBuffer, HotBufferLimits};
use crate::runtime::subagents;
use crate::storage::{Storage, THREAD_COLUMNS, thread_from_row};

/// Depth of the channel between an adapter and its forwarding task.
const EVENT_CHANNEL_DEPTH: usize = 1024;

/// Counts produced by startup reconciliation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ReconcileReport {
    /// Turns moved from an active status to `interrupted`.
    pub turns_interrupted: usize,
    /// Pending approvals that were cancelled.
    pub approvals_cancelled: usize,
    /// Queued turns left untouched for the user to resume.
    pub queued_preserved: usize,
}

struct ActiveRun {
    handle: crate::ports::TurnHandle,
    adapter: Arc<dyn ProviderAdapter>,
    forwarder: Option<JoinHandle<()>>,
}

/// One field of the structured question recorded on an approval request.
pub(crate) struct QuestionField {
    pub(crate) id: String,
    pub(crate) text: String,
    pub(crate) required: bool,
}

/// The ordered answers a decision submits for one structured question.
pub(crate) struct QuestionSubmission {
    pub(crate) fields: Vec<QuestionField>,
    /// The single-value projection, one entry per field in question order.
    pub(crate) answers: Vec<String>,
    /// Every selected value per field, in question order.
    pub(crate) groups: Vec<Vec<String>>,
}

/// Reads the fields of a recorded structured question.
///
/// An OpenCode v2 form carries `fields` keyed by `key`, while a provider-neutral payload carries
/// `questions` with an `id` and `text`. Absent, misshapen or non-array metadata yields no fields
/// instead of an error, so an unreadable payload can never panic the provider path.
pub(crate) fn question_fields(payload: &Value) -> Vec<QuestionField> {
    let Some(fields) = payload
        .get("questions")
        .or_else(|| payload.get("fields"))
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };
    fields
        .iter()
        .map(|field| QuestionField {
            id: field
                .get("id")
                .or_else(|| field.get("key"))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            text: field
                .get("text")
                .or_else(|| field.get("label"))
                .or_else(|| field.get("title"))
                .or_else(|| field.get("question"))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            required: field
                .get("required")
                .and_then(Value::as_bool)
                .unwrap_or(true),
        })
        .collect()
}

/// The ordered answers a decision submits for a structured question.
///
/// `answers_grouped` is authoritative when the client sent it, then the flat `answers`, and the
/// legacy single `answer` becomes a one-element list otherwise. The flat list is always a
/// one-value-per-field projection so a host or history reader that only understands it still works.
/// An answered decision that leaves a required field blank, or selects nothing for it, yields
/// `None`, so the command path can keep the approval pending and the provider path can refuse to
/// resume with a partial answer.
pub(crate) fn question_submission(
    payload: &Value,
    decision: &ApprovalDecision,
) -> Option<QuestionSubmission> {
    let groups = decision.answers_grouped.clone().unwrap_or_else(|| {
        decision
            .answers
            .clone()
            .unwrap_or_else(|| vec![decision.answer.clone().unwrap_or_default()])
            .into_iter()
            .map(|answer| {
                if answer.trim().is_empty() {
                    Vec::new()
                } else {
                    vec![answer]
                }
            })
            .collect()
    });
    let answers = groups
        .iter()
        .map(|group| group.first().cloned().unwrap_or_default())
        .collect::<Vec<_>>();
    let fields = question_fields(payload);
    if decision.outcome == ApprovalOutcome::Answered {
        let satisfied = if fields.is_empty() {
            groups
                .iter()
                .any(|group| group.iter().any(|answer| !answer.trim().is_empty()))
        } else {
            fields.iter().enumerate().all(|(index, field)| {
                !field.required
                    || groups
                        .get(index)
                        .is_some_and(|group| group.iter().any(|answer| !answer.trim().is_empty()))
            })
        };
        if !satisfied {
            return None;
        }
    }
    Some(QuestionSubmission {
        fields,
        answers,
        groups,
    })
}

/// Owns every running turn of this host.
pub struct ActiveRunSupervisor {
    storage: Storage,
    providers: Arc<dyn ProviderRegistry>,
    blobs: BlobStore,
    bus: Arc<EventBus>,
    router: Arc<ApprovalRouter>,
    sink: Arc<dyn RuntimeSink>,
    limits: HotBufferLimits,
    runs: Arc<Mutex<HashMap<String, ActiveRun>>>,
}

impl ActiveRunSupervisor {
    /// Assemble a supervisor; it stays inert until a turn is dispatched.
    pub fn new(
        storage: Storage,
        providers: Arc<dyn ProviderRegistry>,
        blobs: BlobStore,
        bus: Arc<EventBus>,
        router: Arc<ApprovalRouter>,
        sink: Arc<dyn RuntimeSink>,
        limits: HotBufferLimits,
    ) -> Arc<Self> {
        Arc::new(Self {
            storage,
            providers,
            blobs,
            bus,
            router,
            sink,
            limits,
            runs: Arc::new(Mutex::new(HashMap::new())),
        })
    }

    /// Storage this supervisor persists through.
    pub fn storage(&self) -> &Storage {
        &self.storage
    }

    /// Start the provider turn described by `turn` and forward its events to the sink.
    ///
    /// A provider that cannot be resolved or started is reported through the sink as a failed turn
    /// so the caller has one observable failure path instead of an error that bypasses the state
    /// machine.
    pub async fn dispatch(
        &self,
        thread: &Thread,
        turn: &Turn,
        cwd: PathBuf,
        host_restart_continuation: bool,
    ) -> Result<(), CoreError> {
        // A provider runs in the workspace directory, so a checkout that no longer exists can only
        // produce an opaque provider failure. Report the real state before contacting it.
        if !cwd.is_dir() {
            self.report_failure(
                &turn.turn_id,
                "workspace_missing",
                format!("workspace directory does not exist: {}", cwd.display()),
            )
            .await;
            return Ok(());
        }
        let Some(adapter) = self.providers.get(&turn.provider) else {
            self.report_failure(
                &turn.turn_id,
                "provider_not_found",
                format!("no adapter registered for provider `{}`", turn.provider),
            )
            .await;
            return Ok(());
        };

        let buffer = Arc::new(AsyncMutex::new(ActiveTurnBuffer::new(
            thread.thread_id.clone(),
            turn.turn_id.clone(),
            thread.last_event_seq,
            self.blobs.clone(),
            self.limits,
        )));

        let resolved_attachments = match self
            .storage
            .resolve_attachments(&thread.thread_id, &turn.user_message.attachments)
            .await
        {
            Ok(resolved) => resolved,
            Err(error) => {
                self.report_failure(&turn.turn_id, "attachment_unavailable", error.to_string())
                    .await;
                return Ok(());
            }
        };

        // The Steps instruction belongs only to a fresh provider session; a resumed session keeps
        // its existing context, and a host-restart continuation of a started turn adds no system
        // instruction beside its continuation prompt. The persisted user message stays untouched.
        let session_instructions = (thread.provider_session_id.is_none()
            && !host_restart_continuation)
            .then(|| NEW_SESSION_STEPS_INSTRUCTION.to_owned());
        let context = TurnContext {
            thread_id: thread.thread_id.clone(),
            turn_id: turn.turn_id.clone(),
            provider_session_id: thread.provider_session_id.clone(),
            user_message: turn.user_message.clone(),
            model: turn.model.clone(),
            reasoning_effort: turn.reasoning_effort.clone(),
            permission_mode: thread.permission_mode,
            interaction_mode: thread.interaction_mode,
            cwd,
            env: Vec::new(),
            resolved_attachments,
            session_instructions,
        };
        let (events, mut received) = mpsc::channel(EVENT_CHANNEL_DEPTH);
        let handle = match adapter.start_turn(context, events).await {
            Ok(handle) => handle,
            Err(error) => {
                self.report_failure(&turn.turn_id, "start_failed", error.to_string())
                    .await;
                return Ok(());
            }
        };

        let turn_id = turn.turn_id.clone();
        let thread_id = thread.thread_id.clone();
        lock(&self.runs).insert(
            turn_id.clone(),
            ActiveRun {
                handle: handle.clone(),
                adapter: adapter.clone(),
                forwarder: None,
            },
        );

        // The actor normally awaits this dispatch, so a `TurnCancel` cannot interleave with
        // `adapter.start_turn`. A detached startup resume can: its cancel commits while no
        // supervised run exists yet, `supervisor.cancel` silently no-ops, and the run is inserted
        // afterwards. The run is inserted before this re-read, so a cancel committed before the
        // read is caught here, while one committed after it necessarily observes the inserted run
        // and cancels through the normal path. A stopped late start never registers its hot buffer,
        // so it can neither clobber nor remove a successor turn's buffer on the same thread.
        if let Some(persisted) = self.storage.get_turn(&turn_id).await?
            && matches!(
                persisted.status,
                TurnStatus::Completed
                    | TurnStatus::Failed
                    | TurnStatus::Cancelled
                    | TurnStatus::Interrupted
            )
        {
            if let Some((handle, adapter)) = self.run(&turn_id)
                && let Err(error) = adapter.cancel(&handle).await
            {
                tracing::warn!(
                    %turn_id,
                    %error,
                    "cancelling a run whose turn stopped before its provider started failed"
                );
            }
            // No forwarder is spawned for a stopped run, so this dispatch releases the run entry it
            // just inserted instead of leaving a supervisor entry that no task will remove.
            lock(&self.runs).remove(&turn_id);
            return Ok(());
        }

        let runs = self.runs.clone();
        let bus = self.bus.clone();
        let router = self.router.clone();
        let sink = self.sink.clone();
        let forward_turn = turn_id.clone();
        let forward_thread = thread_id.clone();
        let forward_handle = handle;
        let forward_adapter = adapter;
        // Register the hot buffer only once the run is known to be live, immediately before the
        // forwarder starts, so neither the forwarder nor the actor can observe an unregistered
        // buffer for a live turn.
        self.bus.register_buffer(buffer.clone());
        let buffer_for_task = buffer;
        let forwarder = tokio::spawn(async move {
            let mut terminated = false;
            while let Some(event) = received.recv().await {
                let approval_request = match &event {
                    NormalizedAgentEvent::ApprovalRequested {
                        request_id,
                        kind,
                        request,
                    } => Some((request_id.clone(), *kind, request.clone())),
                    NormalizedAgentEvent::ChildApprovalRequested {
                        request_id,
                        kind,
                        request,
                        ..
                    } => Some((request_id.clone(), *kind, request.clone())),
                    _ => None,
                };
                if let Some((request_id, kind, request)) = approval_request {
                    // Register before forwarding so a decision that arrives while the sink is still
                    // persisting the request is queued instead of lost.
                    let decision = router.register(&request_id);
                    sink.agent_event(forward_turn.clone(), event).await;
                    let adapter = forward_adapter.clone();
                    let handle = forward_handle.clone();
                    let failure_sink = sink.clone();
                    let failure_turn = forward_turn.clone();
                    tokio::spawn(async move {
                        let Ok(decision) = decision.await else {
                            return;
                        };
                        // A structured question resumes with the ordered answers the client
                        // supplied; every other kind resumes with the approve/deny decision itself.
                        let result = match kind {
                            ApprovalKind::UserInputQuestion => {
                                let Some(submission) =
                                    question_submission(&request.payload, &decision)
                                else {
                                    tracing::warn!(
                                        %request_id,
                                        "structured question kept pending: the decision leaves \
                                         a required answer blank"
                                    );
                                    return;
                                };
                                adapter
                                    .respond_user_input(
                                        &handle,
                                        &request_id,
                                        UserInputAnswers {
                                            answers: submission.answers,
                                            groups: submission.groups,
                                        },
                                    )
                                    .await
                            }
                            _ => {
                                adapter
                                    .respond_approval(&handle, &request_id, decision)
                                    .await
                            }
                        };
                        if let Err(error) = result {
                            // The durable approval already reports the answer as delivered, so a
                            // provider that refused it would otherwise look idle until the silence
                            // watchdog fired. Failing the turn here surfaces the real cause at once.
                            tracing::warn!(
                                %request_id,
                                kind = kind.as_str(),
                                %error,
                                "delivering a resolved approval to the provider failed"
                            );
                            failure_sink
                                .agent_event(
                                    failure_turn,
                                    NormalizedAgentEvent::TurnFailed {
                                        error_code: "approval_delivery_failed".to_owned(),
                                        message: format!(
                                            "the provider did not accept the {} answer: {error}",
                                            kind.as_str()
                                        ),
                                    },
                                )
                                .await;
                        }
                    });
                    continue;
                }

                let terminal = matches!(
                    event,
                    NormalizedAgentEvent::TurnCompleted { .. }
                        | NormalizedAgentEvent::TurnFailed { .. }
                );
                sink.agent_event(forward_turn.clone(), event).await;
                if terminal {
                    terminated = true;
                    break;
                }
            }
            // A terminal event is persisted together with the buffer contents it describes, so the
            // runtime releases that buffer after its own transaction commits. Only a stream that
            // ends without a terminal event has nobody else to release it.
            if !terminated
                && let Some(current) = bus.buffer_for(&forward_thread)
                && Arc::ptr_eq(&current, &buffer_for_task)
            {
                bus.remove_buffer(&forward_thread);
            }
            lock(&runs).remove(&forward_turn);
        });
        match lock(&self.runs).get_mut(&turn_id) {
            Some(run) => run.forwarder = Some(forwarder),
            None => forwarder.abort(),
        }
        Ok(())
    }

    /// Inject a message into a running turn.
    pub async fn steer(&self, turn_id: &str, input: SteerInput) -> Result<SteerAck, CoreError> {
        let (handle, adapter) = self
            .run(turn_id)
            .ok_or_else(|| CoreError::InvalidState(format!("turn `{turn_id}` is not active")))?;
        adapter
            .steer_turn(&handle, input)
            .await
            .map_err(|error| CoreError::Provider(error.to_string()))
    }

    /// Cancel a running turn; an already finished turn is not an error.
    pub async fn cancel(&self, turn_id: &str) -> Result<(), CoreError> {
        let Some((handle, adapter)) = self.run(turn_id) else {
            return Ok(());
        };
        adapter
            .cancel(&handle)
            .await
            .map_err(|error| CoreError::Provider(error.to_string()))
    }

    /// Send operator text to a live provider-native subagent of a supervised turn.
    ///
    /// Only an adapter that advertises the child steering capability is called; every other case
    /// reports the command as rejected before any provider transport is touched.
    pub async fn steer_subagent(
        &self,
        turn_id: &str,
        subagent_id: &str,
        text: &str,
    ) -> Result<(), CoreError> {
        let (handle, adapter) = self.run(turn_id).ok_or_else(|| {
            CoreError::InvalidState(format!("turn `{turn_id}` is no longer actionable"))
        })?;
        if !adapter.capabilities().supports_subagent_steer {
            return Err(CoreError::InvalidState(format!(
                "subagent steer is unsupported for provider `{}`",
                adapter.provider_id()
            )));
        }
        adapter
            .steer_subagent(&handle, subagent_id, text)
            .await
            .map_err(subagent_control_error)
    }

    /// Cancel a live provider-native subagent of a supervised turn.
    ///
    /// Only an adapter that advertises the child cancel capability is called; every other case
    /// reports the command as rejected before any provider transport is touched.
    pub async fn cancel_subagent(&self, turn_id: &str, subagent_id: &str) -> Result<(), CoreError> {
        let (handle, adapter) = self.run(turn_id).ok_or_else(|| {
            CoreError::InvalidState(format!("turn `{turn_id}` is no longer actionable"))
        })?;
        if !adapter.capabilities().supports_subagent_cancel {
            return Err(CoreError::InvalidState(format!(
                "subagent cancel is unsupported for provider `{}`",
                adapter.provider_id()
            )));
        }
        adapter
            .cancel_subagent(&handle, subagent_id)
            .await
            .map_err(subagent_control_error)
    }

    /// Whether a turn is currently supervised.
    pub fn is_active(&self, turn_id: &str) -> bool {
        lock(&self.runs).contains_key(turn_id)
    }

    /// Cancel every supervised turn, close its provider session and stop forwarding events.
    ///
    /// Cancellation runs first so the adapter reaps the child process while its session bookkeeping
    /// still exists; closing afterwards releases sessions that would otherwise outlive the runtime.
    pub async fn shutdown(&self) {
        let runs: Vec<ActiveRun> = {
            let mut map = lock(&self.runs);
            map.drain().map(|(_, run)| run).collect()
        };
        for run in runs {
            let _ = run.adapter.cancel(&run.handle).await;
            if let Some(session_id) = run.handle.provider_session_id.as_deref() {
                let _ = run.adapter.close_session(session_id).await;
            }
            if let Some(forwarder) = run.forwarder {
                forwarder.abort();
            }
        }
    }

    /// Convert every turn that survived a host crash into an interrupted turn.
    ///
    /// The whole reconciliation commits in one write transaction: unfinished turns become
    /// `interrupted`, each produces a `TurnInterrupted` event on its thread stream, pending
    /// approvals are cancelled with an `ApprovalResolved` event, their threads are marked
    /// interrupted with the queue held, and queued turns are left exactly as they were. No provider
    /// is contacted, because replaying a turn that may already have run a destructive tool is worse
    /// than letting the user decide to resume it.
    pub async fn reconcile_startup(
        storage: &Storage,
        bus: &EventBus,
    ) -> Result<ReconcileReport, CoreError> {
        let now = crate::now_ms();
        let mut transaction = storage.write_pool().begin().await?;
        let mut published: Vec<(String, EventEnvelope)> = Vec::new();
        let mut turns_interrupted = 0usize;

        let unfinished = sqlx::query(
            "SELECT turn_id, thread_id FROM proj_turns \
             WHERE status IN ('preparing', 'running', 'waiting_approval') \
             ORDER BY thread_id, ordinal",
        )
        .fetch_all(&mut *transaction)
        .await?;
        for row in &unfinished {
            let turn_id: String = row.try_get("turn_id")?;
            let thread_id: String = row.try_get("thread_id")?;
            sqlx::query(
                "UPDATE proj_turns SET status = 'interrupted', finished_at = ? WHERE turn_id = ?",
            )
            .bind(now)
            .bind(&turn_id)
            .execute(&mut *transaction)
            .await?;
            let event = ServerEvent::TurnInterrupted {
                thread_id: thread_id.clone(),
                turn_id: turn_id.clone(),
            };
            let seq = insert_event(
                &mut transaction,
                &thread_id,
                "turn_interrupted",
                &event,
                now,
            )
            .await?;
            let stream_id = thread_stream_id(&thread_id);
            published.push((
                thread_id.clone(),
                EventEnvelope {
                    seq,
                    stream_id: stream_id.clone(),
                    event,
                },
            ));
            // A host that crashed mid-turn leaves its child runs nonterminal; close each one and
            // commit its completion with the interruption so a fresh snapshot never shows a live
            // child under a terminal turn.
            let closed = subagents::close_turn_child_runs(
                &mut transaction,
                &turn_id,
                SubagentStatus::Cancelled,
                now,
            )
            .await?;
            for mut run in closed {
                // The completion frame carries the files this interrupted run wrote, computed from
                // its own items before the transaction commits, so a resumed client never needs a
                // follow-up history read to learn them.
                run.changed_files = crate::subagent_files::changed_files_in_tx(
                    &mut transaction,
                    &storage.blob_store(),
                    &run.subagent_id,
                )
                .await?;
                let event = ServerEvent::SubagentCompleted {
                    thread_id: thread_id.clone(),
                    run,
                };
                let seq = insert_event(
                    &mut transaction,
                    &thread_id,
                    "subagent_completed",
                    &event,
                    now,
                )
                .await?;
                published.push((
                    thread_id.clone(),
                    EventEnvelope {
                        seq,
                        stream_id: stream_id.clone(),
                        event,
                    },
                ));
            }
            // The same crash that interrupted the turn also froze its background tasks; each is
            // closed with the interruption so a fresh snapshot never shows a live task.
            let closed_tasks = Storage::close_running_background_tasks_for_turn_in_tx(
                &mut transaction,
                &turn_id,
                BackgroundTaskStatus::Cancelled,
                now,
            )
            .await?;
            for task in closed_tasks {
                let event = ServerEvent::BackgroundTaskUpdated { task };
                let seq = insert_event(
                    &mut transaction,
                    &thread_id,
                    "background_task_updated",
                    &event,
                    now,
                )
                .await?;
                published.push((
                    thread_id.clone(),
                    EventEnvelope {
                        seq,
                        stream_id: stream_id.clone(),
                        event,
                    },
                ));
            }
            let update = mark_thread_interrupted(&mut transaction, &thread_id, seq, now).await?;
            published.push((thread_id, update));
            turns_interrupted += 1;
        }

        let mut approvals_cancelled = 0usize;
        let pending = sqlx::query(
            "SELECT approval_id, thread_id, turn_id, kind, request_json, created_at \
             FROM proj_approvals WHERE status = 'pending'",
        )
        .fetch_all(&mut *transaction)
        .await?;
        for row in &pending {
            let approval_id: String = row.try_get("approval_id")?;
            let thread_id: String = row.try_get("thread_id")?;
            let turn_id: String = row.try_get("turn_id")?;
            let kind_raw: String = row.try_get("kind")?;
            let request_json: String = row.try_get("request_json")?;
            let created_at: i64 = row.try_get("created_at")?;

            let decision = ApprovalDecision {
                outcome: ApprovalOutcome::Cancelled,
                modified_input: None,
                answer: None,
                answers: None,
                answers_grouped: None,
            };
            sqlx::query(
                "UPDATE proj_approvals SET status = 'cancelled', decision_json = ?, resolved_at = ? \
                 WHERE approval_id = ?",
            )
            .bind(serde_json::to_string(&decision)?)
            .bind(now)
            .bind(&approval_id)
            .execute(&mut *transaction)
            .await?;

            let event = ServerEvent::ApprovalResolved {
                approval: Approval {
                    approval_id,
                    thread_id: thread_id.clone(),
                    turn_id,
                    subagent_id: None,
                    kind: decode_wire(kind_raw)?,
                    status: ApprovalStatus::Cancelled,
                    request: serde_json::from_str::<ApprovalRequest>(&request_json)?,
                    decision: Some(decision),
                    resolved_by_client: None,
                    created_at,
                    resolved_at: Some(now),
                },
            };
            let seq = insert_event(
                &mut transaction,
                &thread_id,
                "approval_resolved",
                &event,
                now,
            )
            .await?;
            let update = mark_thread_interrupted(&mut transaction, &thread_id, seq, now).await?;
            let stream_id = thread_stream_id(&thread_id);
            published.push((
                thread_id.clone(),
                EventEnvelope {
                    seq,
                    stream_id: stream_id.clone(),
                    event,
                },
            ));
            published.push((thread_id, update));
            approvals_cancelled += 1;
        }

        let queued_preserved: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM proj_turns WHERE status = 'queued'")
                .fetch_one(&mut *transaction)
                .await?;
        transaction.commit().await?;

        for (thread_id, envelope) in published {
            bus.set_committed_seq(&thread_id, envelope.seq);
            bus.broadcast(envelope);
        }
        // The mirror is warmed only after the cancellations above are durable and published, so an
        // approval reconciled away here can never be mirrored back into a fresh subscription.
        bus.warm_pending_approvals(storage).await?;

        Ok(ReconcileReport {
            turns_interrupted,
            approvals_cancelled,
            queued_preserved: queued_preserved as usize,
        })
    }

    async fn report_failure(&self, turn_id: &str, error_code: &str, message: String) {
        self.sink
            .agent_event(
                turn_id.to_owned(),
                NormalizedAgentEvent::TurnFailed {
                    error_code: error_code.to_owned(),
                    message,
                },
            )
            .await;
    }

    fn run(&self, turn_id: &str) -> Option<(crate::ports::TurnHandle, Arc<dyn ProviderAdapter>)> {
        lock(&self.runs)
            .get(turn_id)
            .map(|run| (run.handle.clone(), run.adapter.clone()))
    }
}

async fn insert_event(
    transaction: &mut sqlx::Transaction<'_, Sqlite>,
    thread_id: &str,
    event_type: &str,
    event: &ServerEvent,
    now: i64,
) -> Result<i64, CoreError> {
    let result = sqlx::query(
        "INSERT INTO events (event_id, stream_id, schema_version, event_type, payload_json, created_at) \
         VALUES (?, ?, 1, ?, ?, ?)",
    )
    .bind(uuid::Uuid::now_v7().to_string())
    .bind(thread_stream_id(thread_id))
    .bind(event_type)
    .bind(serde_json::to_string(event)?)
    .bind(now)
    .execute(&mut **transaction)
    .await?;
    Ok(result.last_insert_rowid())
}

/// Mark a thread interrupted and return the committed status event for the same transaction.
async fn mark_thread_interrupted(
    transaction: &mut sqlx::Transaction<'_, Sqlite>,
    thread_id: &str,
    seq: i64,
    now: i64,
) -> Result<EventEnvelope, CoreError> {
    sqlx::query(
        "UPDATE proj_threads SET status = 'interrupted', queue_held = 1, \
         last_event_seq = ?, updated_at = ? WHERE thread_id = ?",
    )
    .bind(seq)
    .bind(now)
    .bind(thread_id)
    .execute(&mut **transaction)
    .await?;
    // The interrupted row travels with the same transaction as the turn that ended, so a client
    // subscribing from its committed sequence observes the new status without a refetch.
    let sql = format!("SELECT {THREAD_COLUMNS} FROM proj_threads WHERE thread_id = ?");
    let row = sqlx::query(AssertSqlSafe(sql))
        .bind(thread_id)
        .fetch_optional(&mut **transaction)
        .await?
        .ok_or(CoreError::NotFound)?;
    let event = ServerEvent::ThreadUpdated {
        thread: thread_from_row(&row)?,
    };
    let update_seq = insert_event(transaction, thread_id, "thread_updated", &event, now).await?;
    sqlx::query("UPDATE proj_threads SET last_event_seq = ? WHERE thread_id = ?")
        .bind(update_seq)
        .bind(thread_id)
        .execute(&mut **transaction)
        .await?;
    Ok(EventEnvelope {
        seq: update_seq,
        stream_id: thread_stream_id(thread_id),
        event,
    })
}

fn decode_wire<T: serde::de::DeserializeOwned>(raw: String) -> Result<T, CoreError> {
    Ok(serde_json::from_value(serde_json::Value::String(raw))?)
}

/// Maps a failed child control onto the wire code that describes why it was rejected.
///
/// An adapter that reports the capability as unavailable is an invalid state for the addressed run
/// rather than a provider failure, so a client can render it beside the disable reason.
fn subagent_control_error(error: AdapterError) -> CoreError {
    match error {
        AdapterError::Unsupported(message) => {
            CoreError::InvalidState(format!("subagent control is unsupported: {message}"))
        }
        other => CoreError::Provider(other.to_string()),
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|error| error.into_inner())
}
