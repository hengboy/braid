//! Domain projections, lifecycle enums, approvals and server-pushed events.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use ts_rs::TS;

use crate::host::ProviderSummary;
use crate::http::{PullRequestRecord, RemoteHostSummary};
use crate::rpc::TurnHotSnapshot;

wire_enum! {
    /// Whether tool execution always pauses for human approval.
    #[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
    PermissionMode {
        Supervised => "supervised",
        AutoAcceptEdits => "auto_accept_edits",
        Auto => "auto",
        FullAccess => "full_access",
    }
}

wire_enum! {
    /// Whether the agent runs in normal or plan-only interaction mode.
    #[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
    InteractionMode {
        Normal => "normal",
        Plan => "plan",
    }
}

wire_enum! {
    /// Canonical dispatch decision for a submitted message.
    #[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
    DispatchMode {
        StartImmediately => "start_immediately",
        SteerActive => "steer_active",
        QueueAfterActive => "queue_after_active",
        RestartActive => "restart_active",
    }
}

wire_enum! {
    /// Whether the orchestrator may reinterpret a dispatch mode or must honor it strictly.
    #[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
    DeliveryIntent {
        Auto => "auto",
        Explicit => "explicit",
    }
}

wire_enum! {
    /// Persisted conversation lifecycle state.
    #[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
    ThreadStatus {
        Idle => "idle",
        Preparing => "preparing",
        Working => "working",
        WaitingApproval => "waiting_approval",
        AuthRequired => "auth_required",
        Interrupted => "interrupted",
        Error => "error",
    }
}

wire_enum! {
    /// Persisted turn lifecycle state, including the first-class queued state.
    #[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
    TurnStatus {
        Queued => "queued",
        Preparing => "preparing",
        Running => "running",
        WaitingApproval => "waiting_approval",
        Completed => "completed",
        Interrupted => "interrupted",
        Failed => "failed",
        Cancelled => "cancelled",
    }
}

wire_enum! {
    /// Whether a workspace is the main checkout or an isolated worktree.
    #[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
    WorkspaceKind {
        Main => "main",
        Worktree => "worktree",
    }
}

wire_enum! {
    /// Lifecycle of a workspace checkout.
    #[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
    WorkspaceStatus {
        Active => "active",
        Archived => "archived",
        Cleaned => "cleaned",
    }
}

wire_enum! {
    /// How a new thread selects its workspace checkout.
    #[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
    WorkspaceMode {
        Auto => "auto",
        Main => "main",
        Worktree => "worktree",
    }
}

wire_enum! {
    /// Baseline a checkpoint snapshot was captured against.
    #[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
    CheckpointKind {
        Turn => "turn",
        PreRollback => "pre_rollback",
    }
}

wire_enum! {
    /// Scope of a conversation rollback.
    #[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
    RestoreMode {
        FilesAndConversation => "files_and_conversation",
        ConversationOnly => "conversation_only",
    }
}

wire_enum! {
    /// Dispatch decision taken when a queued turn is promoted to steer.
    #[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
    PromoteDispatchOutcome {
        SteerActive => "steer_active",
        StageForReady => "stage_for_ready",
        RestartActive => "restart_active",
        StartImmediately => "start_immediately",
        QueueAfterActive => "queue_after_active",
    }
}

wire_enum! {
    /// Whether a repository Quick Action matches the persisted trust store.
    #[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
    QuickActionTrustStatus {
        Trusted => "trusted",
        Untrusted => "untrusted",
        HashChanged => "hash_changed",
    }
}

wire_enum! {
    /// Resolution state of a persisted Quick Action approval request.
    #[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
    ActionApprovalStatus {
        Pending => "pending",
        AllowedOnce => "allowed_once",
        TrustedAlways => "trusted_always",
        Denied => "denied",
        Cancelled => "cancelled",
    }
}

wire_enum! {
    /// Decision a client returns for a persisted Quick Action approval request.
    #[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
    ActionApprovalOutcome {
        AllowOnce => "allow_once",
        TrustAlways => "trust_always",
        Denied => "denied",
    }
}

wire_enum! {
    /// Kind of human interaction an approval row represents.
    #[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
    ApprovalKind {
        ToolApproval => "tool_approval",
        UserInputQuestion => "user_input_question",
        PathAccess => "path_access",
        SshAccess => "ssh_access",
    }
}

wire_enum! {
    /// Whether a granted path may only be read or may be written as well.
    #[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
    PathAccessMode {
        ReadOnly => "read_only",
        ReadWrite => "read_write",
    }
}

wire_enum! {
    /// How long a session path grant survives.
    #[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
    PathGrantScope {
        Once => "once",
        Session => "session",
    }
}

wire_enum! {
    /// Surface that produced a session path grant.
    #[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
    PathGrantSource {
        PreGrantPanel => "pre_grant_panel",
        ProjectRef => "project_ref",
        UserTemplate => "user_template",
        ComposerRef => "composer_ref",
        ApprovalCard => "approval_card",
        HostDefault => "host_default",
    }
}

wire_enum! {
    /// Whether a session runs inside the workspace sandbox or under an explicit override.
    #[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
    SessionIsolationMode {
        Strict => "strict",
        UnrestrictedOverride => "unrestricted_override",
    }
}

wire_enum! {
    /// Host service or shared toolchain the operator may authorize for one session.
    #[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
    SessionCapability {
        // Legacy wire value: canonical core normalizes it to `signing`.
        SshAgent => "ssh_agent",
        Signing => "signing",
        Terminal => "terminal",
        Docker => "docker",
        Browser => "browser",
        Git => "git",
        // Legacy wire value: canonical core normalizes it to `dev_tools`.
        DevCaches => "dev_caches",
        DevTools => "dev_tools",
        Desktop => "desktop",
        Automation => "automation",
        Cloud => "cloud",
        GlobalInstall => "global_install",
    }
}

wire_enum! {
    /// Operating-system sandbox backend enforcing a session's isolation.
    #[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
    SandboxBackendKind {
        Seatbelt => "seatbelt",
        Bubblewrap => "bubblewrap",
        Landlock => "landlock",
        Degraded => "degraded",
        Disabled => "disabled",
    }
}

/// One path a session may reach outside its workspace, with the access it was given.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
pub struct SessionPathGrant {
    pub grant_id: String,
    pub canonical_path: String,
    pub is_directory: bool,
    pub access_mode: PathAccessMode,
    pub scope: PathGrantScope,
    pub source: PathGrantSource,
    /// Turn whose approval or composer reference produced the grant, when one did.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub source_turn_id: Option<String>,
    /// Policy generation the grant belongs to; any grant change bumps it.
    pub policy_epoch: u64,
    pub created_at: i64,
    pub updated_at: i64,
}

