//! Serial command handlers and state-machine progression for built-in Agent Team playbooks.

use braid_protocol::agent_team::{
    AgentTeamIsolationMode, AgentTeamPlanDirection, AgentTeamPlaybookDefinition,
    AgentTeamPlaybookGateKind, AgentTeamPlaybookRun, AgentTeamPlaybookRunStatus,
    AgentTeamPlaybookStageDefinition, AgentTeamPlaybookStageStatus, AgentTeamTaskPacket,
    AgentTeamTriggerSource, AgentTeamVerdict, AgentTeamVerificationResult, AgentTeamWorkerStatus,
    AgentTeamWorkerSummary, AgentTeamWorktreeMergeState, ThreadArtifactKind, ThreadArtifactSource,
};
use braid_protocol::domain::{
    DirectedWakeSource, ServerEvent, ThreadTeamMode, TurnOrigin, TurnStatus, UserMessage,
    WorkspaceStatus,
};
use braid_protocol::rpc::{
    AgentTeamPlaybookListParams, AgentTeamPlaybookListResult, AgentTeamPlaybookRunAdvanceParams,
    AgentTeamPlaybookRunAdvanceResult, AgentTeamPlaybookRunCancelParams,
    AgentTeamPlaybookRunCancelResult, AgentTeamPlaybookRunListParams,
    AgentTeamPlaybookRunListResult, AgentTeamPlaybookRunStartParams,
    AgentTeamPlaybookRunStartResult, AgentTeamWorkerFollowupParams, AgentTeamWorkerSpawnParams,
    AgentTeamWorkerSpawnResult, AgentTeamWorkerSpawnTarget,
};

use super::*;
use crate::runtime::agent_team_playbooks::{
    builtin_playbook_definitions, find_playbook, initial_playbook_run, is_active_playbook_run,
    is_orchestrator_delivery, stage_consumes_review_round, stage_waits_for_human,
};
use crate::storage::agent_team::{
    AGENT_TEAM_PLAYBOOK_RUN_COLUMNS, AGENT_TEAM_WORKER_COLUMNS, agent_team_playbook_run_from_row,
    agent_team_worker_from_row, update_agent_team_playbook_run_on,
};

/// Extra events and actions produced when a worker terminal transition advances a playbook.
#[derive(Default)]
pub(super) struct PlaybookProgression {
    pub(super) events: Vec<(&'static str, ServerEvent)>,
    pub(super) actions: Vec<Action>,
}

/// Arguments bundled for activating one playbook stage.
struct PlaybookStageActivation<'a> {
    stage_index: usize,
    goal: Option<&'a str>,
    now: i64,
    /// Whether a human or host explicitly confirmed the deliver merge gate.
    merge_confirmed: bool,
}

/// Arguments bundled for activating one orchestrator-delivery stage.
struct OrchestratorStageActivation<'a> {
    definition: &'a AgentTeamPlaybookDefinition,
    stage_index: usize,
    stage_definition: &'a AgentTeamPlaybookStageDefinition,
    goal: Option<&'a str>,
    now: i64,
    merge_confirmed: bool,
}

/// Arguments bundled for spawning same-stage playbook workers in one transaction.
struct StageWorkerSpawnRequest<'a> {
    definition: &'a AgentTeamPlaybookDefinition,
    stage: &'a AgentTeamPlaybookStageDefinition,
    run: &'a AgentTeamPlaybookRun,
    goal: Option<&'a str>,
    options: Vec<StageWorkerOptions>,
}

/// Arguments bundled for waking the orchestrator leader after a paused stage.
struct OrchestratorPauseWake<'a> {
    stage_id: &'a str,
    status_line: &'a str,
    details: &'a str,
    instruction: &'a str,
    wake_key: &'a str,
    wake_of_turn_id: Option<String>,
    now: i64,
}

/// Arguments bundled for advancing an orchestrator stage after a worker terminal state.
struct OrchestratorWorkerAdvance<'a> {
    definition: &'a AgentTeamPlaybookDefinition,
    stage_index: usize,
    worker: &'a AgentTeamWorkerSummary,
    now: i64,
}

/// Stage identifiers of the built-in `orchestrator-delivery` workflow.
const ORCH_STAGE_RESEARCH: &str = "research";
const ORCH_STAGE_PLAN_CONFIRM: &str = "plan_confirm";
const ORCH_STAGE_IMPLEMENT: &str = "implement";
const ORCH_STAGE_REVIEW: &str = "review";
const ORCH_STAGE_DELIVER: &str = "deliver";

/// Maximum number of automatic conflict-resolution rework dispatches for delivery.
const MAX_DELIVER_CONFLICT_RETRIES: u32 = 1;

/// Options for spawning one stage worker of the orchestrator-delivery workflow.
#[derive(Default)]
struct StageWorkerOptions {
    goal: Option<String>,
    direction: Option<String>,
    workspace_from_worker_id: Option<String>,
    isolation_mode: Option<AgentTeamIsolationMode>,
    artifact_refs: Vec<String>,
    write_scope: Vec<String>,
    verify_commands: Vec<String>,
}

/// Instruction appended to every orchestrator-delivery leader wake message.
fn orchestrator_mode_instruction(thread: &super::Thread) -> String {
    if thread.team_mode == ThreadTeamMode::Orchestrator {
        "Orchestrator mode is active for this thread: continue autonomously through the next \
         Agent Team workflow action with the MCP tools `agent_team_workflow_status`, \
         `agent_team_workflow_submit_plan`, `agent_team_spawn`, `agent_team_reply_worker`, \
         `agent_team_wait` and `agent_team_merge_worktree`. Stop for the user only at the \
         plan_confirm human gate, an escalation, or an exhausted rework budget."
            .to_owned()
    } else {
        "Standard mode is active for this thread: present the stage results and evidence \
         conservatively to the user and wait for explicit confirmation before any further \
         playbook action. Use `agent_team_workflow_status` to inspect the run and \
         `agent_team_workflow_submit_plan` only when the user asks to bind the plan."
            .to_owned()
    }
}

/// Assemble one orchestrator-delivery leader wake message with header, status, details and mode.
fn orchestrator_wake_message(
    thread: &super::Thread,
    stage_id: &str,
    status_line: &str,
    details: &str,
    instruction: &str,
) -> String {
    let mut message = format!(
        "[Agent Team playbook: orchestrator-delivery · stage `{stage_id}`] {status_line}\n"
    );
    if !details.trim().is_empty() {
        message.push('\n');
        message.push_str(details.trim());
        message.push('\n');
    }
    message.push('\n');
    message.push_str(instruction.trim());
    message.push_str("\n\n");
    message.push_str(&orchestrator_mode_instruction(thread));
    message
}

/// Bound a message fragment at a char boundary.
fn truncate_message_text(text: &str, max_chars: usize) -> String {
    let trimmed = text.trim();
    if trimmed.chars().count() <= max_chars {
        return trimmed.to_owned();
    }
    let mut bounded: String = trimmed.chars().take(max_chars.saturating_sub(1)).collect();
    bounded.push('…');
    bounded
}

fn verification_brief(worker: &AgentTeamWorkerSummary) -> String {
    if worker.verification_results.is_empty() {
        return "none".to_owned();
    }
    worker
        .verification_results
        .iter()
        .map(|result| {
            format!(
                "`{}` passed={} exit={:?} output={}",
                result.command,
                result.passed,
                result.exit_code,
                truncate_message_text(&result.output_preview, 120)
            )
        })
        .collect::<Vec<_>>()
        .join("; ")
}

/// One deterministic line describing a worker outcome for leader wake messages.
fn worker_brief(worker: &AgentTeamWorkerSummary) -> String {
    format!(
        "- worker `{}` [{}] direction={} status={} verdict={} verification={} summary={}",
        worker.worker_id,
        worker.title,
        worker.direction.as_deref().unwrap_or("auto"),
        worker.status.as_str(),
        worker
            .verdict
            .map(|verdict| verdict.as_str())
            .unwrap_or("none"),
        verification_brief(worker),
        truncate_message_text(worker.result_summary.as_deref().unwrap_or("none"), 240),
    )
}

fn worker_briefs(workers: &[AgentTeamWorkerSummary]) -> String {
    workers
        .iter()
        .map(worker_brief)
        .collect::<Vec<_>>()
        .join("\n")
}

/// Deterministic outcome fingerprint so one failing worker outcome wakes the leader once.
fn stage_outcome_fingerprint(workers: &[AgentTeamWorkerSummary]) -> String {
    let mut entries: Vec<String> = workers
        .iter()
        .map(|worker| {
            format!(
                "{}:{}:{}:{}",
                worker.worker_id,
                worker.status.as_str(),
                worker
                    .verdict
                    .map(|verdict| verdict.as_str())
                    .unwrap_or("none"),
                worker.finished_at.unwrap_or(0)
            )
        })
        .collect();
    entries.sort();
    entries.join(",")
}

fn research_worker_ok(worker: &AgentTeamWorkerSummary) -> bool {
    worker.status == AgentTeamWorkerStatus::Completed
        && matches!(worker.verdict, None | Some(AgentTeamVerdict::Done))
}

fn implement_worker_ok(worker: &AgentTeamWorkerSummary) -> bool {
    worker.status == AgentTeamWorkerStatus::Completed
        && worker.verdict == Some(AgentTeamVerdict::Done)
}

fn review_worker_approved(worker: &AgentTeamWorkerSummary) -> bool {
    worker.status == AgentTeamWorkerStatus::Completed
        && worker.verdict == Some(AgentTeamVerdict::Approved)
}

fn review_worker_blocked(worker: &AgentTeamWorkerSummary) -> bool {
    worker.status != AgentTeamWorkerStatus::Completed
        || matches!(
            worker.verdict,
            None | Some(AgentTeamVerdict::Blocked) | Some(AgentTeamVerdict::Gap)
        )
}

fn record_stage_worker(run: &mut AgentTeamPlaybookRun, stage_index: usize, worker_id: &str) {
    if let Some(stage) = run.stages.get_mut(stage_index) {
        if stage.worker_id.is_none() {
            stage.worker_id = Some(worker_id.to_owned());
        }
        if !stage.worker_ids.iter().any(|id| id == worker_id) {
            stage.worker_ids.push(worker_id.to_owned());
        }
    }
}

/// Persist one playbook run and append its `AgentTeamPlaybookRunUpdated` event.
async fn persist_playbook_run_and_event_in_tx(
    transaction: &mut Transaction<'_, Sqlite>,
    run: &AgentTeamPlaybookRun,
    progression: &mut PlaybookProgression,
) -> Result<(), CoreError> {
    save_playbook_run_in_tx(transaction, run).await?;
    progression.events.push((
        "agent_team_playbook_run_updated",
        ServerEvent::AgentTeamPlaybookRunUpdated { run: run.clone() },
    ));
    Ok(())
}

fn stage_index_by_id(run: &AgentTeamPlaybookRun, stage_id: &str) -> Option<usize> {
    run.stages
        .iter()
        .position(|stage| stage.stage_id == stage_id)
}

fn plan_normalized_write_scope(entries: &[String]) -> Vec<String> {
    entries
        .iter()
        .filter_map(|entry| super::agent_team::normalize_write_scope_entry(entry))
        .collect()
}

fn plan_write_scopes_overlap(left: &[String], right: &[String]) -> Option<(String, String)> {
    let left = plan_normalized_write_scope(left);
    let right = plan_normalized_write_scope(right);
    for left_entry in &left {
        for right_entry in &right {
            if left_entry == "*"
                || right_entry == "*"
                || left_entry == right_entry
                || left_entry.starts_with(&format!("{right_entry}/"))
                || right_entry.starts_with(&format!("{left_entry}/"))
            {
                return Some((left_entry.clone(), right_entry.clone()));
            }
        }
    }
    None
}

/// Static write_scope overlap diagnostics across the submitted plan directions.
fn plan_direction_scope_conflicts(directions: &[AgentTeamPlanDirection]) -> Vec<String> {
    let mut conflicts = Vec::new();
    for (index, left) in directions.iter().enumerate() {
        for right in directions.iter().skip(index + 1) {
            if let Some((left_scope, right_scope)) =
                plan_write_scopes_overlap(&left.write_scope, &right.write_scope)
            {
                conflicts.push(format!(
                    "plan directions `{}` and `{}` have overlapping write_scope: `{left_scope}` overlaps `{right_scope}`; split the directions or serialize them",
                    left.direction.trim(),
                    right.direction.trim()
                ));
            }
        }
    }
    conflicts
}

/// Minimal markdown checklist generated when the plan is submitted with directions only.
fn plan_directions_markdown(directions: &[AgentTeamPlanDirection]) -> String {
    let mut markdown = String::from("# Implementation Plan\n\n");
    for direction in directions {
        markdown.push_str(&format!(
            "- [ ] **{}**: {}\n",
            direction.direction.trim(),
            direction.goal.trim()
        ));
        if !direction.write_scope.is_empty() {
            markdown.push_str(&format!(
                "  - write_scope: {}\n",
                direction.write_scope.join(", ")
            ));
        }
        if !direction.verify_commands.is_empty() {
            markdown.push_str(&format!(
                "  - verify_commands: {}\n",
                direction.verify_commands.join(", ")
            ));
        }
    }
    markdown
}

/// Resolve a workspace-relative plan path into an absolute path confined inside the thread
/// workspace, rejecting absolute paths and any `..` component that would escape it.
async fn resolve_plan_workspace_path_in_tx(
    transaction: &mut Transaction<'_, Sqlite>,
    thread: &super::Thread,
    requested_path: &str,
) -> Result<Result<(std::path::PathBuf, String), Outcome>, CoreError> {
    use std::path::Component;
    let trimmed = requested_path.trim();
    if trimmed.is_empty() {
        return Ok(Err(Outcome::rejected_with(
            &thread.thread_id,
            ErrorCode::ValidationFailed,
            "plan path must not be empty",
        )));
    }
    let relative = std::path::Path::new(trimmed);
    if relative.is_absolute() {
        return Ok(Err(Outcome::rejected_with(
            &thread.thread_id,
            ErrorCode::ValidationFailed,
            format!("plan path `{trimmed}` must be relative to the thread workspace"),
        )));
    }
    let mut normal_parts: Vec<String> = Vec::new();
    for component in relative.components() {
        match component {
            Component::Normal(part) => normal_parts.push(part.to_string_lossy().into_owned()),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Ok(Err(Outcome::rejected_with(
                    &thread.thread_id,
                    ErrorCode::ValidationFailed,
                    format!(
                        "plan path `{trimmed}` must stay inside the thread workspace (no `..` or absolute segments)"
                    ),
                )));
            }
        }
    }
    if normal_parts.is_empty() {
        return Ok(Err(Outcome::rejected_with(
            &thread.thread_id,
            ErrorCode::ValidationFailed,
            format!("plan path `{trimmed}` must name a file inside the thread workspace"),
        )));
    }
    let workspace = load_workspace(transaction, &thread.workspace_id).await?;
    let root = match workspace {
        Some(workspace) if !workspace.worktree_path.trim().is_empty() => {
            std::path::PathBuf::from(workspace.worktree_path)
        }
        Some(workspace) => project_root(transaction, &workspace.project_id).await?,
        None => project_root(transaction, &thread.project_id).await?,
    };
    if root.as_os_str().is_empty() {
        return Ok(Err(Outcome::rejected_with(
            &thread.thread_id,
            ErrorCode::InvalidState,
            "thread workspace has no checkout path to write the plan into",
        )));
    }
    let absolute = match resolve_confined_write_path(&root, &normal_parts) {
        Ok(absolute) => absolute,
        Err(message) => {
            return Ok(Err(Outcome::rejected_with(
                &thread.thread_id,
                ErrorCode::ValidationFailed,
                format!(
                    "plan path `{trimmed}` is not writable inside the thread workspace: {message}"
                ),
            )));
        }
    };
    let normalized_relative = normal_parts.join("/");
    Ok(Ok((absolute, normalized_relative)))
}

