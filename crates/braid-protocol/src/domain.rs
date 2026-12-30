//! Domain projections, lifecycle enums, approvals and server-pushed events.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use ts_rs::TS;

use crate::agent_team::{
    AgentTeamPlaybookRun, AgentTeamPolicy, AgentTeamWorkerHotSnapshot, AgentTeamWorkerItem,
    AgentTeamWorkerSummary, AgentTeamWorkerTurn, AgentTeamWorkerTurnDelta, ThreadArtifact,
};
use crate::browser::{
    BrowserActionKind, BrowserApproval, BrowserDownload, BrowserDownloadProgress, BrowserSession,
    BrowserSpace, BrowserSubagentRun, BrowserSubagentStep, ControlLease,
};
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
    /// Collaboration mode of one thread.
    #[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
    ThreadTeamMode {
        Standard => "standard",
        Orchestrator => "orchestrator",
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
    /// When a new isolated worktree allows the first message to be dispatched relative to setup.
    #[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
    WorktreeSetupStartup {
        Wait => "wait",
        Immediate => "immediate",
    }
}

wire_enum! {
    /// Durable setup gate of a workspace whose first turn waits for worktree setup.
    #[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
    WorkspaceSetupGate {
        None => "none",
        Waiting => "waiting",
        Skipped => "skipped",
    }
}

wire_enum! {
    /// Cleanup risk class of one worktree resource row.
    #[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
    WorktreeRisk {
        Main => "main",
        Safe => "safe",
        Unmerged => "unmerged",
        Dirty => "dirty",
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
    }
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
    /// Durable setup gate that holds the first turn while worktree setup runs.
    #[serde(default)]
    #[ts(as = "Option<WorkspaceSetupGate>")]
    #[ts(optional)]
    pub setup_gate: WorkspaceSetupGate,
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
    /// Host commit time (epoch ms) when the most recent run returned this thread to idle; cleared
    /// while a run is active or after a failure/interruption.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub completed_at: Option<i64>,
    /// Thread this conversation was forked from, when it was created by a fork.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub forked_from_thread_id: Option<String>,
    /// Latest reported occupancy of the thread's current model context window.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub context_usage: Option<ContextUsage>,
    /// Queued turns waiting behind the active run.
    #[serde(default)]
    pub queued_count: u32,
    /// Collaboration mode of this thread; older peers omit it and read the fallback.
    #[serde(default)]
    #[ts(as = "Option<ThreadTeamMode>")]
    #[ts(optional)]
    pub team_mode: ThreadTeamMode,
    /// Last completed turn id before a mid-discussion promotion into orchestrator mode.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub promoted_to_orchestrator_after_turn_id: Option<String>,
    /// Number of completed discussion rounds recorded when the thread was promoted.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub promoted_discussion_rounds: Option<u32>,
}

/// Current context-window usage reported by an agent tool for the main session.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
pub struct ContextUsage {
    pub used_tokens: u64,
    pub window_tokens: u64,
}

wire_enum! {
    /// Kind of background work a live turn wait is waiting on.
    #[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
    TurnWaitKind {
        Subagent => "subagent",
        BackgroundCommand => "background_command",
        AwaitedSubagent => "awaited_subagent",
    }
}

wire_enum! {
    /// What started a persisted turn.
    #[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
    TurnOrigin {
        User => "user",
        BackgroundWake => "background_wake",
        DirectedWake => "directed_wake",
        DelegationRecord => "delegation_record",
    }
}

wire_enum! {
    /// What produced a host-directed wake turn.
    #[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
    DirectedWakeSource {
        BackgroundTask => "background_task",
        AgentTeamFeedback => "agent_team_feedback",
        AgentTeamDecision => "agent_team_decision",
    }
}

