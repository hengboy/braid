use braid_protocol::domain::TurnItem;

use super::*;

/// Durable outputs read from a turn's hot buffer at its terminal transition.
#[derive(Default)]
pub(super) struct BufferedOutputs {
    pub(super) assistant_message: Option<String>,
    pub(super) reasoning_summary: Option<String>,
    pub(super) assistant_blob_sha256: Option<String>,
    pub(super) tool_calls: Vec<ToolCallProgress>,
    pub(super) items: Vec<TurnItem>,
}

/// Sealed terminal outputs plus any blob seal failures that must be recorded as an activity.
#[derive(Default)]
pub(super) struct PreparedTerminalOutputs {
    pub(super) outputs: BufferedOutputs,
    pub(super) seal_failures: Vec<String>,
    pub(super) first_token_at: Option<i64>,
}

/// Timeline activity warning that a terminal output blob could not be sealed.
///
/// The turn still commits its retained text window and tool evidence; only the addressable full
/// output is lost, so the failure is surfaced as a system card rather than discarding the turn.
pub(super) fn blob_seal_failed_activity(
    thread_id: &str,
    turn_id: &str,
    failures: &[String],
    now: i64,
) -> Activity {
    Activity {
        activity_id: uuid::Uuid::now_v7().to_string(),
        thread_id: thread_id.to_owned(),
        turn_id: Some(turn_id.to_owned()),
        kind: ActivityKind::System,
        summary: "Output blob seal failed (blob_seal_failed)".to_owned(),
        payload: json!({
            "error_code": "blob_seal_failed",
            "message": failures.join("; "),
        }),
        created_at: now,
    }
}

pub(super) fn non_empty(text: &str) -> Option<String> {
    (!text.is_empty()).then(|| text.to_owned())
}

/// Cancel every pending approval of a turn inside the caller's terminal transaction.
///
/// Each row records a `cancelled` decision with its resolution time so a later response is
/// rejected as already resolved, and the decoded approval carries that state for the event stream.
pub(super) async fn cancel_pending_approvals(
    transaction: &mut Transaction<'_, Sqlite>,
    thread_id: &str,
    turn_id: &str,
    now: i64,
) -> Result<Vec<Approval>, CoreError> {
    let sql = format!(
        "SELECT {APPROVAL_COLUMNS} FROM proj_approvals \
         WHERE thread_id = ? AND turn_id = ? AND status = 'pending' \
         ORDER BY created_at, approval_id"
    );
    let rows = sqlx::query(AssertSqlSafe(sql))
        .bind(thread_id)
        .bind(turn_id)
        .fetch_all(&mut **transaction)
        .await?;
    let decision = ApprovalDecision {
        outcome: ApprovalOutcome::Cancelled,
        modified_input: None,
        answer: None,
        answers: None,
        answers_grouped: None,
    };
    let decision_json = serde_json::to_string(&decision)?;
    let mut cancelled = Vec::with_capacity(rows.len());
    for row in &rows {
        let mut approval = approval_from_row(row)?;
        sqlx::query(
            "UPDATE proj_approvals SET status = 'cancelled', decision_json = ?, resolved_at = ? \
             WHERE approval_id = ?",
        )
        .bind(&decision_json)
        .bind(now)
        .bind(&approval.approval_id)
        .execute(&mut **transaction)
        .await?;
        approval.status = ApprovalStatus::Cancelled;
        approval.decision = Some(decision.clone());
        approval.resolved_at = Some(now);
        cancelled.push(approval);
    }
    Ok(cancelled)
}

pub(super) async fn load_workspace(
    transaction: &mut Transaction<'_, Sqlite>,
    workspace_id: &str,
) -> Result<Option<Workspace>, CoreError> {
    let sql = format!("SELECT {WORKSPACE_COLUMNS} FROM proj_workspaces WHERE workspace_id = ?");
    let row = sqlx::query(AssertSqlSafe(sql))
        .bind(workspace_id)
        .fetch_optional(&mut **transaction)
        .await?;
    row.as_ref().map(workspace_from_row).transpose()
}

/// Watch action for a workspace that a visible, unarchived thread still needs.
pub(super) async fn workspace_watch_action(
    transaction: &mut Transaction<'_, Sqlite>,
    workspace_id: &str,
) -> Result<Option<Action>, CoreError> {
    let Some(workspace) = load_workspace(transaction, workspace_id).await? else {
        return Ok(None);
    };
    if workspace.status != WorkspaceStatus::Active {
        return Ok(None);
    }
    let hidden: i64 = sqlx::query_scalar("SELECT hidden FROM proj_projects WHERE project_id = ?")
        .bind(&workspace.project_id)
        .fetch_optional(&mut **transaction)
        .await?
        .unwrap_or(0);
    if hidden != 0 {
        return Ok(None);
    }
    Ok(Some(Action::WatchWorkspace {
        workspace_id: workspace.workspace_id,
        path: PathBuf::from(workspace.worktree_path),
    }))
}

/// Unwatch action for a workspace no unarchived thread of it still needs.
pub(super) async fn workspace_unwatch_if_unused(
    transaction: &mut Transaction<'_, Sqlite>,
    workspace_id: &str,
) -> Result<Option<Action>, CoreError> {
    let remaining: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM proj_threads WHERE workspace_id = ? AND archived_at IS NULL",
    )
    .bind(workspace_id)
    .fetch_one(&mut **transaction)
    .await?;
    if remaining > 0 {
        return Ok(None);
    }
    let Some(workspace) = load_workspace(transaction, workspace_id).await? else {
        return Ok(None);
    };
    let hidden: i64 = sqlx::query_scalar("SELECT hidden FROM proj_projects WHERE project_id = ?")
        .bind(&workspace.project_id)
        .fetch_optional(&mut **transaction)
        .await?
        .unwrap_or(0);
    if hidden != 0 {
        return Ok(None);
    }
    Ok(Some(Action::UnwatchWorkspace {
        workspace_id: workspace_id.to_owned(),
    }))
}

/// Whether a workspace still accepts mutations.
pub(super) async fn workspace_is_active(
    transaction: &mut Transaction<'_, Sqlite>,
    workspace_id: &str,
) -> Result<bool, CoreError> {
    Ok(load_workspace(transaction, workspace_id)
        .await?
        .is_some_and(|workspace| workspace.status == WorkspaceStatus::Active))
}

/// Whether an active worktree's checkout no longer exists on disk.
///
/// An operator or another process can remove an isolated checkout while Braid still records it as
/// active. That state is terminal for the workspace, so both the turn failure path and the finish
/// command test it with this one predicate.
pub(super) fn checkout_is_removed(workspace: &Workspace) -> bool {
    workspace.kind == WorkspaceKind::Worktree
        && workspace.status == WorkspaceStatus::Active
        && !Path::new(&workspace.worktree_path).is_dir()
}