/// The effective filesystem access of one session, as the host enforces it.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
pub struct SessionAccessScope {
    pub thread_id: String,
    /// Root the session's sandbox treats as its own workspace, when the thread has one.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub workspace_root: Option<String>,
    pub isolation_mode: SessionIsolationMode,
    /// Legacy mirror of the `signing` capability; kept for old clients and persisted data.
    pub ssh_agent_access: bool,
    /// Authorized host capabilities; `ssh_agent_access` mirrors `signing` in this list.
    #[serde(default)]
    pub capabilities: Vec<SessionCapability>,
    pub policy_epoch: u64,
    pub grants: Vec<SessionPathGrant>,
}

/// One path a new session inherits from the host's default access scope.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
pub struct AccessScopeDefaultGrant {
    pub canonical_path: String,
    pub is_directory: bool,
    pub access_mode: PathAccessMode,
}

/// Host-level default access scope applied to newly created sessions.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
pub struct HostAccessScopeDefaults {
    pub grants: Vec<AccessScopeDefaultGrant>,
    pub capabilities: Vec<SessionCapability>,
    pub revision: u64,
    pub locked: bool,
}

wire_enum! {
    /// Operator decision on a pending SSH agent signing request.
    #[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
    SshSignDecision {
        ApproveOnce => "approve_once",
        ApproveAlways => "approve_always",
        Deny => "deny",
    }
}

wire_enum! {
    /// Why an SSH agent signing request needs an explicit decision.
    #[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
    SshSignReason {
        PolicyRequiresApproval => "policy_requires_approval",
        UnknownHostKey => "unknown_host_key",
    }
}

/// Host-level switch for the built-in SSH agent.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
pub struct SshAgentSettings {
    pub enabled: bool,
    pub revision: u64,
}

/// Authorization constraints attached to one managed SSH key.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
pub struct SshKeyPolicy {
    /// Sign without prompting when every other constraint matches.
    pub auto_approve: bool,
    /// Sessions allowed to use the key; empty means any session.
    pub allowed_thread_ids: Vec<String>,
    /// Repository roots allowed to use the key; empty means any repository.
    pub allowed_repos: Vec<String>,
    /// Known-host labels allowed to use the key; empty means any destination.
    pub allowed_hosts: Vec<String>,
    /// Epoch milliseconds after which the key refuses to sign.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub expires_at: Option<i64>,
    /// Maximum number of signatures the key may produce.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub max_uses: Option<u32>,
}

/// Public summary of one managed SSH key; private material never leaves the host.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
pub struct SshKeySummary {
    pub key_id: String,
    pub label: String,
    pub algorithm: String,
    pub public_key: String,
    pub fingerprint: String,
    pub comment: String,
    pub policy: SshKeyPolicy,
    pub use_count: u64,
    pub created_at: i64,
    pub updated_at: i64,
}

/// Request to generate a new managed Ed25519 key.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
pub struct SshKeyGenerateRequest {
    pub label: String,
    pub comment: String,
}

/// Request to import an OpenSSH private key.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
pub struct SshKeyImportRequest {
    pub label: String,
    pub private_key: String,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub passphrase: Option<String>,
}

/// Partial update to one managed key.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
pub struct SshKeyUpdateRequest {
    #[serde(default)]
    #[ts(optional = nullable)]
    pub label: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub policy: Option<SshKeyPolicy>,
}

/// One trusted SSH host-key fingerprint.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
pub struct SshKnownHostSummary {
    pub fingerprint: String,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub host: Option<String>,
    pub algorithm: String,
    pub public_key: String,
    pub created_at: i64,
    pub updated_at: i64,
}

/// Request to trust one host public key under an optional host label.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
pub struct SshKnownHostUpsertRequest {
    pub host: String,
    pub public_key: String,
}

/// One SSH agent signing request awaiting an operator decision.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
pub struct SshSignRequest {
    pub request_id: String,
    pub thread_id: String,
    pub key_id: String,
    pub key_label: String,
    pub fingerprint: String,
    pub algorithm: String,
    pub reason: SshSignReason,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub host_fingerprint: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub host_label: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub repo_path: Option<String>,
    pub data_sha256: String,
    pub created_at: i64,
}

/// Operator decision for one pending signing request.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
pub struct SshSignRespondRequest {
    pub decision: SshSignDecision,
}

/// Full SSH agent settings snapshot returned to the settings panel.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
pub struct SshAgentState {
    pub settings: SshAgentSettings,
    pub keys: Vec<SshKeySummary>,
    pub known_hosts: Vec<SshKnownHostSummary>,
    pub pending_sign_requests: Vec<SshSignRequest>,
}

/// The structured grant a path-access approval authorizes.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
pub struct PathGrantDecision {
    pub canonical_path: String,
    pub is_directory: bool,
    pub access_mode: PathAccessMode,
    pub scope: PathGrantScope,
}

/// The host's answer to a path probe from the composer or a pre-grant panel.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
pub struct PathPreflightResult {
    pub requested_path: String,
    /// Canonical form the host resolved: for a missing path, the nearest existing ancestor with the remaining components reattached; absent only when the path cannot be resolved (for example a dangling symlink).
    #[serde(default)]
    #[ts(optional = nullable)]
    pub canonical_path: Option<String>,
    pub allowed: bool,
    pub is_directory: bool,
    /// "already_covered" | "grantable" | "blocked"
    pub rule: String,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub reason: Option<String>,
}

/// One directory a client offers as a one-click path grant.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
pub struct QuickPresetDir {
    pub preset_id: String,
    pub label: String,
    pub path: String,
    pub exists: bool,
}

/// A denied filesystem operation the sandbox observed during a turn.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
pub struct SandboxViolationRecord {
    pub violation_id: String,
    pub thread_id: String,
    pub turn_id: String,
    pub canonical_path: String,
    /// "read" | "write" | "list" | "exec" | "ssh_agent"
    pub operation: String,
    /// "outside_workspace" | "hard_deny_other_session" | "hard_deny_host_state" | "hard_deny_credential" | "ssh_disabled"
    pub rule_hit: String,
    pub created_at: i64,
}

/// One path grant a client already confirmed in the same submission.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
pub struct ConfirmedPathGrantInput {
    pub path: String,
    pub access_mode: PathAccessMode,
    pub scope: PathGrantScope,
}

wire_enum! {
    /// Resolution state of an approval request.
    #[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
    ApprovalStatus {
        Pending => "pending",
        Approved => "approved",
        Denied => "denied",
        Answered => "answered",
        Cancelled => "cancelled",
    }
}

