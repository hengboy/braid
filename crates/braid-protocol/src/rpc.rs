//! JSON-RPC 2.0 frames, command envelopes and subscription results.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use ts_rs::TS;

use crate::agent_team::{
    AgentTeamPermissionPolicy, AgentTeamPolicy, AgentTeamRoleProfile, AgentTeamRoleScopeKind,
    AgentTeamRoleUpsertInput, AgentTeamRunItem, AgentTeamRunSummary, AgentTeamTaskPacket,
    AgentTeamTriggerSource,
};
use crate::browser::BrowserApproval;
use crate::domain::{
    ActionApproval, ActionApprovalOutcome, Activity, Approval, ApprovalDecision,
    BackgroundTaskSummary, DeliveryIntent, DispatchMode, InteractionMode, MergeConflict,
    PermissionMode, Project, RestoreMode, ReviewNoteSide, ReviewNoteStatus, ServerEvent,
    SubagentItem, SubagentRun, SubagentSummary, Thread, ToolCallProgress, Turn, TurnItem,
    UserMessage, WorkspaceMode,
};
use crate::host::{HostDescriptor, ProviderSummary};
use crate::http::{AttachmentInfo, ErrorBody};

fn default_jsonrpc() -> String {
    "2.0".to_owned()
}

/// A JSON-RPC request identifier, which may be numeric or string-valued.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, TS)]
#[serde(untagged)]
#[ts(export_to = "../../packages/protocol-ts/src/rpc.d.ts")]
pub enum RpcId {
    Number(i64),
    String(String),
}

impl Default for RpcId {
    fn default() -> Self {
        Self::Number(0)
    }
}

/// A JSON-RPC 2.0 request frame.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/rpc.d.ts")]
pub struct RpcRequest {
    #[serde(default = "default_jsonrpc")]
    pub jsonrpc: String,
    pub id: RpcId,
    pub method: String,
    #[ts(type = "unknown")]
    pub params: Value,
}

/// A JSON-RPC 2.0 success frame.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/rpc.d.ts")]
pub struct RpcSuccess {
    #[serde(default = "default_jsonrpc")]
    pub jsonrpc: String,
    pub id: RpcId,
    #[ts(type = "unknown")]
    pub result: Value,
}

/// The structured error object carried by a JSON-RPC error frame.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/rpc.d.ts")]
pub struct RpcErrorObject {
    pub code: i64,
    pub message: String,
    #[ts(type = "unknown")]
    pub data: Option<Value>,
}

/// A JSON-RPC 2.0 error frame.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/rpc.d.ts")]
pub struct RpcErrorResponse {
    #[serde(default = "default_jsonrpc")]
    pub jsonrpc: String,
    pub id: RpcId,
    pub error: RpcErrorObject,
}

/// Parameters for the `session.hello` handshake.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/rpc.d.ts")]
pub struct HelloParams {
    pub client_name: String,
    pub protocol_version: u32,
    pub min_compatible_protocol: u32,
}

/// Result of a successful `session.hello` handshake.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/rpc.d.ts")]
pub struct HelloResult {
    pub host: HostDescriptor,
    pub session_id: String,
}

/// Parameters for creating a thread inside a project.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/rpc.d.ts")]
pub struct ThreadCreateParams {
    pub project_id: String,
    pub title: String,
    pub provider: String,
    pub model: String,
    pub reasoning_effort: Option<String>,
    pub permission_mode: PermissionMode,
    pub interaction_mode: InteractionMode,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub workspace_mode: Option<WorkspaceMode>,
    /// Starting local branch for a new isolated worktree; rejected when no worktree is created.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub worktree_base_branch: Option<String>,
}

/// Parameters for subscribing to a thread from a committed sequence number.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/rpc.d.ts")]
pub struct ThreadSubscribeParams {
    pub thread_id: String,
    pub last_seq: i64,
    /// Maximum number of newest turns requested in the snapshot.
    ///
    /// `None` keeps the legacy full-history answer; a supplied value is clamped by the host to its
    /// supported window. The current active turn is always included regardless of the window.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub limit: Option<u32>,
}

/// Parameters for submitting a user message with an explicit dispatch decision.
///
/// The optional provider, model and reasoning overrides apply to the Turn this
/// message starts or steers; when omitted the thread's own selection is used.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/rpc.d.ts")]
pub struct MessageSubmitParams {
    pub thread_id: String,
    pub message: UserMessage,
    pub dispatch_mode: DispatchMode,
    pub delivery_intent: DeliveryIntent,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub reasoning_effort: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub permission_mode: Option<PermissionMode>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub interaction_mode: Option<InteractionMode>,
}