/// Bounded projection of the background wait a live turn is currently blocked on.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
pub struct TurnWaitSummary {
    pub wait_id: String,
    pub kind: TurnWaitKind,
    pub summary: String,
    pub started_at: i64,
    pub last_activity_at: i64,
    pub deadline_at: i64,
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
    /// What started this turn; absent on older peers and ordinary user turns.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub origin: Option<TurnOrigin>,
    /// Source turn whose background job woke this turn, when it was created by a provider wake.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub wake_of_turn_id: Option<String>,
    /// Source of a host-directed wake turn, distinguishing background tasks from Agent Team feedback.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub wake_source: Option<DirectedWakeSource>,
    pub usage: Option<TurnUsage>,
    pub error_code: Option<String>,
    /// Human-readable failure message recorded when the turn failed.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub error_message: Option<String>,
    /// Active background wait the turn is blocked on, absent when the turn is not waiting.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub wait: Option<TurnWaitSummary>,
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
    /// Summed model generation time for the turn in milliseconds, when the provider reports
    /// per-step timing. Excludes tool execution and other gaps between provider requests.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub generation_ms: Option<u64>,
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
    /// Agent Team worker the approval belongs to, when an Agent Worker raised it.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub agent_team_worker_id: Option<String>,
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
    #[serde(default)]
    #[ts(optional = nullable)]
    pub browser_session_id: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub browser_run_id: Option<String>,
    #[serde(default)]
    pub isolated_browser_only: bool,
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
    #[serde(default)]
    #[ts(optional = nullable)]
    pub browser_session_id: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub browser_run_id: Option<String>,
    #[serde(default)]
    pub isolated_browser_only: bool,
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
            browser_session_id: run.browser_session_id,
            browser_run_id: run.browser_run_id,
            isolated_browser_only: run.isolated_browser_only,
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
    /// Whether one line-anchored review note is still open or has been resolved.
    #[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
    ReviewNoteStatus {
        Open => "open",
        Resolved => "resolved",
    }
}

wire_enum! {
    /// Which side of a unified diff a review note anchors to.
    #[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
    ReviewNoteSide {
        Old => "old",
        New => "new",
    }
}