wire_enum! {
    /// Decision recorded for an approval request.
    #[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
    ApprovalOutcome {
        Approved => "approved",
        Denied => "denied",
        Answered => "answered",
        Cancelled => "cancelled",
    }
}

wire_enum! {
    /// Structured activity categories surfaced in the conversation timeline.
    #[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
    ActivityKind {
        ToolCall => "tool_call",
        FileChange => "file_change",
        Approval => "approval",
        UserQuestion => "user_question",
        AuthRequired => "auth_required",
        Checkpoint => "checkpoint",
        CheckpointSkippedFilesWarning => "checkpoint_skipped_files_warning",
        Handoff => "handoff",
        WorktreeSetup => "worktree_setup",
        ContextCompaction => "context_compaction",
        Fork => "fork",
        System => "system",
        Error => "error",
    }
}

wire_enum! {
    /// Progress state of a single tool invocation.
    #[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
    ToolCallStatus {
        Running => "running",
        Completed => "completed",
        Failed => "failed",
        Cancelled => "cancelled",
    }
}

wire_enum! {
    /// Provider-neutral category of a tool invocation.
    #[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
    ToolCallCategory {
        Command => "command",
        FileRead => "file_read",
        FileChange => "file_change",
        FileSearch => "file_search",
        WebSearch => "web_search",
        WebFetch => "web_fetch",
        TodoList => "todo_list",
        Subagent => "subagent",
        ContextCompaction => "context_compaction",
        Skill => "skill",
        Dynamic => "dynamic",
    }
}

wire_enum! {
    /// Progress state of one step in a planning tool's todo list.
    #[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
    ToolTodoStatus {
        Pending => "pending",
        InProgress => "in_progress",
        Completed => "completed",
    }
}

wire_enum! {
    /// Lifecycle of one provider-native subagent run.
    #[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
    SubagentStatus {
        Running => "running",
        Completed => "completed",
        Failed => "failed",
        Cancelled => "cancelled",
    }
}

wire_enum! {
    /// Kind of evidence one subagent item carries.
    #[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
    SubagentItemKind {
        User => "user",
        Message => "message",
        Reasoning => "reasoning",
        Tool => "tool",
    }
}

wire_enum! {
    /// Kind of ordered timeline segment captured within a turn.
    #[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
    TurnItemKind {
        Reasoning => "reasoning",
        AssistantText => "assistant_text",
        ToolCall => "tool_call",
        UserQuestion => "user_question",
        Subagent => "subagent",
    }
}

/// One ordered timeline segment emitted during a turn.
///
/// Preserves per-reasoning segments, interleaved assistant replies, tool invocations,
/// user-input questions, and delegated subagent runs in their true execution order.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
pub struct TurnItem {
    pub item_id: String,
    pub ordinal: i64,
    pub kind: TurnItemKind,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub segment_id: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub text: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub tool_call_id: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub approval_id: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub subagent_id: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable, type = "Record<string, unknown> | null")]
    pub payload: Option<serde_json::Value>,
    pub created_at: i64,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub finished_at: Option<i64>,
}

/// A local repository registered on a host.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
pub struct Project {
    pub project_id: String,
    pub name: String,
    pub root_path: String,
    pub default_branch: String,
    pub created_at: i64,
    pub updated_at: i64,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub auto_worktree: Option<bool>,
}

/// A rejected workspace merge recorded on the workspace that requested it.
///
/// This is not a live Git conflict: the conflicting merge is still aborted, and the record only
/// keeps the target branch and the time the attempt failed so clients can show a `Conflict` mark.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
pub struct MergeConflict {
    pub target_branch: String,
    pub at: i64,
}

/// A checkout of a project, either the main tree or an isolated worktree.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
pub struct Workspace {
    pub workspace_id: String,
    pub project_id: String,
    pub kind: WorkspaceKind,
    pub status: WorkspaceStatus,
    pub branch_name: String,
    pub worktree_path: String,
    pub created_at: i64,
    pub updated_at: i64,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub base_branch: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub merge_conflict: Option<MergeConflict>,
}

/// A durable conversation that outlives any single agent subprocess.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
pub struct Thread {
    pub thread_id: String,
    pub project_id: String,
    pub workspace_id: String,
    pub title: String,
    pub status: ThreadStatus,
    pub provider: String,
    pub provider_session_id: Option<String>,
    pub model: String,
    pub reasoning_effort: Option<String>,
    pub permission_mode: PermissionMode,
    pub interaction_mode: InteractionMode,
    pub queue_held: bool,
    pub last_event_seq: i64,
    pub updated_at: i64,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub archived_at: Option<i64>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub pinned_at: Option<i64>,
    /// Thread this conversation was forked from, when it was created by a fork.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub forked_from_thread_id: Option<String>,
    /// Queued turns waiting behind the active run.
    #[serde(default)]
    pub queued_count: u32,
}

/// One user-agent exchange, including first-class queued turns.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
pub struct Turn {
    pub turn_id: String,
    pub thread_id: String,
    pub ordinal: i64,
    pub status: TurnStatus,
    pub queue_position: Option<u32>,
    pub steer_when_ready_turn_id: Option<String>,
    pub provider: String,
    pub model: String,
    pub reasoning_effort: Option<String>,
    pub user_message: UserMessage,
    pub usage: Option<TurnUsage>,
    pub error_code: Option<String>,
    /// Human-readable failure message recorded when the turn failed.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub error_message: Option<String>,
    pub created_at: i64,
    pub started_at: Option<i64>,
    pub finished_at: Option<i64>,
    /// Host receipt time of the first observable model output (text, reasoning, tool call or
    /// approval request), used for TTFT.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub first_token_at: Option<i64>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub assistant_message: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub reasoning_summary: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub assistant_blob_sha256: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub checkpoint_id: Option<String>,
    #[serde(default)]
    pub tool_calls: Vec<ToolCallProgress>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub items: Option<Vec<TurnItem>>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub rolled_back_at: Option<i64>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub rolled_back_by_checkpoint_id: Option<String>,
}

/// The prompt and attachments that started a turn.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
pub struct UserMessage {
    pub text: String,
    pub attachments: Vec<String>,
}

/// Token and cost accounting for a completed turn.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
pub struct TurnUsage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub total_tokens: u64,
    pub cost_usd: Option<f64>,
}