/// All client-to-host commands accepted over `/ws/rpc`.
///
/// A `method` introduced by a newer client degrades to the `Unknown` fallback, while a known
/// method with a malformed payload is still rejected.
#[derive(Serialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(tag = "method", rename_all = "snake_case")]
#[ts(export_to = "../../packages/protocol-ts/src/rpc.d.ts")]
pub enum Command {
    SessionHello(HelloParams),
    ThreadCreate(ThreadCreateParams),
    ThreadSubscribe(ThreadSubscribeParams),
    MessageSubmit(MessageSubmitParams),
    TurnCancel {
        thread_id: String,
        turn_id: String,
        hold_queue: bool,
    },
    QueuedTurnCancel {
        thread_id: String,
        turn_id: String,
    },
    QueueResume {
        thread_id: String,
    },
    ApprovalRespond {
        thread_id: String,
        approval_id: String,
        decision: ApprovalDecision,
        #[serde(default)]
        #[ts(optional = nullable)]
        client_id: Option<String>,
    },
    QueuedTurnEdit {
        thread_id: String,
        turn_id: String,
        message: UserMessage,
    },
    QueuedTurnReorder {
        thread_id: String,
        ordered_turn_ids: Vec<String>,
    },
    QueuedTurnPromoteToSteer {
        thread_id: String,
        turn_id: String,
    },
    WorkspaceMerge {
        project_id: String,
        workspace_id: String,
        #[serde(default)]
        #[ts(optional = nullable)]
        merge_target_branch: Option<String>,
    },
    WorkspaceClean {
        project_id: String,
        workspace_id: String,
        force: bool,
    },
    WorkspaceFinish {
        project_id: String,
        workspace_id: String,
    },
    WorkspaceCommit {
        project_id: String,
        workspace_id: String,
        message: String,
    },
    WorkspacePush {
        project_id: String,
        workspace_id: String,
    },
    WorkspaceReopen {
        project_id: String,
        workspace_id: String,
    },
    WorkspaceDismissMergeConflict {
        project_id: String,
        workspace_id: String,
    },
    CheckpointRestore {
        thread_id: String,
        target_turn_id: String,
        restore_mode: RestoreMode,
        #[serde(default)]
        #[ts(optional = nullable)]
        checkpoint_id: Option<String>,
        confirm_skipped_files: bool,
    },
    CheckpointUndoRestore {
        thread_id: String,
    },
    QuickActionRun {
        project_id: String,
        workspace_id: String,
        #[serde(default)]
        #[ts(optional = nullable)]
        thread_id: Option<String>,
        action_id: String,
    },
    ActionApprovalRespond {
        approval_id: String,
        outcome: ActionApprovalOutcome,
    },
    GlobalSubscribe,
    SessionPing,
    ThreadRename {
        thread_id: String,
        title: String,
    },
    ThreadArchive {
        thread_id: String,
    },
    ThreadUnarchive {
        thread_id: String,
    },
    ThreadPin {
        thread_id: String,
    },
    ThreadUnpin {
        thread_id: String,
    },
    /// Fork the completed conversation of an idle shared-main thread into a new thread.
    ThreadFork {
        thread_id: String,
    },
    /// Move an unstarted thread into a fresh isolated worktree.
    ThreadIsolate {
        thread_id: String,
    },
    ThreadDelete {
        thread_id: String,
    },
    /// Delete an archived thread only when it is still archived (and optionally past a cutoff).
    ThreadCleanup {
        thread_id: String,
        #[serde(default)]
        #[ts(optional = nullable)]
        archived_before: Option<i64>,
    },
    ProjectDelete {
        project_id: String,
    },
    /// Read one subagent run with only the items after `after_sequence`, when supplied.
    SubagentHistory {
        thread_id: String,
        subagent_id: String,
        #[serde(default)]
        #[ts(optional = nullable)]
        after_sequence: Option<i64>,
    },
    /// Send operator text to a live provider-native subagent, answering with its updated run.
    SubagentSteer {
        thread_id: String,
        subagent_id: String,
        text: String,
    },
    /// Cancel a live provider-native subagent, answering with its updated run.
    SubagentCancel {
        thread_id: String,
        subagent_id: String,
    },
    /// Cancel one running background task without affecting its turn or other tasks.
    BackgroundTaskCancel {
        thread_id: String,
        task_id: String,
    },
    /// Create one host-persisted, line-anchored diff review note.
    ReviewNoteCreate {
        workspace_id: String,
        path: String,
        side: ReviewNoteSide,
        start_line: i64,
        end_line: i64,
        snippet: String,
        body: String,
    },
    /// Update one review note's body, status or anchor.
    ReviewNoteUpdate {
        note_id: String,
        #[serde(default)]
        #[ts(optional = nullable)]
        body: Option<String>,
        #[serde(default)]
        #[ts(optional = nullable)]
        status: Option<ReviewNoteStatus>,
        #[serde(default)]
        #[ts(optional = nullable)]
        start_line: Option<i64>,
        #[serde(default)]
        #[ts(optional = nullable)]
        end_line: Option<i64>,
        #[serde(default)]
        #[ts(optional = nullable)]
        snippet: Option<String>,
    },
    /// Delete one review note.
    ReviewNoteDelete {
        note_id: String,
    },
    /// Skip the persisted worktree setup gate and release queued first turns.
    WorkspaceSetupSkip {
        project_id: String,
        workspace_id: String,
    },
    /// Retry the worktree setup actions of a workspace whose setup gate is holding.
    WorkspaceSetupRetry {
        project_id: String,
        workspace_id: String,
    },
    /// List effective Agent Team role profiles for optional project/thread scopes.
    AgentTeamRoleList(AgentTeamRoleListParams),
    /// Create or update one Agent Team role profile override at a given scope.
    AgentTeamRoleUpsert(AgentTeamRoleUpsertParams),
    /// Reset Agent Team role profile overrides at a scope.
    AgentTeamRoleReset(AgentTeamRoleResetParams),
    /// Delete one custom Agent Team role profile at a scope.
    AgentTeamRoleDelete(AgentTeamRoleDeleteParams),
    /// Preview the composed system prompt and immutable host guardrails for a role.
    AgentTeamRolePreviewPrompt(AgentTeamRolePreviewPromptParams),
    /// Spawn one or more Agent Team child runs attached to a parent thread.
    AgentTeamRunSpawn(AgentTeamRunSpawnParams),
    /// Read paginated trace items of one Agent Team child run.
    AgentTeamRunHistory(AgentTeamRunHistoryParams),
    /// Send a steering instruction to an active Agent Team child run.
    AgentTeamRunSteer(AgentTeamRunSteerParams),
    /// Send a follow-up message to a completed Agent Team child run.
    AgentTeamRunFollowup(AgentTeamRunFollowupParams),
    /// Cancel an active or queued Agent Team child run.
    AgentTeamRunCancel(AgentTeamRunCancelParams),
    /// Retry a finished Agent Team child run, optionally overriding provider/model.
    AgentTeamRunRetry(AgentTeamRunRetryParams),
    /// Hand off the findings of an Agent Team child run back to the lead thread.
    AgentTeamRunHandoff(AgentTeamRunHandoffParams),
    /// Merge an isolated Agent Team child run worktree back into the thread checkout.
    AgentTeamWorktreeMerge(AgentTeamWorktreeMergeParams),
    /// Discard an isolated Agent Team child run worktree without merging.
    AgentTeamWorktreeDiscard(AgentTeamWorktreeDiscardParams),
    /// Update per-thread agent-team concurrency, merge and review policies.
    AgentTeamPolicyUpdate(AgentTeamPolicyUpdateParams),
    /// Forward-compatibility fallback for methods introduced by a newer client.
    #[default]
    Unknown,
}