/// Whether an active worktree's checkout looks missing because its parent directory is unavailable.
///
/// An unmounted or temporarily unavailable worktree root makes the checkout path absent even though
/// the persisted work is valid, so startup reconciliation and resume must leave it untouched. A
/// missing leaf under an existing parent is still a real removal.
pub(super) fn startup_checkout_parent_missing(workspace: &Workspace) -> bool {
    checkout_is_removed(workspace)
        && Path::new(&workspace.worktree_path)
            .parent()
            .is_some_and(|parent| !parent.is_dir())
}

/// Identifier of a project's main workspace.
pub(super) async fn main_workspace_id(
    transaction: &mut Transaction<'_, Sqlite>,
    project_id: &str,
) -> Result<Option<String>, CoreError> {
    Ok(sqlx::query_scalar(
        "SELECT workspace_id FROM proj_workspaces \
         WHERE project_id = ? AND kind = 'main' ORDER BY created_at LIMIT 1",
    )
    .bind(project_id)
    .fetch_optional(&mut **transaction)
    .await?)
}

/// Whether any thread of the named workspaces still has an active or queued turn.
pub(super) async fn turns_busy(
    transaction: &mut Transaction<'_, Sqlite>,
    workspace_ids: &[&str],
) -> Result<bool, CoreError> {
    let mut busy = false;
    for workspace_id in workspace_ids {
        let count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM proj_turns t JOIN proj_threads th ON t.thread_id = th.thread_id \
             WHERE th.workspace_id = ? AND t.status IN \
             ('preparing', 'running', 'waiting_approval', 'queued')",
        )
        .bind(workspace_id)
        .fetch_one(&mut **transaction)
        .await?;
        busy |= count > 0;
    }
    Ok(busy)
}

/// Whether a branch name is a safe, well-formed short branch reference.
pub(super) fn valid_branch_name(branch: &str) -> bool {
    if branch.is_empty()
        || branch.starts_with('-')
        || branch.starts_with('.')
        || branch.ends_with('.')
        || branch.ends_with('/')
        || branch.ends_with(".lock")
        || branch.contains("..")
        || branch.contains("@{")
        || branch.contains("//")
    {
        return false;
    }
    !branch.chars().any(|character| {
        character.is_control()
            || character.is_whitespace()
            || matches!(character, '~' | '^' | ':' | '?' | '*' | '[' | '\\' | '\0')
    })
}

/// The thread's ordinary queued turns in queue order.
pub(super) async fn ordinary_queued_in_order(
    transaction: &mut Transaction<'_, Sqlite>,
    thread_id: &str,
) -> Result<Vec<Turn>, CoreError> {
    Ok(list_staged_or_queue(transaction, thread_id)
        .await?
        .into_iter()
        .filter(|turn| turn.steer_when_ready_turn_id.is_none())
        .collect())
}

/// Renumber the ordinary queued turns to dense positions `1..=N` in their current order.
pub(super) async fn compact_ordinary_queue(
    transaction: &mut Transaction<'_, Sqlite>,
    thread_id: &str,
) -> Result<Vec<Turn>, CoreError> {
    let queued = ordinary_queued_in_order(transaction, thread_id).await?;
    let mut compacted = Vec::with_capacity(queued.len());
    for (index, mut turn) in queued.into_iter().enumerate() {
        let position = index as u32 + 1;
        if turn.queue_position != Some(position) {
            sqlx::query("UPDATE proj_turns SET queue_position = ? WHERE turn_id = ?")
                .bind(i64::from(position))
                .bind(&turn.turn_id)
                .execute(&mut **transaction)
                .await?;
            turn.queue_position = Some(position);
        }
        compacted.push(turn);
    }
    Ok(compacted)
}

/// Committed queue projection of a thread.
pub(super) async fn queue_changed_event(
    transaction: &mut Transaction<'_, Sqlite>,
    thread_id: &str,
    queue_held: bool,
) -> Result<(&'static str, ServerEvent), CoreError> {
    Ok((
        "queue_changed",
        ServerEvent::QueueChanged {
            thread_id: thread_id.to_owned(),
            queue_held,
            queued_turn_ids: queued_ids(transaction, thread_id).await?,
        },
    ))
}

/// Whether every attachment exists and was uploaded for this thread.
pub(super) async fn attachments_belong_to_thread(
    storage: &Storage,
    thread_id: &str,
    attachment_ids: &[String],
) -> Result<bool, CoreError> {
    for attachment_id in attachment_ids {
        let Some(record) = storage.get_attachment(attachment_id).await? else {
            return Ok(false);
        };
        if record.thread_id.as_deref() != Some(thread_id) {
            return Ok(false);
        }
    }
    Ok(true)
}

/// The oldest active turn of a thread, or the newest terminal turn while its provider run is
/// still supervised.
///
/// Only the newest non-queued terminal turn may count as stopping: an older terminal turn whose
/// slot was left supervised must never block a thread whose newer turn has already finished.
pub(super) fn active_turn(
    turns: &[Turn],
    is_supervised: impl Fn(&str) -> bool,
) -> Option<ActiveTurn> {
    turns
        .iter()
        .filter(|turn| is_active(turn.status))
        .min_by_key(|turn| turn.ordinal)
        .map(|turn| ActiveTurn {
            turn_id: turn.turn_id.clone(),
            status: turn.status,
            provider: turn.provider.clone(),
            stopping: false,
        })
        .or_else(|| {
            turns
                .iter()
                .filter(|turn| is_terminal(turn.status))
                .max_by_key(|turn| turn.ordinal)
                .filter(|turn| is_supervised(&turn.turn_id))
                .map(|turn| ActiveTurn {
                    turn_id: turn.turn_id.clone(),
                    status: turn.status,
                    provider: turn.provider.clone(),
                    stopping: true,
                })
        })
}

pub(super) fn is_active(status: TurnStatus) -> bool {
    matches!(
        status,
        TurnStatus::Preparing | TurnStatus::Running | TurnStatus::WaitingApproval
    )
}

pub(super) fn is_terminal(status: TurnStatus) -> bool {
    matches!(
        status,
        TurnStatus::Completed
            | TurnStatus::Failed
            | TurnStatus::Cancelled
            | TurnStatus::Interrupted
    )
}

/// Map a client decision to the status a resolved approval row records.
///
/// Answering is never approving: a structured question, and any other request answered with text,
/// records `answered` so a client can tell a reply from a yes/no decision.
pub(super) fn resolved_status(outcome: ApprovalOutcome) -> ApprovalStatus {
    match outcome {
        ApprovalOutcome::Approved => ApprovalStatus::Approved,
        ApprovalOutcome::Denied => ApprovalStatus::Denied,
        ApprovalOutcome::Answered => ApprovalStatus::Answered,
        ApprovalOutcome::Cancelled => ApprovalStatus::Cancelled,
        ApprovalOutcome::Unknown => ApprovalStatus::Denied,
    }
}