/// A pending or resolved human-in-the-loop request.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
pub struct Approval {
    pub approval_id: String,
    pub thread_id: String,
    pub turn_id: String,
    /// Child run the approval belongs to, when a subagent raised it.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub subagent_id: Option<String>,
    pub kind: ApprovalKind,
    pub status: ApprovalStatus,
    pub request: ApprovalRequest,
    pub decision: Option<ApprovalDecision>,
    pub resolved_by_client: Option<String>,
    pub created_at: i64,
    pub resolved_at: Option<i64>,
}

/// The tool or command a provider asked to run.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
pub struct ApprovalRequest {
    pub tool_name: Option<String>,
    pub command: Option<String>,
    #[ts(type = "unknown")]
    pub payload: Value,
}

/// The decision a client sends back for an approval request.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
pub struct ApprovalDecision {
    pub outcome: ApprovalOutcome,
    #[ts(type = "unknown")]
    pub modified_input: Option<Value>,
    pub answer: Option<String>,
    /// One answer per structured question, in question order.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub answers: Option<Vec<String>>,
    /// Every selected value per structured question, in question order.
    ///
    /// Present only for a question whose field accepts more than one value, so a single-choice
    /// answer keeps the legacy flat `answers` (and `answer`) shape. A host that does not know this
    /// field still reads the single-value projection in `answers`.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub answers_grouped: Option<Vec<Vec<String>>>,
    /// Structured grant a path-access approval authorizes, when the client supplied one.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub path_grant_decision: Option<PathGrantDecision>,
}

/// Progress of a single tool invocation inside an active turn.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
pub struct ToolCallProgress {
    pub tool_call_id: String,
    pub name: String,
    pub status: ToolCallStatus,
    pub output_preview: Option<String>,
    pub blob_sha256: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub category: Option<ToolCallCategory>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub title: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub input: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub input_truncated: Option<bool>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub started_at: Option<i64>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub finished_at: Option<i64>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub exit_code: Option<i32>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub metadata: Option<ToolCallMetadata>,
}

/// One changed file reported by a file-change tool.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
pub struct ToolFileChange {
    pub path: String,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub additions: Option<u32>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub deletions: Option<u32>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub diff: Option<String>,
    /// True when the tool created the file rather than editing an existing one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub is_new: Option<bool>,
    /// Number of tool invocations that touched this path, when aggregated.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub edit_count: Option<u32>,
}

/// Pattern and matches reported by a file-search tool.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
pub struct ToolSearchMetadata {
    pub pattern: String,
    pub matches: Vec<String>,
}

/// One result row reported by a web-search tool.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
pub struct ToolWebResult {
    pub title: String,
    pub url: String,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub snippet: Option<String>,
}

/// Query, results and fetched content reported by a web tool.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
pub struct ToolWebMetadata {
    #[serde(default)]
    #[ts(optional = nullable)]
    pub query: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub url: Option<String>,
    pub results: Vec<ToolWebResult>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub content: Option<String>,
}

/// One step of a planning tool's todo list.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
pub struct ToolTodoItem {
    // Providers that name the field `content` or `step` are accepted, because
    // the OpenCode adapter forwards the provider's own `todos` metadata
    // unchanged; without the aliases the text decodes as empty.
    #[serde(alias = "content", alias = "step")]
    pub text: String,
    pub status: ToolTodoStatus,
}

/// Token counts and failure state reported by a context-compaction tool.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
pub struct ToolCompactionMetadata {
    #[serde(default)]
    #[ts(optional = nullable)]
    pub before_tokens: Option<u64>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub after_tokens: Option<u64>,
    pub failed: bool,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub reason: Option<String>,
}

/// Skill name and arguments reported by a skill invocation.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
pub struct ToolSkillMetadata {
    pub name: String,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub arguments: Option<String>,
}

/// Typed evidence a provider may attach to one tool invocation.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
pub struct ToolCallMetadata {
    pub files: Vec<ToolFileChange>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub search: Option<ToolSearchMetadata>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub web: Option<ToolWebMetadata>,
    pub todos: Vec<ToolTodoItem>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub compaction: Option<ToolCompactionMetadata>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub skill: Option<ToolSkillMetadata>,
}

/// Interaction capabilities one adapter reports for a native subagent run.
///
/// Every bit is opt-in: an adapter that does not implement the capability reports `false`, so a
/// client hides or disables the corresponding control instead of offering a no-op action.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
pub struct SubagentCapabilities {
    pub native_child_events: bool,
    pub steer: bool,
    pub cancel: bool,
    pub child_approval: bool,
    pub session_fork: bool,
}

/// One provider-native subagent run attached to a parent thread and turn.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
pub struct SubagentRun {
    pub subagent_id: String,
    pub thread_id: String,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub parent_turn_id: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub parent_tool_call_id: Option<String>,
    pub provider: String,
    pub model: String,
    pub title: String,
    pub prompt: String,
    pub status: SubagentStatus,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub progress: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub result_preview: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub error_code: Option<String>,
    pub started_at: i64,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub finished_at: Option<i64>,
    pub capabilities: SubagentCapabilities,
    pub item_count: i64,
    pub last_sequence: i64,
    /// Files the child run wrote, projected by the host on completion.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub changed_files: Vec<ToolFileChange>,
}

/// The bounded run summary carried by a parent thread snapshot.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
pub struct SubagentSummary {
    pub subagent_id: String,
    pub thread_id: String,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub parent_turn_id: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub parent_tool_call_id: Option<String>,
    pub provider: String,
    pub model: String,
    pub title: String,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub prompt: Option<String>,
    pub status: SubagentStatus,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub progress: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub result_preview: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub error_code: Option<String>,
    pub started_at: i64,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub finished_at: Option<i64>,
    pub capabilities: SubagentCapabilities,
    pub item_count: i64,
    pub last_sequence: i64,
    /// Files the child run wrote, aggregated by workspace path.
    ///
    /// Always serialized, so a read-only run answers an explicit empty array.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub changed_files: Vec<ToolFileChange>,
}

impl From<SubagentRun> for SubagentSummary {
    fn from(run: SubagentRun) -> Self {
        Self {
            subagent_id: run.subagent_id,
            thread_id: run.thread_id,
            parent_turn_id: run.parent_turn_id,
            parent_tool_call_id: run.parent_tool_call_id,
            provider: run.provider,
            model: run.model,
            title: run.title,
            prompt: {
                let trimmed = run.prompt.trim();
                if trimmed.is_empty() {
                    None
                } else {
                    const MAX_PROMPT_BYTES: usize = 4096;
                    if trimmed.len() <= MAX_PROMPT_BYTES {
                        Some(trimmed.to_owned())
                    } else {
                        let mut end = MAX_PROMPT_BYTES;
                        while end > 0 && !trimmed.is_char_boundary(end) {
                            end -= 1;
                        }
                        Some(format!("{}…", &trimmed[..end]))
                    }
                }
            },
            status: run.status,
            progress: run.progress,
            result_preview: run.result_preview,
            error_code: run.error_code,
            started_at: run.started_at,
            finished_at: run.finished_at,
            capabilities: run.capabilities,
            item_count: run.item_count,
            last_sequence: run.last_sequence,
            changed_files: run.changed_files,
        }
    }
}