/// Wire method names this build understands, matching [`Command`]'s `snake_case` renaming.
const KNOWN_COMMAND_METHODS: &[&str] = &[
    "session_hello",
    "thread_create",
    "thread_subscribe",
    "message_submit",
    "turn_cancel",
    "queued_turn_cancel",
    "queue_resume",
    "approval_respond",
    "queued_turn_edit",
    "queued_turn_reorder",
    "queued_turn_promote_to_steer",
    "workspace_merge",
    "workspace_clean",
    "workspace_finish",
    "workspace_commit",
    "workspace_push",
    "workspace_reopen",
    "workspace_setup_skip",
    "workspace_setup_retry",
    "review_note_create",
    "review_note_update",
    "review_note_delete",
    "checkpoint_restore",
    "checkpoint_undo_restore",
    "quick_action_run",
    "action_approval_respond",
    "global_subscribe",
    "session_ping",
    "thread_rename",
    "thread_archive",
    "thread_unarchive",
    "thread_pin",
    "thread_unpin",
    "thread_delete",
    "thread_cleanup",
    "thread_fork",
    "thread_isolate",
    "project_delete",
    "subagent_history",
    "subagent_steer",
    "subagent_cancel",
    "background_task_cancel",
    "agent_team_role_list",
    "agent_team_role_upsert",
    "agent_team_role_reset",
    "agent_team_role_delete",
    "agent_team_role_preview_prompt",
    "agent_team_run_spawn",
    "agent_team_run_history",
    "agent_team_run_steer",
    "agent_team_run_followup",
    "agent_team_run_cancel",
    "agent_team_run_retry",
    "agent_team_run_handoff",
    "agent_team_worktree_merge",
    "agent_team_worktree_discard",
    "agent_team_policy_update",
];

/// Decodable mirror of the known [`Command`] variants.
#[derive(Deserialize)]
#[serde(tag = "method", rename_all = "snake_case")]
enum KnownCommand {
    SessionHello(HelloParams),
    ThreadCreate(ThreadCreateParams),
    ThreadSubscribe(ThreadSubscribeParams),
    MessageSubmit(MessageSubmitParams),
    TurnCancel {
        thread_id: String,
        turn_id: String,
        hold_queue: bool,
    },
    QueuedTurnCancel {
        thread_id: String,
        turn_id: String,
    },
    QueueResume {
        thread_id: String,
    },
    ApprovalRespond {
        thread_id: String,
        approval_id: String,
        decision: ApprovalDecision,
        #[serde(default)]
        client_id: Option<String>,
    },
    QueuedTurnEdit {
        thread_id: String,
        turn_id: String,
        message: UserMessage,
    },
    QueuedTurnReorder {
        thread_id: String,
        ordered_turn_ids: Vec<String>,
    },
    QueuedTurnPromoteToSteer {
        thread_id: String,
        turn_id: String,
    },
    WorkspaceMerge {
        project_id: String,
        workspace_id: String,
        #[serde(default)]
        merge_target_branch: Option<String>,
    },
    WorkspaceClean {
        project_id: String,
        workspace_id: String,
        force: bool,
    },
    WorkspaceFinish {
        project_id: String,
        workspace_id: String,
    },
    WorkspaceCommit {
        project_id: String,
        workspace_id: String,
        message: String,
    },
    WorkspacePush {
        project_id: String,
        workspace_id: String,
    },
    WorkspaceReopen {
        project_id: String,
        workspace_id: String,
    },
    ReviewNoteCreate {
        workspace_id: String,
        path: String,
        side: ReviewNoteSide,
        start_line: i64,
        end_line: i64,
        snippet: String,
        body: String,
    },
    ReviewNoteUpdate {
        note_id: String,
        #[serde(default)]
        body: Option<String>,
        #[serde(default)]
        status: Option<ReviewNoteStatus>,
        #[serde(default)]
        start_line: Option<i64>,
        #[serde(default)]
        end_line: Option<i64>,
        #[serde(default)]
        snippet: Option<String>,
    },
    ReviewNoteDelete {
        note_id: String,
    },
    WorkspaceSetupSkip {
        project_id: String,
        workspace_id: String,
    },
    WorkspaceSetupRetry {
        project_id: String,
        workspace_id: String,
    },
    WorkspaceDismissMergeConflict {
        project_id: String,
        workspace_id: String,
    },
    CheckpointRestore {
        thread_id: String,
        target_turn_id: String,
        restore_mode: RestoreMode,
        #[serde(default)]
        checkpoint_id: Option<String>,
        confirm_skipped_files: bool,
    },
    CheckpointUndoRestore {
        thread_id: String,
    },
    QuickActionRun {
        project_id: String,
        workspace_id: String,
        #[serde(default)]
        thread_id: Option<String>,
        action_id: String,
    },
    ActionApprovalRespond {
        approval_id: String,
        outcome: ActionApprovalOutcome,
    },
    GlobalSubscribe,
    SessionPing,
    ThreadRename {
        thread_id: String,
        title: String,
    },
    ThreadArchive {
        thread_id: String,
    },
    ThreadUnarchive {
        thread_id: String,
    },
    ThreadPin {
        thread_id: String,
    },
    ThreadUnpin {
        thread_id: String,
    },
    /// Fork the completed conversation of an idle shared-main thread into a new thread.
    ThreadFork {
        thread_id: String,
    },
    ThreadIsolate {
        thread_id: String,
    },
    ThreadDelete {
        thread_id: String,
    },
    ThreadCleanup {
        thread_id: String,
        #[serde(default)]
        archived_before: Option<i64>,
    },
    ProjectDelete {
        project_id: String,
    },
    SubagentHistory {
        thread_id: String,
        subagent_id: String,
        #[serde(default)]
        after_sequence: Option<i64>,
    },
    SubagentSteer {
        thread_id: String,
        subagent_id: String,
        text: String,
    },
    SubagentCancel {
        thread_id: String,
        subagent_id: String,
    },
    BackgroundTaskCancel {
        thread_id: String,
        task_id: String,
    },
    AgentTeamRoleList(AgentTeamRoleListParams),
    AgentTeamRoleUpsert(AgentTeamRoleUpsertParams),
    AgentTeamRoleReset(AgentTeamRoleResetParams),
    AgentTeamRoleDelete(AgentTeamRoleDeleteParams),
    AgentTeamRolePreviewPrompt(AgentTeamRolePreviewPromptParams),
    AgentTeamRunSpawn(AgentTeamRunSpawnParams),
    AgentTeamRunHistory(AgentTeamRunHistoryParams),
    AgentTeamRunSteer(AgentTeamRunSteerParams),
    AgentTeamRunFollowup(AgentTeamRunFollowupParams),
    AgentTeamRunCancel(AgentTeamRunCancelParams),
    AgentTeamRunRetry(AgentTeamRunRetryParams),
    AgentTeamRunHandoff(AgentTeamRunHandoffParams),
    AgentTeamWorktreeMerge(AgentTeamWorktreeMergeParams),
    AgentTeamWorktreeDiscard(AgentTeamWorktreeDiscardParams),
    AgentTeamPolicyUpdate(AgentTeamPolicyUpdateParams),
}