/// Persist a Quick Action approval inside the caller's transaction.
///
/// The runtime owns the transaction, so the approval row and its event commit together; calling
/// the storage helper here would need a second writer connection and could never see the unit of
/// work it belongs to.
pub(super) async fn insert_action_approval(
    transaction: &mut Transaction<'_, Sqlite>,
    approval: &ActionApprovalRecord,
) -> Result<(), CoreError> {
    sqlx::query(
        "INSERT INTO proj_action_approvals \
         (approval_id, project_id, workspace_id, thread_id, action_id, canonical_commands_json, \
          command_sha256, status, outcome, created_at, resolved_at) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&approval.approval_id)
    .bind(&approval.project_id)
    .bind(&approval.workspace_id)
    .bind(&approval.thread_id)
    .bind(&approval.action_id)
    .bind(&approval.canonical_commands_json)
    .bind(&approval.command_sha256)
    .bind(approval.status.as_str())
    .bind(approval.outcome.map(|outcome| outcome.as_str()))
    .bind(approval.created_at)
    .bind(approval.resolved_at)
    .execute(&mut **transaction)
    .await?;
    Ok(())
}

/// Persist a resolution of a Quick Action approval inside the caller's transaction.
pub(super) async fn update_action_approval(
    transaction: &mut Transaction<'_, Sqlite>,
    approval: &ActionApprovalRecord,
) -> Result<(), CoreError> {
    sqlx::query(
        "UPDATE proj_action_approvals SET status = ?, outcome = ?, resolved_at = ? \
         WHERE approval_id = ?",
    )
    .bind(approval.status.as_str())
    .bind(approval.outcome.map(|outcome| outcome.as_str()))
    .bind(approval.resolved_at)
    .bind(&approval.approval_id)
    .execute(&mut **transaction)
    .await?;
    Ok(())
}

/// Route an approval event to the requesting thread's stream, or to the whole workspace when the
/// request carried no thread attribution.
pub(super) fn push_action_event(
    outcome: &mut Outcome,
    thread_id: Option<&str>,
    workspace_id: &str,
    event_type: &'static str,
    event: ServerEvent,
) {
    match thread_id {
        Some(_) => outcome.events.push((event_type, event)),
        None => outcome.notices.push(WorkspaceNotice {
            workspace_id: workspace_id.to_owned(),
            event,
        }),
    }
}

/// Timeline history for one resolved structured question.
///
/// The payload carries the recorded fields with the submitted answers in field order; draft text
/// that never reached the decision is not part of it.
pub(super) fn user_question_activity(
    approval: &Approval,
    submission: &QuestionSubmission,
    now: i64,
) -> Activity {
    let questions: Vec<Value> = submission
        .fields
        .iter()
        .enumerate()
        .map(|(index, field)| {
            let mut question = json!({ "id": field.id.clone(), "text": field.text.clone() });
            // A multi-select field records every selected value; the display string joins them for
            // a reader that only shows one line per question.
            if let Some(group) = submission.groups.get(index) {
                let selected: Vec<&str> = group
                    .iter()
                    .map(String::as_str)
                    .filter(|value| !value.trim().is_empty())
                    .collect();
                if !selected.is_empty() {
                    question["answer"] = json!(selected.join(", "));
                }
            }
            question
        })
        .collect();
    let summary = match submission.fields.as_slice() {
        [] => "Answered a question".to_owned(),
        [field] if !field.text.is_empty() => field.text.clone(),
        fields => format!("Answered {} questions", fields.len()),
    };
    Activity {
        activity_id: uuid::Uuid::now_v7().to_string(),
        thread_id: approval.thread_id.clone(),
        turn_id: Some(approval.turn_id.clone()),
        kind: ActivityKind::UserQuestion,
        summary,
        payload: json!({
            "approval_id": approval.approval_id,
            "questions": questions,
            "answers": submission.answers,
        }),
        created_at: now,
    }
}

/// Prompt sent to a provider session when a crashed, already-started turn resumes.
pub(super) const RESUMED_TURN_PROMPT: &str = "The host restarted while this turn was running. Continue the same task from where it stopped. Do not repeat a step whose result is already present in the conversation; if a tool call outcome is unknown, inspect the current state before repeating it. If you were waiting for approval, request it again.";

/// Reset one restart-interrupted turn so startup resume can dispatch it again.
///
/// Only the turn a thread was last working on may resume: an older interrupted turn that a later
/// turn already superseded, an archived thread and an inactive workspace all stay terminal. The
/// persisted output stays in place so the resumed stream continues after the retained history. A
/// turn that never reached its provider replays the persisted message, while a turn whose provider
/// session already received the request continues from one host-restart prompt instead.
pub(super) async fn plan_resume_interrupted_turn(
    transaction: &mut Transaction<'_, Sqlite>,
    thread_id: &str,
    turn_id: &str,
    now: i64,
) -> Result<Option<Outcome>, CoreError> {
    let Some(thread) = load_thread(transaction, thread_id).await? else {
        return Ok(None);
    };
    if thread.archived_at.is_some() {
        return Ok(None);
    }
    let Some(workspace) = load_workspace(transaction, &thread.workspace_id).await? else {
        return Ok(None);
    };
    if workspace.status != WorkspaceStatus::Active || startup_checkout_parent_missing(&workspace) {
        return Ok(None);
    }
    let Some(turn) = load_turn(transaction, turn_id).await? else {
        return Ok(None);
    };
    if turn.status != TurnStatus::Interrupted || turn.rolled_back_at.is_some() {
        return Ok(None);
    }
    let newest: Option<i64> = sqlx::query_scalar(
        "SELECT MAX(ordinal) FROM proj_turns WHERE thread_id = ? AND status <> 'queued'",
    )
    .bind(thread_id)
    .fetch_one(&mut **transaction)
    .await?;
    if newest != Some(turn.ordinal) {
        return Ok(None);
    }
    let claimed = sqlx::query(
        "UPDATE proj_turns SET status = 'preparing', finished_at = NULL, error_code = NULL, \
         error_message = NULL, checkpoint_id = NULL, usage_json = NULL \
         WHERE turn_id = ? AND status = 'interrupted'",
    )
    .bind(turn_id)
    .execute(&mut **transaction)
    .await?;
    if claimed.rows_affected() == 0 {
        return Ok(None);
    }
    // Queue heldness is deliberate recovery state; resuming one turn must not release the queue.
    sqlx::query(
        "UPDATE proj_threads SET status = 'preparing', completed_at = NULL, updated_at = ? \
         WHERE thread_id = ?",
    )
    .bind(now)
    .bind(thread_id)
    .execute(&mut **transaction)
    .await?;

    let Some(thread_after) = load_thread(transaction, thread_id).await? else {
        return Ok(None);
    };
    let mut resumed = turn;
    resumed.status = TurnStatus::Preparing;
    resumed.finished_at = None;
    resumed.error_code = None;
    resumed.error_message = None;
    resumed.checkpoint_id = None;
    resumed.usage = None;

    // A provider session that already received this request continues from one prompt without
    // re-uploading files; a turn the provider never started is replayed verbatim.
    let host_restart_continuation = resumed.started_at.is_some();
    let mut dispatch_turn = resumed.clone();
    if host_restart_continuation && thread.provider_session_id.is_some() {
        dispatch_turn.user_message.text = RESUMED_TURN_PROMPT.to_owned();
        dispatch_turn.user_message.attachments.clear();
    }
    let cwd = thread_cwd(transaction, &thread_after).await?;

    let mut outcome = Outcome::accepted(thread_id);
    outcome.events.push((
        "turn_started",
        ServerEvent::TurnStarted {
            turn: resumed.clone(),
        },
    ));
    outcome.events.push((
        "thread_updated",
        ServerEvent::ThreadUpdated {
            thread: thread_after.clone(),
        },
    ));
    outcome.actions.push(Action::Dispatch {
        thread: Box::new(thread_after),
        turn: Box::new(dispatch_turn),
        cwd,
        handoff: None,
        host_restart_continuation,
    });
    Ok(Some(outcome))
}

/// Warning activity raised by a setup action that was refused or could not start.
pub(super) fn setup_warning_activity(
    thread: &Thread,
    warning: &TrustWarning,
    now: i64,
) -> Activity {
    Activity {
        activity_id: uuid::Uuid::now_v7().to_string(),
        thread_id: thread.thread_id.clone(),
        turn_id: None,
        kind: ActivityKind::System,
        summary: warning.message.clone(),
        payload: json!({ "action_id": warning.action_id }),
        created_at: now,
    }
}

/// Timeline card describing the checkout, bootstrap and ordered setup actions of a new worktree.
pub(super) fn push_worktree_setup_card(
    thread: &Thread,
    workspace: &Workspace,
    setup_actions: Vec<WorktreeSetupAction>,
    bootstrap: crate::ports::WorktreeBootstrapOutcome,
    setup_startup: WorktreeSetupStartup,
    now: i64,
    outcome: &mut Outcome,
) -> Result<(), CoreError> {
    let payload = WorktreeSetupPayload {
        branch: workspace.branch_name.clone(),
        base_branch: workspace.base_branch.clone(),
        path: workspace.worktree_path.clone(),
        setup_actions,
        bootstrap_copied: bootstrap.copied,
        bootstrap_linked: bootstrap.linked,
        bootstrap_skipped: bootstrap.skipped,
        setup_startup,
    };
    outcome.events.push((
        "activity",
        ServerEvent::Activity {
            activity: Activity {
                activity_id: uuid::Uuid::now_v7().to_string(),
                thread_id: thread.thread_id.clone(),
                turn_id: None,
                kind: ActivityKind::WorktreeSetup,
                summary: format!("Worktree {} setup", workspace.branch_name),
                payload: serde_json::to_value(payload)?,
                created_at: now,
            },
        },
    ));
    Ok(())
}

/// Rejection returned by a fork request that must not write any row.
pub(super) fn fork_refusal(command_id: &str, code: ErrorCode, message: String) -> CommandResponse {
    CommandResponse {
        command_id: command_id.to_owned(),
        status: CommandStatus::Rejected,
        data: Value::Null,
        error: Some(ErrorBody {
            code,
            message,
            detail: None,
        }),
    }
}

/// Rejection for a lifecycle command that addresses a thread this host does not know.
pub(super) fn thread_not_found(thread_id: &str) -> Outcome {
    Outcome::rejected_with(
        thread_id,
        ErrorCode::NotFound,
        format!("thread `{thread_id}` does not exist"),
    )
}

/// Rejection for an arrangement command that cannot act on an archived thread.
pub(super) fn thread_arrangement_archived(thread_id: &str, action: &str) -> Outcome {
    Outcome::rejected_with(
        thread_id,
        ErrorCode::InvalidState,
        format!("an archived thread cannot be {action}; unarchive it first"),
    )
}

/// Accept an arrangement command with its refreshed thread and the committed update event.
pub(super) fn arrangement_accepted(thread: Thread) -> Result<Outcome, CoreError> {
    let mut outcome = Outcome::accepted(thread.thread_id.clone());
    outcome.events.push((
        "thread_updated",
        ServerEvent::ThreadUpdated {
            thread: thread.clone(),
        },
    ));
    outcome.data = serde_json::to_value(&thread)?;
    Ok(outcome)
}

/// Rejection for a lifecycle command whose thread still owns a turn.
pub(super) fn thread_lifecycle_busy(thread_id: &str, action: &str) -> Outcome {
    Outcome::rejected_with(
        thread_id,
        ErrorCode::InvalidState,
        format!(
            "a thread with an active or queued turn cannot be {action}; cancel or finish the \
             turn first"
        ),
    )
}

/// Rejection returned by a command this runtime build does not execute.
pub(super) fn not_handled_by_runtime() -> Outcome {
    Outcome {
        thread_id: String::new(),
        events: Vec::new(),
        notices: Vec::new(),
        host_events: Vec::new(),
        data: json!({}),
        actions: Vec::new(),
        status: CommandStatus::Rejected,
        error: Some(ErrorBody {
            code: ErrorCode::Unsupported,
            message: "command is not handled by the serial runtime".to_owned(),
            detail: None,
        }),
        terminal_cleanup: None,
    }
}

/// The persisted prompt of a turn that waits behind an active one.
///
/// A cross-provider handoff is prepared before its transaction opens, but a queued turn is
/// dispatched only after the active turn finishes. Storing the summary with the queued message
/// carries it into that later dispatch without asking the fast model a second time; the
/// immediate-dispatch path injects the same summary into the provider context only.
pub(super) fn queued_user_message(
    message: &UserMessage,
    handoff: Option<&PreparedHandoff>,
) -> UserMessage {
    match handoff {
        Some(handoff) => UserMessage {
            text: format!("{}\n\n{}", handoff.summary, message.text),
            attachments: message.attachments.clone(),
        },
        None => message.clone(),
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn build_turn(
    thread_id: &str,
    ordinal: i64,
    status: TurnStatus,
    queue_position: Option<u32>,
    steer_when_ready_turn_id: Option<String>,
    provider: String,
    model: String,
    reasoning_effort: Option<String>,
    user_message: UserMessage,
    now: i64,
) -> Turn {
    Turn {
        turn_id: uuid::Uuid::now_v7().to_string(),
        thread_id: thread_id.to_owned(),
        ordinal,
        status,
        queue_position,
        steer_when_ready_turn_id,
        provider,
        model,
        reasoning_effort,
        user_message,
        origin: Some(braid_protocol::domain::TurnOrigin::User),
        wake_of_turn_id: None,
        wake_source: None,
        usage: None,
        error_code: None,
        error_message: None,
        wait: None,
        created_at: now,
        started_at: None,
        finished_at: None,
        first_token_at: None,
        assistant_message: None,
        reasoning_summary: None,
        assistant_blob_sha256: None,
        checkpoint_id: None,
        tool_calls: Vec::new(),
        items: None,
        rolled_back_at: None,
        rolled_back_by_checkpoint_id: None,
    }
}

pub(super) async fn append_event(
    transaction: &mut Transaction<'_, Sqlite>,
    thread_id: &str,
    event_type: &str,
    event: &ServerEvent,
    now: i64,
) -> Result<i64, CoreError> {
    let result = sqlx::query(
        "INSERT INTO events (event_id, stream_id, schema_version, event_type, payload_json, \
         created_at) VALUES (?, ?, 1, ?, ?, ?)",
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

pub(super) async fn insert_workspace(
    transaction: &mut Transaction<'_, Sqlite>,
    workspace: &Workspace,
) -> Result<(), CoreError> {
    sqlx::query(
        "INSERT INTO proj_workspaces \
         (workspace_id, project_id, kind, status, branch_name, worktree_path, created_at, \
          updated_at, base_branch, setup_gate) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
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
    .bind(workspace.setup_gate.as_str())
    .execute(&mut **transaction)
    .await?;
    Ok(())
}

pub(super) async fn insert_thread(
    transaction: &mut Transaction<'_, Sqlite>,
    thread: &Thread,
) -> Result<(), CoreError> {
    let context_usage_json = thread
        .context_usage
        .as_ref()
        .map(serde_json::to_string)
        .transpose()?;
    sqlx::query(
        "INSERT INTO proj_threads \
         (thread_id, project_id, workspace_id, title, status, provider, provider_session_id, model, \
          reasoning_effort, permission_mode, interaction_mode, queue_held, last_event_seq, \
          updated_at, forked_from_thread_id, completed_at, context_usage_json, team_mode, \
          promoted_to_orchestrator_after_turn_id, promoted_discussion_rounds) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&thread.thread_id)
    .bind(&thread.project_id)
    .bind(&thread.workspace_id)
    .bind(&thread.title)
    .bind(thread.status.as_str())
    .bind(&thread.provider)
    .bind(&thread.provider_session_id)
    .bind(&thread.model)
    .bind(&thread.reasoning_effort)
    .bind(thread.permission_mode.as_str())
    .bind(thread.interaction_mode.as_str())
    .bind(if thread.queue_held { 1i64 } else { 0 })
    .bind(thread.last_event_seq)
    .bind(thread.updated_at)
    .bind(&thread.forked_from_thread_id)
    .bind(thread.completed_at)
    .bind(context_usage_json)
    .bind(thread.team_mode.as_str())
    .bind(&thread.promoted_to_orchestrator_after_turn_id)
    .bind(thread.promoted_discussion_rounds.map(i64::from))
    .execute(&mut **transaction)
    .await?;
    Ok(())
}

/// Copies one source attachment into a target-owned row sharing its blob digest and metadata.
///
/// The source row keeps its own identifier and thread binding; only the copied turn references the
/// returned identifier. Runs inside the caller's transaction so a fork is all-or-nothing.
pub(super) async fn copy_fork_attachment(
    transaction: &mut Transaction<'_, Sqlite>,
    target_thread_id: &str,
    record: &AttachmentRecord,
) -> Result<String, CoreError> {
    let copied_id = uuid::Uuid::now_v7().to_string();
    sqlx::query(
        "INSERT INTO attachments \
         (attachment_id, thread_id, sha256, filename, mime_type, size_bytes, created_at) \
         VALUES (?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&copied_id)
    .bind(target_thread_id)
    .bind(&record.sha256)
    .bind(&record.filename)
    .bind(&record.mime_type)
    .bind(record.size_bytes)
    .bind(record.created_at)
    .execute(&mut **transaction)
    .await?;
    Ok(copied_id)
}

pub(super) async fn insert_forked_turn(
    transaction: &mut Transaction<'_, Sqlite>,
    thread_id: &str,
    ordinal: i64,
    source: &Turn,
) -> Result<(), CoreError> {
    let user_message_json = serde_json::to_string(&source.user_message)?;
    let usage_json = source
        .usage
        .as_ref()
        .map(serde_json::to_string)
        .transpose()?;
    let tool_calls_json = serde_json::to_string(&source.tool_calls)?;
    let items_json = serde_json::to_string(source.items.as_deref().unwrap_or(&[]))?;
    sqlx::query(
        "INSERT INTO proj_turns \
         (turn_id, thread_id, ordinal, status, queue_position, steer_when_ready_turn_id, provider, \
          model, reasoning_effort, user_message_json, usage_json, error_code, created_at, started_at, \
          finished_at, checkpoint_id, assistant_message, reasoning_summary, assistant_blob_sha256, \
          tool_calls_json, items_json, rolled_back_at, rolled_back_by_checkpoint_id) \
         VALUES (?, ?, ?, 'completed', NULL, NULL, ?, ?, ?, ?, ?, ?, ?, ?, ?, NULL, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(uuid::Uuid::now_v7().to_string())
    .bind(thread_id)
    .bind(ordinal)
    .bind(&source.provider)
    .bind(&source.model)
    .bind(source.reasoning_effort.as_deref())
    .bind(user_message_json)
    .bind(usage_json)
    .bind(source.error_code.as_deref())
    .bind(source.created_at)
    .bind(source.started_at)
    .bind(source.finished_at)
    .bind(source.assistant_message.as_deref())
    .bind(source.reasoning_summary.as_deref())
    .bind(source.assistant_blob_sha256.as_deref())
    .bind(tool_calls_json)
    .bind(items_json)
    .bind(source.rolled_back_at)
    .bind(source.rolled_back_by_checkpoint_id.as_deref())
    .execute(&mut **transaction)
    .await?;
    Ok(())
}

pub(super) async fn insert_turn(
    transaction: &mut Transaction<'_, Sqlite>,
    turn: &Turn,
) -> Result<(), CoreError> {
    sqlx::query(
        "INSERT INTO proj_turns \
         (turn_id, thread_id, ordinal, status, queue_position, steer_when_ready_turn_id, provider, \
          model, reasoning_effort, user_message_json, origin, wake_of_turn_id, created_at) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&turn.turn_id)
    .bind(&turn.thread_id)
    .bind(turn.ordinal)
    .bind(turn.status.as_str())
    .bind(turn.queue_position.map(i64::from))
    .bind(&turn.steer_when_ready_turn_id)
    .bind(&turn.provider)
    .bind(&turn.model)
    .bind(&turn.reasoning_effort)
    .bind(serde_json::to_string(&turn.user_message)?)
    .bind(
        turn.origin
            .unwrap_or(braid_protocol::domain::TurnOrigin::User)
            .as_str(),
    )
    .bind(&turn.wake_of_turn_id)
    .bind(turn.created_at)
    .execute(&mut **transaction)
    .await?;
    Ok(())
}

/// Outcome of validating one pending provider background wake for dispatch.
pub(super) enum PendingWakeDispatch {
    Dispatched(Box<DispatchedWake>),
    Cancelled { provider: String, wake_key: String },
    Deferred,
}

/// Validate a pending provider wake against the committed thread and open its hidden continuation.
///
/// The continuation turn carries an empty prompt because the provider wake execution already
/// exists and `attach_wake` adopts it without sending a prompt; it is never inserted as queued.
pub(super) async fn plan_pending_wake_dispatch(
    transaction: &mut Transaction<'_, Sqlite>,
    wake: &PendingProviderWake,
    now: i64,
) -> Result<PendingWakeDispatch, CoreError> {
    let thread_id = wake.source_turn.thread_id.clone();
    let Some(thread) = load_thread(transaction, &thread_id).await? else {
        return Ok(PendingWakeDispatch::Cancelled {
            provider: wake.source_turn.provider.clone(),
            wake_key: wake.wake_key.clone(),
        });
    };
    let workspace = load_workspace(transaction, &thread.workspace_id).await?;
    let session_current = thread.provider == wake.source_turn.provider
        && thread.provider_session_id.as_deref() == Some(wake.provider_session_id.as_str());
    if thread.archived_at.is_some()
        || !workspace
            .as_ref()
            .is_some_and(|workspace| workspace.status == WorkspaceStatus::Active)
        || !session_current
    {
        return Ok(PendingWakeDispatch::Cancelled {
            provider: wake.source_turn.provider.clone(),
            wake_key: wake.wake_key.clone(),
        });
    }
    let turns = list_turns(transaction, &thread_id).await?;
    if turns.iter().any(|turn| is_active(turn.status)) {
        return Ok(PendingWakeDispatch::Deferred);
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
        wake.source_turn.provider.clone(),
        wake.source_turn.model.clone(),
        wake.source_turn.reasoning_effort.clone(),
        message,
        now,
    );
    turn.origin = Some(TurnOrigin::BackgroundWake);
    turn.wake_of_turn_id = Some(wake.source_turn.turn_id.clone());
    insert_turn(transaction, &turn).await?;
    sqlx::query("UPDATE proj_turns SET wake_key = ? WHERE turn_id = ?")
        .bind(&wake.wake_key)
        .bind(&turn.turn_id)
        .execute(&mut **transaction)
        .await?;
    sqlx::query(
        "UPDATE proj_threads SET status = 'preparing', completed_at = NULL, updated_at = ? \
         WHERE thread_id = ?",
    )
    .bind(now)
    .bind(&thread_id)
    .execute(&mut **transaction)
    .await?;
    let thread_after = load_thread(transaction, &thread_id)
        .await?
        .ok_or(CoreError::NotFound)?;
    let cwd = thread_cwd(transaction, &thread_after).await?;
    Ok(PendingWakeDispatch::Dispatched(Box::new(DispatchedWake {
        turn,
        thread: thread_after,
        cwd,
    })))
}

/// Consume a thread's pending orchestrator handoff brief inside the caller's transaction.
///
/// The brief is returned once (trimmed, non-empty) and cleared in the same transaction so a
/// promoted conversation injects it into exactly one main-session turn. An absent or blank brief
/// yields `None` and leaves the column untouched.
pub(super) async fn take_orchestrator_handoff_brief_in_tx(
    transaction: &mut Transaction<'_, Sqlite>,
    thread_id: &str,
) -> Result<Option<String>, CoreError> {
    let row =
        sqlx::query("SELECT orchestrator_handoff_brief FROM proj_threads WHERE thread_id = ?")
            .bind(thread_id)
            .fetch_optional(&mut **transaction)
            .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    let brief: Option<String> = row.try_get("orchestrator_handoff_brief")?;
    let Some(brief) = brief
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
    else {
        return Ok(None);
    };
    sqlx::query("UPDATE proj_threads SET orchestrator_handoff_brief = NULL WHERE thread_id = ?")
        .bind(thread_id)
        .execute(&mut **transaction)
        .await?;
    Ok(Some(brief))
}

/// Load every persisted Agent Team agent profile override inside the caller's transaction.
pub(super) async fn list_agent_profile_records_in_tx(
    transaction: &mut Transaction<'_, Sqlite>,
) -> Result<Vec<crate::storage::AgentTeamAgentProfileRecord>, CoreError> {
    let sql = format!(
        "SELECT {} FROM agent_team_agent_profiles ORDER BY agent_id",
        crate::storage::agent_team::AGENT_TEAM_AGENT_PROFILE_COLUMNS
    );
    let rows = sqlx::query(AssertSqlSafe(sql))
        .fetch_all(&mut **transaction)
        .await?;
    rows.iter()
        .map(crate::storage::agent_team::agent_team_agent_profile_from_row)
        .collect()
}

/// Load every persisted artifact of a thread inside the caller's transaction, oldest first.
pub(super) async fn list_thread_artifacts_in_tx(
    transaction: &mut Transaction<'_, Sqlite>,
    thread_id: &str,
) -> Result<Vec<braid_protocol::agent_team::ThreadArtifact>, CoreError> {
    let sql = format!(
        "SELECT {} FROM proj_thread_artifacts WHERE thread_id = ? \
         ORDER BY created_at ASC, artifact_id ASC",
        crate::storage::artifacts::THREAD_ARTIFACT_COLUMNS
    );
    let rows = sqlx::query(AssertSqlSafe(sql))
        .bind(thread_id)
        .fetch_all(&mut **transaction)
        .await?;
    rows.iter()
        .map(crate::storage::artifacts::thread_artifact_from_row)
        .collect()
}

/// Load every persisted Agent Team playbook run of a thread inside the caller's transaction.
pub(super) async fn list_playbook_runs_in_tx(
    transaction: &mut Transaction<'_, Sqlite>,
    thread_id: &str,
) -> Result<Vec<braid_protocol::agent_team::AgentTeamPlaybookRun>, CoreError> {
    let sql = format!(
        "SELECT {} FROM proj_agent_team_playbook_runs WHERE thread_id = ? \
         ORDER BY started_at ASC, playbook_run_id ASC",
        crate::storage::agent_team::AGENT_TEAM_PLAYBOOK_RUN_COLUMNS
    );
    let rows = sqlx::query(AssertSqlSafe(sql))
        .bind(thread_id)
        .fetch_all(&mut **transaction)
        .await?;
    rows.iter()
        .map(crate::storage::agent_team::agent_team_playbook_run_from_row)
        .collect()
}

pub(super) async fn load_thread(
    transaction: &mut Transaction<'_, Sqlite>,
    thread_id: &str,
) -> Result<Option<Thread>, CoreError> {
    let sql = format!("SELECT {THREAD_COLUMNS} FROM proj_threads WHERE thread_id = ?");
    let row = sqlx::query(AssertSqlSafe(sql))
        .bind(thread_id)
        .fetch_optional(&mut **transaction)
        .await?;
    row.as_ref().map(thread_from_row).transpose()
}

/// Whether an operator locked the thread's title while the command transaction is open.
pub(super) async fn title_is_locked(
    transaction: &mut Transaction<'_, Sqlite>,
    thread_id: &str,
) -> Result<bool, CoreError> {
    let locked: Option<i64> =
        sqlx::query_scalar("SELECT title_locked FROM proj_threads WHERE thread_id = ?")
            .bind(thread_id)
            .fetch_optional(&mut **transaction)
            .await?;
    Ok(locked.unwrap_or(0) != 0)
}

pub(super) async fn load_turn(
    transaction: &mut Transaction<'_, Sqlite>,
    turn_id: &str,
) -> Result<Option<Turn>, CoreError> {
    let sql = format!("SELECT {TURN_COLUMNS} FROM proj_turns WHERE turn_id = ?");
    let row = sqlx::query(AssertSqlSafe(sql))
        .bind(turn_id)
        .fetch_optional(&mut **transaction)
        .await?;
    row.as_ref().map(turn_from_row).transpose()
}

pub(super) async fn load_approval(
    transaction: &mut Transaction<'_, Sqlite>,
    approval_id: &str,
) -> Result<Option<Approval>, CoreError> {
    let sql = format!("SELECT {APPROVAL_COLUMNS} FROM proj_approvals WHERE approval_id = ?");
    let row = sqlx::query(AssertSqlSafe(sql))
        .bind(approval_id)
        .fetch_optional(&mut **transaction)
        .await?;
    row.as_ref().map(approval_from_row).transpose()
}

pub(super) async fn list_turns(
    transaction: &mut Transaction<'_, Sqlite>,
    thread_id: &str,
) -> Result<Vec<Turn>, CoreError> {
    let sql = format!(
        "SELECT {TURN_COLUMNS} FROM proj_turns WHERE thread_id = ? ORDER BY ordinal, created_at"
    );
    let rows = sqlx::query(AssertSqlSafe(sql))
        .bind(thread_id)
        .fetch_all(&mut **transaction)
        .await?;
    rows.iter().map(turn_from_row).collect()
}

/// Whether a thread currently has a turn that owns the conversation.
pub(super) async fn thread_has_active_turns(
    transaction: &mut Transaction<'_, Sqlite>,
    thread_id: &str,
) -> Result<bool, CoreError> {
    let count = sqlx::query_scalar::<_, i64>(
        "SELECT COUNT(*) FROM proj_turns WHERE thread_id = ? \
         AND status IN ('preparing', 'running', 'waiting_approval', 'queued')",
    )
    .bind(thread_id)
    .fetch_one(&mut **transaction)
    .await?;
    Ok(count > 0)
}

/// Whether any thread of one project still owns a turn that is active or waiting to run.
///
/// A queued turn is pending project work, so it blocks the delete together with the in-flight states.
pub(super) async fn project_has_active_turns(
    transaction: &mut Transaction<'_, Sqlite>,
    project_id: &str,
) -> Result<bool, CoreError> {
    let count = sqlx::query_scalar::<_, i64>(
        "SELECT COUNT(*) FROM proj_turns t JOIN proj_threads th ON t.thread_id = th.thread_id \
         WHERE th.project_id = ? AND t.status IN ('queued', 'preparing', 'running', 'waiting_approval')",
    )
    .bind(project_id)
    .fetch_one(&mut **transaction)
    .await?;
    Ok(count > 0)
}

/// Number of threads that live in one workspace; file restore needs exactly one owner.
pub(super) async fn thread_count_for_workspace(
    transaction: &mut Transaction<'_, Sqlite>,
    workspace_id: &str,
) -> Result<i64, CoreError> {
    Ok(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM proj_threads WHERE workspace_id = ?")
            .bind(workspace_id)
            .fetch_one(&mut **transaction)
            .await?,
    )
}

/// Highest turn ordinal persisted for a thread.
pub(super) async fn max_turn_ordinal(
    transaction: &mut Transaction<'_, Sqlite>,
    thread_id: &str,
) -> Result<Option<i64>, CoreError> {
    Ok(sqlx::query_scalar::<_, Option<i64>>(
        "SELECT MAX(ordinal) FROM proj_turns WHERE thread_id = ?",
    )
    .bind(thread_id)
    .fetch_one(&mut **transaction)
    .await?)
}

/// Union of the skipped paths recorded by the target and every later turn checkpoint.
///
/// A file restore that would touch one of these paths is reported before the first write so the
/// caller can confirm it; the target's own snapshot and every snapshot the restore would revert
/// contribute.
pub(super) async fn skipped_paths_for_restore(
    transaction: &mut Transaction<'_, Sqlite>,
    thread_id: &str,
    target_ordinal: i64,
) -> Result<Vec<String>, CoreError> {
    let rows = sqlx::query(
        "SELECT c.skipped_files_json FROM checkpoints c \
         JOIN proj_turns t ON t.turn_id = c.turn_id \
         WHERE c.thread_id = ? AND c.kind = 'turn' AND t.ordinal >= ? \
         ORDER BY t.ordinal, c.created_at",
    )
    .bind(thread_id)
    .bind(target_ordinal)
    .fetch_all(&mut **transaction)
    .await?;
    let mut paths = Vec::new();
    for row in &rows {
        let json: String = row.try_get("skipped_files_json")?;
        let skipped: Vec<String> = serde_json::from_str(&json).unwrap_or_default();
        for path in skipped {
            if !paths.contains(&path) {
                paths.push(path);
            }
        }
    }
    Ok(paths)
}

/// Clear a thread's resumable provider session after a rollback invalidated it.
pub(super) async fn clear_provider_session(
    transaction: &mut Transaction<'_, Sqlite>,
    thread_id: &str,
    now: i64,
) -> Result<(), CoreError> {
    sqlx::query(
        "UPDATE proj_threads SET provider_session_id = NULL, context_usage_json = NULL, \
         updated_at = ? WHERE thread_id = ?",
    )
    .bind(now)
    .bind(thread_id)
    .execute(&mut **transaction)
    .await?;
    Ok(())
}

/// Outcome for a restore probe that must not change anything until the paths are confirmed.
pub(super) fn confirmation_outcome(
    thread_id: &str,
    affected: Vec<String>,
) -> Result<Outcome, CoreError> {
    let mut outcome = Outcome::accepted(thread_id);
    outcome.data = serde_json::to_value(CheckpointRestoreResult {
        confirmation_required: true,
        affected_skipped_files: affected,
        pre_rollback_checkpoint_id: None,
        rolled_back_turn_ids: Vec::new(),
    })?;
    Ok(outcome)
}

/// Rejection that preserves the wire classification of a failed Git operation.
pub(super) fn port_rejection(thread_id: &str, error: crate::ports::PortError) -> Outcome {
    Outcome::rejected_with(thread_id, error.code, error.message)
}

pub(super) async fn list_staged(
    transaction: &mut Transaction<'_, Sqlite>,
    thread_id: &str,
    target_turn_id: &str,
) -> Result<Vec<Turn>, CoreError> {
    let sql = format!(
        "SELECT {TURN_COLUMNS} FROM proj_turns \
         WHERE thread_id = ? AND status = 'queued' AND steer_when_ready_turn_id = ? \
         ORDER BY ordinal"
    );
    let rows = sqlx::query(AssertSqlSafe(sql))
        .bind(thread_id)
        .bind(target_turn_id)
        .fetch_all(&mut **transaction)
        .await?;
    rows.iter().map(turn_from_row).collect()
}

/// Turn staged messages that can no longer be steered into ordinary queued turns.
///
/// Each row loses its stage marker and takes the next dense queue position after the thread's
/// existing queued turns, so a message staged against a ready or finished turn can never stay
/// orphaned. The returned turns carry their demoted state for the events the caller emits.
pub(super) async fn demote_staged(
    transaction: &mut Transaction<'_, Sqlite>,
    thread_id: &str,
    staged: Vec<Turn>,
) -> Result<Vec<Turn>, CoreError> {
    if staged.is_empty() {
        return Ok(Vec::new());
    }
    let mut position = next_queue_position(transaction, thread_id).await?;
    let mut demoted = Vec::with_capacity(staged.len());
    for mut turn in staged {
        sqlx::query(
            "UPDATE proj_turns SET status = 'queued', steer_when_ready_turn_id = NULL, \
             queue_position = ? WHERE turn_id = ?",
        )
        .bind(position)
        .bind(&turn.turn_id)
        .execute(&mut **transaction)
        .await?;
        turn.status = TurnStatus::Queued;
        turn.steer_when_ready_turn_id = None;
        turn.queue_position = Some(position);
        position += 1;
        demoted.push(turn);
    }
    Ok(demoted)
}

/// Next free queue position for an ordinary queued turn of the thread.
pub(super) async fn next_queue_position(
    transaction: &mut Transaction<'_, Sqlite>,
    thread_id: &str,
) -> Result<u32, CoreError> {
    let highest: i64 = sqlx::query_scalar(
        "SELECT COALESCE(MAX(queue_position), 0) FROM proj_turns \
         WHERE thread_id = ? AND status = 'queued' AND steer_when_ready_turn_id IS NULL",
    )
    .bind(thread_id)
    .fetch_one(&mut **transaction)
    .await?;
    Ok(highest as u32 + 1)
}

pub(super) async fn queued_ids(
    transaction: &mut Transaction<'_, Sqlite>,
    thread_id: &str,
) -> Result<Vec<String>, CoreError> {
    let sql = "SELECT turn_id FROM proj_turns WHERE thread_id = ? AND status = 'queued' \
         AND origin != 'background_wake' \
         ORDER BY queue_position IS NULL, queue_position, created_at"
        .to_string();
    let rows = sqlx::query(AssertSqlSafe(sql))
        .bind(thread_id)
        .fetch_all(&mut **transaction)
        .await?;
    let mut ids = Vec::with_capacity(rows.len());
    for row in &rows {
        ids.push(row.try_get::<String, _>(0)?);
    }
    Ok(ids)
}

pub(super) async fn auto_dequeue(
    transaction: &mut Transaction<'_, Sqlite>,
    thread_id: &str,
    now: i64,
) -> Result<Option<(Turn, Thread)>, CoreError> {
    let queued = list_staged_or_queue(transaction, thread_id).await?;
    let Some(mut next) = queued
        .into_iter()
        .find(|turn| turn.steer_when_ready_turn_id.is_none())
    else {
        return Ok(None);
    };
    let Some(mut thread) = load_thread(transaction, thread_id).await? else {
        return Ok(None);
    };
    sqlx::query(
        "UPDATE proj_turns SET status = 'preparing', queue_position = NULL WHERE turn_id = ?",
    )
    .bind(&next.turn_id)
    .execute(&mut **transaction)
    .await?;
    if next.provider != thread.provider || next.model != thread.model {
        sqlx::query(
            "UPDATE proj_threads SET status = 'preparing', completed_at = NULL, provider = ?, \
             model = ?, context_usage_json = NULL, updated_at = ? WHERE thread_id = ?",
        )
        .bind(&next.provider)
        .bind(&next.model)
        .bind(now)
        .bind(thread_id)
        .execute(&mut **transaction)
        .await?;
        thread.provider = next.provider.clone();
        thread.model = next.model.clone();
        thread.context_usage = None;
    } else {
        sqlx::query(
            "UPDATE proj_threads SET status = 'preparing', completed_at = NULL, updated_at = ? \
             WHERE thread_id = ?",
        )
        .bind(now)
        .bind(thread_id)
        .execute(&mut **transaction)
        .await?;
    }
    next.status = TurnStatus::Preparing;
    next.queue_position = None;
    thread.status = ThreadStatus::Preparing;
    thread.completed_at = None;
    thread.updated_at = now;
    Ok(Some((next, thread)))
}

pub(super) async fn list_staged_or_queue(
    transaction: &mut Transaction<'_, Sqlite>,
    thread_id: &str,
) -> Result<Vec<Turn>, CoreError> {
    let sql = format!(
        "SELECT {TURN_COLUMNS} FROM proj_turns WHERE thread_id = ? AND status = 'queued' \
         ORDER BY queue_position IS NULL, queue_position, created_at"
    );
    let rows = sqlx::query(AssertSqlSafe(sql))
        .bind(thread_id)
        .fetch_all(&mut **transaction)
        .await?;
    rows.iter().map(turn_from_row).collect()
}

pub(super) async fn thread_cwd(
    transaction: &mut Transaction<'_, Sqlite>,
    thread: &Thread,
) -> Result<PathBuf, CoreError> {
    let path: Option<String> =
        sqlx::query_scalar("SELECT worktree_path FROM proj_workspaces WHERE workspace_id = ?")
            .bind(&thread.workspace_id)
            .fetch_optional(&mut **transaction)
            .await?;
    match path {
        Some(path) if !path.trim().is_empty() => Ok(PathBuf::from(path)),
        _ => Err(CoreError::InvalidState(
            "thread workspace has no checkout path".to_owned(),
        )),
    }
}

/// Repository root a project's Git operations run in, read from its persisted row.
///
/// Git-side cleanup can run in a process that never created the worktree, so the path comes from the
/// same transaction that owns the checkpoint row rather than an in-memory registry.
pub(super) async fn project_root(
    transaction: &mut Transaction<'_, Sqlite>,
    project_id: &str,
) -> Result<PathBuf, CoreError> {
    let root: Option<String> =
        sqlx::query_scalar("SELECT root_path FROM proj_projects WHERE project_id = ?")
            .bind(project_id)
            .fetch_optional(&mut **transaction)
            .await?;
    Ok(root.map(PathBuf::from).unwrap_or_default())
}

/// Build the timeline card describing one cross-provider handoff.
pub(super) fn handoff_activity(
    thread_id: &str,
    turn_id: &str,
    handoff: &PreparedHandoff,
    now: i64,
) -> Activity {
    Activity {
        activity_id: uuid::Uuid::now_v7().to_string(),
        thread_id: thread_id.to_owned(),
        turn_id: Some(turn_id.to_owned()),
        kind: ActivityKind::Handoff,
        summary: format!(
            "portable handoff from `{}` to `{}`",
            handoff.previous_provider, handoff.next_provider
        ),
        payload: json!({
            "previous_provider": handoff.previous_provider,
            "next_provider": handoff.next_provider,
            "source": handoff.source.as_str(),
            "summary": handoff.summary,
        }),
        created_at: now,
    }
}