/// One ordered evidence item streamed by a native subagent.
///
/// `ordinal` fixes render order while `sequence` is the per-run monotonic cursor a reconnecting
/// client uses to replay only items it has not seen. Text is bounded on both the write and read
/// paths; a truncated item keeps its `blob_sha256` so the complete text stays addressable.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
pub struct SubagentItem {
    pub item_id: String,
    pub ordinal: i64,
    pub sequence: i64,
    pub kind: SubagentItemKind,
    pub text: String,
    pub text_truncated: bool,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub blob_sha256: Option<String>,
    pub created_at: i64,
}

/// A snapshot a turn or a rollback captured for later restoration.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
pub struct CheckpointRecord {
    pub checkpoint_id: String,
    pub thread_id: String,
    pub turn_id: String,
    pub kind: CheckpointKind,
    pub created_at: i64,
    pub skipped_files: Vec<String>,
}

/// Outcome of a checkpoint restore request.
///
/// An unconfirmed request reports the skipped files that block the restore and performs no
/// mutation, so `pre_rollback_checkpoint_id` and `rolled_back_turn_ids` stay empty.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
pub struct CheckpointRestoreResult {
    pub confirmation_required: bool,
    pub affected_skipped_files: Vec<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub pre_rollback_checkpoint_id: Option<String>,
    pub rolled_back_turn_ids: Vec<String>,
}

/// Outcome of undoing the latest rollback of a thread.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
pub struct CheckpointUndoResult {
    pub thread_id: String,
    pub restored_pre_rollback_checkpoint_id: String,
    pub restored_turn_ids: Vec<String>,
}

/// The reordered ordinary queue of a thread, in dense position order.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
pub struct QueueReorderResult {
    pub thread_id: String,
    pub queued_turns: Vec<Turn>,
}

/// Outcome of promoting a queued turn to steer.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
pub struct PromoteToSteerResult {
    pub turn: Turn,
    pub dispatch: PromoteDispatchOutcome,
    pub queue_held: bool,
}

/// One normalized command of a repository Quick Action.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
pub struct QuickActionCommand {
    pub action_id: String,
    pub command: String,
    pub args: Vec<String>,
    pub cwd: String,
    pub env: BTreeMap<String, String>,
}

wire_enum! {
    /// Lifecycle of one setup action on a newly created isolated worktree.
    #[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
    WorktreeSetupStatus {
        Running => "running",
        PendingApproval => "pending_approval",
        Failed => "failed",
        Succeeded => "succeeded",
    }
}

/// One setup action attached to a freshly created isolated worktree.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
pub struct WorktreeSetupAction {
    pub action_id: String,
    pub commands: Vec<QuickActionCommand>,
    pub status: WorktreeSetupStatus,
    /// Terminal session running the action, when one was started.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub pty_session_id: Option<String>,
    /// Whether the action's terminal output is still retrievable.
    pub output_available: bool,
    /// Why the action failed or why its output is unavailable.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub reason: Option<String>,
}

/// Timeline payload describing the checkout and ordered setup actions of a new worktree.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
pub struct WorktreeSetupPayload {
    pub branch: String,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub base_branch: Option<String>,
    pub path: String,
    pub setup_actions: Vec<WorktreeSetupAction>,
}

/// A repository Quick Action as declared by an untrusted workspace config file.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
pub struct QuickActionSummary {
    pub action_id: String,
    pub title: String,
    pub description: String,
    pub commands: Vec<QuickActionCommand>,
    pub trust: QuickActionTrustStatus,
}

/// A fail-safe remark raised while reading an untrusted workspace config file.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
pub struct TrustWarning {
    pub action_id: String,
    pub message: String,
}

/// A persisted Quick Action approval request and its immutable command snapshot.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
pub struct ActionApproval {
    pub approval_id: String,
    pub workspace_id: String,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub thread_id: Option<String>,
    pub action_id: String,
    pub command_sha256: String,
    pub canonical_commands: Vec<String>,
    pub status: ActionApprovalStatus,
}

/// Outcome of a Quick Action run, tagged by `outcome`.
///
/// An unrecognized `outcome` degrades to the `Unknown` fallback, while a known outcome with a
/// malformed payload is still rejected.
#[derive(Serialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(tag = "outcome", rename_all = "snake_case")]
#[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
pub enum QuickActionRunResult {
    Started {
        workspace_id: String,
        action_id: String,
        pty_session_id: String,
    },
    ApprovalRequired {
        workspace_id: String,
        approval: ActionApproval,
    },
    /// Forward-compatibility fallback for outcomes introduced by a newer host.
    #[default]
    Unknown,
}

/// Wire outcome tags this build understands, matching [`QuickActionRunResult`]'s renaming.
const KNOWN_QUICK_ACTION_OUTCOMES: &[&str] = &["started", "approval_required"];

/// Decodable mirror of the known [`QuickActionRunResult`] variants.
#[derive(Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
enum KnownQuickActionRunResult {
    Started {
        workspace_id: String,
        action_id: String,
        pty_session_id: String,
    },
    ApprovalRequired {
        workspace_id: String,
        approval: ActionApproval,
    },
}

impl From<KnownQuickActionRunResult> for QuickActionRunResult {
    fn from(result: KnownQuickActionRunResult) -> Self {
        match result {
            KnownQuickActionRunResult::Started {
                workspace_id,
                action_id,
                pty_session_id,
            } => Self::Started {
                workspace_id,
                action_id,
                pty_session_id,
            },
            KnownQuickActionRunResult::ApprovalRequired {
                workspace_id,
                approval,
            } => Self::ApprovalRequired {
                workspace_id,
                approval,
            },
        }
    }
}

impl<'de> Deserialize<'de> for QuickActionRunResult {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let value = Value::deserialize(deserializer)?;
        if value
            .get("outcome")
            .and_then(Value::as_str)
            .is_some_and(|outcome| !KNOWN_QUICK_ACTION_OUTCOMES.contains(&outcome))
        {
            return Ok(Self::Unknown);
        }
        serde_json::from_value::<KnownQuickActionRunResult>(value)
            .map(Into::into)
            .map_err(serde::de::Error::custom)
    }
}