/// Resolve a write path inside one confined root, rejecting symlinks that escape it.
///
/// Existing components are canonicalized and must stay strictly inside the canonical root; a
/// missing tail is appended lexically only after every existing ancestor was verified, so a
/// dangling symlink or a symlink pointing outside the root is rejected before any write.
fn resolve_confined_write_path(
    root: &std::path::Path,
    parts: &[String],
) -> Result<std::path::PathBuf, String> {
    let canonical_root = std::fs::canonicalize(root)
        .map_err(|error| format!("cannot resolve root `{}`: {error}", root.display()))?;
    if !canonical_root.is_dir() {
        return Err(format!("root `{}` is not a directory", root.display()));
    }
    let mut current = canonical_root.clone();
    for (index, part) in parts.iter().enumerate() {
        let next = current.join(part);
        match std::fs::canonicalize(&next) {
            Ok(canonical) => {
                if canonical == canonical_root || !canonical.starts_with(&canonical_root) {
                    return Err(format!(
                        "path component `{part}` escapes the confined root `{}`",
                        canonical_root.display()
                    ));
                }
                current = canonical;
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                match std::fs::symlink_metadata(&next) {
                    Ok(meta) if meta.file_type().is_symlink() => {
                        return Err(format!(
                            "path component `{part}` is a dangling symlink escaping the confined root `{}`",
                            canonical_root.display()
                        ));
                    }
                    Ok(_) => current = next,
                    Err(inspection_error)
                        if inspection_error.kind() == std::io::ErrorKind::NotFound =>
                    {
                        current = next;
                        for rest in &parts[index + 1..] {
                            current = current.join(rest);
                        }
                        break;
                    }
                    Err(inspection_error) => {
                        return Err(format!(
                            "cannot inspect path component `{part}`: {inspection_error}"
                        ));
                    }
                }
            }
            Err(error) => {
                return Err(format!("cannot resolve path component `{part}`: {error}"));
            }
        }
    }
    if current == canonical_root || !current.starts_with(&canonical_root) {
        return Err(format!(
            "target path escapes the confined root `{}`",
            canonical_root.display()
        ));
    }
    Ok(current)
}

/// Validate and resolve an absolute plan path inside the host-managed plan directory.
///
/// The lexical path must stay under `<data_dir>/agent-team-plans` without `..` segments, and every
/// existing component is canonicalized and confined to the canonical plan root so a symlink inside
/// the managed directory cannot redirect a plan write outside it. The original trimmed path text
/// is returned as the stored artifact path.
fn resolve_managed_plan_write_path(
    data_dir: &std::path::Path,
    requested_path: &str,
) -> Result<(std::path::PathBuf, String), String> {
    use std::path::Component;
    let trimmed = requested_path.trim();
    let path = std::path::Path::new(trimmed);
    if !path.is_absolute() {
        return Err(format!(
            "plan path `{trimmed}` is not an absolute host-managed plan path"
        ));
    }
    let plan_root = data_dir.join(crate::storage::artifacts::AGENT_TEAM_PLAN_DIRECTORY);
    if !path.starts_with(&plan_root) {
        return Err(format!(
            "plan path `{trimmed}` escapes the host-managed agent-team plan directory"
        ));
    }
    let relative = path.strip_prefix(&plan_root).map_err(|_| {
        format!("plan path `{trimmed}` escapes the host-managed agent-team plan directory")
    })?;
    let mut relative_parts: Vec<String> = Vec::new();
    for component in relative.components() {
        match component {
            Component::Normal(part) => {
                relative_parts.push(part.to_string_lossy().into_owned());
            }
            Component::CurDir
            | Component::ParentDir
            | Component::RootDir
            | Component::Prefix(_) => {
                return Err(format!(
                    "plan path `{trimmed}` escapes the host-managed agent-team plan directory"
                ));
            }
        }
    }
    if relative_parts.is_empty() {
        return Err(format!(
            "plan path `{trimmed}` does not name a file in the host-managed agent-team plan directory"
        ));
    }
    std::fs::create_dir_all(&plan_root).map_err(|error| {
        format!(
            "cannot create the host-managed agent-team plan directory `{}`: {error}",
            plan_root.display()
        )
    })?;
    let canonical_data_dir = std::fs::canonicalize(data_dir).map_err(|error| {
        format!(
            "cannot resolve data directory `{}`: {error}",
            data_dir.display()
        )
    })?;
    let canonical_plan_root = std::fs::canonicalize(&plan_root).map_err(|error| {
        format!(
            "cannot resolve the host-managed agent-team plan directory `{}`: {error}",
            plan_root.display()
        )
    })?;
    if canonical_plan_root == canonical_data_dir
        || !canonical_plan_root.starts_with(&canonical_data_dir)
    {
        return Err(format!(
            "plan path `{trimmed}` escapes the host-managed agent-team plan directory"
        ));
    }
    let absolute = resolve_confined_write_path(&canonical_plan_root, &relative_parts)?;
    Ok((absolute, trimmed.to_owned()))
}

/// Resolve the write target and stored artifact path of a plan submission.
///
/// Explicit paths keep the workspace-relative compatibility; a retained absolute path stays inside
/// the host-managed plan directory; with neither, the default is the managed plan path.
async fn resolve_plan_write_target_in_tx(
    transaction: &mut Transaction<'_, Sqlite>,
    thread: &super::Thread,
    data_dir: &std::path::Path,
    playbook_run_id: &str,
    requested_path: Option<&str>,
    existing_path: Option<&str>,
) -> Result<Result<(std::path::PathBuf, String), Outcome>, CoreError> {
    if let Some(requested) = requested_path {
        return resolve_plan_workspace_path_in_tx(transaction, thread, requested).await;
    }
    if let Some(existing) = existing_path.map(str::trim).filter(|path| !path.is_empty()) {
        if std::path::Path::new(existing).is_absolute() {
            return match resolve_managed_plan_write_path(data_dir, existing) {
                Ok((absolute, normalized)) => Ok(Ok((absolute, normalized))),
                Err(message) => Ok(Err(Outcome::rejected_with(
                    &thread.thread_id,
                    ErrorCode::ValidationFailed,
                    message,
                ))),
            };
        }
        return resolve_plan_workspace_path_in_tx(transaction, thread, existing).await;
    }
    match crate::storage::artifacts::managed_agent_team_plan_path(
        data_dir,
        &thread.thread_id,
        playbook_run_id,
    ) {
        Ok(managed) => {
            let stored = managed.to_string_lossy().into_owned();
            match resolve_managed_plan_write_path(data_dir, &stored) {
                Ok(resolved) => Ok(Ok(resolved)),
                Err(message) => Ok(Err(Outcome::rejected_with(
                    &thread.thread_id,
                    ErrorCode::ValidationFailed,
                    message,
                ))),
            }
        }
        Err(CoreError::InvalidInput(message)) => Ok(Err(Outcome::rejected_with(
            &thread.thread_id,
            ErrorCode::ValidationFailed,
            message,
        ))),
        Err(error) => Err(error),
    }
}

/// Write the plan file, creating its parent directories first.
fn write_plan_file(absolute: &std::path::Path, content: &str) -> std::io::Result<()> {
    if let Some(parent) = absolute.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(absolute, content)
}

/// Load the workers of one stage in dispatch order: recorded stage ids first, then persisted rows.
async fn stage_worker_summaries_in_tx(
    transaction: &mut Transaction<'_, Sqlite>,
    run: &AgentTeamPlaybookRun,
    stage_index: usize,
) -> Result<Vec<AgentTeamWorkerSummary>, CoreError> {
    let Some(stage) = run.stages.get(stage_index) else {
        return Ok(Vec::new());
    };
    let sql = format!(
        "SELECT {AGENT_TEAM_WORKER_COLUMNS} FROM proj_agent_team_workers \
         WHERE playbook_run_id = ? AND stage_id = ? \
         ORDER BY created_at ASC, worker_id ASC"
    );
    let rows = sqlx::query(AssertSqlSafe(sql))
        .bind(&run.playbook_run_id)
        .bind(&stage.stage_id)
        .fetch_all(&mut **transaction)
        .await?;
    let mut persisted = Vec::with_capacity(rows.len());
    for row in &rows {
        persisted.push(agent_team_worker_from_row(row)?);
    }
    let mut ordered_ids: Vec<String> = Vec::new();
    for id in &stage.worker_ids {
        if !ordered_ids.contains(id) {
            ordered_ids.push(id.clone());
        }
    }
    if let Some(id) = &stage.worker_id
        && !ordered_ids.contains(id)
    {
        ordered_ids.push(id.clone());
    }
    let mut workers = Vec::new();
    for id in &ordered_ids {
        if let Some(worker) = persisted.iter().find(|worker| &worker.worker_id == id) {
            workers.push(worker.clone());
        }
    }
    for worker in persisted {
        if !workers
            .iter()
            .any(|existing| existing.worker_id == worker.worker_id)
        {
            workers.push(worker);
        }
    }
    Ok(workers)
}

/// Next isolated implementer worktree that still needs an automatic merge.
async fn next_deliver_merge_worker_in_tx(
    transaction: &mut Transaction<'_, Sqlite>,
    run: &AgentTeamPlaybookRun,
) -> Result<Option<AgentTeamWorkerSummary>, CoreError> {
    let Some(implement_index) = stage_index_by_id(run, ORCH_STAGE_IMPLEMENT) else {
        return Ok(None);
    };
    let workers = stage_worker_summaries_in_tx(transaction, run, implement_index).await?;
    Ok(workers.into_iter().find(|worker| {
        worker.isolation_mode == AgentTeamIsolationMode::IsolatedWorktree
            && worker.status == AgentTeamWorkerStatus::Completed
            && !matches!(
                worker.worktree_merge_state,
                AgentTeamWorktreeMergeState::Merged | AgentTeamWorktreeMergeState::Discarded
            )
    }))
}

/// Unique non-placeholder verification commands configured across the implement stage workers.
fn implement_stage_verify_commands(workers: &[AgentTeamWorkerSummary]) -> Vec<String> {
    let mut commands: Vec<String> = Vec::new();
    for worker in workers {
        for command in &worker.task_packet.verify_commands {
            let trimmed = command.trim();
            if trimmed.is_empty() || commands.iter().any(|existing| existing == trimmed) {
                continue;
            }
            commands.push(trimmed.to_owned());
        }
    }
    commands
}

/// Resolve the implementer worker that a changes_requested reviewer targets.
fn review_target_implementer<'a>(
    reviewer: &AgentTeamWorkerSummary,
    implementers: &'a [AgentTeamWorkerSummary],
) -> Option<&'a AgentTeamWorkerSummary> {
    if let Some(source_id) = reviewer.task_packet.workspace_from_worker_id.as_deref()
        && let Some(worker) = implementers
            .iter()
            .find(|worker| worker.worker_id == source_id)
    {
        return Some(worker);
    }
    if let Some(direction) = reviewer.direction.as_deref()
        && let Some(worker) = implementers
            .iter()
            .find(|worker| worker.direction.as_deref() == Some(direction))
    {
        return Some(worker);
    }
    implementers.first()
}

fn verification_results_fingerprint(results: &[AgentTeamVerificationResult]) -> String {
    results
        .iter()
        .map(|result| {
            format!(
                "{}:{}:{}",
                result.command,
                result.passed,
                result.exit_code.unwrap_or(-1)
            )
        })
        .collect::<Vec<_>>()
        .join(",")
}

/// Build the delivery summary embedded in the final leader wake message.
fn deliver_summary_details(
    run: &AgentTeamPlaybookRun,
    implement_workers: &[AgentTeamWorkerSummary],
    verification_results: Option<&[AgentTeamVerificationResult]>,
) -> String {
    let mut details = format!(
        "Playbook run `{}` delivery summary:\nMerged work:",
        run.playbook_run_id
    );
    let mut any_isolated = false;
    for worker in implement_workers {
        if worker.isolation_mode == AgentTeamIsolationMode::IsolatedWorktree {
            any_isolated = true;
            details.push_str(&format!(
                "\n- worker `{}` direction={} branch={} merge_state={}",
                worker.worker_id,
                worker.direction.as_deref().unwrap_or("auto"),
                worker.worktree_branch.as_deref().unwrap_or("unknown"),
                worker.worktree_merge_state.as_str(),
            ));
        }
    }
    if !any_isolated {
        details.push_str("\n- no isolated worktrees were created for this run");
    }
    details.push_str("\nImplement worker results:\n");
    details.push_str(&worker_briefs(implement_workers));
    if let Some(results) = verification_results {
        details.push_str("\nGlobal verification results:\n");
        if results.is_empty() {
            details.push_str("- none");
        } else {
            for result in results {
                details.push_str(&format!(
                    "\n- `{}` passed={} exit={:?} output={}",
                    result.command,
                    result.passed,
                    result.exit_code,
                    truncate_message_text(&result.output_preview, 200)
                ));
            }
        }
    }
    details
}

async fn load_playbook_run_in_tx(
    transaction: &mut Transaction<'_, Sqlite>,
    playbook_run_id: &str,
) -> Result<Option<AgentTeamPlaybookRun>, CoreError> {
    let sql = format!(
        "SELECT {AGENT_TEAM_PLAYBOOK_RUN_COLUMNS} FROM proj_agent_team_playbook_runs \
         WHERE playbook_run_id = ?"
    );
    let row = sqlx::query(AssertSqlSafe(sql))
        .bind(playbook_run_id)
        .fetch_optional(&mut **transaction)
        .await?;
    row.as_ref()
        .map(agent_team_playbook_run_from_row)
        .transpose()
}

async fn save_playbook_run_in_tx(
    transaction: &mut Transaction<'_, Sqlite>,
    run: &AgentTeamPlaybookRun,
) -> Result<(), CoreError> {
    if update_agent_team_playbook_run_on(transaction, run)
        .await?
        .is_none()
    {
        return Err(CoreError::NotFound);
    }
    Ok(())
}

fn playbook_stage_goal(
    definition: &AgentTeamPlaybookDefinition,
    stage: &AgentTeamPlaybookStageDefinition,
    goal: Option<&str>,
) -> String {
    let prefix = format!("[Playbook @{} · {}]", definition.playbook_id, stage.title);
    let routine = stage
        .description
        .as_deref()
        .map(str::trim)
        .filter(|description| !description.is_empty());
    let goal = goal.map(str::trim).filter(|goal| !goal.is_empty());
    match (routine, goal) {
        (Some(routine), Some(goal)) => format!("{prefix} {routine} Goal: {goal}"),
        (Some(routine), None) => format!("{prefix} {routine}"),
        (None, Some(goal)) => format!("{prefix} {goal}"),
        (None, None) => format!("{prefix} Execute this playbook stage."),
    }
}

impl Actor {
    pub(super) async fn handle_agent_team_playbook_list(
        &self,
        command_id: String,
        _params: AgentTeamPlaybookListParams,
    ) -> Result<CommandResponse, CoreError> {
        Ok(CommandResponse {
            command_id,
            status: CommandStatus::Accepted,
            data: serde_json::to_value(AgentTeamPlaybookListResult {
                playbooks: builtin_playbook_definitions(),
            })?,
            error: None,
        })
    }

    pub(super) async fn handle_agent_team_playbook_run_list(
        &self,
        command_id: String,
        params: AgentTeamPlaybookRunListParams,
    ) -> Result<CommandResponse, CoreError> {
        if self.storage.get_thread(&params.thread_id).await?.is_none() {
            return Ok(super::agent_team::rejected_response(
                command_id,
                ErrorCode::NotFound,
                format!("thread `{}` not found", params.thread_id),
            ));
        }
        let runs = self
            .storage
            .list_agent_team_playbook_runs(&params.thread_id)
            .await?;
        Ok(CommandResponse {
            command_id,
            status: CommandStatus::Accepted,
            data: serde_json::to_value(AgentTeamPlaybookRunListResult { runs })?,
            error: None,
        })
    }