impl From<KnownCommand> for Command {
    fn from(command: KnownCommand) -> Self {
        match command {
            KnownCommand::SessionHello(params) => Self::SessionHello(params),
            KnownCommand::ThreadCreate(params) => Self::ThreadCreate(params),
            KnownCommand::ThreadSubscribe(params) => Self::ThreadSubscribe(params),
            KnownCommand::MessageSubmit(params) => Self::MessageSubmit(params),
            KnownCommand::TurnCancel {
                thread_id,
                turn_id,
                hold_queue,
            } => Self::TurnCancel {
                thread_id,
                turn_id,
                hold_queue,
            },
            KnownCommand::QueuedTurnCancel { thread_id, turn_id } => {
                Self::QueuedTurnCancel { thread_id, turn_id }
            }
            KnownCommand::QueueResume { thread_id } => Self::QueueResume { thread_id },
            KnownCommand::ApprovalRespond {
                thread_id,
                approval_id,
                decision,
                client_id,
            } => Self::ApprovalRespond {
                thread_id,
                approval_id,
                decision,
                client_id,
            },
            KnownCommand::QueuedTurnEdit {
                thread_id,
                turn_id,
                message,
            } => Self::QueuedTurnEdit {
                thread_id,
                turn_id,
                message,
            },
            KnownCommand::QueuedTurnReorder {
                thread_id,
                ordered_turn_ids,
            } => Self::QueuedTurnReorder {
                thread_id,
                ordered_turn_ids,
            },
            KnownCommand::QueuedTurnPromoteToSteer { thread_id, turn_id } => {
                Self::QueuedTurnPromoteToSteer { thread_id, turn_id }
            }
            KnownCommand::WorkspaceMerge {
                project_id,
                workspace_id,
                merge_target_branch,
            } => Self::WorkspaceMerge {
                project_id,
                workspace_id,
                merge_target_branch,
            },
            KnownCommand::WorkspaceClean {
                project_id,
                workspace_id,
                force,
            } => Self::WorkspaceClean {
                project_id,
                workspace_id,
                force,
            },
            KnownCommand::WorkspaceFinish {
                project_id,
                workspace_id,
            } => Self::WorkspaceFinish {
                project_id,
                workspace_id,
            },
            KnownCommand::WorkspaceCommit {
                project_id,
                workspace_id,
                message,
            } => Self::WorkspaceCommit {
                project_id,
                workspace_id,
                message,
            },
            KnownCommand::WorkspacePush {
                project_id,
                workspace_id,
            } => Self::WorkspacePush {
                project_id,
                workspace_id,
            },
            KnownCommand::WorkspaceReopen {
                project_id,
                workspace_id,
            } => Self::WorkspaceReopen {
                project_id,
                workspace_id,
            },
            KnownCommand::ReviewNoteCreate {
                workspace_id,
                path,
                side,
                start_line,
                end_line,
                snippet,
                body,
            } => Self::ReviewNoteCreate {
                workspace_id,
                path,
                side,
                start_line,
                end_line,
                snippet,
                body,
            },
            KnownCommand::ReviewNoteUpdate {
                note_id,
                body,
                status,
                start_line,
                end_line,
                snippet,
            } => Self::ReviewNoteUpdate {
                note_id,
                body,
                status,
                start_line,
                end_line,
                snippet,
            },
            KnownCommand::ReviewNoteDelete { note_id } => Self::ReviewNoteDelete { note_id },
            KnownCommand::WorkspaceSetupSkip {
                project_id,
                workspace_id,
            } => Self::WorkspaceSetupSkip {
                project_id,
                workspace_id,
            },
            KnownCommand::WorkspaceSetupRetry {
                project_id,
                workspace_id,
            } => Self::WorkspaceSetupRetry {
                project_id,
                workspace_id,
            },
            KnownCommand::WorkspaceDismissMergeConflict {
                project_id,
                workspace_id,
            } => Self::WorkspaceDismissMergeConflict {
                project_id,
                workspace_id,
            },
            KnownCommand::CheckpointRestore {
                thread_id,
                target_turn_id,
                restore_mode,
                checkpoint_id,
                confirm_skipped_files,
            } => Self::CheckpointRestore {
                thread_id,
                target_turn_id,
                restore_mode,
                checkpoint_id,
                confirm_skipped_files,
            },
            KnownCommand::CheckpointUndoRestore { thread_id } => {
                Self::CheckpointUndoRestore { thread_id }
            }
            KnownCommand::QuickActionRun {
                project_id,
                workspace_id,
                thread_id,
                action_id,
            } => Self::QuickActionRun {
                project_id,
                workspace_id,
                thread_id,
                action_id,
            },
            KnownCommand::ActionApprovalRespond {
                approval_id,
                outcome,
            } => Self::ActionApprovalRespond {
                approval_id,
                outcome,
            },
            KnownCommand::GlobalSubscribe => Self::GlobalSubscribe,
            KnownCommand::SessionPing => Self::SessionPing,
            KnownCommand::ThreadRename { thread_id, title } => {
                Self::ThreadRename { thread_id, title }
            }
            KnownCommand::ThreadArchive { thread_id } => Self::ThreadArchive { thread_id },
            KnownCommand::ThreadUnarchive { thread_id } => Self::ThreadUnarchive { thread_id },
            KnownCommand::ThreadPin { thread_id } => Self::ThreadPin { thread_id },
            KnownCommand::ThreadUnpin { thread_id } => Self::ThreadUnpin { thread_id },
            KnownCommand::ThreadFork { thread_id } => Self::ThreadFork { thread_id },
            KnownCommand::ThreadIsolate { thread_id } => Self::ThreadIsolate { thread_id },
            KnownCommand::ThreadDelete { thread_id } => Self::ThreadDelete { thread_id },
            KnownCommand::ThreadCleanup {
                thread_id,
                archived_before,
            } => Self::ThreadCleanup {
                thread_id,
                archived_before,
            },
            KnownCommand::ProjectDelete { project_id } => Self::ProjectDelete { project_id },
            KnownCommand::SubagentHistory {
                thread_id,
                subagent_id,
                after_sequence,
            } => Self::SubagentHistory {
                thread_id,
                subagent_id,
                after_sequence,
            },
            KnownCommand::SubagentSteer {
                thread_id,
                subagent_id,
                text,
            } => Self::SubagentSteer {
                thread_id,
                subagent_id,
                text,
            },
            KnownCommand::SubagentCancel {
                thread_id,
                subagent_id,
            } => Self::SubagentCancel {
                thread_id,
                subagent_id,
            },
            KnownCommand::BackgroundTaskCancel { thread_id, task_id } => {
                Self::BackgroundTaskCancel { thread_id, task_id }
            }
            KnownCommand::AgentTeamRoleList(params) => Self::AgentTeamRoleList(params),
            KnownCommand::AgentTeamRoleUpsert(params) => Self::AgentTeamRoleUpsert(params),
            KnownCommand::AgentTeamRoleReset(params) => Self::AgentTeamRoleReset(params),
            KnownCommand::AgentTeamRoleDelete(params) => Self::AgentTeamRoleDelete(params),
            KnownCommand::AgentTeamRolePreviewPrompt(params) => {
                Self::AgentTeamRolePreviewPrompt(params)
            }
            KnownCommand::AgentTeamRunSpawn(params) => Self::AgentTeamRunSpawn(params),
            KnownCommand::AgentTeamRunHistory(params) => Self::AgentTeamRunHistory(params),
            KnownCommand::AgentTeamRunSteer(params) => Self::AgentTeamRunSteer(params),
            KnownCommand::AgentTeamRunFollowup(params) => Self::AgentTeamRunFollowup(params),
            KnownCommand::AgentTeamRunCancel(params) => Self::AgentTeamRunCancel(params),
            KnownCommand::AgentTeamRunRetry(params) => Self::AgentTeamRunRetry(params),
            KnownCommand::AgentTeamRunHandoff(params) => Self::AgentTeamRunHandoff(params),
            KnownCommand::AgentTeamWorktreeMerge(params) => Self::AgentTeamWorktreeMerge(params),
            KnownCommand::AgentTeamWorktreeDiscard(params) => {
                Self::AgentTeamWorktreeDiscard(params)
            }
            KnownCommand::AgentTeamPolicyUpdate(params) => Self::AgentTeamPolicyUpdate(params),
        }
    }
}