/// One host-persisted, line-anchored note on a workspace diff.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
pub struct ReviewNote {
    pub note_id: String,
    pub project_id: String,
    pub workspace_id: String,
    pub path: String,
    pub side: ReviewNoteSide,
    pub start_line: i64,
    pub end_line: i64,
    pub snippet: String,
    pub body: String,
    pub status: ReviewNoteStatus,
    pub created_at: i64,
    pub updated_at: i64,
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

/// One worktree bootstrap entry that could not be materialized, with its reason.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
pub struct WorktreeBootstrapSkipped {
    pub path: String,
    pub reason: String,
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
    /// Gitignored entries copied from the project's primary checkout.
    #[ts(as = "Option<Vec<String>>")]
    #[ts(optional)]
    pub bootstrap_copied: Vec<String>,
    /// Gitignored directories symlinked from the project's primary checkout.
    #[ts(as = "Option<Vec<String>>")]
    #[ts(optional)]
    pub bootstrap_linked: Vec<String>,
    /// Bootstrap entries skipped with their reason.
    #[ts(as = "Option<Vec<WorktreeBootstrapSkipped>>")]
    #[ts(optional)]
    pub bootstrap_skipped: Vec<WorktreeBootstrapSkipped>,
    /// Startup policy declared by the workspace config; defaults to `wait`.
    #[ts(as = "Option<WorktreeSetupStartup>")]
    #[ts(optional)]
    pub setup_startup: WorktreeSetupStartup,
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

/// The commit an explicit workspace commit created.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
pub struct WorkspaceCommitResult {
    pub workspace: Workspace,
    pub commit_sha: String,
}

/// The branch an explicit workspace push published.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
pub struct WorkspacePushResult {
    pub workspace: Workspace,
    pub branch: String,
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
        HostService => "host_service",
    }
}

wire_enum! {
    /// How a background task relates to the work that spawned it.
    #[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
    BackgroundTaskClass {
        Service => "service",
        Task => "task",
        HostService => "host_service",
    }
}

wire_enum! {
    /// Which cross-turn wake a background task may trigger.
    #[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
    BackgroundTaskWakePolicy {
        Never => "never",
        NotifyOnly => "notify_only",
        OnCompletion => "on_completion",
        OnFailure => "on_failure",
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
    #[serde(default)]
    pub class: BackgroundTaskClass,
    #[serde(default)]
    pub wake_policy: BackgroundTaskWakePolicy,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub service_url: Option<String>,
    #[serde(default)]
    pub service_ready: bool,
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
    BrowserSpaceUpdated {
        space: BrowserSpace,
    },
    BrowserSessionUpdated {
        session: BrowserSession,
    },
    /// An agent opened a new built-in browser session or navigated one, distinct from a human or REST open.
    BrowserSessionOpenedByAgent {
        session: BrowserSession,
        #[serde(default)]
        #[ts(optional = nullable)]
        project_id: Option<String>,
    },
    BrowserLeaseChanged {
        session_id: String,
        #[serde(default)]
        #[ts(optional = nullable)]
        lease: Option<ControlLease>,
    },
    BrowserApprovalRequested {
        approval: BrowserApproval,
    },
    BrowserApprovalResolved {
        approval: BrowserApproval,
    },
    BrowserDownloadUpdated {
        download: BrowserDownload,
    },
    BrowserRuntimeDownloadProgress {
        progress: BrowserDownloadProgress,
    },
    BrowserSubagentUpdated {
        run: BrowserSubagentRun,
    },
    BrowserSubagentStepRecorded {
        run_id: String,
        step: BrowserSubagentStep,
    },
    BrowserAgentCursor {
        session_id: String,
        x: f64,
        y: f64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional = nullable)]
        action_kind: Option<BrowserActionKind>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional = nullable)]
        label: Option<String>,
        timestamp_ms: i64,
    },
    AgentTeamWorkerUpdated {
        worker: Box<AgentTeamWorkerSummary>,
    },
    AgentTeamWorkerItemAppended {
        item: AgentTeamWorkerItem,
    },
    AgentTeamGuardrailBlocked {
        worker_id: String,
        reason: String,
        detail: String,
    },
    AgentTeamPolicyUpdated {
        policy: AgentTeamPolicy,
    },
    AgentTeamWorkerTurnUpdated {
        turn: AgentTeamWorkerTurn,
    },
    AgentTeamWorkerTurnDelta {
        delta: Box<AgentTeamWorkerTurnDelta>,
    },
    AgentTeamWorkerHotSnapshot {
        snapshot: AgentTeamWorkerHotSnapshot,
    },
    AgentTeamPlaybookRunUpdated {
        run: AgentTeamPlaybookRun,
    },
    ThreadArtifactUpdated {
        artifact: ThreadArtifact,
    },
    ThreadArtifactDeleted {
        thread_id: String,
        artifact_id: String,
    },
    /// The host's installed plugin set, settings or catalog state changed.
    PluginsChanged {
        #[serde(default)]
        revision: u64,
        #[serde(default)]
        reason: String,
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
    "browser_space_updated",
    "browser_session_updated",
    "browser_session_opened_by_agent",
    "browser_lease_changed",
    "browser_approval_requested",
    "browser_approval_resolved",
    "browser_download_updated",
    "browser_runtime_download_progress",
    "browser_subagent_updated",
    "browser_subagent_step_recorded",
    "browser_agent_cursor",
    "agent_team_worker_updated",
    "agent_team_worker_item_appended",
    "agent_team_guardrail_blocked",
    "agent_team_policy_updated",
    "agent_team_worker_turn_updated",
    "agent_team_worker_turn_delta",
    "agent_team_worker_hot_snapshot",
    "agent_team_playbook_run_updated",
    "thread_artifact_updated",
    "thread_artifact_deleted",
    "plugins_changed",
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
    BrowserSpaceUpdated {
        space: BrowserSpace,
    },
    BrowserSessionUpdated {
        session: BrowserSession,
    },
    BrowserSessionOpenedByAgent {
        session: BrowserSession,
        #[serde(default)]
        project_id: Option<String>,
    },
    BrowserLeaseChanged {
        session_id: String,
        #[serde(default)]
        lease: Option<ControlLease>,
    },
    BrowserApprovalRequested {
        approval: BrowserApproval,
    },
    BrowserApprovalResolved {
        approval: BrowserApproval,
    },
    BrowserDownloadUpdated {
        download: BrowserDownload,
    },
    BrowserRuntimeDownloadProgress {
        progress: BrowserDownloadProgress,
    },
    BrowserSubagentUpdated {
        run: BrowserSubagentRun,
    },
    BrowserSubagentStepRecorded {
        run_id: String,
        step: BrowserSubagentStep,
    },
    BrowserAgentCursor {
        session_id: String,
        x: f64,
        y: f64,
        #[serde(default)]
        action_kind: Option<BrowserActionKind>,
        #[serde(default)]
        label: Option<String>,
        timestamp_ms: i64,
    },
    AgentTeamWorkerUpdated {
        worker: Box<AgentTeamWorkerSummary>,
    },
    AgentTeamWorkerItemAppended {
        item: AgentTeamWorkerItem,
    },
    AgentTeamGuardrailBlocked {
        worker_id: String,
        reason: String,
        detail: String,
    },
    AgentTeamPolicyUpdated {
        policy: AgentTeamPolicy,
    },
    AgentTeamWorkerTurnUpdated {
        turn: AgentTeamWorkerTurn,
    },
    AgentTeamWorkerTurnDelta {
        delta: Box<AgentTeamWorkerTurnDelta>,
    },
    AgentTeamWorkerHotSnapshot {
        snapshot: AgentTeamWorkerHotSnapshot,
    },
    AgentTeamPlaybookRunUpdated {
        run: AgentTeamPlaybookRun,
    },
    ThreadArtifactUpdated {
        artifact: ThreadArtifact,
    },
    ThreadArtifactDeleted {
        thread_id: String,
        artifact_id: String,
    },
    PluginsChanged {
        #[serde(default)]
        revision: u64,
        #[serde(default)]
        reason: String,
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
            KnownServerEvent::BrowserSpaceUpdated { space } => Self::BrowserSpaceUpdated { space },
            KnownServerEvent::BrowserSessionUpdated { session } => {
                Self::BrowserSessionUpdated { session }
            }
            KnownServerEvent::BrowserSessionOpenedByAgent {
                session,
                project_id,
            } => Self::BrowserSessionOpenedByAgent {
                session,
                project_id,
            },
            KnownServerEvent::BrowserLeaseChanged { session_id, lease } => {
                Self::BrowserLeaseChanged { session_id, lease }
            }
            KnownServerEvent::BrowserApprovalRequested { approval } => {
                Self::BrowserApprovalRequested { approval }
            }
            KnownServerEvent::BrowserApprovalResolved { approval } => {
                Self::BrowserApprovalResolved { approval }
            }
            KnownServerEvent::BrowserDownloadUpdated { download } => {
                Self::BrowserDownloadUpdated { download }
            }
            KnownServerEvent::BrowserRuntimeDownloadProgress { progress } => {
                Self::BrowserRuntimeDownloadProgress { progress }
            }
            KnownServerEvent::BrowserSubagentUpdated { run } => {
                Self::BrowserSubagentUpdated { run }
            }
            KnownServerEvent::BrowserSubagentStepRecorded { run_id, step } => {
                Self::BrowserSubagentStepRecorded { run_id, step }
            }
            KnownServerEvent::BrowserAgentCursor {
                session_id,
                x,
                y,
                action_kind,
                label,
                timestamp_ms,
            } => Self::BrowserAgentCursor {
                session_id,
                x,
                y,
                action_kind,
                label,
                timestamp_ms,
            },
            KnownServerEvent::AgentTeamWorkerUpdated { worker } => {
                Self::AgentTeamWorkerUpdated { worker }
            }
            KnownServerEvent::AgentTeamWorkerItemAppended { item } => {
                Self::AgentTeamWorkerItemAppended { item }
            }
            KnownServerEvent::AgentTeamGuardrailBlocked {
                worker_id,
                reason,
                detail,
            } => Self::AgentTeamGuardrailBlocked {
                worker_id,
                reason,
                detail,
            },
            KnownServerEvent::AgentTeamPolicyUpdated { policy } => {
                Self::AgentTeamPolicyUpdated { policy }
            }
            KnownServerEvent::AgentTeamWorkerTurnUpdated { turn } => {
                Self::AgentTeamWorkerTurnUpdated { turn }
            }
            KnownServerEvent::AgentTeamWorkerTurnDelta { delta } => {
                Self::AgentTeamWorkerTurnDelta { delta }
            }
            KnownServerEvent::AgentTeamWorkerHotSnapshot { snapshot } => {
                Self::AgentTeamWorkerHotSnapshot { snapshot }
            }
            KnownServerEvent::AgentTeamPlaybookRunUpdated { run } => {
                Self::AgentTeamPlaybookRunUpdated { run }
            }
            KnownServerEvent::ThreadArtifactUpdated { artifact } => {
                Self::ThreadArtifactUpdated { artifact }
            }
            KnownServerEvent::ThreadArtifactDeleted {
                thread_id,
                artifact_id,
            } => Self::ThreadArtifactDeleted {
                thread_id,
                artifact_id,
            },
            KnownServerEvent::PluginsChanged { revision, reason } => {
                Self::PluginsChanged { revision, reason }
            }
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