    /// Spawn the worker for one playbook stage inside the caller transaction.
    ///
    /// Returns the created worker, or the complete rejection outcome when the stage could not be
    /// dispatched (for example because of the review round budget).
    async fn spawn_playbook_stage_worker_in_tx(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        definition: &AgentTeamPlaybookDefinition,
        stage: &AgentTeamPlaybookStageDefinition,
        run: &AgentTeamPlaybookRun,
        goal: Option<&str>,
        now: i64,
    ) -> Result<
        Result<
            (
                AgentTeamWorkerSummary,
                Vec<(&'static str, ServerEvent)>,
                Vec<Action>,
            ),
            Outcome,
        >,
        CoreError,
    > {
        match self
            .spawn_playbook_stage_workers_in_tx(
                transaction,
                StageWorkerSpawnRequest {
                    definition,
                    stage,
                    run,
                    goal,
                    options: vec![StageWorkerOptions::default()],
                },
                now,
            )
            .await?
        {
            Ok((mut workers, events, actions)) => Ok(Ok((
                workers.drain(..).next().unwrap_or_default(),
                events,
                actions,
            ))),
            Err(outcome) => Ok(Err(outcome)),
        }
    }

    /// Spawn one or more workers for the same playbook stage inside the caller transaction.
    async fn spawn_playbook_stage_workers_in_tx(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        request: StageWorkerSpawnRequest<'_>,
        now: i64,
    ) -> Result<
        Result<
            (
                Vec<AgentTeamWorkerSummary>,
                Vec<(&'static str, ServerEvent)>,
                Vec<Action>,
            ),
            Outcome,
        >,
        CoreError,
    > {
        let StageWorkerSpawnRequest {
            definition,
            stage,
            run,
            goal,
            options,
        } = request;
        let Some(agent_id) = stage.agent_id.clone() else {
            return Ok(Ok((Vec::new(), Vec::new(), Vec::new())));
        };
        let targets: Vec<AgentTeamWorkerSpawnTarget> = options
            .into_iter()
            .map(|options| {
                let goal = options
                    .goal
                    .clone()
                    .unwrap_or_else(|| playbook_stage_goal(definition, stage, goal));
                let task_packet = AgentTeamTaskPacket {
                    goal,
                    expected_verdict: stage.expected_verdict.clone(),
                    artifact_refs: options.artifact_refs.clone(),
                    write_scope: options.write_scope.clone(),
                    verify_commands: options.verify_commands.clone(),
                    workspace_from_worker_id: options.workspace_from_worker_id.clone(),
                    ..AgentTeamTaskPacket::default()
                };
                AgentTeamWorkerSpawnTarget {
                    agent_id: Some(agent_id.clone()),
                    provider: None,
                    model: None,
                    reasoning_effort: None,
                    permission_policy: None,
                    isolation_mode: options.isolation_mode,
                    title: Some(format!("{} · {}", definition.display_name, stage.title)),
                    direction: options.direction,
                    stage_id: Some(stage.stage_id.clone()),
                    auto_feedback: Some(false),
                    task_packet,
                }
            })
            .collect();
        let params = AgentTeamWorkerSpawnParams {
            thread_id: run.thread_id.clone(),
            parent_turn_id: None,
            trigger_source: AgentTeamTriggerSource::Playbook,
            permission_mode: None,
            targets,
        };
        let outcome = Box::pin(self.plan_agent_team_worker_spawn_inner(
            transaction,
            params,
            now,
            None,
            Some(run.playbook_run_id.clone()),
        ))
        .await?;
        if outcome.status != CommandStatus::Accepted {
            return Ok(Err(outcome));
        }
        let result: AgentTeamWorkerSpawnResult =
            serde_json::from_value(outcome.data.clone()).unwrap_or_default();
        Ok(Ok((result.workers, outcome.events, outcome.actions)))
    }

    async fn activate_playbook_stage_in_tx(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        definition: &AgentTeamPlaybookDefinition,
        run: &mut AgentTeamPlaybookRun,
        activation: PlaybookStageActivation<'_>,
        progression: &mut PlaybookProgression,
    ) -> Result<Option<Outcome>, CoreError> {
        let PlaybookStageActivation {
            stage_index,
            goal,
            now,
            merge_confirmed,
        } = activation;
        let Some(stage_definition) = definition.stages.get(stage_index).cloned() else {
            run.status = AgentTeamPlaybookRunStatus::Completed;
            run.completed_at = Some(now);
            run.updated_at = now;
            return Ok(None);
        };
        if is_orchestrator_delivery(&run.playbook_id) {
            return Box::pin(self.activate_orchestrator_stage_in_tx(
                transaction,
                run,
                OrchestratorStageActivation {
                    definition,
                    stage_index,
                    stage_definition: &stage_definition,
                    goal,
                    now,
                    merge_confirmed,
                },
                progression,
            ))
            .await;
        }
        if stage_consumes_review_round(&stage_definition) {
            if run.review_rounds_limit > 0 && run.review_round >= run.review_rounds_limit {
                return Ok(Some(Outcome {
                    thread_id: run.thread_id.clone(),
                    events: Vec::new(),
                    notices: Vec::new(),
                    host_events: Vec::new(),
                    data: json!({ "error_code": "review_budget_exhausted" }),
                    actions: Vec::new(),
                    status: CommandStatus::Rejected,
                    error: Some(ErrorBody {
                        code: ErrorCode::QuotaExceeded,
                        message: format!(
                            "review_budget_exhausted: used {} of {} playbook review rounds",
                            run.review_round, run.review_rounds_limit
                        ),
                        detail: None,
                    }),
                    terminal_cleanup: None,
                }));
            }
            run.review_round = run.review_round.saturating_add(1);
        }
        run.current_stage_index = u32::try_from(stage_index).unwrap_or(u32::MAX);
        run.status = AgentTeamPlaybookRunStatus::Running;
        run.completed_at = None;
        run.updated_at = now;
        if let Some(stage) = run.stages.get_mut(stage_index) {
            stage.status = AgentTeamPlaybookStageStatus::Active;
            stage.started_at = Some(now);
            stage.completed_at = None;
            stage.worker_id = None;
        }
        if !matches!(
            stage_definition.gate,
            AgentTeamPlaybookGateKind::Automatic
                | AgentTeamPlaybookGateKind::HumanConfirm
                | AgentTeamPlaybookGateKind::HumanMerge
                | AgentTeamPlaybookGateKind::Unknown
        ) {
            return Ok(None);
        }
        if stage_definition.agent_id.is_some() {
            match self
                .spawn_playbook_stage_worker_in_tx(
                    transaction,
                    definition,
                    &stage_definition,
                    run,
                    goal,
                    now,
                )
                .await?
            {
                Ok((worker, events, actions)) => {
                    record_stage_worker(run, stage_index, &worker.worker_id);
                    progression.events.extend(events);
                    progression.actions.extend(actions);
                }
                Err(outcome) => return Ok(Some(outcome)),
            }
        } else if stage_waits_for_human(stage_definition.gate) {
            if let Some(stage) = run.stages.get_mut(stage_index) {
                stage.status = AgentTeamPlaybookStageStatus::WaitingGate;
            }
            run.status = AgentTeamPlaybookRunStatus::WaitingGate;
        }
        save_playbook_run_in_tx(transaction, run).await?;
        progression.events.push((
            "agent_team_playbook_run_updated",
            ServerEvent::AgentTeamPlaybookRunUpdated { run: run.clone() },
        ));
        Ok(None)
    }

    /// Activate one stage of the orchestrator-delivery playbook.
    async fn activate_orchestrator_stage_in_tx(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        run: &mut AgentTeamPlaybookRun,
        activation: OrchestratorStageActivation<'_>,
        progression: &mut PlaybookProgression,
    ) -> Result<Option<Outcome>, CoreError> {
        let OrchestratorStageActivation {
            definition,
            stage_index,
            stage_definition,
            goal,
            now,
            merge_confirmed,
        } = activation;
        run.current_stage_index = u32::try_from(stage_index).unwrap_or(u32::MAX);
        run.status = AgentTeamPlaybookRunStatus::Running;
        run.completed_at = None;
        run.updated_at = now;
        if let Some(stage) = run.stages.get_mut(stage_index) {
            stage.status = AgentTeamPlaybookStageStatus::Active;
            stage.started_at = Some(now);
            stage.completed_at = None;
            stage.worker_id = None;
            stage.worker_ids.clear();
        }
        match stage_definition.stage_id.as_str() {
            ORCH_STAGE_RESEARCH => {
                match self
                    .spawn_playbook_stage_workers_in_tx(
                        transaction,
                        StageWorkerSpawnRequest {
                            definition,
                            stage: stage_definition,
                            run,
                            goal,
                            options: vec![StageWorkerOptions {
                                direction: Some("research".to_owned()),
                                ..StageWorkerOptions::default()
                            }],
                        },
                        now,
                    )
                    .await?
                {
                    Ok((workers, events, actions)) => {
                        for worker in &workers {
                            record_stage_worker(run, stage_index, &worker.worker_id);
                        }
                        progression.events.extend(events);
                        progression.actions.extend(actions);
                    }
                    Err(outcome) => return Ok(Some(outcome)),
                }
            }
            ORCH_STAGE_PLAN_CONFIRM => {
                if let Some(stage) = run.stages.get_mut(stage_index) {
                    stage.status = AgentTeamPlaybookStageStatus::WaitingGate;
                }
                run.status = AgentTeamPlaybookRunStatus::WaitingGate;
            }
            ORCH_STAGE_IMPLEMENT => {
                let plan_stage = run
                    .stages
                    .iter()
                    .find(|stage| stage.stage_id == ORCH_STAGE_PLAN_CONFIRM)
                    .cloned()
                    .unwrap_or_default();
                let plan_artifact_id = plan_stage.plan_artifact_id.clone();
                let plan_directions = plan_stage.plan_directions.clone();
                let mut options: Vec<StageWorkerOptions> = if plan_directions.is_empty() {
                    let mut implement_goal =
                        playbook_stage_goal(definition, stage_definition, goal);
                    let mut options = StageWorkerOptions {
                        isolation_mode: Some(AgentTeamIsolationMode::IsolatedWorktree),
                        ..StageWorkerOptions::default()
                    };
                    if let Some(artifact_id) = plan_artifact_id.as_deref() {
                        options.artifact_refs.push(artifact_id.to_owned());
                        let artifact_note: Option<(String, String)> = sqlx::query_as(
                            "SELECT title, path FROM proj_thread_artifacts \
                             WHERE artifact_id = ? AND thread_id = ?",
                        )
                        .bind(artifact_id)
                        .bind(&run.thread_id)
                        .fetch_optional(&mut **transaction)
                        .await?;
                        if let Some((title, path)) = artifact_note {
                            implement_goal
                                .push_str(&format!(" Confirmed plan artifact: {title} ({path})."));
                        }
                    }
                    options.goal = Some(implement_goal);
                    vec![options]
                } else {
                    plan_directions
                        .iter()
                        .map(|direction| StageWorkerOptions {
                            goal: Some(direction.goal.clone()),
                            direction: Some(direction.direction.clone()),
                            isolation_mode: Some(AgentTeamIsolationMode::IsolatedWorktree),
                            artifact_refs: plan_artifact_id.iter().cloned().collect(),
                            write_scope: direction.write_scope.clone(),
                            verify_commands: direction.verify_commands.clone(),
                            ..StageWorkerOptions::default()
                        })
                        .collect()
                };
                if options.is_empty() {
                    options.push(StageWorkerOptions {
                        isolation_mode: Some(AgentTeamIsolationMode::IsolatedWorktree),
                        ..StageWorkerOptions::default()
                    });
                }
                match self
                    .spawn_playbook_stage_workers_in_tx(
                        transaction,
                        StageWorkerSpawnRequest {
                            definition,
                            stage: stage_definition,
                            run,
                            goal,
                            options,
                        },
                        now,
                    )
                    .await?
                {
                    Ok((workers, events, actions)) => {
                        for worker in &workers {
                            record_stage_worker(run, stage_index, &worker.worker_id);
                        }
                        progression.events.extend(events);
                        progression.actions.extend(actions);
                    }
                    Err(outcome) => return Ok(Some(outcome)),
                }
            }
            ORCH_STAGE_REVIEW => {
                let implement_workers = match stage_index_by_id(run, ORCH_STAGE_IMPLEMENT) {
                    Some(implement_index) => {
                        stage_worker_summaries_in_tx(transaction, run, implement_index).await?
                    }
                    None => Vec::new(),
                };
                let mut options: Vec<StageWorkerOptions> = implement_workers
                    .iter()
                    .map(|implementer| StageWorkerOptions {
                        direction: implementer.direction.clone(),
                        workspace_from_worker_id: Some(implementer.worker_id.clone()),
                        ..StageWorkerOptions::default()
                    })
                    .collect();
                if options.is_empty() {
                    options.push(StageWorkerOptions::default());
                }
                match self
                    .spawn_playbook_stage_workers_in_tx(
                        transaction,
                        StageWorkerSpawnRequest {
                            definition,
                            stage: stage_definition,
                            run,
                            goal,
                            options,
                        },
                        now,
                    )
                    .await?
                {
                    Ok((workers, events, actions)) => {
                        for worker in &workers {
                            record_stage_worker(run, stage_index, &worker.worker_id);
                        }
                        progression.events.extend(events);
                        progression.actions.extend(actions);
                        run.review_round = run.review_round.saturating_add(1);
                    }
                    Err(outcome) => {
                        let budget_rejected = outcome
                            .error
                            .as_ref()
                            .is_some_and(|error| error.code == ErrorCode::QuotaExceeded)
                            || outcome
                                .data
                                .get("error_code")
                                .and_then(serde_json::Value::as_str)
                                == Some("review_budget_exhausted");
                        if !budget_rejected {
                            return Ok(Some(outcome));
                        }
                        run.status = AgentTeamPlaybookRunStatus::Paused;
                        run.updated_at = now;
                        self.wake_orchestrator_paused_in_tx(
                            transaction,
                            run,
                            OrchestratorPauseWake {
                                stage_id: ORCH_STAGE_REVIEW,
                                status_line: &format!(
                                    "Playbook run `{}` paused because spawning the reviewers exceeded the review round budget.",
                                    run.playbook_run_id
                                ),
                                details: &format!(
                                    "review_round={} review_rounds_limit={}",
                                    run.review_round, run.review_rounds_limit
                                ),
                                instruction: "Report the review budget limit to the user and ask how to proceed before resuming the run.",
                                wake_key: &format!(
                                    "agent-team-playbook-review-budget:{}:{}",
                                    run.playbook_run_id, stage_index
                                ),
                                wake_of_turn_id: None,
                                now,
                            },
                            progression,
                        )
                        .await?;
                        persist_playbook_run_and_event_in_tx(transaction, run, progression).await?;
                        return Ok(None);
                    }
                }
            }
            ORCH_STAGE_DELIVER => {
                let policy =
                    super::agent_team::load_global_agent_team_policy_in_tx(transaction).await?;
                if !policy.auto_merge_if_clean && !merge_confirmed {
                    if let Some(stage) = run.stages.get_mut(stage_index) {
                        stage.status = AgentTeamPlaybookStageStatus::WaitingGate;
                    }
                    run.status = AgentTeamPlaybookRunStatus::WaitingGate;
                    run.updated_at = now;
                    let implement_workers = match stage_index_by_id(run, ORCH_STAGE_IMPLEMENT) {
                        Some(implement_index) => {
                            stage_worker_summaries_in_tx(transaction, run, implement_index).await?
                        }
                        None => Vec::new(),
                    };
                    let details = format!(
                        "auto_merge_if_clean is disabled, so the deliver stage will not merge automatically.\nIsolated worktrees awaiting explicit merge confirmation:\n{}",
                        worker_briefs(&implement_workers)
                    );
                    self.wake_orchestrator_paused_in_tx(
                        transaction,
                        run,
                        OrchestratorPauseWake {
                            stage_id: ORCH_STAGE_DELIVER,
                            status_line: &format!(
                                "Playbook run `{}` waits for explicit merge confirmation before merging its isolated worktrees.",
                                run.playbook_run_id
                            ),
                            details: &details,
                            instruction: "Ask the user to confirm merging the isolated worktrees, then call `agent_team_advance_playbook` on this deliver waiting gate to execute the merges; `auto_merge_if_clean` is disabled so delivery will not merge automatically.",
                            wake_key: &format!(
                                "agent-team-playbook-deliver-confirm:{}",
                                run.playbook_run_id
                            ),
                            wake_of_turn_id: None,
                            now,
                        },
                        progression,
                    )
                    .await?;
                } else {
                    let next_merge = next_deliver_merge_worker_in_tx(transaction, run).await?;
                    if let Some(worker) = next_merge {
                        progression.actions.push(Action::AgentTeamPlaybookMerge {
                            thread_id: run.thread_id.clone(),
                            worker_id: worker.worker_id,
                        });
                    } else {
                        let implement_workers = match stage_index_by_id(run, ORCH_STAGE_IMPLEMENT) {
                            Some(implement_index) => {
                                stage_worker_summaries_in_tx(transaction, run, implement_index)
                                    .await?
                            }
                            None => Vec::new(),
                        };
                        let details = format!(
                            "No isolated worktrees required merging for playbook run `{}`.\nImplement worker results:\n{}",
                            run.playbook_run_id,
                            worker_briefs(&implement_workers)
                        );
                        self.finalize_orchestrator_deliver_in_tx(
                            transaction,
                            run,
                            stage_index,
                            &details,
                            now,
                            progression,
                        )
                        .await?;
                        return Ok(None);
                    }
                }
            }
            _ => {}
        }
        persist_playbook_run_and_event_in_tx(transaction, run, progression).await?;
        Ok(None)
    }

    /// Complete the deliver stage, mark the run completed, and wake the leader for the report.
    async fn finalize_orchestrator_deliver_in_tx(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        run: &mut AgentTeamPlaybookRun,
        deliver_index: usize,
        details: &str,
        now: i64,
        progression: &mut PlaybookProgression,
    ) -> Result<(), CoreError> {
        if let Some(stage) = run.stages.get_mut(deliver_index) {
            stage.status = AgentTeamPlaybookStageStatus::Completed;
            stage.completed_at = Some(now);
        }
        run.status = AgentTeamPlaybookRunStatus::Completed;
        run.updated_at = now;
        run.completed_at = Some(now);
        let thread = load_thread(transaction, &run.thread_id).await?;
        if let Some(thread) = thread
            && thread.archived_at.is_none()
        {
            let message = orchestrator_wake_message(
                &thread,
                ORCH_STAGE_DELIVER,
                &format!(
                    "Playbook run `{}` completed all playbook stages.",
                    run.playbook_run_id
                ),
                details,
                "All merges are clean and there are no pending worktrees. Produce the final \
                 delivery report for the user: implemented changes by direction, verification \
                 evidence, merged branches and open items.",
            );
            let wake_key = format!("agent-team-playbook-deliver:{}", run.playbook_run_id);
            let (wake_events, wake_actions) = Box::pin(self.plan_orchestrator_leader_wake_in_tx(
                transaction,
                &run.thread_id,
                &wake_key,
                message,
                None,
                now,
            ))
            .await?;
            progression.events.extend(wake_events);
            progression.actions.extend(wake_actions);
        }
        persist_playbook_run_and_event_in_tx(transaction, run, progression).await?;
        Ok(())
    }

    /// Plan one orchestrator-delivery leader wake turn inside the caller transaction.
    async fn plan_orchestrator_leader_wake_in_tx(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        thread_id: &str,
        wake_key: &str,
        message_text: String,
        wake_of_turn_id: Option<String>,
        now: i64,
    ) -> Result<(Vec<(&'static str, ServerEvent)>, Vec<Action>), CoreError> {
        let Some(thread) = load_thread(transaction, thread_id).await? else {
            return Ok((Vec::new(), Vec::new()));
        };
        if thread.archived_at.is_some() {
            return Ok((Vec::new(), Vec::new()));
        }
        let workspace = load_workspace(transaction, &thread.workspace_id).await?;
        if !workspace
            .as_ref()
            .is_some_and(|workspace| workspace.status == WorkspaceStatus::Active)
        {
            return Ok((Vec::new(), Vec::new()));
        }
        let duplicate: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM proj_turns WHERE wake_key = ?")
                .bind(wake_key)
                .fetch_one(&mut **transaction)
                .await?;
        if duplicate > 0 {
            return Ok((Vec::new(), Vec::new()));
        }
        let brief =
            super::support::take_orchestrator_handoff_brief_in_tx(transaction, thread_id).await?;
        let full_text = match brief {
            Some(brief) => format!("{brief}\n\n{message_text}"),
            None => message_text,
        };
        let message = UserMessage {
            text: full_text,
            attachments: Vec::new(),
        };
        let turns = list_turns(transaction, thread_id).await?;
        let active = active_turn(&turns, |turn_id| self.supervisor.is_active(turn_id));
        let ordinal = turns.iter().map(|turn| turn.ordinal).max().unwrap_or(0) + 1;
        let mut events: Vec<(&'static str, ServerEvent)> = Vec::new();
        let mut actions: Vec<Action> = Vec::new();
        if active.is_some() || thread.queue_held {
            let queue_position = next_queue_position(transaction, thread_id).await?;
            let mut turn = build_turn(
                thread_id,
                ordinal,
                TurnStatus::Queued,
                Some(queue_position),
                None,
                thread.provider.clone(),
                thread.model.clone(),
                thread.reasoning_effort.clone(),
                message,
                now,
            );
            turn.origin = Some(TurnOrigin::DirectedWake);
            turn.wake_source = Some(DirectedWakeSource::AgentTeamFeedback);
            turn.wake_of_turn_id = wake_of_turn_id;
            insert_turn(transaction, &turn).await?;
            sqlx::query(
                "UPDATE proj_turns SET wake_key = ?, wake_source = 'agent_team_feedback' \
                 WHERE turn_id = ?",
            )
            .bind(wake_key)
            .bind(&turn.turn_id)
            .execute(&mut **transaction)
            .await?;
            let thread_after = load_thread(transaction, thread_id)
                .await?
                .ok_or(CoreError::NotFound)?;
            let queued_turn_ids = queued_ids(transaction, thread_id).await?;
            events.push(("turn_queued", ServerEvent::TurnQueued { turn }));
            events.push((
                "thread_updated",
                ServerEvent::ThreadUpdated {
                    thread: thread_after.clone(),
                },
            ));
            events.push((
                "queue_changed",
                ServerEvent::QueueChanged {
                    thread_id: thread_id.to_owned(),
                    queue_held: thread_after.queue_held,
                    queued_turn_ids,
                },
            ));
        } else {
            let mut turn = build_turn(
                thread_id,
                ordinal,
                TurnStatus::Preparing,
                None,
                None,
                thread.provider.clone(),
                thread.model.clone(),
                thread.reasoning_effort.clone(),
                message,
                now,
            );
            turn.origin = Some(TurnOrigin::DirectedWake);
            turn.wake_source = Some(DirectedWakeSource::AgentTeamFeedback);
            turn.wake_of_turn_id = wake_of_turn_id;
            insert_turn(transaction, &turn).await?;
            sqlx::query(
                "UPDATE proj_turns SET wake_key = ?, wake_source = 'agent_team_feedback' \
                 WHERE turn_id = ?",
            )
            .bind(wake_key)
            .bind(&turn.turn_id)
            .execute(&mut **transaction)
            .await?;
            sqlx::query(
                "UPDATE proj_threads SET status = 'preparing', completed_at = NULL, updated_at = ? \
                 WHERE thread_id = ?",
            )
            .bind(now)
            .bind(thread_id)
            .execute(&mut **transaction)
            .await?;
            let thread_after = load_thread(transaction, thread_id)
                .await?
                .ok_or(CoreError::NotFound)?;
            let cwd = thread_cwd(transaction, &thread_after).await?;
            events.push((
                "turn_started",
                ServerEvent::TurnStarted { turn: turn.clone() },
            ));
            events.push((
                "thread_updated",
                ServerEvent::ThreadUpdated {
                    thread: thread_after.clone(),
                },
            ));
            actions.push(Action::AgentTeamDispatchWake {
                thread: Box::new(thread_after),
                turn: Box::new(turn),
                cwd,
            });
        }
        Ok((events, actions))
    }

    /// Wake the leader for a paused orchestrator-delivery stage.
    async fn wake_orchestrator_paused_in_tx(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        run: &AgentTeamPlaybookRun,
        wake: OrchestratorPauseWake<'_>,
        progression: &mut PlaybookProgression,
    ) -> Result<(), CoreError> {
        let OrchestratorPauseWake {
            stage_id,
            status_line,
            details,
            instruction,
            wake_key,
            wake_of_turn_id,
            now,
        } = wake;
        let Some(thread) = load_thread(transaction, &run.thread_id).await? else {
            return Ok(());
        };
        let message =
            orchestrator_wake_message(&thread, stage_id, status_line, details, instruction);
        let (events, actions) = Box::pin(self.plan_orchestrator_leader_wake_in_tx(
            transaction,
            &run.thread_id,
            wake_key,
            message,
            wake_of_turn_id,
            now,
        ))
        .await?;
        progression.events.extend(events);
        progression.actions.extend(actions);
        Ok(())
    }

    /// Wake the leader when the review budget is exhausted.
    async fn wake_orchestrator_review_budget_paused_in_tx(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        run: &AgentTeamPlaybookRun,
        review_index: usize,
        context_workers: &[AgentTeamWorkerSummary],
        now: i64,
        progression: &mut PlaybookProgression,
    ) -> Result<(), CoreError> {
        let review_round = run.review_round;
        let limit = run.review_rounds_limit;
        let rework_count = run
            .stages
            .get(review_index)
            .map(|stage| stage.rework_count)
            .unwrap_or(0);
        let details = format!(
            "review_round={review_round} review_rounds_limit={limit} rework_count={rework_count}\nWorker results:\n{}",
            worker_briefs(context_workers)
        );
        self.wake_orchestrator_paused_in_tx(
            transaction,
            run,
            OrchestratorPauseWake {
                stage_id: ORCH_STAGE_REVIEW,
                status_line: &format!(
                    "Playbook run `{}` paused because the review budget is exhausted (review_round {review_round} of limit {limit}, rework_count {rework_count}).",
                    run.playbook_run_id
                ),
                details: &details,
                instruction: "Summarize the remaining review findings for the user and ask how to proceed; raise the review_rounds_limit or confirm a manual followup before resuming.",
                wake_key: &format!(
                    "agent-team-playbook-review-budget:{}:{}:{}",
                    run.playbook_run_id, review_index, rework_count
                ),
                wake_of_turn_id: None,
                now,
            },
            progression,
        )
        .await
    }

    /// Dispatch a worker terminal transition for the orchestrator-delivery playbook.
    async fn advance_orchestrator_after_worker_terminal_in_tx(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        run: &mut AgentTeamPlaybookRun,
        worker: &AgentTeamWorkerSummary,
        now: i64,
    ) -> Result<PlaybookProgression, CoreError> {
        let mut progression = PlaybookProgression::default();
        if run.status != AgentTeamPlaybookRunStatus::Running {
            return Ok(progression);
        }
        let Some(definition) = find_playbook(&run.playbook_id) else {
            return Ok(progression);
        };
        let Some(stage_index) = run.stages.iter().position(|stage| {
            stage.worker_ids.iter().any(|id| id == &worker.worker_id)
                || stage.worker_id.as_deref() == Some(worker.worker_id.as_str())
                || worker.stage_id.as_deref() == Some(stage.stage_id.as_str())
        }) else {
            return Ok(progression);
        };
        let stage_id = run.stages[stage_index].stage_id.clone();
        match stage_id.as_str() {
            ORCH_STAGE_RESEARCH => {
                Box::pin(self.advance_orchestrator_research_in_tx(
                    transaction,
                    run,
                    OrchestratorWorkerAdvance {
                        definition: &definition,
                        stage_index,
                        worker,
                        now,
                    },
                    &mut progression,
                ))
                .await?;
            }
            ORCH_STAGE_IMPLEMENT => {
                Box::pin(self.advance_orchestrator_implement_worker_in_tx(
                    transaction,
                    run,
                    OrchestratorWorkerAdvance {
                        definition: &definition,
                        stage_index,
                        worker,
                        now,
                    },
                    &mut progression,
                ))
                .await?;
            }
            ORCH_STAGE_REVIEW => {
                Box::pin(self.advance_orchestrator_review_worker_in_tx(
                    transaction,
                    run,
                    OrchestratorWorkerAdvance {
                        definition: &definition,
                        stage_index,
                        worker,
                        now,
                    },
                    &mut progression,
                ))
                .await?;
            }
            _ => {}
        }
        Ok(progression)
    }

    /// Advance the research stage once every scout worker reached a terminal state.
    async fn advance_orchestrator_research_in_tx(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        run: &mut AgentTeamPlaybookRun,
        advance: OrchestratorWorkerAdvance<'_>,
        progression: &mut PlaybookProgression,
    ) -> Result<(), CoreError> {
        let OrchestratorWorkerAdvance {
            definition,
            stage_index,
            worker,
            now,
        } = advance;
        let mut workers = stage_worker_summaries_in_tx(transaction, run, stage_index).await?;
        if !workers
            .iter()
            .any(|existing| existing.worker_id == worker.worker_id)
        {
            workers.push(worker.clone());
        }
        if workers
            .iter()
            .any(|w| !agent_team_worker_is_terminal(w.status))
        {
            return Ok(());
        }
        record_stage_worker(run, stage_index, &worker.worker_id);
        if workers.iter().all(research_worker_ok) {
            if let Some(stage) = run.stages.get_mut(stage_index) {
                stage.status = AgentTeamPlaybookStageStatus::Completed;
                stage.completed_at = Some(now);
            }
            run.updated_at = now;
            let plan_index = stage_index_by_id(run, ORCH_STAGE_PLAN_CONFIRM).or_else(|| {
                definition
                    .stages
                    .iter()
                    .position(|stage| stage.stage_id == ORCH_STAGE_PLAN_CONFIRM)
            });
            if let Some(plan_index) = plan_index {
                if let Some(outcome) = Box::pin(self.activate_playbook_stage_in_tx(
                    transaction,
                    definition,
                    run,
                    PlaybookStageActivation {
                        stage_index: plan_index,
                        goal: None,
                        now,
                        merge_confirmed: false,
                    },
                    progression,
                ))
                .await?
                    && outcome.status != CommandStatus::Accepted
                {
                    run.status = AgentTeamPlaybookRunStatus::Paused;
                    run.updated_at = now;
                    persist_playbook_run_and_event_in_tx(transaction, run, progression).await?;
                }
            } else {
                run.status = AgentTeamPlaybookRunStatus::Paused;
                run.updated_at = now;
                persist_playbook_run_and_event_in_tx(transaction, run, progression).await?;
            }
            if let Some(thread) = load_thread(transaction, &run.thread_id).await? {
                let details = format!(
                    "Research worker results:\n{}\nPlaybook run `{}` now waits at the `plan_confirm` HumanConfirm gate. No plan artifact is bound yet.",
                    worker_briefs(&workers),
                    run.playbook_run_id
                );
                let message = orchestrator_wake_message(
                    &thread,
                    ORCH_STAGE_RESEARCH,
                    &format!(
                        "Playbook run `{}` finished stage `research` and now waits at the `plan_confirm` HumanConfirm gate.",
                        run.playbook_run_id
                    ),
                    &details,
                    "Produce the structured Plan Artifact now with `agent_team_workflow_submit_plan` (title, path, content and structured directions with direction, goal, write_scope and verify_commands) so the run binds `plan_artifact_id` and fans out one implementer per direction at stage `plan_confirm`, then wait for the user to confirm the plan at the HumanConfirm gate before implementation starts. Use `agent_team_workflow_status` to inspect the run.",
                );
                let wake_key = format!(
                    "agent-team-playbook-research:{}:{}",
                    run.playbook_run_id, stage_index
                );
                let (wake_events, wake_actions) =
                    Box::pin(self.plan_orchestrator_leader_wake_in_tx(
                        transaction,
                        &run.thread_id,
                        &wake_key,
                        message,
                        worker.parent_turn_id.clone(),
                        now,
                    ))
                    .await?;
                progression.events.extend(wake_events);
                progression.actions.extend(wake_actions);
            }
            return Ok(());
        }
        run.status = AgentTeamPlaybookRunStatus::Paused;
        run.updated_at = now;
        let details = format!("Research worker results:\n{}", worker_briefs(&workers));
        self.wake_orchestrator_paused_in_tx(
            transaction,
            run,
            OrchestratorPauseWake {
                stage_id: ORCH_STAGE_RESEARCH,
                status_line: &format!(
                    "Playbook run `{}` paused because stage `research` did not complete cleanly.",
                    run.playbook_run_id
                ),
                details: &details,
                instruction: "Use `agent_team_reply_worker` to follow up a scout worker, retry or cancel it, or spawn a replacement with `agent_team_spawn`, then resume the playbook. Report the gap to the user when user input is required.",
                wake_key: &format!(
                    "agent-team-playbook-research-escalate:{}:{}:{}",
                    run.playbook_run_id,
                    stage_index,
                    stage_outcome_fingerprint(&workers)
                ),
                wake_of_turn_id: worker.parent_turn_id.clone(),
                now,
            },
            progression,
        )
        .await?;
        persist_playbook_run_and_event_in_tx(transaction, run, progression).await?;
        Ok(())
    }

    /// Advance an implement-stage worker: normal completion, review rework, or delivery conflict fix.
    async fn advance_orchestrator_implement_worker_in_tx(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        run: &mut AgentTeamPlaybookRun,
        advance: OrchestratorWorkerAdvance<'_>,
        progression: &mut PlaybookProgression,
    ) -> Result<(), CoreError> {
        let OrchestratorWorkerAdvance {
            definition,
            stage_index: implement_index,
            worker,
            now,
        } = advance;
        let current_index = run.current_stage_index as usize;
        let current_stage_id = run
            .stages
            .get(current_index)
            .map(|stage| stage.stage_id.clone())
            .unwrap_or_default();
        match current_stage_id.as_str() {
            ORCH_STAGE_IMPLEMENT => {
                let mut workers =
                    stage_worker_summaries_in_tx(transaction, run, implement_index).await?;
                if !workers
                    .iter()
                    .any(|existing| existing.worker_id == worker.worker_id)
                {
                    workers.push(worker.clone());
                }
                if workers
                    .iter()
                    .any(|w| !agent_team_worker_is_terminal(w.status))
                {
                    return Ok(());
                }
                record_stage_worker(run, implement_index, &worker.worker_id);
                run.updated_at = now;
                if workers.iter().all(implement_worker_ok) {
                    if let Some(stage) = run.stages.get_mut(implement_index) {
                        stage.status = AgentTeamPlaybookStageStatus::Completed;
                        stage.completed_at = Some(now);
                    }
                    if let Some(review_index) = stage_index_by_id(run, ORCH_STAGE_REVIEW) {
                        if let Some(outcome) = Box::pin(self.activate_playbook_stage_in_tx(
                            transaction,
                            definition,
                            run,
                            PlaybookStageActivation {
                                stage_index: review_index,
                                goal: None,
                                now,
                                merge_confirmed: false,
                            },
                            progression,
                        ))
                        .await?
                            && outcome.status != CommandStatus::Accepted
                        {
                            run.status = AgentTeamPlaybookRunStatus::Paused;
                            run.updated_at = now;
                            persist_playbook_run_and_event_in_tx(transaction, run, progression)
                                .await?;
                        }
                    } else {
                        run.status = AgentTeamPlaybookRunStatus::Paused;
                        run.updated_at = now;
                        persist_playbook_run_and_event_in_tx(transaction, run, progression).await?;
                    }
                    return Ok(());
                }
                let details = format!(
                    "Implement stage worker results:\n{}",
                    worker_briefs(&workers)
                );
                self.wake_orchestrator_paused_in_tx(
                    transaction,
                    run,
                    OrchestratorPauseWake {
                        stage_id: ORCH_STAGE_IMPLEMENT,
                        status_line: &format!(
                            "Playbook run `{}` kept the implement stage active because one or more implementers ended without a verified done verdict.",
                            run.playbook_run_id
                        ),
                        details: &details,
                        instruction: "Use `agent_team_reply_worker` for a targeted followup or retry of each failing implementer, or spawn a replacement implementer with `agent_team_spawn` for the same direction. The playbook re-evaluates the implement stage automatically when the followup workers complete.",
                        wake_key: &format!(
                            "agent-team-playbook-implement-fix:{}:{}:{}",
                            run.playbook_run_id,
                            implement_index,
                            stage_outcome_fingerprint(&workers)
                        ),
                        wake_of_turn_id: worker.parent_turn_id.clone(),
                        now,
                    },
                    progression,
                )
                .await?;
                persist_playbook_run_and_event_in_tx(transaction, run, progression).await?;
            }
            ORCH_STAGE_REVIEW => {
                let Some(review_index) = stage_index_by_id(run, ORCH_STAGE_REVIEW) else {
                    return Ok(());
                };
                let Some(review_state) = run.stages.get(review_index).cloned() else {
                    return Ok(());
                };
                if review_state.status != AgentTeamPlaybookStageStatus::Active
                    || review_state.rework_count == 0
                {
                    return Ok(());
                }
                let mut implementers =
                    stage_worker_summaries_in_tx(transaction, run, implement_index).await?;
                if !implementers
                    .iter()
                    .any(|existing| existing.worker_id == worker.worker_id)
                {
                    implementers.push(worker.clone());
                }
                if implementers
                    .iter()
                    .any(|w| !agent_team_worker_is_terminal(w.status))
                {
                    return Ok(());
                }
                record_stage_worker(run, implement_index, &worker.worker_id);
                run.updated_at = now;
                if !implementers.iter().all(implement_worker_ok) {
                    let details = format!(
                        "Implement stage rework worker results:\n{}",
                        worker_briefs(&implementers)
                    );
                    self.wake_orchestrator_paused_in_tx(
                        transaction,
                        run,
                        OrchestratorPauseWake {
                            stage_id: ORCH_STAGE_REVIEW,
                            status_line: &format!(
                                "Playbook run `{}` is reworking review findings, but one or more implementers ended without a verified done verdict.",
                                run.playbook_run_id
                            ),
                            details: &details,
                            instruction: "Use `agent_team_reply_worker` followup or retry for the failing implementer, or `agent_team_spawn` for a replacement. The playbook re-checks the implementers and starts the next reviewer round when all are done.",
                            wake_key: &format!(
                                "agent-team-playbook-review-rework-fix:{}:{}:{}",
                                run.playbook_run_id,
                                review_index,
                                stage_outcome_fingerprint(&implementers)
                            ),
                            wake_of_turn_id: worker.parent_turn_id.clone(),
                            now,
                        },
                        progression,
                    )
                    .await?;
                    persist_playbook_run_and_event_in_tx(transaction, run, progression).await?;
                    return Ok(());
                }
                let limit = run.review_rounds_limit;
                if limit > 0 && (run.review_round >= limit || review_state.rework_count >= limit) {
                    run.status = AgentTeamPlaybookRunStatus::Paused;
                    run.updated_at = now;
                    self.wake_orchestrator_review_budget_paused_in_tx(
                        transaction,
                        run,
                        review_index,
                        &implementers,
                        now,
                        progression,
                    )
                    .await?;
                    persist_playbook_run_and_event_in_tx(transaction, run, progression).await?;
                    return Ok(());
                }
                let reviewers =
                    stage_worker_summaries_in_tx(transaction, run, review_index).await?;
                if reviewers.is_empty() {
                    if let Some(stage) = run.stages.get_mut(review_index) {
                        stage.status = AgentTeamPlaybookStageStatus::Pending;
                        stage.worker_id = None;
                        stage.worker_ids.clear();
                    }
                    let _ = Box::pin(self.activate_playbook_stage_in_tx(
                        transaction,
                        definition,
                        run,
                        PlaybookStageActivation {
                            stage_index: review_index,
                            goal: None,
                            now,
                            merge_confirmed: false,
                        },
                        progression,
                    ))
                    .await?;
                    return Ok(());
                }
                if reviewers
                    .iter()
                    .any(|reviewer| !agent_team_worker_is_terminal(reviewer.status))
                {
                    return Ok(());
                }
                run.review_round = run.review_round.saturating_add(1);
                run.updated_at = now;
                let round = run.review_round;
                let review_text = format!(
                    "Re-review round {round}: implementers addressed prior findings in their worktrees.\nImplementer results:\n{}\nVerify only those findings, regression tests and latest diff; end with VERDICT: approved|changes_requested|blocked.",
                    worker_briefs(&implementers)
                );
                let mut followup_failed: Option<String> = None;
                for reviewer in &reviewers {
                    let outcome = self
                        .plan_agent_team_worker_followup(
                            transaction,
                            AgentTeamWorkerFollowupParams {
                                thread_id: run.thread_id.clone(),
                                worker_id: reviewer.worker_id.clone(),
                                text: review_text.clone(),
                            },
                            now,
                            None,
                        )
                        .await?;
                    if outcome.status == CommandStatus::Accepted {
                        progression.events.extend(outcome.events);
                        progression.actions.extend(outcome.actions);
                    } else {
                        followup_failed = Some(format!(
                            "reviewer `{}` could not be resumed for round {round}: {}",
                            reviewer.worker_id,
                            outcome
                                .error
                                .as_ref()
                                .map(|error| error.message.clone())
                                .unwrap_or_else(|| "rejected".to_owned())
                        ));
                        break;
                    }
                }
                if let Some(failure) = followup_failed {
                    run.status = AgentTeamPlaybookRunStatus::Paused;
                    run.updated_at = now;
                    let details = format!(
                        "{failure}\nReviewer results:\n{}",
                        worker_briefs(&reviewers)
                    );
                    self.wake_orchestrator_paused_in_tx(
                        transaction,
                        run,
                        OrchestratorPauseWake {
                            stage_id: ORCH_STAGE_REVIEW,
                            status_line: &format!(
                                "Playbook run `{}` paused because a reviewer could not be resumed for round {round}.",
                                run.playbook_run_id
                            ),
                            details: &details,
                            instruction: "Report the reviewer state to the user, then resume or cancel the playbook run.",
                            wake_key: &format!(
                                "agent-team-playbook-review-resume-failed:{}:{}:{}",
                                run.playbook_run_id, review_index, round
                            ),
                            wake_of_turn_id: worker.parent_turn_id.clone(),
                            now,
                        },
                        progression,
                    )
                    .await?;
                }
                persist_playbook_run_and_event_in_tx(transaction, run, progression).await?;
            }
            ORCH_STAGE_DELIVER => {
                let Some(deliver_index) = stage_index_by_id(run, ORCH_STAGE_DELIVER) else {
                    return Ok(());
                };
                let deliver_active = run
                    .stages
                    .get(deliver_index)
                    .is_some_and(|stage| stage.status == AgentTeamPlaybookStageStatus::Active);
                if !deliver_active {
                    return Ok(());
                }
                record_stage_worker(run, implement_index, &worker.worker_id);
                run.updated_at = now;
                if implement_worker_ok(worker) {
                    let next = next_deliver_merge_worker_in_tx(transaction, run).await?;
                    if let Some(next_worker) = next {
                        progression.actions.push(Action::AgentTeamPlaybookMerge {
                            thread_id: run.thread_id.clone(),
                            worker_id: next_worker.worker_id,
                        });
                    } else {
                        let implementers =
                            stage_worker_summaries_in_tx(transaction, run, implement_index).await?;
                        let commands = implement_stage_verify_commands(&implementers);
                        if commands.is_empty() {
                            let details = deliver_summary_details(run, &implementers, None);
                            self.finalize_orchestrator_deliver_in_tx(
                                transaction,
                                run,
                                deliver_index,
                                &details,
                                now,
                                progression,
                            )
                            .await?;
                            return Ok(());
                        }
                        progression.actions.push(Action::AgentTeamDeliverVerify {
                            thread_id: run.thread_id.clone(),
                            playbook_run_id: run.playbook_run_id.clone(),
                        });
                    }
                    persist_playbook_run_and_event_in_tx(transaction, run, progression).await?;
                    return Ok(());
                }
                let mut workers =
                    stage_worker_summaries_in_tx(transaction, run, implement_index).await?;
                if !workers
                    .iter()
                    .any(|existing| existing.worker_id == worker.worker_id)
                {
                    workers.push(worker.clone());
                }
                run.status = AgentTeamPlaybookRunStatus::Paused;
                run.updated_at = now;
                let details = format!(
                    "Implementer results during delivery:\n{}",
                    worker_briefs(&workers)
                );
                self.wake_orchestrator_paused_in_tx(
                    transaction,
                    run,
                    OrchestratorPauseWake {
                        stage_id: ORCH_STAGE_DELIVER,
                        status_line: &format!(
                            "Playbook run `{}` paused because an implementer ended without a verified done verdict while resolving a delivery conflict.",
                            run.playbook_run_id
                        ),
                        details: &details,
                        instruction: "Use `agent_team_reply_worker` to follow up or retry the failing implementer, or spawn a replacement with `agent_team_spawn`, then resume delivery.",
                        wake_key: &format!(
                            "agent-team-playbook-deliver-fix:{}:{}:{}",
                            run.playbook_run_id,
                            deliver_index,
                            stage_outcome_fingerprint(&workers)
                        ),
                        wake_of_turn_id: worker.parent_turn_id.clone(),
                        now,
                    },
                    progression,
                )
                .await?;
                persist_playbook_run_and_event_in_tx(transaction, run, progression).await?;
            }
            _ => {}
        }
        Ok(())
    }

    /// Advance the review stage once every reviewer reached a terminal state.
    async fn advance_orchestrator_review_worker_in_tx(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        run: &mut AgentTeamPlaybookRun,
        advance: OrchestratorWorkerAdvance<'_>,
        progression: &mut PlaybookProgression,
    ) -> Result<(), CoreError> {
        let OrchestratorWorkerAdvance {
            definition,
            stage_index: review_index,
            worker,
            now,
        } = advance;
        let mut reviewers = stage_worker_summaries_in_tx(transaction, run, review_index).await?;
        if !reviewers
            .iter()
            .any(|existing| existing.worker_id == worker.worker_id)
        {
            reviewers.push(worker.clone());
        }
        if reviewers
            .iter()
            .any(|reviewer| !agent_team_worker_is_terminal(reviewer.status))
        {
            return Ok(());
        }
        record_stage_worker(run, review_index, &worker.worker_id);
        run.updated_at = now;
        if reviewers.iter().any(review_worker_blocked) {
            run.status = AgentTeamPlaybookRunStatus::Paused;
            run.updated_at = now;
            let details = format!("Reviewer results:\n{}", worker_briefs(&reviewers));
            self.wake_orchestrator_paused_in_tx(
                transaction,
                run,
                OrchestratorPauseWake {
                    stage_id: ORCH_STAGE_REVIEW,
                    status_line: &format!(
                        "Playbook run `{}` paused because a reviewer ended with a blocked, gap or incomplete result.",
                        run.playbook_run_id
                    ),
                    details: &details,
                    instruction: "Report the blocking verdict to the user, use `agent_team_reply_worker` for a targeted followup or retry, and resume the playbook only when the blocker is resolved.",
                    wake_key: &format!(
                        "agent-team-playbook-review-blocked:{}:{}:{}",
                        run.playbook_run_id,
                        review_index,
                        stage_outcome_fingerprint(&reviewers)
                    ),
                    wake_of_turn_id: worker.parent_turn_id.clone(),
                    now,
                },
                progression,
            )
            .await?;
            persist_playbook_run_and_event_in_tx(transaction, run, progression).await?;
            return Ok(());
        }
        if reviewers.iter().all(review_worker_approved) {
            if let Some(stage) = run.stages.get_mut(review_index) {
                stage.status = AgentTeamPlaybookStageStatus::Completed;
                stage.completed_at = Some(now);
            }
            if let Some(deliver_index) = stage_index_by_id(run, ORCH_STAGE_DELIVER) {
                if let Some(outcome) = Box::pin(self.activate_playbook_stage_in_tx(
                    transaction,
                    definition,
                    run,
                    PlaybookStageActivation {
                        stage_index: deliver_index,
                        goal: None,
                        now,
                        merge_confirmed: false,
                    },
                    progression,
                ))
                .await?
                    && outcome.status != CommandStatus::Accepted
                {
                    run.status = AgentTeamPlaybookRunStatus::Paused;
                    run.updated_at = now;
                    persist_playbook_run_and_event_in_tx(transaction, run, progression).await?;
                }
            } else {
                run.status = AgentTeamPlaybookRunStatus::Paused;
                run.updated_at = now;
                persist_playbook_run_and_event_in_tx(transaction, run, progression).await?;
            }
            return Ok(());
        }
        let review_state = run.stages.get(review_index).cloned().unwrap_or_default();
        let limit = run.review_rounds_limit;
        if limit > 0 && (run.review_round >= limit || review_state.rework_count >= limit) {
            run.status = AgentTeamPlaybookRunStatus::Paused;
            run.updated_at = now;
            self.wake_orchestrator_review_budget_paused_in_tx(
                transaction,
                run,
                review_index,
                &reviewers,
                now,
                progression,
            )
            .await?;
            persist_playbook_run_and_event_in_tx(transaction, run, progression).await?;
            return Ok(());
        }
        let implement_index = stage_index_by_id(run, ORCH_STAGE_IMPLEMENT);
        let implementers = match implement_index {
            Some(index) => stage_worker_summaries_in_tx(transaction, run, index).await?,
            None => Vec::new(),
        };
        if implementers.is_empty() {
            run.status = AgentTeamPlaybookRunStatus::Paused;
            run.updated_at = now;
            let details = format!("Reviewer results:\n{}", worker_briefs(&reviewers));
            self.wake_orchestrator_paused_in_tx(
                transaction,
                run,
                OrchestratorPauseWake {
                    stage_id: ORCH_STAGE_REVIEW,
                    status_line: &format!(
                        "Playbook run `{}` paused because reviewers requested changes but no implementer worker exists to receive the rework.",
                        run.playbook_run_id
                    ),
                    details: &details,
                    instruction: "Use `agent_team_spawn` to create an implementer for the findings, then resume the playbook run.",
                    wake_key: &format!(
                        "agent-team-playbook-review-no-implementer:{}:{}",
                        run.playbook_run_id, review_index
                    ),
                    wake_of_turn_id: worker.parent_turn_id.clone(),
                    now,
                },
                progression,
            )
            .await?;
            persist_playbook_run_and_event_in_tx(transaction, run, progression).await?;
            return Ok(());
        }
        let mut grouped: Vec<(String, Vec<&AgentTeamWorkerSummary>)> = Vec::new();
        for reviewer in reviewers
            .iter()
            .filter(|reviewer| reviewer.verdict == Some(AgentTeamVerdict::ChangesRequested))
        {
            let Some(target) = review_target_implementer(reviewer, &implementers) else {
                continue;
            };
            if let Some((_, list)) = grouped
                .iter_mut()
                .find(|(worker_id, _)| worker_id == &target.worker_id)
            {
                list.push(reviewer);
            } else {
                grouped.push((target.worker_id.clone(), vec![reviewer]));
            }
        }
        if let Some(stage) = run.stages.get_mut(review_index) {
            stage.rework_count = stage.rework_count.saturating_add(1);
        }
        run.updated_at = now;
        let round = run.review_round;
        let mut followup_failed: Option<String> = None;
        for (target_id, finding_reviewers) in &grouped {
            let mut text = format!("Review round {round} requested changes for your worktree:\n");
            for reviewer in finding_reviewers {
                text.push_str(&format!(
                    "- reviewer `{}` [{}] verdict={}: {}\n",
                    reviewer.worker_id,
                    reviewer.title,
                    reviewer
                        .verdict
                        .map(|verdict| verdict.as_str())
                        .unwrap_or("none"),
                    truncate_message_text(
                        reviewer.result_summary.as_deref().unwrap_or("no summary"),
                        500
                    )
                ));
            }
            text.push_str(
                "Address every blocking finding in your worktree, stay within write_scope, re-run verify_commands, end with VERDICT: done.",
            );
            let outcome = self
                .plan_agent_team_worker_followup(
                    transaction,
                    AgentTeamWorkerFollowupParams {
                        thread_id: run.thread_id.clone(),
                        worker_id: target_id.clone(),
                        text,
                    },
                    now,
                    None,
                )
                .await?;
            if outcome.status == CommandStatus::Accepted {
                progression.events.extend(outcome.events);
                progression.actions.extend(outcome.actions);
            } else {
                followup_failed = Some(format!(
                    "implementer `{target_id}` could not be resumed: {}",
                    outcome
                        .error
                        .as_ref()
                        .map(|error| error.message.clone())
                        .unwrap_or_else(|| "rejected".to_owned())
                ));
                break;
            }
        }
        if let Some(failure) = followup_failed {
            run.status = AgentTeamPlaybookRunStatus::Paused;
            run.updated_at = now;
            let details = format!(
                "{failure}\nReviewer results:\n{}",
                worker_briefs(&reviewers)
            );
            self.wake_orchestrator_paused_in_tx(
                transaction,
                run,
                OrchestratorPauseWake {
                    stage_id: ORCH_STAGE_REVIEW,
                    status_line: &format!(
                        "Playbook run `{}` paused because an implementer could not be resumed for rework.",
                        run.playbook_run_id
                    ),
                    details: &details,
                    instruction: "Report the rework dispatch failure to the user and use `agent_team_reply_worker` or `agent_team_spawn`, then resume the playbook run.",
                    wake_key: &format!(
                        "agent-team-playbook-review-rework-failed:{}:{}:{}",
                        run.playbook_run_id,
                        review_index,
                        review_state.rework_count.saturating_add(1)
                    ),
                    wake_of_turn_id: worker.parent_turn_id.clone(),
                    now,
                },
                progression,
            )
            .await?;
        }
        persist_playbook_run_and_event_in_tx(transaction, run, progression).await?;
        Ok(())
    }

    pub(super) async fn plan_agent_team_playbook_run_start(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        params: AgentTeamPlaybookRunStartParams,
        now: i64,
    ) -> Result<Outcome, CoreError> {
        let Some(mut thread) = load_thread(transaction, &params.thread_id).await? else {
            return Ok(thread_not_found(&params.thread_id));
        };
        if thread.archived_at.is_some() {
            return Ok(Outcome::rejected_with(
                &params.thread_id,
                ErrorCode::InvalidState,
                "an archived thread cannot start a playbook run",
            ));
        }
        let permission_mode_changed = super::agent_team::apply_thread_permission_mode_in_tx(
            transaction,
            &mut thread,
            params.permission_mode,
            false,
            now,
        )
        .await?;
        let Some(definition) = find_playbook(params.playbook_id.trim()) else {
            return Ok(Outcome::rejected_with(
                &params.thread_id,
                ErrorCode::NotFound,
                format!(
                    "agent_team playbook `{}` does not exist",
                    params.playbook_id
                ),
            ));
        };
        let policy = super::agent_team::load_global_agent_team_policy_in_tx(transaction).await?;
        let playbook_run_id = uuid::Uuid::now_v7().to_string();
        let mut run = initial_playbook_run(
            playbook_run_id,
            params.thread_id.clone(),
            &definition,
            policy.review_rounds_limit,
            now,
        );
        crate::storage::agent_team::insert_agent_team_playbook_run_on(transaction, &run).await?;
        let mut progression = PlaybookProgression::default();
        if permission_mode_changed {
            progression.events.push((
                "thread_updated",
                ServerEvent::ThreadUpdated {
                    thread: thread.clone(),
                },
            ));
        }
        progression.events.push((
            "agent_team_playbook_run_updated",
            ServerEvent::AgentTeamPlaybookRunUpdated { run: run.clone() },
        ));
        if let Some(outcome) = self
            .activate_playbook_stage_in_tx(
                transaction,
                &definition,
                &mut run,
                PlaybookStageActivation {
                    stage_index: 0,
                    goal: params.goal.as_deref(),
                    now,
                    merge_confirmed: false,
                },
                &mut progression,
            )
            .await?
        {
            let _ =
                sqlx::query("DELETE FROM proj_agent_team_playbook_runs WHERE playbook_run_id = ?")
                    .bind(&run.playbook_run_id)
                    .execute(&mut **transaction)
                    .await;
            return Ok(outcome);
        }
        let mut outcome = Outcome::accepted(&params.thread_id);
        outcome.events = progression.events;
        outcome.actions = progression.actions;
        outcome.data = serde_json::to_value(AgentTeamPlaybookRunStartResult { run })?;
        Ok(outcome)
    }

    pub(super) async fn plan_agent_team_playbook_run_advance(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        params: AgentTeamPlaybookRunAdvanceParams,
        now: i64,
    ) -> Result<Outcome, CoreError> {
        let Some(mut run) = load_playbook_run_in_tx(transaction, &params.playbook_run_id).await?
        else {
            return Ok(Outcome::rejected_with(
                &params.thread_id,
                ErrorCode::NotFound,
                format!("playbook run `{}` not found", params.playbook_run_id),
            ));
        };
        if run.thread_id != params.thread_id {
            return Ok(Outcome::rejected_with(
                &params.thread_id,
                ErrorCode::NotFound,
                format!("playbook run `{}` not found", params.playbook_run_id),
            ));
        }
        if !is_active_playbook_run(run.status) {
            return Ok(Outcome::rejected_with(
                &params.thread_id,
                ErrorCode::InvalidState,
                format!("playbook run `{}` is not active", params.playbook_run_id),
            ));
        }
        let Some(definition) = find_playbook(&run.playbook_id) else {
            return Ok(Outcome::rejected_with(
                &params.thread_id,
                ErrorCode::InvalidState,
                format!("playbook `{}` is no longer available", run.playbook_id),
            ));
        };
        let stage_index = run.current_stage_index as usize;
        let Some(stage_definition) = definition.stages.get(stage_index).cloned() else {
            run.status = AgentTeamPlaybookRunStatus::Completed;
            run.completed_at = Some(now);
            run.updated_at = now;
            save_playbook_run_in_tx(transaction, &run).await?;
            let mut outcome = Outcome::accepted(&params.thread_id);
            outcome.events.push((
                "agent_team_playbook_run_updated",
                ServerEvent::AgentTeamPlaybookRunUpdated { run: run.clone() },
            ));
            outcome.data = serde_json::to_value(AgentTeamPlaybookRunAdvanceResult { run })?;
            return Ok(outcome);
        };
        let skip = params
            .note
            .as_deref()
            .map(str::trim)
            .is_some_and(|note| note.eq_ignore_ascii_case("skip"));
        if stage_definition.stage_id == ORCH_STAGE_DELIVER
            && is_orchestrator_delivery(&run.playbook_id)
            && run.status == AgentTeamPlaybookRunStatus::Paused
            && !skip
        {
            return Ok(Outcome::rejected_with(
                &params.thread_id,
                ErrorCode::InvalidState,
                format!(
                    "playbook stage `deliver` for run `{}` is paused after a delivery merge failure: \
                     resolve the Git precondition and retry the pending merge with \
                     `agent_team_merge_worktree`; a successful merge resumes delivery automatically; \
                     or use a `skip` note to cancel the stage",
                    run.playbook_run_id
                ),
            ));
        }
        if stage_definition.stage_id == ORCH_STAGE_PLAN_CONFIRM
            && is_orchestrator_delivery(&run.playbook_id)
            && (skip
                || run.status != AgentTeamPlaybookRunStatus::Running
                || !stage_waits_for_human(stage_definition.gate))
        {
            let plan_artifact_id = run
                .stages
                .get(stage_index)
                .and_then(|stage| stage.plan_artifact_id.as_deref())
                .map(str::trim)
                .filter(|artifact_id| !artifact_id.is_empty());
            let artifact_present = match plan_artifact_id {
                Some(artifact_id) => {
                    sqlx::query_scalar::<_, i64>(
                        "SELECT COUNT(*) FROM proj_thread_artifacts \
                         WHERE artifact_id = ? AND thread_id = ?",
                    )
                    .bind(artifact_id)
                    .bind(&run.thread_id)
                    .fetch_one(&mut **transaction)
                    .await?
                        > 0
                }
                None => false,
            };
            if !artifact_present {
                return Ok(Outcome::rejected_with(
                    &params.thread_id,
                    ErrorCode::ValidationFailed,
                    format!(
                        "playbook stage `plan_confirm` has no bound plan artifact: call \
                         `agent_team_workflow_submit_plan` with the plan content and directions \
                         before confirming run `{}`",
                        run.playbook_run_id
                    ),
                ));
            }
        }
        let mut progression = PlaybookProgression::default();
        if run.status == AgentTeamPlaybookRunStatus::Running
            && let Some(worker_id) = run
                .stages
                .get(stage_index)
                .and_then(|stage| stage.worker_id.clone())
            && let Some(worker) =
                super::agent_team::load_agent_team_worker_in_tx(transaction, &worker_id).await?
        {
            if !super::agent_team_worker_is_terminal(worker.status) {
                return Ok(Outcome::rejected_with(
                    &params.thread_id,
                    ErrorCode::InvalidState,
                    format!(
                        "playbook stage `{}` worker `{worker_id}` is still active",
                        stage_definition.stage_id
                    ),
                ));
            }
            if matches!(
                worker.status,
                AgentTeamWorkerStatus::Failed
                    | AgentTeamWorkerStatus::Cancelled
                    | AgentTeamWorkerStatus::Interrupted
            ) {
                if let Some(stage) = run.stages.get_mut(stage_index) {
                    stage.status = AgentTeamPlaybookStageStatus::Failed;
                    stage.completed_at = Some(now);
                }
                run.status = AgentTeamPlaybookRunStatus::Failed;
                run.updated_at = now;
                run.completed_at = Some(now);
                save_playbook_run_in_tx(transaction, &run).await?;
                let mut outcome = Outcome::accepted(&params.thread_id);
                outcome.events.push((
                    "agent_team_playbook_run_updated",
                    ServerEvent::AgentTeamPlaybookRunUpdated { run: run.clone() },
                ));
                outcome.data = serde_json::to_value(AgentTeamPlaybookRunAdvanceResult { run })?;
                return Ok(outcome);
            }
        }
        if stage_definition.stage_id == ORCH_STAGE_DELIVER
            && is_orchestrator_delivery(&run.playbook_id)
            && !skip
            && run.status == AgentTeamPlaybookRunStatus::WaitingGate
        {
            if let Some(outcome) = self
                .activate_playbook_stage_in_tx(
                    transaction,
                    &definition,
                    &mut run,
                    PlaybookStageActivation {
                        stage_index,
                        goal: None,
                        now,
                        merge_confirmed: true,
                    },
                    &mut progression,
                )
                .await?
            {
                return Ok(outcome);
            }
            save_playbook_run_in_tx(transaction, &run).await?;
            progression.events.push((
                "agent_team_playbook_run_updated",
                ServerEvent::AgentTeamPlaybookRunUpdated { run: run.clone() },
            ));
            let mut outcome = Outcome::accepted(&params.thread_id);
            outcome.events = progression.events;
            outcome.actions = progression.actions;
            outcome.data = serde_json::to_value(AgentTeamPlaybookRunAdvanceResult { run })?;
            return Ok(outcome);
        }
        if run.status == AgentTeamPlaybookRunStatus::Running {
            if stage_waits_for_human(stage_definition.gate) && !skip {
                if let Some(stage) = run.stages.get_mut(stage_index) {
                    stage.status = AgentTeamPlaybookStageStatus::WaitingGate;
                }
                run.status = AgentTeamPlaybookRunStatus::WaitingGate;
                run.updated_at = now;
                save_playbook_run_in_tx(transaction, &run).await?;
                progression.events.push((
                    "agent_team_playbook_run_updated",
                    ServerEvent::AgentTeamPlaybookRunUpdated { run: run.clone() },
                ));
                let mut outcome = Outcome::accepted(&params.thread_id);
                outcome.events = progression.events;
                outcome.data = serde_json::to_value(AgentTeamPlaybookRunAdvanceResult { run })?;
                return Ok(outcome);
            }
            if let Some(stage) = run.stages.get_mut(stage_index) {
                stage.status = if skip || stage_waits_for_human(stage_definition.gate) {
                    AgentTeamPlaybookStageStatus::Skipped
                } else {
                    AgentTeamPlaybookStageStatus::Completed
                };
                stage.completed_at = Some(now);
            }
        } else {
            // WaitingGate confirmation or skip.
            if let Some(stage) = run.stages.get_mut(stage_index) {
                stage.status = if skip {
                    AgentTeamPlaybookStageStatus::Skipped
                } else {
                    AgentTeamPlaybookStageStatus::Completed
                };
                stage.completed_at = Some(now);
            }
        }
        if let Some(outcome) = self
            .activate_playbook_stage_in_tx(
                transaction,
                &definition,
                &mut run,
                PlaybookStageActivation {
                    stage_index: stage_index.saturating_add(1),
                    goal: params
                        .note
                        .as_deref()
                        .filter(|note| !note.trim().eq_ignore_ascii_case("skip")),
                    now,
                    merge_confirmed: false,
                },
                &mut progression,
            )
            .await?
        {
            return Ok(outcome);
        }
        save_playbook_run_in_tx(transaction, &run).await?;
        progression.events.push((
            "agent_team_playbook_run_updated",
            ServerEvent::AgentTeamPlaybookRunUpdated { run: run.clone() },
        ));
        let mut outcome = Outcome::accepted(&params.thread_id);
        outcome.events = progression.events;
        outcome.actions = progression.actions;
        outcome.data = serde_json::to_value(AgentTeamPlaybookRunAdvanceResult { run })?;
        Ok(outcome)
    }

    pub(super) async fn plan_agent_team_playbook_run_cancel(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        params: AgentTeamPlaybookRunCancelParams,
        now: i64,
    ) -> Result<Outcome, CoreError> {
        let Some(mut run) = load_playbook_run_in_tx(transaction, &params.playbook_run_id).await?
        else {
            return Ok(Outcome::rejected_with(
                &params.thread_id,
                ErrorCode::NotFound,
                format!("playbook run `{}` not found", params.playbook_run_id),
            ));
        };
        if run.thread_id != params.thread_id {
            return Ok(Outcome::rejected_with(
                &params.thread_id,
                ErrorCode::NotFound,
                format!("playbook run `{}` not found", params.playbook_run_id),
            ));
        }
        if !is_active_playbook_run(run.status) {
            return Ok(Outcome::rejected_with(
                &params.thread_id,
                ErrorCode::InvalidState,
                format!("playbook run `{}` is not active", params.playbook_run_id),
            ));
        }
        let mut actions = Vec::new();
        let mut events: Vec<(&'static str, ServerEvent)> = Vec::new();
        for stage in &mut run.stages {
            if matches!(
                stage.status,
                AgentTeamPlaybookStageStatus::Active | AgentTeamPlaybookStageStatus::WaitingGate
            ) {
                stage.status = AgentTeamPlaybookStageStatus::Skipped;
                stage.completed_at = Some(now);
                if let Some(worker_id) = stage.worker_id.clone() {
                    let cancelled = self
                        .plan_agent_team_worker_cancel(
                            transaction,
                            braid_protocol::rpc::AgentTeamWorkerCancelParams {
                                thread_id: params.thread_id.clone(),
                                worker_id,
                            },
                            now,
                            None,
                        )
                        .await?;
                    if cancelled.status == CommandStatus::Accepted {
                        events.extend(cancelled.events);
                        actions.extend(cancelled.actions);
                    }
                }
            }
        }
        run.status = AgentTeamPlaybookRunStatus::Cancelled;
        run.updated_at = now;
        run.completed_at = Some(now);
        save_playbook_run_in_tx(transaction, &run).await?;
        let mut outcome = Outcome::accepted(&params.thread_id);
        outcome.events = events;
        outcome.events.push((
            "agent_team_playbook_run_updated",
            ServerEvent::AgentTeamPlaybookRunUpdated { run: run.clone() },
        ));
        outcome.actions = actions;
        outcome.data = serde_json::to_value(AgentTeamPlaybookRunCancelResult { run })?;
        Ok(outcome)
    }

    /// Advance a playbook run when the worker owning its active stage reaches a terminal state.
    pub(super) async fn advance_playbook_after_worker_terminal_in_tx(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        worker: &AgentTeamWorkerSummary,
        now: i64,
    ) -> Result<PlaybookProgression, CoreError> {
        let Some(playbook_run_id) = worker.playbook_run_id.as_deref() else {
            return Ok(PlaybookProgression::default());
        };
        let Some(mut run) = load_playbook_run_in_tx(transaction, playbook_run_id).await? else {
            return Ok(PlaybookProgression::default());
        };
        if !is_active_playbook_run(run.status) {
            return Ok(PlaybookProgression::default());
        }
        if is_orchestrator_delivery(&run.playbook_id) {
            return Box::pin(self.advance_orchestrator_after_worker_terminal_in_tx(
                transaction,
                &mut run,
                worker,
                now,
            ))
            .await;
        }
        let Some(definition) = find_playbook(&run.playbook_id) else {
            return Ok(PlaybookProgression::default());
        };
        let Some(stage_index) = run
            .stages
            .iter()
            .position(|stage| stage.worker_id.as_deref() == Some(worker.worker_id.as_str()))
        else {
            return Ok(PlaybookProgression::default());
        };
        let Some(stage_definition) = definition.stages.get(stage_index).cloned() else {
            return Ok(PlaybookProgression::default());
        };
        let mut progression = PlaybookProgression::default();
        if !matches!(worker.status, AgentTeamWorkerStatus::Completed) {
            if let Some(stage) = run.stages.get_mut(stage_index) {
                stage.status = AgentTeamPlaybookStageStatus::Failed;
                stage.completed_at = Some(now);
            }
            run.status = AgentTeamPlaybookRunStatus::Failed;
            run.updated_at = now;
            run.completed_at = Some(now);
            save_playbook_run_in_tx(transaction, &run).await?;
            progression.events.push((
                "agent_team_playbook_run_updated",
                ServerEvent::AgentTeamPlaybookRunUpdated { run },
            ));
            return Ok(progression);
        }
        if stage_waits_for_human(stage_definition.gate) {
            if let Some(stage) = run.stages.get_mut(stage_index) {
                stage.status = AgentTeamPlaybookStageStatus::WaitingGate;
            }
            run.status = AgentTeamPlaybookRunStatus::WaitingGate;
            run.updated_at = now;
            save_playbook_run_in_tx(transaction, &run).await?;
            progression.events.push((
                "agent_team_playbook_run_updated",
                ServerEvent::AgentTeamPlaybookRunUpdated { run },
            ));
            return Ok(progression);
        }
        if let Some(stage) = run.stages.get_mut(stage_index) {
            stage.status = AgentTeamPlaybookStageStatus::Completed;
            stage.completed_at = Some(now);
        }
        if let Some(outcome) = self
            .activate_playbook_stage_in_tx(
                transaction,
                &definition,
                &mut run,
                PlaybookStageActivation {
                    stage_index: stage_index.saturating_add(1),
                    goal: None,
                    now,
                    merge_confirmed: false,
                },
                &mut progression,
            )
            .await?
        {
            if outcome.status != CommandStatus::Accepted {
                progression.events.push((
                    "agent_team_playbook_run_updated",
                    ServerEvent::AgentTeamPlaybookRunUpdated {
                        run: {
                            run.status = AgentTeamPlaybookRunStatus::Failed;
                            run.updated_at = now;
                            run.completed_at = Some(now);
                            run.clone()
                        },
                    },
                ));
                save_playbook_run_in_tx(transaction, &run).await?;
            }
            return Ok(progression);
        }
        save_playbook_run_in_tx(transaction, &run).await?;
        progression.events.push((
            "agent_team_playbook_run_updated",
            ServerEvent::AgentTeamPlaybookRunUpdated { run },
        ));
        Ok(progression)
    }

    /// Attach one spawned worker to the matching active playbook stage.
    ///
    /// Integration calls this from the spawn path when a leader or caller spawns a worker with a
    /// `stage_id` while an orchestrator-delivery run owns the stage.
    pub(super) async fn attach_worker_to_active_stage_in_tx(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        worker: &AgentTeamWorkerSummary,
        now: i64,
    ) -> Result<PlaybookProgression, CoreError> {
        let mut progression = PlaybookProgression::default();
        let Some(playbook_run_id) = worker.playbook_run_id.as_deref() else {
            return Ok(progression);
        };
        let Some(stage_id) = worker.stage_id.as_deref() else {
            return Ok(progression);
        };
        let Some(mut run) = load_playbook_run_in_tx(transaction, playbook_run_id).await? else {
            return Ok(progression);
        };
        if !is_active_playbook_run(run.status) {
            return Ok(progression);
        }
        let Some(stage_index) = stage_index_by_id(&run, stage_id) else {
            return Ok(progression);
        };
        let stage_accepts = run.stages.get(stage_index).is_some_and(|stage| {
            matches!(
                stage.status,
                AgentTeamPlaybookStageStatus::Active | AgentTeamPlaybookStageStatus::WaitingGate
            )
        });
        if !stage_accepts {
            return Ok(progression);
        }
        record_stage_worker(&mut run, stage_index, &worker.worker_id);
        run.updated_at = now;
        persist_playbook_run_and_event_in_tx(transaction, &run, &mut progression).await?;
        Ok(progression)
    }

    /// Submit the structured Plan Artifact for an orchestrator-delivery run at `plan_confirm`.
    pub(super) async fn submit_orchestrator_plan_in_tx(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        request: SubmitOrchestratorPlanRequest,
        now: i64,
    ) -> Result<Outcome, CoreError> {
        let SubmitOrchestratorPlanRequest {
            thread_id,
            playbook_run_id,
            artifact_id,
            title,
            path,
            content,
            directions,
        } = request;
        let thread_id = thread_id.as_str();
        let playbook_run_id = playbook_run_id.as_deref();
        let artifact_id = artifact_id.as_deref();
        let title = title.as_deref();
        let path = path.as_deref();
        let content = content.as_deref();
        let Some(thread) = load_thread(transaction, thread_id).await? else {
            return Ok(thread_not_found(thread_id));
        };
        if thread.archived_at.is_some() {
            return Ok(Outcome::rejected_with(
                thread_id,
                ErrorCode::InvalidState,
                "an archived thread cannot submit a plan artifact",
            ));
        }
        let mut run = if let Some(playbook_run_id) = playbook_run_id {
            let Some(run) = load_playbook_run_in_tx(transaction, playbook_run_id).await? else {
                return Ok(Outcome::rejected_with(
                    thread_id,
                    ErrorCode::NotFound,
                    format!("playbook run `{playbook_run_id}` not found"),
                ));
            };
            if run.thread_id != thread_id
                || !is_orchestrator_delivery(&run.playbook_id)
                || !is_active_playbook_run(run.status)
            {
                return Ok(Outcome::rejected_with(
                    thread_id,
                    ErrorCode::InvalidState,
                    format!(
                        "playbook run `{playbook_run_id}` is not an active orchestrator-delivery run"
                    ),
                ));
            }
            run
        } else {
            let sql = format!(
                "SELECT {AGENT_TEAM_PLAYBOOK_RUN_COLUMNS} FROM proj_agent_team_playbook_runs \
                 WHERE thread_id = ? ORDER BY updated_at DESC, playbook_run_id DESC"
            );
            let rows = sqlx::query(AssertSqlSafe(sql))
                .bind(thread_id)
                .fetch_all(&mut **transaction)
                .await?;
            let runs: Vec<AgentTeamPlaybookRun> = rows
                .iter()
                .map(agent_team_playbook_run_from_row)
                .collect::<Result<_, _>>()?;
            let Some(run) = runs.into_iter().find(|run| {
                is_orchestrator_delivery(&run.playbook_id) && is_active_playbook_run(run.status)
            }) else {
                return Ok(Outcome::rejected_with(
                    thread_id,
                    ErrorCode::InvalidState,
                    "no active orchestrator-delivery playbook run",
                ));
            };
            run
        };
        let Some(plan_index) = stage_index_by_id(&run, ORCH_STAGE_PLAN_CONFIRM) else {
            return Ok(Outcome::rejected_with(
                thread_id,
                ErrorCode::InvalidState,
                "orchestrator-delivery playbook has no plan_confirm stage",
            ));
        };
        let existing_plan_artifact_id = run
            .stages
            .get(plan_index)
            .and_then(|stage| stage.plan_artifact_id.clone());
        let directions: Vec<AgentTeamPlanDirection> = directions
            .into_iter()
            .map(|direction| AgentTeamPlanDirection {
                direction: direction.direction.trim().to_owned(),
                goal: direction.goal.trim().to_owned(),
                write_scope: direction
                    .write_scope
                    .into_iter()
                    .map(|entry| entry.trim().to_owned())
                    .filter(|entry| !entry.is_empty())
                    .collect(),
                verify_commands: direction
                    .verify_commands
                    .into_iter()
                    .map(|entry| entry.trim().to_owned())
                    .filter(|entry| !entry.is_empty())
                    .collect(),
            })
            .collect();
        for (index, direction) in directions.iter().enumerate() {
            if direction.direction.is_empty() || direction.goal.is_empty() {
                return Ok(Outcome::rejected_with(
                    thread_id,
                    ErrorCode::ValidationFailed,
                    format!(
                        "plan direction #{} requires a non-empty `direction` and `goal`",
                        index + 1
                    ),
                ));
            }
        }
        let plan_content = content.map(str::trim).filter(|content| !content.is_empty());
        let explicit_artifact_id = artifact_id.map(str::trim).filter(|id| !id.is_empty());
        if plan_content.is_none() && explicit_artifact_id.is_none() && directions.is_empty() {
            return Ok(Outcome::rejected_with(
                thread_id,
                ErrorCode::ValidationFailed,
                "plan submission requires plan content, an artifact_id, or at least one direction",
            ));
        }
        let file_content: Option<String> = plan_content
            .map(str::to_owned)
            .or_else(|| (!directions.is_empty()).then(|| plan_directions_markdown(&directions)));
        let plan_scope_conflicts = plan_direction_scope_conflicts(&directions);
        let requested_path = path
            .map(str::trim)
            .filter(|path| !path.is_empty())
            .map(str::to_owned);
        let requested_title = title
            .map(str::trim)
            .filter(|title| !title.is_empty())
            .map(str::to_owned);
        let default_title = plan_content
            .and_then(|content| {
                content
                    .lines()
                    .map(str::trim)
                    .find(|line| !line.is_empty())
                    .map(|line| truncate_message_text(line, 80))
            })
            .filter(|title| !title.is_empty())
            .or_else(|| {
                directions
                    .first()
                    .map(|direction| truncate_message_text(&direction.direction, 80))
            })
            .unwrap_or_else(|| "Implementation Plan".to_owned());
        let artifact = if let Some(artifact_id) = explicit_artifact_id {
            let sql = format!(
                "SELECT {} FROM proj_thread_artifacts WHERE artifact_id = ? AND thread_id = ?",
                crate::storage::artifacts::THREAD_ARTIFACT_COLUMNS
            );
            let row = sqlx::query(AssertSqlSafe(sql))
                .bind(artifact_id)
                .bind(thread_id)
                .fetch_optional(&mut **transaction)
                .await?;
            let Some(row) = row else {
                return Ok(Outcome::rejected_with(
                    thread_id,
                    ErrorCode::NotFound,
                    format!("thread artifact `{artifact_id}` not found"),
                ));
            };
            let existing = crate::storage::artifacts::thread_artifact_from_row(&row)?;
            let resolved_title = requested_title.unwrap_or_else(|| existing.title.clone());
            let (absolute, resolved_path) = match resolve_plan_write_target_in_tx(
                transaction,
                &thread,
                self.storage.data_dir(),
                &run.playbook_run_id,
                requested_path.as_deref(),
                Some(&existing.path),
            )
            .await?
            {
                Ok(resolved) => resolved,
                Err(outcome) => return Ok(outcome),
            };
            if let Some(content) = file_content.as_deref()
                && let Err(error) = write_plan_file(&absolute, content)
            {
                return Ok(Outcome::rejected_with(
                    thread_id,
                    ErrorCode::Internal,
                    format!("failed to write plan file `{resolved_path}`: {error}"),
                ));
            }
            crate::storage::artifacts::upsert_thread_artifact_on(
                transaction,
                thread_id,
                &crate::storage::ThreadArtifactUpsert {
                    artifact_id: Some(artifact_id),
                    path: &resolved_path,
                    title: &resolved_title,
                    kind: ThreadArtifactKind::Plan,
                    source: ThreadArtifactSource::MainSession,
                    source_worker_id: existing.source_worker_id.as_deref(),
                    pinned: true,
                },
                now,
            )
            .await?
        } else {
            let existing_plan = match existing_plan_artifact_id.as_deref() {
                Some(existing_id) => {
                    let sql = format!(
                        "SELECT {} FROM proj_thread_artifacts WHERE artifact_id = ? AND thread_id = ?",
                        crate::storage::artifacts::THREAD_ARTIFACT_COLUMNS
                    );
                    let row = sqlx::query(AssertSqlSafe(sql))
                        .bind(existing_id)
                        .bind(thread_id)
                        .fetch_optional(&mut **transaction)
                        .await?;
                    row.as_ref()
                        .map(crate::storage::artifacts::thread_artifact_from_row)
                        .transpose()?
                }
                None => None,
            };
            let (absolute, normalized_path) = match resolve_plan_write_target_in_tx(
                transaction,
                &thread,
                self.storage.data_dir(),
                &run.playbook_run_id,
                requested_path.as_deref(),
                existing_plan
                    .as_ref()
                    .map(|artifact| artifact.path.as_str()),
            )
            .await?
            {
                Ok(resolved) => resolved,
                Err(outcome) => return Ok(outcome),
            };
            if let Some(content) = file_content.as_deref()
                && let Err(error) = write_plan_file(&absolute, content)
            {
                return Ok(Outcome::rejected_with(
                    thread_id,
                    ErrorCode::Internal,
                    format!("failed to write plan file `{normalized_path}`: {error}"),
                ));
            }
            let title = requested_title
                .or_else(|| {
                    existing_plan
                        .as_ref()
                        .map(|artifact| artifact.title.clone())
                })
                .unwrap_or(default_title);
            crate::storage::artifacts::upsert_thread_artifact_on(
                transaction,
                thread_id,
                &crate::storage::ThreadArtifactUpsert {
                    artifact_id: existing_plan_artifact_id.as_deref(),
                    path: &normalized_path,
                    title: &title,
                    kind: ThreadArtifactKind::Plan,
                    source: ThreadArtifactSource::MainSession,
                    source_worker_id: None,
                    pinned: true,
                },
                now,
            )
            .await?
        };
        for (index, stage) in run.stages.iter_mut().enumerate() {
            if index < plan_index
                && !matches!(
                    stage.status,
                    AgentTeamPlaybookStageStatus::Completed | AgentTeamPlaybookStageStatus::Skipped
                )
            {
                stage.status = AgentTeamPlaybookStageStatus::Completed;
                stage.completed_at = Some(now);
            }
        }
        if let Some(stage) = run.stages.get_mut(plan_index) {
            stage.status = AgentTeamPlaybookStageStatus::WaitingGate;
            stage.plan_artifact_id = Some(artifact.artifact_id.clone());
            stage.plan_directions = directions.clone();
            stage.plan_scope_conflicts = plan_scope_conflicts.clone();
            if stage.started_at.is_none() {
                stage.started_at = Some(now);
            }
            stage.completed_at = None;
        }
        run.current_stage_index = u32::try_from(plan_index).unwrap_or(u32::MAX);
        run.status = AgentTeamPlaybookRunStatus::WaitingGate;
        run.completed_at = None;
        run.updated_at = now;
        save_playbook_run_in_tx(transaction, &run).await?;
        let mut outcome = Outcome::accepted(thread_id);
        outcome.events.push((
            "thread_artifact_updated",
            ServerEvent::ThreadArtifactUpdated {
                artifact: artifact.clone(),
            },
        ));
        outcome.events.push((
            "agent_team_playbook_run_updated",
            ServerEvent::AgentTeamPlaybookRunUpdated { run: run.clone() },
        ));
        outcome.data = json!({
            "run": run,
            "artifact": artifact,
            "plan_scope_conflicts": plan_scope_conflicts,
        });
        Ok(outcome)
    }

    /// Pause an orchestrator-delivery run when an automatic delivery merge is rejected.
    ///
    /// Returns an empty progression unless the run is a running orchestrator-delivery run at an
    /// active deliver stage. The deliver stage stays active while the run pauses and the Leader is
    /// woken to resolve the Git precondition before retrying; a rejected merge never claims the
    /// worktree was merged.
    pub(super) async fn pause_playbook_after_deliver_merge_failure_in_tx(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        worker: &AgentTeamWorkerSummary,
        error_code: ErrorCode,
        error_message: &str,
        now: i64,
    ) -> Result<PlaybookProgression, CoreError> {
        let mut progression = PlaybookProgression::default();
        let Some(playbook_run_id) = worker.playbook_run_id.as_deref() else {
            return Ok(progression);
        };
        let Some(mut run) = load_playbook_run_in_tx(transaction, playbook_run_id).await? else {
            return Ok(progression);
        };
        if !is_orchestrator_delivery(&run.playbook_id)
            || !matches!(
                run.status,
                AgentTeamPlaybookRunStatus::Running | AgentTeamPlaybookRunStatus::Paused
            )
        {
            return Ok(progression);
        }
        let Some(deliver_index) = stage_index_by_id(&run, ORCH_STAGE_DELIVER) else {
            return Ok(progression);
        };
        let deliver_active = run.current_stage_index as usize == deliver_index
            && run
                .stages
                .get(deliver_index)
                .is_some_and(|stage| stage.status == AgentTeamPlaybookStageStatus::Active);
        if !deliver_active {
            return Ok(progression);
        }
        let previous_updated_at = run.updated_at;
        let updated_worker =
            super::agent_team::load_agent_team_worker_in_tx(transaction, &worker.worker_id)
                .await?
                .unwrap_or_else(|| worker.clone());
        let mut target_branch: Option<String> = None;
        if let Some(thread) = load_thread(transaction, &run.thread_id).await?
            && let Some(workspace) = load_workspace(transaction, &thread.workspace_id).await?
        {
            let branch = workspace.branch_name.trim();
            if !branch.is_empty() {
                target_branch = Some(branch.to_owned());
            }
        }
        if target_branch.is_none()
            && let Some(workspace) =
                load_workspace(transaction, &updated_worker.workspace_id).await?
        {
            let branch = workspace.branch_name.trim();
            if !branch.is_empty() {
                target_branch = Some(branch.to_owned());
            }
        }
        let target_branch = target_branch.unwrap_or_else(|| "unknown".to_owned());
        let error_message = truncate_message_text(error_message, 500);
        run.status = AgentTeamPlaybookRunStatus::Paused;
        run.updated_at = now;
        let details = format!(
            "Automatic merge failed: error_code={} error_message={}\ntarget_branch={target_branch}\n{}",
            error_code.as_str(),
            error_message,
            worker_brief(&updated_worker),
        );
        let instruction = if error_code == ErrorCode::DirtyWorktree {
            "The main/target worktree is dirty or has a Git operation in progress, so the automatic merge did not merge anything. Report this failure to the user and instruct the user to commit, stash or clean the uncommitted changes and resolve any in-progress Git operation, then retry delivery/merge by retrying the pending merge with `agent_team_merge_worktree`; a successful merge resumes the deliver stage automatically. Do not advance or skip the deliver stage while the run is paused. Never claim the work was merged."
        } else {
            "The automatic merge was rejected before merging anything. Report the exact failure code and message to the user, resolve the Git precondition (for example a missing branch, branch mismatch, or inactive workspace), then retry delivery/merge by retrying the pending merge with `agent_team_merge_worktree`; a successful merge resumes the deliver stage automatically. Do not advance or skip the deliver stage while the run is paused. Never claim the work was merged."
        };
        self.wake_orchestrator_paused_in_tx(
            transaction,
            &run,
            OrchestratorPauseWake {
                stage_id: ORCH_STAGE_DELIVER,
                status_line: &format!(
                    "Playbook run `{}` paused because the automatic merge for worker `{}` failed with `{}`: {}",
                    run.playbook_run_id,
                    updated_worker.worker_id,
                    error_code.as_str(),
                    error_message
                ),
                details: &details,
                instruction,
                wake_key: &format!(
                    "agent-team-playbook-deliver-merge-failed:{}:{}:{}:{}",
                    run.playbook_run_id,
                    updated_worker.worker_id,
                    error_code.as_str(),
                    previous_updated_at
                ),
                wake_of_turn_id: None,
                now,
            },
            &mut progression,
        )
        .await?;
        persist_playbook_run_and_event_in_tx(transaction, &run, &mut progression).await?;
        Ok(progression)
    }

    /// Pause an orchestrator-delivery run after a merge rejection outside a caller transaction.
    ///
    /// Opens its own write transaction, loads the worker and only commits finalize events and
    /// progression actions when the pause produced a progression.
    pub(super) async fn pause_playbook_after_deliver_merge_failure(
        &self,
        worker_id: &str,
        error_code: ErrorCode,
        error_message: &str,
    ) -> Result<(), CoreError> {
        let now = crate::now_ms();
        let mut transaction = self.storage.begin_write().await?;
        let Some(worker) =
            super::agent_team::load_agent_team_worker_in_tx(&mut transaction, worker_id).await?
        else {
            transaction.rollback().await?;
            return Ok(());
        };
        let progression = self
            .pause_playbook_after_deliver_merge_failure_in_tx(
                &mut transaction,
                &worker,
                error_code,
                error_message,
                now,
            )
            .await?;
        if progression.events.is_empty() && progression.actions.is_empty() {
            transaction.rollback().await?;
            return Ok(());
        }
        self.finalize(
            transaction,
            &worker.parent_thread_id,
            &progression.events,
            None,
            now,
        )
        .await?;
        if !progression.actions.is_empty() {
            self.execute(progression.actions).await;
        }
        Ok(())
    }

    /// Advance delivery after one isolated worktree merge attempt finished.
    ///
    /// Successful merges and conflicts stay here; rejected merges flow through
    /// [`Self::pause_playbook_after_deliver_merge_failure_in_tx`] instead.
    pub(super) async fn advance_playbook_after_worktree_merge_in_tx(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        worker: &AgentTeamWorkerSummary,
        merged: bool,
        now: i64,
    ) -> Result<PlaybookProgression, CoreError> {
        let mut progression = PlaybookProgression::default();
        let Some(playbook_run_id) = worker.playbook_run_id.as_deref() else {
            return Ok(progression);
        };
        let Some(mut run) = load_playbook_run_in_tx(transaction, playbook_run_id).await? else {
            return Ok(progression);
        };
        if !is_orchestrator_delivery(&run.playbook_id)
            || !matches!(
                run.status,
                AgentTeamPlaybookRunStatus::Running | AgentTeamPlaybookRunStatus::Paused
            )
        {
            return Ok(progression);
        }
        let Some(deliver_index) = stage_index_by_id(&run, ORCH_STAGE_DELIVER) else {
            return Ok(progression);
        };
        let deliver_active = run.current_stage_index as usize == deliver_index
            && run
                .stages
                .get(deliver_index)
                .is_some_and(|stage| stage.status == AgentTeamPlaybookStageStatus::Active);
        if !deliver_active {
            return Ok(progression);
        }
        if run.status == AgentTeamPlaybookRunStatus::Paused {
            run.status = AgentTeamPlaybookRunStatus::Running;
            run.updated_at = now;
        }
        let updated_worker =
            super::agent_team::load_agent_team_worker_in_tx(transaction, &worker.worker_id)
                .await?
                .unwrap_or_else(|| worker.clone());
        if merged {
            let next = next_deliver_merge_worker_in_tx(transaction, &run).await?;
            if let Some(next_worker) = next {
                progression.actions.push(Action::AgentTeamPlaybookMerge {
                    thread_id: run.thread_id.clone(),
                    worker_id: next_worker.worker_id,
                });
                run.updated_at = now;
                persist_playbook_run_and_event_in_tx(transaction, &run, &mut progression).await?;
                return Ok(progression);
            }
            let implement_workers = match stage_index_by_id(&run, ORCH_STAGE_IMPLEMENT) {
                Some(index) => stage_worker_summaries_in_tx(transaction, &run, index).await?,
                None => Vec::new(),
            };
            let commands = implement_stage_verify_commands(&implement_workers);
            if commands.is_empty() {
                let details = deliver_summary_details(&run, &implement_workers, None);
                self.finalize_orchestrator_deliver_in_tx(
                    transaction,
                    &mut run,
                    deliver_index,
                    &details,
                    now,
                    &mut progression,
                )
                .await?;
                return Ok(progression);
            }
            progression.actions.push(Action::AgentTeamDeliverVerify {
                thread_id: run.thread_id.clone(),
                playbook_run_id: run.playbook_run_id.clone(),
            });
            run.updated_at = now;
            persist_playbook_run_and_event_in_tx(transaction, &run, &mut progression).await?;
            return Ok(progression);
        }
        let deliver_state = run.stages.get(deliver_index).cloned().unwrap_or_default();
        let target_branch = updated_worker
            .merge_conflict
            .as_ref()
            .map(|conflict| conflict.target_branch.clone())
            .unwrap_or_else(|| "the parent branch".to_owned());
        if deliver_state.rework_count < MAX_DELIVER_CONFLICT_RETRIES {
            if let Some(stage) = run.stages.get_mut(deliver_index) {
                stage.rework_count = stage.rework_count.saturating_add(1);
            }
            run.updated_at = now;
            let text = format!(
                "Merge conflict while merging your isolated worktree into target branch `{target_branch}`. Resolve the conflicts inside your worktree, stay within write_scope, re-run verify_commands, and end with VERDICT: done."
            );
            let outcome = self
                .plan_agent_team_worker_followup(
                    transaction,
                    AgentTeamWorkerFollowupParams {
                        thread_id: run.thread_id.clone(),
                        worker_id: updated_worker.worker_id.clone(),
                        text,
                    },
                    now,
                    None,
                )
                .await?;
            if outcome.status == CommandStatus::Accepted {
                progression.events.extend(outcome.events);
                progression.actions.extend(outcome.actions);
                persist_playbook_run_and_event_in_tx(transaction, &run, &mut progression).await?;
                return Ok(progression);
            }
            let failure = outcome
                .error
                .as_ref()
                .map(|error| error.message.clone())
                .unwrap_or_else(|| "rejected".to_owned());
            run.status = AgentTeamPlaybookRunStatus::Paused;
            run.updated_at = now;
            let details = format!(
                "Merge conflict into `{target_branch}` could not be auto-reworked: {failure}\n{}",
                worker_brief(&updated_worker)
            );
            self.wake_orchestrator_paused_in_tx(
                transaction,
                &run,
                OrchestratorPauseWake {
                    stage_id: ORCH_STAGE_DELIVER,
                    status_line: &format!(
                        "Playbook run `{}` paused because the conflicted implementer `{}` could not be resumed.",
                        run.playbook_run_id, updated_worker.worker_id
                    ),
                    details: &details,
                    instruction: "Report the merge conflict to the user, coordinate a manual resolution or retry, then resume or cancel the playbook run.",
                    wake_key: &format!(
                        "agent-team-playbook-deliver-conflict-failure:{}:{}:{}",
                        run.playbook_run_id,
                        updated_worker.worker_id,
                        deliver_state.rework_count
                    ),
                    wake_of_turn_id: None,
                    now,
                },
                &mut progression,
            )
            .await?;
            persist_playbook_run_and_event_in_tx(transaction, &run, &mut progression).await?;
            return Ok(progression);
        }
        run.status = AgentTeamPlaybookRunStatus::Paused;
        run.updated_at = now;
        let details = format!(
            "Conflict details: target_branch={target_branch}, rework_count={}\n{}",
            deliver_state.rework_count,
            worker_brief(&updated_worker)
        );
        self.wake_orchestrator_paused_in_tx(
            transaction,
            &run,
            OrchestratorPauseWake {
                stage_id: ORCH_STAGE_DELIVER,
                status_line: &format!(
                    "Playbook run `{}` paused because merging worker `{}` into `{target_branch}` conflicted and the conflict retry budget is exhausted.",
                    run.playbook_run_id, updated_worker.worker_id
                ),
                details: &details,
                instruction: "Report the merge conflict to the user, coordinate a manual resolution or retry, then resume or cancel the playbook run.",
                wake_key: &format!(
                    "agent-team-playbook-deliver-conflict-paused:{}:{}:{}",
                    run.playbook_run_id, updated_worker.worker_id, deliver_state.rework_count
                ),
                wake_of_turn_id: None,
                now,
            },
            &mut progression,
        )
        .await?;
        persist_playbook_run_and_event_in_tx(transaction, &run, &mut progression).await?;
        Ok(progression)
    }

    /// Advance delivery after the global verification loop ran over all merged worktrees.
    pub(super) async fn advance_playbook_after_deliver_verify_in_tx(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        thread_id: &str,
        playbook_run_id: &str,
        all_passed: bool,
        results: &[AgentTeamVerificationResult],
        now: i64,
    ) -> Result<PlaybookProgression, CoreError> {
        let mut progression = PlaybookProgression::default();
        let Some(mut run) = load_playbook_run_in_tx(transaction, playbook_run_id).await? else {
            return Ok(progression);
        };
        if run.thread_id != thread_id
            || !is_orchestrator_delivery(&run.playbook_id)
            || run.status != AgentTeamPlaybookRunStatus::Running
        {
            return Ok(progression);
        }
        let Some(deliver_index) = stage_index_by_id(&run, ORCH_STAGE_DELIVER) else {
            return Ok(progression);
        };
        let deliver_active = run.current_stage_index as usize == deliver_index
            && run
                .stages
                .get(deliver_index)
                .is_some_and(|stage| stage.status == AgentTeamPlaybookStageStatus::Active);
        if !deliver_active {
            return Ok(progression);
        }
        let implement_workers = match stage_index_by_id(&run, ORCH_STAGE_IMPLEMENT) {
            Some(index) => stage_worker_summaries_in_tx(transaction, &run, index).await?,
            None => Vec::new(),
        };
        if all_passed {
            let details = deliver_summary_details(&run, &implement_workers, Some(results));
            self.finalize_orchestrator_deliver_in_tx(
                transaction,
                &mut run,
                deliver_index,
                &details,
                now,
                &mut progression,
            )
            .await?;
            return Ok(progression);
        }
        run.status = AgentTeamPlaybookRunStatus::Paused;
        run.updated_at = now;
        let mut details = format!(
            "Global verification failed:\n{}",
            deliver_summary_details(&run, &implement_workers, Some(results))
        );
        if !results.iter().any(|result| !result.passed) {
            details.push_str("\nNo individual verification result reported a failure.");
        }
        self.wake_orchestrator_paused_in_tx(
            transaction,
            &run,
            OrchestratorPauseWake {
                stage_id: ORCH_STAGE_DELIVER,
                status_line: &format!(
                    "Playbook run `{}` paused because global verification failed after merging all worktrees.",
                    run.playbook_run_id
                ),
                details: &details,
                instruction: "Report the failed verification results to the user and use `agent_team_reply_worker` or `agent_team_spawn` to fix the failures before resuming delivery.",
                wake_key: &format!(
                    "agent-team-playbook-deliver-verify-failed:{}:{}",
                    run.playbook_run_id,
                    verification_results_fingerprint(results)
                ),
                wake_of_turn_id: None,
                now,
            },
            &mut progression,
        )
        .await?;
        persist_playbook_run_and_event_in_tx(transaction, &run, &mut progression).await?;
        Ok(progression)
    }
}