impl<'de> Deserialize<'de> for Command {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let value = Value::deserialize(deserializer)?;
        if value
            .get("method")
            .and_then(Value::as_str)
            .is_some_and(|method| !KNOWN_COMMAND_METHODS.contains(&method))
        {
            return Ok(Self::Unknown);
        }
        serde_json::from_value::<KnownCommand>(value)
            .map(Into::into)
            .map_err(serde::de::Error::custom)
    }
}

/// A command tagged with its idempotency key.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/rpc.d.ts")]
pub struct CommandEnvelope {
    pub command_id: String,
    #[serde(flatten)]
    pub command: Command,
}

/// Whether a command was accepted, rejected or already applied.
///
/// A status introduced by a newer host degrades to the `Unknown` fallback.
#[derive(Serialize, Clone, Copy, Debug, PartialEq, Eq, Hash, Default, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export_to = "../../packages/protocol-ts/src/rpc.d.ts")]
pub enum CommandStatus {
    Accepted,
    Rejected,
    AlreadyAccepted,
    /// Forward-compatibility fallback for statuses introduced by a newer host.
    #[default]
    Unknown,
}

impl CommandStatus {
    /// Wire text this build recognizes, excluding the `Unknown` fallback.
    const KNOWN: &'static [(&'static str, Self)] = &[
        ("accepted", Self::Accepted),
        ("rejected", Self::Rejected),
        ("already_accepted", Self::AlreadyAccepted),
    ];
}

