//! JSON-RPC 2.0 frames, command envelopes and subscription results.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use ts_rs::TS;

use crate::domain::{
    AccessScopeDefaultGrant, ActionApproval, ActionApprovalOutcome, Activity, Approval,
    ApprovalDecision, BackgroundTaskSummary, ConfirmedPathGrantInput, DeliveryIntent, DispatchMode,
    InteractionMode, PathAccessMode, PathGrantScope, PathGrantSource, PermissionMode, RestoreMode,
    ServerEvent, SessionCapability, SessionIsolationMode, SshKeyPolicy, SshSignDecision,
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
    /// Path grants the client already confirmed for this submission.
    #[serde(default)]
    pub confirmed_path_grants: Vec<ConfirmedPathGrantInput>,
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
    /// Read the effective filesystem access scope and grants of a thread.
    ThreadAccessScopeGet {
        thread_id: String,
    },
    /// Add one session path grant.
    ThreadPathGrantAdd {
        thread_id: String,
        path: String,
        access_mode: PathAccessMode,
        scope: PathGrantScope,
        source: PathGrantSource,
    },
    /// Change the access mode of an existing session path grant.
    ThreadPathGrantUpdateMode {
        thread_id: String,
        grant_id: String,
        access_mode: PathAccessMode,
    },
    /// Revoke one session path grant.
    ThreadPathGrantRevoke {
        thread_id: String,
        grant_id: String,
    },
    /// Change the isolation mode, capability set or legacy SSH agent access of a thread.
    ThreadIsolationUpdate {
        thread_id: String,
        #[serde(default)]
        #[ts(optional = nullable)]
        isolation_mode: Option<SessionIsolationMode>,
        #[serde(default)]
        #[ts(optional = nullable)]
        ssh_agent_access: Option<bool>,
        #[serde(default)]
        #[ts(optional = nullable)]
        capabilities: Option<Vec<SessionCapability>>,
    },
    /// Probe whether a path is reachable under the thread's current policy, or grantable when no
    /// thread is supplied.
    PathPreflightCheck {
        #[serde(default)]
        #[ts(optional = nullable)]
        thread_id: Option<String>,
        #[serde(default)]
        #[ts(optional = nullable)]
        provider: Option<String>,
        path: String,
    },
    /// List the directories offered as one-click path grants.
    QuickGrantPresetsList {
        #[serde(default)]
        #[ts(optional = nullable)]
        thread_id: Option<String>,
    },
    /// Read the host-level default access scope applied to newly created sessions.
    HostAccessScopeDefaultsGet,
    /// Replace the host-level default access scope applied to newly created sessions.
    HostAccessScopeDefaultsUpdate {
        grants: Vec<AccessScopeDefaultGrant>,
        capabilities: Vec<SessionCapability>,
        expected_revision: u64,
    },
    /// Read the SSH agent switch, managed keys, known hosts and pending sign requests.
    SshAgentStateGet,
    /// Toggle the built-in SSH agent.
    SshAgentSettingsUpdate {
        enabled: bool,
        expected_revision: u64,
    },
    /// Generate and store a new managed Ed25519 key.
    SshKeyGenerate {
        label: String,
        #[serde(default)]
        comment: String,
    },
    /// Import an OpenSSH private key into the host's wrapped key store.
    SshKeyImport {
        label: String,
        private_key: String,
        #[serde(default)]
        passphrase: Option<String>,
    },
    /// Change one key's label or authorization policy.
    SshKeyUpdate {
        key_id: String,
        #[serde(default)]
        label: Option<String>,
        #[serde(default)]
        policy: Option<SshKeyPolicy>,
    },
    /// Remove one managed key.
    SshKeyDelete {
        key_id: String,
    },
    /// Trust or update one SSH host public key.
    SshKnownHostUpsert {
        host: String,
        public_key: String,
    },
    /// Forget one trusted host-key fingerprint.
    SshKnownHostDelete {
        fingerprint: String,
    },
    /// Answer one pending SSH signing request.
    SshSignRespond {
        request_id: String,
        decision: SshSignDecision,
    },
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
    "workspace_reopen",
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
    "thread_fork",
    "thread_isolate",
    "project_delete",
    "subagent_history",
    "subagent_steer",
    "subagent_cancel",
    "background_task_cancel",
    "thread_access_scope_get",
    "thread_path_grant_add",
    "thread_path_grant_update_mode",
    "thread_path_grant_revoke",
    "thread_isolation_update",
    "path_preflight_check",
    "quick_grant_presets_list",
    "host_access_scope_defaults_get",
    "host_access_scope_defaults_update",
    "ssh_agent_state_get",
    "ssh_agent_settings_update",
    "ssh_key_generate",
    "ssh_key_import",
    "ssh_key_update",
    "ssh_key_delete",
    "ssh_known_host_upsert",
    "ssh_known_host_delete",
    "ssh_sign_respond",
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
    ThreadAccessScopeGet {
        thread_id: String,
    },
    ThreadPathGrantAdd {
        thread_id: String,
        path: String,
        access_mode: PathAccessMode,
        scope: PathGrantScope,
        source: PathGrantSource,
    },
    ThreadPathGrantUpdateMode {
        thread_id: String,
        grant_id: String,
        access_mode: PathAccessMode,
    },
    ThreadPathGrantRevoke {
        thread_id: String,
        grant_id: String,
    },
    ThreadIsolationUpdate {
        thread_id: String,
        #[serde(default)]
        isolation_mode: Option<SessionIsolationMode>,
        #[serde(default)]
        ssh_agent_access: Option<bool>,
        #[serde(default)]
        capabilities: Option<Vec<SessionCapability>>,
    },
    PathPreflightCheck {
        #[serde(default)]
        thread_id: Option<String>,
        #[serde(default)]
        provider: Option<String>,
        path: String,
    },
    QuickGrantPresetsList {
        #[serde(default)]
        thread_id: Option<String>,
    },
    HostAccessScopeDefaultsGet,
    HostAccessScopeDefaultsUpdate {
        grants: Vec<AccessScopeDefaultGrant>,
        capabilities: Vec<SessionCapability>,
        expected_revision: u64,
    },
    SshAgentStateGet,
    SshAgentSettingsUpdate {
        enabled: bool,
        expected_revision: u64,
    },
    SshKeyGenerate {
        label: String,
        #[serde(default)]
        comment: String,
    },
    SshKeyImport {
        label: String,
        private_key: String,
        #[serde(default)]
        passphrase: Option<String>,
    },
    SshKeyUpdate {
        key_id: String,
        #[serde(default)]
        label: Option<String>,
        #[serde(default)]
        policy: Option<SshKeyPolicy>,
    },
    SshKeyDelete {
        key_id: String,
    },
    SshKnownHostUpsert {
        host: String,
        public_key: String,
    },
    SshKnownHostDelete {
        fingerprint: String,
    },
    SshSignRespond {
        request_id: String,
        decision: SshSignDecision,
    },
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
            KnownCommand::WorkspaceReopen {
                project_id,
                workspace_id,
            } => Self::WorkspaceReopen {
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
            KnownCommand::ThreadAccessScopeGet { thread_id } => {
                Self::ThreadAccessScopeGet { thread_id }
            }
            KnownCommand::ThreadPathGrantAdd {
                thread_id,
                path,
                access_mode,
                scope,
                source,
            } => Self::ThreadPathGrantAdd {
                thread_id,
                path,
                access_mode,
                scope,
                source,
            },
            KnownCommand::ThreadPathGrantUpdateMode {
                thread_id,
                grant_id,
                access_mode,
            } => Self::ThreadPathGrantUpdateMode {
                thread_id,
                grant_id,
                access_mode,
            },
            KnownCommand::ThreadPathGrantRevoke {
                thread_id,
                grant_id,
            } => Self::ThreadPathGrantRevoke {
                thread_id,
                grant_id,
            },
            KnownCommand::ThreadIsolationUpdate {
                thread_id,
                isolation_mode,
                ssh_agent_access,
                capabilities,
            } => Self::ThreadIsolationUpdate {
                thread_id,
                isolation_mode,
                ssh_agent_access,
                capabilities,
            },
            KnownCommand::PathPreflightCheck {
                thread_id,
                provider,
                path,
            } => Self::PathPreflightCheck {
                thread_id,
                provider,
                path,
            },
            KnownCommand::QuickGrantPresetsList { thread_id } => {
                Self::QuickGrantPresetsList { thread_id }
            }
            KnownCommand::HostAccessScopeDefaultsGet => Self::HostAccessScopeDefaultsGet,
            KnownCommand::HostAccessScopeDefaultsUpdate {
                grants,
                capabilities,
                expected_revision,
            } => Self::HostAccessScopeDefaultsUpdate {
                grants,
                capabilities,
                expected_revision,
            },
            KnownCommand::SshAgentStateGet => Self::SshAgentStateGet,
            KnownCommand::SshAgentSettingsUpdate {
                enabled,
                expected_revision,
            } => Self::SshAgentSettingsUpdate {
                enabled,
                expected_revision,
            },
            KnownCommand::SshKeyGenerate { label, comment } => {
                Self::SshKeyGenerate { label, comment }
            }
            KnownCommand::SshKeyImport {
                label,
                private_key,
                passphrase,
            } => Self::SshKeyImport {
                label,
                private_key,
                passphrase,
            },
            KnownCommand::SshKeyUpdate {
                key_id,
                label,
                policy,
            } => Self::SshKeyUpdate {
                key_id,
                label,
                policy,
            },
            KnownCommand::SshKeyDelete { key_id } => Self::SshKeyDelete { key_id },
            KnownCommand::SshKnownHostUpsert { host, public_key } => {
                Self::SshKnownHostUpsert { host, public_key }
            }
            KnownCommand::SshKnownHostDelete { fingerprint } => {
                Self::SshKnownHostDelete { fingerprint }
            }
            KnownCommand::SshSignRespond {
                request_id,
                decision,
            } => Self::SshSignRespond {
                request_id,
                decision,
            },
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

/// The heartbeat reply returned by `session_ping`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/rpc.d.ts")]
pub struct PongResult {
    pub server_time: i64,
}