/// Reply to a persisted Quick Action approval decision.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
pub struct ActionApprovalRespondResult {
    pub approval: ActionApproval,
    pub workspace_id: String,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub pty_session_id: Option<String>,
}

/// The commit a workspace merge produced on the target branch.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
pub struct WorkspaceMergeResult {
    pub workspace: Workspace,
    pub target_branch: String,
    pub merged_commit_sha: String,
}

/// The commit-and-merge a finish request produced and the cleaned workspace it left behind.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
pub struct WorkspaceFinishResult {
    pub workspace: Workspace,
    pub target_branch: String,
    pub committed: bool,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub commit_sha: Option<String>,
    pub merged_commit_sha: String,
    pub cancelled_approval_ids: Vec<String>,
}

/// The checkout a reopen request restored and what it had to reconstruct.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
pub struct WorkspaceReopenResult {
    pub workspace: Workspace,
    /// The recorded branch was gone and was created again from `base_branch`.
    pub branch_recreated: bool,
    /// The existing branch head was already contained in the base before this reopen.
    ///
    /// A recreated branch reports false: no prior work was integrated.
    pub branch_integrated: bool,
}

/// The workspace left behind by a clean request and the approvals it cancelled.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
pub struct WorkspaceCleanResult {
    pub workspace: Workspace,
    pub cancelled_approval_ids: Vec<String>,
}

/// Provider-reported context compaction, persisted as a divider rather than tool work.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
pub struct ContextCompactionPayload {
    #[serde(default)]
    #[ts(optional = nullable)]
    pub before_tokens: Option<u64>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub after_tokens: Option<u64>,
    pub failed: bool,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub reason: Option<String>,
}

/// A structured timeline entry derived from provider or orchestrator state.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
pub struct Activity {
    pub activity_id: String,
    pub thread_id: String,
    pub turn_id: Option<String>,
    pub kind: ActivityKind,
    pub summary: String,
    #[ts(type = "unknown")]
    pub payload: Value,
    pub created_at: i64,
}

wire_enum! {
    /// The family of work a background task represents.
    #[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
    BackgroundTaskKind {
        CliDelegation => "cli_delegation",
        Script => "script",
        Verification => "verification",
        ProviderJob => "provider_job",
        LongRunningCommand => "long_running_command",
        LocalService => "local_service",
    }
}

wire_enum! {
    /// Lifecycle of one background task.
    #[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
    BackgroundTaskStatus {
        Running => "running",
        Completed => "completed",
        Failed => "failed",
        Cancelled => "cancelled",
    }
}

wire_enum! {
    /// Where a background task was observed.
    #[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
    BackgroundTaskSource {
        ProviderTool => "provider_tool",
        ProviderJob => "provider_job",
    }
}

/// One long-running piece of work observed under a thread's turn.
///
/// The summary is a projection of a provider tool call or provider-native background job, bounded
/// for the wire: command and preview are truncated, while the complete output stays addressable
/// through `output_blob_sha256`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
pub struct BackgroundTaskSummary {
    pub task_id: String,
    pub thread_id: String,
    pub turn_id: String,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub turn_ordinal: Option<i64>,
    pub kind: BackgroundTaskKind,
    pub source: BackgroundTaskSource,
    pub status: BackgroundTaskStatus,
    pub title: String,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub badge: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub command: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub cwd: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub output_preview: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub output_blob_sha256: Option<String>,
    #[serde(default)]
    pub output_truncated: bool,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub exit_code: Option<i32>,
    #[serde(default)]
    pub returned_to_session: bool,
    #[serde(default)]
    pub can_cancel: bool,
    pub started_at: i64,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub finished_at: Option<i64>,
    pub updated_at: i64,
}

/// Everything a host pushes to subscribed clients over `/ws/rpc`.
///
/// An unrecognized `type` degrades to the `Unknown` fallback, while a known type with a malformed
/// payload is still rejected.
#[derive(Serialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(tag = "type", rename_all = "snake_case")]
#[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
pub enum ServerEvent {
    ThreadCreated {
        thread: Thread,
    },
    ThreadUpdated {
        thread: Thread,
    },
    TurnQueued {
        turn: Turn,
    },
    TurnStarted {
        turn: Turn,
    },
    TurnUpdated {
        turn: Turn,
    },
    TurnCompleted {
        turn: Turn,
    },
    TurnInterrupted {
        thread_id: String,
        turn_id: String,
    },
    TextDelta {
        thread_id: String,
        turn_id: String,
        delta_seq: u64,
        text: String,
        #[serde(default)]
        #[ts(optional = nullable)]
        segment_id: Option<String>,
    },
    ReasoningDelta {
        thread_id: String,
        turn_id: String,
        delta_seq: u64,
        text: String,
        #[serde(default)]
        #[ts(optional = nullable)]
        segment_id: Option<String>,
    },
    TurnHotSnapshot {
        thread_id: String,
        snapshot: TurnHotSnapshot,
    },
    ToolProgress {
        thread_id: String,
        turn_id: String,
        progress: ToolCallProgress,
    },
    SubagentStarted {
        run: SubagentRun,
    },
    SubagentDelta {
        thread_id: String,
        subagent_id: String,
        item: SubagentItem,
    },
    SubagentCompleted {
        thread_id: String,
        run: SubagentRun,
    },
    Activity {
        activity: Activity,
    },
    ApprovalRequested {
        approval: Approval,
    },
    ApprovalResolved {
        approval: Approval,
    },
    QueueChanged {
        thread_id: String,
        queue_held: bool,
        queued_turn_ids: Vec<String>,
    },
    AuthRequired {
        thread_id: String,
        provider: String,
        message: String,
    },
    ThreadResyncRequired {
        thread_id: String,
    },
    Checkpoint {
        thread_id: String,
        turn_id: String,
        checkpoint_id: String,
        #[serde(default)]
        #[ts(optional = nullable)]
        progress_summary: Option<String>,
    },
    WorkspaceUpdated {
        workspace: Workspace,
    },
    WorkspaceFilesChanged {
        workspace_id: String,
    },
    CheckpointCreated {
        checkpoint: CheckpointRecord,
    },
    CheckpointRestored {
        thread_id: String,
        restore_mode: RestoreMode,
        #[serde(default)]
        rolled_back_turn_ids: Vec<String>,
        #[serde(default)]
        restored_turn_ids: Vec<String>,
    },
    ActionApprovalRequested {
        approval: ActionApproval,
        workspace_id: String,
        #[serde(default)]
        #[ts(optional = nullable)]
        pty_session_id: Option<String>,
    },
    ActionApprovalResolved {
        approval: ActionApproval,
        workspace_id: String,
        #[serde(default)]
        #[ts(optional = nullable)]
        pty_session_id: Option<String>,
    },
    QuickActionsUpdated {
        workspace_id: String,
    },
    ThreadRenamed {
        thread: Thread,
    },
    ThreadDeleted {
        thread_id: String,
    },
    ProjectDeleted {
        project_id: String,
    },
    PullRequestsUpdated {
        thread_id: String,
        pull_requests: Vec<PullRequestRecord>,
    },
    RemoteHostsUpdated {
        hosts: Vec<RemoteHostSummary>,
    },
    BackgroundTaskUpdated {
        task: BackgroundTaskSummary,
    },
    /// A freshly discovered provider catalog replaced the one a client last saw.
    ProvidersUpdated {
        providers: Vec<ProviderSummary>,
    },
    /// The effective filesystem access or grants of a thread changed.
    ThreadAccessScopeUpdated {
        scope: SessionAccessScope,
    },
    /// The host-level default access scope for new sessions changed.
    HostAccessScopeDefaultsUpdated {
        defaults: HostAccessScopeDefaults,
    },
    /// The sandbox denied an operation during a turn.
    SandboxViolationObserved {
        thread_id: String,
        turn_id: String,
        violation: SandboxViolationRecord,
    },
    /// The built-in SSH agent needs an operator decision to sign for one key.
    SshSignRequested {
        request: SshSignRequest,
    },
    /// A pending SSH signing request reached a decision or expired.
    SshSignResolved {
        request_id: String,
        decision: SshSignDecision,
    },
    /// Forward-compatibility fallback for event types introduced by a newer peer.
    #[default]
    Unknown,
}