impl<'de> Deserialize<'de> for CommandStatus {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let raw = <std::string::String as Deserialize>::deserialize(deserializer)?;
        Ok(Self::KNOWN
            .iter()
            .find_map(|(text, status)| (*text == raw).then_some(*status))
            .unwrap_or(Self::Unknown))
    }
}

/// The reply to a command envelope.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/rpc.d.ts")]
pub struct CommandResponse {
    pub command_id: String,
    pub status: CommandStatus,
    #[ts(type = "unknown")]
    pub data: Value,
    pub error: Option<ErrorBody>,
}

/// A committed, ordered server event for a stream.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/rpc.d.ts")]
pub struct EventEnvelope {
    pub seq: i64,
    pub stream_id: String,
    pub event: ServerEvent,
    /// Stable identifier of the derived hook or attention event carried by this frame, when any.
    ///
    /// Clients deduplicate remote and browser notifications by `host_id:hook_event_id`.
    /// Existing frame constructors leave it `None` until derived events populate it.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub hook_event_id: Option<String>,
}

/// The active-turn hot buffer snapshot returned when subscribing mid-stream.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/rpc.d.ts")]
pub struct TurnHotSnapshot {
    pub turn_id: String,
    pub delta_seq: u64,
    #[serde(default)]
    pub base_seq: i64,
    /// Host receipt time of this turn's first observable model output, when one arrived.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub first_token_at: Option<i64>,
    pub text: String,
    pub reasoning: String,
    pub active_tools: Vec<ToolCallProgress>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub items: Option<Vec<TurnItem>>,
    pub approx_bytes: u64,
    pub overflow_blob_sha256: Option<String>,
    pub overflow_truncated: bool,
}

/// The atomic snapshot backing Subscribe-Before-Snapshot recovery.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/rpc.d.ts")]
pub struct ThreadSubscribeResult {
    pub thread: Thread,
    pub turns: Vec<Turn>,
    pub queued_turns: Vec<Turn>,
    pub approvals: Vec<Approval>,
    pub committed_seq: i64,
    pub hot: Option<TurnHotSnapshot>,
    #[serde(default)]
    pub action_approvals: Vec<ActionApproval>,
    #[serde(default)]
    pub attachments: Vec<AttachmentInfo>,
    #[serde(default)]
    pub subagents: Vec<SubagentSummary>,
    /// Persisted timeline cards of the thread, ordered by their stream sequence.
    ///
    /// Activities are returned in full regardless of the turn window: boundary cards are permanent
    /// and cannot be rebuilt from the paged turns.
    #[serde(default)]
    pub activities: Vec<Activity>,
    /// Persisted background tasks of the thread, ordered by most recent activity first.
    #[serde(default)]
    pub background_tasks: Vec<BackgroundTaskSummary>,
    /// Whether the replayed event window was cut on its oldest end by the transport's bound.
    #[serde(default)]
    pub replay_truncated: bool,
    /// Whether `turns` is only the newest requested window of the thread.
    #[serde(default)]
    pub turns_truncated: bool,
    /// Ordinal of the oldest turn included in `turns`, when the thread has turns.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub oldest_turn_ordinal: Option<i64>,
    /// Agent Team child runs attached to the thread.
    #[serde(default)]
    pub agent_team_runs: Vec<AgentTeamRunSummary>,
    /// Persisted Agent Team policy for the thread, when configured.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub agent_team_policy: Option<AgentTeamPolicy>,
}

/// The authoritative run and the ordered items of one subagent.
///
/// `items` carries only the items a client is missing when the command supplied
/// `after_sequence`; the run summary stays complete so the client keeps the monotonic cursor.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/rpc.d.ts")]
pub struct SubagentHistoryResult {
    pub run: SubagentRun,
    pub items: Vec<SubagentItem>,
}

/// The host-wide snapshot returned by `global_subscribe`.
///
/// It mirrors the pending approval, pending Quick Action approval and authentication summaries the
/// host later streams on its global subscription.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/rpc.d.ts")]
pub struct GlobalSubscribeResult {
    pub pending_approvals: Vec<Approval>,
    pub pending_action_approvals: Vec<ActionApproval>,
    pub auth_required_threads: Vec<String>,
    /// Pending browser approval requests across every browser session.
    #[serde(default)]
    pub pending_browser_approvals: Vec<BrowserApproval>,
}

/// The provider summaries returned by `provider_refresh`.
///
/// The host answers with the catalog its registry currently serves, either cached or freshly
/// discovered, so a client can replace the provider list without a handshake.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/rpc.d.ts")]
pub struct ProviderRefreshResult {
    pub providers: Vec<ProviderSummary>,
}

/// Whether an installed built-in provider can be updated, or why it cannot be checked.
///
/// A value introduced by a newer host degrades to `Unknown` instead of failing, because an older
/// client can still render the other providers of the same result.
#[derive(Serialize, Clone, Copy, Debug, PartialEq, Eq, Hash, Default, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export_to = "../../packages/protocol-ts/src/rpc.d.ts")]
pub enum UpdateAvailability {
    /// A newer version is published and the compiled update command is available.
    Available,
    /// The installed version is at least the published version.
    UpToDate,
    /// The installed or latest version could not be determined.
    #[default]
    Unknown,
    /// The provider has no compiled update descriptor or is not ready to update.
    Unsupported,
}

impl UpdateAvailability {
    /// Wire text this build recognizes, excluding the forward-compatibility fallback.
    const KNOWN: &'static [(&'static str, Self)] = &[
        ("available", Self::Available),
        ("up_to_date", Self::UpToDate),
        ("unsupported", Self::Unsupported),
        ("unknown", Self::Unknown),
    ];
}

impl<'de> Deserialize<'de> for UpdateAvailability {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let raw = <std::string::String as Deserialize>::deserialize(deserializer)?;
        Ok(Self::KNOWN
            .iter()
            .find_map(|(text, availability)| (*text == raw).then_some(*availability))
            .unwrap_or(Self::Unknown))
    }
}

wire_enum! {
    /// Lifecycle of one provider update job.
    #[ts(export_to = "../../packages/protocol-ts/src/rpc.d.ts")]
    UpdateJobStatus {
        Running => "running",
        Succeeded => "succeeded",
        Failed => "failed",
    }
}

/// One provider's installed and published versions with the compiled update action.
///
/// `command` and `command_digest` are present only while an update is actually available, so a
/// client confirms the exact command before starting anything.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/rpc.d.ts")]
pub struct ProviderUpdateCheck {
    pub provider_id: String,
    pub installed_version: Option<String>,
    pub latest_version: Option<String>,
    pub availability: UpdateAvailability,
    pub command: Option<String>,
    pub command_digest: Option<String>,
}

/// The provider update report returned by `provider_update_check`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/rpc.d.ts")]
pub struct ProviderUpdateCheckResult {
    pub providers: Vec<ProviderUpdateCheck>,
}

/// One provider update job with its bounded trailing output.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/rpc.d.ts")]
pub struct UpdateJob {
    pub job_id: String,
    pub provider_id: String,
    pub status: UpdateJobStatus,
    pub output_tail: String,
    pub restart_advisory: Option<String>,
}

/// Outcome of `provider_update_start`: the job id, or the reason nothing ran.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, TS)]
#[serde(tag = "status", rename_all = "snake_case")]
#[ts(export_to = "../../packages/protocol-ts/src/rpc.d.ts")]
pub enum ProviderUpdateStart {
    Accepted { job_id: String },
    Rejected { reason: String },
}

/// Parameters for starting one provider update.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/rpc.d.ts")]
pub struct ProviderUpdateStartParams {
    pub provider_id: String,
    pub command_digest: String,
}

/// Parameters for reading one provider update job.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/rpc.d.ts")]
pub struct ProviderUpdateStatusParams {
    pub job_id: String,
}

/// One project directory discovered while scanning local agent session histories.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/rpc.d.ts")]
pub struct AgentSessionProjectCandidate {
    pub path: String,
    pub title: String,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub project_id: Option<String>,
    pub sources: Vec<String>,
    pub thread_count: u32,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub last_active_at: Option<i64>,
    pub already_imported: bool,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub repo: Option<String>,
}

/// Result of scanning local agent session histories for importable projects.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/rpc.d.ts")]
pub struct AgentSessionsScanResult {
    pub candidates: Vec<AgentSessionProjectCandidate>,
    pub truncated: bool,
}

/// Parameters for importing selected agent history projects.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/rpc.d.ts")]
pub struct AgentSessionsImportParams {
    pub paths: Vec<String>,
}

/// Result of importing selected agent history projects.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/rpc.d.ts")]
pub struct AgentSessionsImportResult {
    pub projects: Vec<Project>,
    pub imported_projects: u32,
    pub imported_threads: u32,
    pub skipped_threads: u32,
}

/// One text-only preview message of a discovered local agent session.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/rpc.d.ts")]
pub struct AgentSessionPreviewMessage {
    pub role: String,
    pub text: String,
}

/// One local agent session discovered across the supported histories.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/rpc.d.ts")]
pub struct AgentSessionCandidate {
    pub key: String,
    pub source: String,
    pub session_id: String,
    pub title: String,
    pub cwd: String,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub branch: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub model: Option<String>,
    pub message_count: u32,
    pub subagent_count: u32,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub updated_at: Option<i64>,
    pub file_path: String,
    pub resume_command: String,
    pub preview_messages: Vec<AgentSessionPreviewMessage>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub first_prompt: Option<String>,
    pub resumable: bool,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub project_id: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub thread_id: Option<String>,
    pub already_imported: bool,
    pub new_turns: u32,
}

/// Result of scanning local agent histories for individual sessions.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/rpc.d.ts")]
pub struct AgentSessionsHistoryScanResult {
    pub sessions: Vec<AgentSessionCandidate>,
    pub truncated: bool,
}

/// Parameters for adopting one discovered local agent session into Braid.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/rpc.d.ts")]
pub struct AgentSessionsHistoryAdoptParams {
    pub key: String,
}

/// Result of adopting one local agent session into Braid.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/rpc.d.ts")]
pub struct AgentSessionsHistoryAdoptResult {
    pub project: Project,
    pub thread_id: String,
    pub created_thread: bool,
    pub added_turns: u32,
    pub total_turns: u32,
}

/// The heartbeat reply returned by `session_ping`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/rpc.d.ts")]
pub struct PongResult {
    pub server_time: i64,
}

/// Parameters for listing effective Agent Team role profiles across precedence scopes.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/rpc.d.ts")]
pub struct AgentTeamRoleListParams {
    #[serde(default)]
    #[ts(optional = nullable)]
    pub project_id: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub thread_id: Option<String>,
}

/// Effective Agent Team role profiles resolved for the requested scope.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/rpc.d.ts")]
pub struct AgentTeamRoleListResult {
    #[serde(default)]
    pub roles: Vec<AgentTeamRoleProfile>,
}

/// Parameters for creating or updating one Agent Team role profile override.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/rpc.d.ts")]
pub struct AgentTeamRoleUpsertParams {
    pub input: AgentTeamRoleUpsertInput,
}