/// Wire tags this build understands, matching [`ServerEvent`]'s `snake_case` renaming.
const KNOWN_SERVER_EVENT_TAGS: &[&str] = &[
    "thread_created",
    "thread_updated",
    "turn_queued",
    "turn_started",
    "turn_updated",
    "turn_completed",
    "turn_interrupted",
    "text_delta",
    "reasoning_delta",
    "turn_hot_snapshot",
    "tool_progress",
    "subagent_started",
    "subagent_delta",
    "subagent_completed",
    "activity",
    "approval_requested",
    "approval_resolved",
    "queue_changed",
    "auth_required",
    "thread_resync_required",
    "checkpoint",
    "workspace_updated",
    "workspace_files_changed",
    "checkpoint_created",
    "checkpoint_restored",
    "action_approval_requested",
    "action_approval_resolved",
    "quick_actions_updated",
    "thread_renamed",
    "thread_deleted",
    "project_deleted",
    "pull_requests_updated",
    "remote_hosts_updated",
    "background_task_updated",
    "providers_updated",
    "thread_access_scope_updated",
    "host_access_scope_defaults_updated",
    "sandbox_violation_observed",
    "ssh_sign_requested",
    "ssh_sign_resolved",
];

/// Decodable mirror of the known [`ServerEvent`] variants.
#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum KnownServerEvent {
    ThreadCreated {
        thread: Thread,
    },
    ThreadUpdated {
        thread: Thread,
    },
    TurnQueued {
        turn: Turn,
    },
    TurnStarted {
        turn: Turn,
    },
    TurnUpdated {
        turn: Turn,
    },
    TurnCompleted {
        turn: Turn,
    },
    TurnInterrupted {
        thread_id: String,
        turn_id: String,
    },
    TextDelta {
        thread_id: String,
        turn_id: String,
        delta_seq: u64,
        text: String,
        #[serde(default)]
        segment_id: Option<String>,
    },
    ReasoningDelta {
        thread_id: String,
        turn_id: String,
        delta_seq: u64,
        text: String,
        #[serde(default)]
        segment_id: Option<String>,
    },
    TurnHotSnapshot {
        thread_id: String,
        snapshot: TurnHotSnapshot,
    },
    ToolProgress {
        thread_id: String,
        turn_id: String,
        progress: ToolCallProgress,
    },
    SubagentStarted {
        run: SubagentRun,
    },
    SubagentDelta {
        thread_id: String,
        subagent_id: String,
        item: SubagentItem,
    },
    SubagentCompleted {
        thread_id: String,
        run: SubagentRun,
    },
    Activity {
        activity: Activity,
    },
    ApprovalRequested {
        approval: Approval,
    },
    ApprovalResolved {
        approval: Approval,
    },
    QueueChanged {
        thread_id: String,
        queue_held: bool,
        queued_turn_ids: Vec<String>,
    },
    AuthRequired {
        thread_id: String,
        provider: String,
        message: String,
    },
    ThreadResyncRequired {
        thread_id: String,
    },
    Checkpoint {
        thread_id: String,
        turn_id: String,
        checkpoint_id: String,
        #[serde(default)]
        progress_summary: Option<String>,
    },
    WorkspaceUpdated {
        workspace: Workspace,
    },
    WorkspaceFilesChanged {
        workspace_id: String,
    },
    CheckpointCreated {
        checkpoint: CheckpointRecord,
    },
    CheckpointRestored {
        thread_id: String,
        restore_mode: RestoreMode,
        #[serde(default)]
        rolled_back_turn_ids: Vec<String>,
        #[serde(default)]
        restored_turn_ids: Vec<String>,
    },
    ActionApprovalRequested {
        approval: ActionApproval,
        workspace_id: String,
        #[serde(default)]
        pty_session_id: Option<String>,
    },
    ActionApprovalResolved {
        approval: ActionApproval,
        workspace_id: String,
        #[serde(default)]
        pty_session_id: Option<String>,
    },
    QuickActionsUpdated {
        workspace_id: String,
    },
    ThreadRenamed {
        thread: Thread,
    },
    ThreadDeleted {
        thread_id: String,
    },
    ProjectDeleted {
        project_id: String,
    },
    PullRequestsUpdated {
        thread_id: String,
        pull_requests: Vec<PullRequestRecord>,
    },
    RemoteHostsUpdated {
        hosts: Vec<RemoteHostSummary>,
    },
    BackgroundTaskUpdated {
        task: BackgroundTaskSummary,
    },
    ProvidersUpdated {
        providers: Vec<ProviderSummary>,
    },
    ThreadAccessScopeUpdated {
        scope: SessionAccessScope,
    },
    HostAccessScopeDefaultsUpdated {
        defaults: HostAccessScopeDefaults,
    },
    SandboxViolationObserved {
        thread_id: String,
        turn_id: String,
        violation: SandboxViolationRecord,
    },
    SshSignRequested {
        request: SshSignRequest,
    },
    SshSignResolved {
        request_id: String,
        decision: SshSignDecision,
    },
}