/// Effective Agent Team role profile returned after an upsert.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/rpc.d.ts")]
pub struct AgentTeamRoleUpsertResult {
    pub role: AgentTeamRoleProfile,
}

/// Parameters for resetting Agent Team role overrides at one scope.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/rpc.d.ts")]
pub struct AgentTeamRoleResetParams {
    pub scope_kind: AgentTeamRoleScopeKind,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub scope_id: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub role_id: Option<String>,
}

/// Effective Agent Team role profiles remaining after a scope reset.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/rpc.d.ts")]
pub struct AgentTeamRoleResetResult {
    #[serde(default)]
    pub roles: Vec<AgentTeamRoleProfile>,
}

/// Parameters for deleting one custom Agent Team role profile at a scope.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/rpc.d.ts")]
pub struct AgentTeamRoleDeleteParams {
    pub scope_kind: AgentTeamRoleScopeKind,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub scope_id: Option<String>,
    pub role_id: String,
}

/// Parameters for previewing the composed prompt and host guardrails of a role.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/rpc.d.ts")]
pub struct AgentTeamRolePreviewPromptParams {
    #[serde(default)]
    #[ts(optional = nullable)]
    pub project_id: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub thread_id: Option<String>,
    pub role_id: String,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub system_prompt_override: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub permission_policy_override: Option<AgentTeamPermissionPolicy>,
}

/// Composed prompt preview separating editable role text from immutable host guardrails.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/rpc.d.ts")]
pub struct AgentTeamRolePreviewPromptResult {
    pub role_id: String,
    pub prompt_source: String,
    pub effective_role_prompt: String,
    pub host_guardrails: String,
    pub composed_prompt: String,
}

/// One target specification inside an Agent Team run spawn request.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/rpc.d.ts")]
pub struct AgentTeamRunSpawnTarget {
    #[serde(default)]
    #[ts(optional = nullable)]
    pub role_id: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub provider: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub model: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub reasoning_effort: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub permission_policy: Option<AgentTeamPermissionPolicy>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub title: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub auto_feedback: Option<bool>,
    pub task_packet: AgentTeamTaskPacket,
}

/// Parameters for spawning one or more Agent Team child runs on a thread.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/rpc.d.ts")]
pub struct AgentTeamRunSpawnParams {
    pub thread_id: String,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub parent_turn_id: Option<String>,
    pub trigger_source: AgentTeamTriggerSource,
    // Session permission mode selected by the caller; persisted on the thread and used as the
    // fallback ceiling for targets without an explicit permission policy.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub permission_mode: Option<PermissionMode>,
    #[serde(default)]
    pub targets: Vec<AgentTeamRunSpawnTarget>,
}

/// Agent Team child run projections created by `agent_team_run_spawn`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/rpc.d.ts")]
pub struct AgentTeamRunSpawnResult {
    #[serde(default)]
    pub runs: Vec<AgentTeamRunSummary>,
}

/// Parameters for reading paginated trace items of one Agent Team child run.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/rpc.d.ts")]
pub struct AgentTeamRunHistoryParams {
    pub thread_id: String,
    pub run_id: String,
    pub after_sequence: i64,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub limit: Option<u32>,
}

/// One page of trace items for an Agent Team child run.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/rpc.d.ts")]
pub struct AgentTeamRunHistoryResult {
    pub run_id: String,
    #[serde(default)]
    pub items: Vec<AgentTeamRunItem>,
    pub has_more: bool,
    pub next_after_sequence: i64,
}

/// Parameters for steering an active Agent Team child run.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/rpc.d.ts")]
pub struct AgentTeamRunSteerParams {
    pub thread_id: String,
    pub run_id: String,
    pub text: String,
}

/// Parameters for sending a follow-up prompt to an Agent Team child run.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/rpc.d.ts")]
pub struct AgentTeamRunFollowupParams {
    pub thread_id: String,
    pub run_id: String,
    pub text: String,
}

/// Parameters for cancelling an Agent Team child run.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/rpc.d.ts")]
pub struct AgentTeamRunCancelParams {
    pub thread_id: String,
    pub run_id: String,
}

/// Parameters for retrying an Agent Team child run with optional provider overrides.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/rpc.d.ts")]
pub struct AgentTeamRunRetryParams {
    pub thread_id: String,
    pub run_id: String,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub provider: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub model: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub reasoning_effort: Option<String>,
}

/// Parameters for handing an Agent Team child run's result back to the lead thread.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/rpc.d.ts")]
pub struct AgentTeamRunHandoffParams {
    pub thread_id: String,
    pub run_id: String,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub note: Option<String>,
}

/// Parameters for merging an isolated Agent Team child run worktree.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/rpc.d.ts")]
pub struct AgentTeamWorktreeMergeParams {
    pub thread_id: String,
    pub run_id: String,
}

/// Outcome of merging an isolated Agent Team child run worktree.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/rpc.d.ts")]
pub struct AgentTeamWorktreeMergeResult {
    pub run: AgentTeamRunSummary,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub checkpoint_id: Option<String>,
    pub merged: bool,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub conflict: Option<MergeConflict>,
}

/// Parameters for discarding an isolated Agent Team child run worktree.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/rpc.d.ts")]
pub struct AgentTeamWorktreeDiscardParams {
    pub thread_id: String,
    pub run_id: String,
}

/// Parameters for updating per-thread Agent Team policy fields.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/rpc.d.ts")]
pub struct AgentTeamPolicyUpdateParams {
    pub thread_id: String,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub max_concurrency: Option<u32>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub auto_merge_if_clean: Option<bool>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub review_rounds_limit: Option<u32>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub auto_feedback_to_lead: Option<bool>,
}