impl From<KnownServerEvent> for ServerEvent {
    fn from(event: KnownServerEvent) -> Self {
        match event {
            KnownServerEvent::ThreadCreated { thread } => Self::ThreadCreated { thread },
            KnownServerEvent::ThreadUpdated { thread } => Self::ThreadUpdated { thread },
            KnownServerEvent::TurnQueued { turn } => Self::TurnQueued { turn },
            KnownServerEvent::TurnStarted { turn } => Self::TurnStarted { turn },
            KnownServerEvent::TurnUpdated { turn } => Self::TurnUpdated { turn },
            KnownServerEvent::TurnCompleted { turn } => Self::TurnCompleted { turn },
            KnownServerEvent::TurnInterrupted { thread_id, turn_id } => {
                Self::TurnInterrupted { thread_id, turn_id }
            }
            KnownServerEvent::TextDelta {
                thread_id,
                turn_id,
                delta_seq,
                text,
                segment_id,
            } => Self::TextDelta {
                thread_id,
                turn_id,
                delta_seq,
                text,
                segment_id,
            },
            KnownServerEvent::ReasoningDelta {
                thread_id,
                turn_id,
                delta_seq,
                text,
                segment_id,
            } => Self::ReasoningDelta {
                thread_id,
                turn_id,
                delta_seq,
                text,
                segment_id,
            },
            KnownServerEvent::TurnHotSnapshot {
                thread_id,
                snapshot,
            } => Self::TurnHotSnapshot {
                thread_id,
                snapshot,
            },
            KnownServerEvent::ToolProgress {
                thread_id,
                turn_id,
                progress,
            } => Self::ToolProgress {
                thread_id,
                turn_id,
                progress,
            },
            KnownServerEvent::SubagentStarted { run } => Self::SubagentStarted { run },
            KnownServerEvent::SubagentDelta {
                thread_id,
                subagent_id,
                item,
            } => Self::SubagentDelta {
                thread_id,
                subagent_id,
                item,
            },
            KnownServerEvent::SubagentCompleted { thread_id, run } => {
                Self::SubagentCompleted { thread_id, run }
            }
            KnownServerEvent::Activity { activity } => Self::Activity { activity },
            KnownServerEvent::ApprovalRequested { approval } => {
                Self::ApprovalRequested { approval }
            }
            KnownServerEvent::ApprovalResolved { approval } => Self::ApprovalResolved { approval },
            KnownServerEvent::QueueChanged {
                thread_id,
                queue_held,
                queued_turn_ids,
            } => Self::QueueChanged {
                thread_id,
                queue_held,
                queued_turn_ids,
            },
            KnownServerEvent::AuthRequired {
                thread_id,
                provider,
                message,
            } => Self::AuthRequired {
                thread_id,
                provider,
                message,
            },
            KnownServerEvent::ThreadResyncRequired { thread_id } => {
                Self::ThreadResyncRequired { thread_id }
            }
            KnownServerEvent::Checkpoint {
                thread_id,
                turn_id,
                checkpoint_id,
                progress_summary,
            } => Self::Checkpoint {
                thread_id,
                turn_id,
                checkpoint_id,
                progress_summary,
            },
            KnownServerEvent::WorkspaceUpdated { workspace } => {
                Self::WorkspaceUpdated { workspace }
            }
            KnownServerEvent::WorkspaceFilesChanged { workspace_id } => {
                Self::WorkspaceFilesChanged { workspace_id }
            }
            KnownServerEvent::CheckpointCreated { checkpoint } => {
                Self::CheckpointCreated { checkpoint }
            }
            KnownServerEvent::CheckpointRestored {
                thread_id,
                restore_mode,
                rolled_back_turn_ids,
                restored_turn_ids,
            } => Self::CheckpointRestored {
                thread_id,
                restore_mode,
                rolled_back_turn_ids,
                restored_turn_ids,
            },
            KnownServerEvent::ActionApprovalRequested {
                approval,
                workspace_id,
                pty_session_id,
            } => Self::ActionApprovalRequested {
                approval,
                workspace_id,
                pty_session_id,
            },
            KnownServerEvent::ActionApprovalResolved {
                approval,
                workspace_id,
                pty_session_id,
            } => Self::ActionApprovalResolved {
                approval,
                workspace_id,
                pty_session_id,
            },
            KnownServerEvent::QuickActionsUpdated { workspace_id } => {
                Self::QuickActionsUpdated { workspace_id }
            }
            KnownServerEvent::ThreadRenamed { thread } => Self::ThreadRenamed { thread },
            KnownServerEvent::ThreadDeleted { thread_id } => Self::ThreadDeleted { thread_id },
            KnownServerEvent::ProjectDeleted { project_id } => Self::ProjectDeleted { project_id },
            KnownServerEvent::PullRequestsUpdated {
                thread_id,
                pull_requests,
            } => Self::PullRequestsUpdated {
                thread_id,
                pull_requests,
            },
            KnownServerEvent::RemoteHostsUpdated { hosts } => Self::RemoteHostsUpdated { hosts },
            KnownServerEvent::BackgroundTaskUpdated { task } => {
                Self::BackgroundTaskUpdated { task }
            }
            KnownServerEvent::ProvidersUpdated { providers } => {
                Self::ProvidersUpdated { providers }
            }
            KnownServerEvent::ThreadAccessScopeUpdated { scope } => {
                Self::ThreadAccessScopeUpdated { scope }
            }
            KnownServerEvent::HostAccessScopeDefaultsUpdated { defaults } => {
                Self::HostAccessScopeDefaultsUpdated { defaults }
            }
            KnownServerEvent::SandboxViolationObserved {
                thread_id,
                turn_id,
                violation,
            } => Self::SandboxViolationObserved {
                thread_id,
                turn_id,
                violation,
            },
            KnownServerEvent::SshSignRequested { request } => Self::SshSignRequested { request },
            KnownServerEvent::SshSignResolved {
                request_id,
                decision,
            } => Self::SshSignResolved {
                request_id,
                decision,
            },
        }
    }
}

impl<'de> Deserialize<'de> for ServerEvent {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let value = Value::deserialize(deserializer)?;
        if value
            .get("type")
            .and_then(Value::as_str)
            .is_some_and(|tag| !KNOWN_SERVER_EVENT_TAGS.contains(&tag))
        {
            return Ok(Self::Unknown);
        }
        serde_json::from_value::<KnownServerEvent>(value)
            .map(Into::into)
            .map_err(serde::de::Error::custom)
    }
}
