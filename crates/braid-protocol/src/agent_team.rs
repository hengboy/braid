//! Multi-agent Agent Team thread domain types, agent profiles, workers, turns and playbooks.
//!
//! Protocol v5 vocabulary: an **Agent** is a team member defined by an
//! [`AgentTeamAgentProfile`]; an **Agent Worker** is one running instance represented by an
//! [`AgentTeamWorkerSummary`]; a **Playbook** is a persisted collaboration workflow; and a
//! **Provider** is the underlying coding-agent CLI.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::domain::{
    MergeConflict, ToolCallProgress, ToolFileChange, TurnItem, TurnStatus, TurnUsage, UserMessage,
};

wire_enum! {
    /// Permission policy governing whether an Agent Worker may mutate files.
    #[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
    AgentTeamPermissionPolicy {
        ReadOnly => "read_only",
        AutoWrite => "auto_write",
        IsolatedWrite => "isolated_write",
        FullAccess => "full_access",
    }
}

wire_enum! {
    /// Workspace isolation strategy chosen for one Agent Worker.
    #[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
    AgentTeamIsolationMode {
        SharedRead => "shared_read",
        SharedWrite => "shared_write",
        IsolatedWorktree => "isolated_worktree",
    }
}

wire_enum! {
    /// Origin that initiated an Agent Worker.
    #[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
    AgentTeamTriggerSource {
        LeadMcp => "lead_mcp",
        UserMention => "user_mention",
        CrossReview => "cross_review",
        Playbook => "playbook",
    }
}

wire_enum! {
    /// Persisted lifecycle state of an Agent Worker.
    #[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
    AgentTeamWorkerStatus {
        Queued => "queued",
        Preparing => "preparing",
        Running => "running",
        WaitingApproval => "waiting_approval",
        WaitingDecision => "waiting_decision",
        Completed => "completed",
        Failed => "failed",
        Cancelled => "cancelled",
        Interrupted => "interrupted",
    }
}

wire_enum! {
    /// Resolution state of one worker escalation decision requested from the leader or user.
    #[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
    AgentTeamWorkerDecisionStatus {
        Pending => "pending",
        AnsweredByLeader => "answered_by_leader",
        AnsweredByUser => "answered_by_user",
        Cancelled => "cancelled",
    }
}

wire_enum! {
    /// Kind of progress or decision event emitted by an Agent Worker.
    #[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
    AgentTeamWorkerEventKind {
        Progress => "progress",
        DecisionRequested => "decision_requested",
        DecisionAnswered => "decision_answered",
        LeaderReply => "leader_reply",
    }
}

wire_enum! {
    /// Structured completion verdict reported by an Agent Worker.
    #[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
    AgentTeamVerdict {
        Done => "done",
        Blocked => "blocked",
        Gap => "gap",
        Approved => "approved",
        ChangesRequested => "changes_requested",
    }
}

wire_enum! {
    /// Merge lifecycle of an isolated worktree created for an Agent Worker.
    #[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
    AgentTeamWorktreeMergeState {
        None => "none",
        Pending => "pending",
        Merged => "merged",
        Conflict => "conflict",
        Discarded => "discarded",
    }
}

wire_enum! {
    /// Kind of legacy ordered evidence item emitted inside one Agent Worker.
    #[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
    AgentTeamWorkerItemKind {
        Reasoning => "reasoning",
        AssistantText => "assistant_text",
        ToolCall => "tool_call",
        UserSteer => "user_steer",
        UserFollowup => "user_followup",
        GuardrailBlocked => "guardrail_blocked",
        SystemNote => "system_note",
    }
}

wire_enum! {
    /// How the Main Session context is attached to an Agent Worker task packet.
    #[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
    AgentTeamParentContextMode {
        None => "none",
        Summary => "summary",
        PinnedArtifacts => "pinned_artifacts",
        SummaryAndPinnedArtifacts => "summary_and_pinned_artifacts",
    }
}

wire_enum! {
    /// Kind of structured worker-turn delta delivered on the live stream.
    #[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
    AgentTeamWorkerDeltaKind {
        Text => "text",
        Reasoning => "reasoning",
        Tool => "tool",
        Item => "item",
        Status => "status",
    }
}

wire_enum! {
    /// Badge kind of one persisted thread artifact.
    #[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
    ThreadArtifactKind {
        Spec => "spec",
        Plan => "plan",
        Report => "report",
        Doc => "doc",
    }
}

wire_enum! {
    /// Origin that produced one thread artifact.
    #[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
    ThreadArtifactSource {
        Workspace => "workspace",
        MainSession => "main_session",
        AgentWorker => "agent_worker",
        CardDocument => "card_document",
    }
}

wire_enum! {
    /// Whether a playbook stage runs automatically or waits for a human gate.
    #[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
    AgentTeamPlaybookGateKind {
        Automatic => "automatic",
        HumanConfirm => "human_confirm",
        HumanMerge => "human_merge",
    }
}

wire_enum! {
    /// Lifecycle state of one Agent Team playbook run.
    #[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
    AgentTeamPlaybookRunStatus {
        Running => "running",
        WaitingGate => "waiting_gate",
        Paused => "paused",
        Completed => "completed",
        Failed => "failed",
        Cancelled => "cancelled",
    }
}

wire_enum! {
    /// Lifecycle state of one stage inside an Agent Team playbook run.
    #[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
    AgentTeamPlaybookStageStatus {
        Pending => "pending",
        Active => "active",
        WaitingGate => "waiting_gate",
        Completed => "completed",
        Failed => "failed",
        Skipped => "skipped",
    }
}

/// Structured task delegation packet delivered to an Agent Worker.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
pub struct AgentTeamTaskPacket {
    pub goal: String,
    #[serde(default)]
    pub read_scope: Vec<String>,
    #[serde(default)]
    pub write_scope: Vec<String>,
    #[serde(default)]
    pub anchor_refs: Vec<String>,
    #[serde(default)]
    pub verify_commands: Vec<String>,
    /// Optional capability names the worker requires (`network`, `shell`, `write`, `browser`).
    #[serde(default)]
    #[ts(optional = nullable)]
    pub required_capabilities: Option<Vec<String>>,
    /// Optional per-command accepted exit codes overriding the default `[0]`.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub verify_exit_codes: Option<std::collections::BTreeMap<String, Vec<i32>>>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub expected_verdict: Option<String>,
    /// Inline or line-start worker references that supply upstream context.
    #[serde(default)]
    pub upstream_worker_ids: Vec<String>,
    /// How Main Session context is attached to this worker task packet.
    #[serde(default)]
    pub parent_context_mode: AgentTeamParentContextMode,
    /// Digest of the handoff bundle assembled for this task packet.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub handoff_digest: Option<String>,
    /// Persisted thread artifact ids selected as handoff context.
    #[serde(default)]
    pub artifact_refs: Vec<String>,
    /// Main Session attachment ids attached to the worker.
    #[serde(default)]
    pub attachment_ids: Vec<String>,
    /// Upstream worker whose unmerged worktree is mounted for read-only review.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub workspace_from_worker_id: Option<String>,
}

/// Effective global Agent Team agent profile resolved across builtin and global layers.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
pub struct AgentTeamAgentProfile {
    pub agent_id: String,
    pub display_name: String,
    pub builtin: bool,
    pub provider: String,
    pub model: String,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub reasoning_effort: Option<String>,
    pub permission_policy: AgentTeamPermissionPolicy,
    pub prefer_heterogeneous: bool,
    pub system_prompt: String,
    pub updated_at: i64,
    /// Whether this agent may delegate work to child workers.
    #[serde(default)]
    pub can_delegate: bool,
    /// Maximum nesting depth of workers this agent may delegate before delegation stops.
    #[serde(default)]
    pub max_child_depth: u32,
}

/// Sparse override payload used to create or update one global Agent Team agent profile.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
pub struct AgentTeamAgentUpsertInput {
    pub agent_id: String,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub display_name: Option<String>,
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
    pub prefer_heterogeneous: Option<bool>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub system_prompt: Option<String>,
}

/// Default global concurrency limit for Agent Workers.
pub const DEFAULT_AGENT_TEAM_MAX_CONCURRENCY: u32 = 4;

/// Default maximum cross-review rounds permitted for one agent-team thread.
pub const DEFAULT_AGENT_TEAM_REVIEW_ROUNDS_LIMIT: u32 = 2;

/// Default automatic-merge policy for clean isolated worktrees.
pub const DEFAULT_AGENT_TEAM_AUTO_MERGE_IF_CLEAN: bool = true;

/// Global agent-team scheduling and review policy.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
pub struct AgentTeamPolicy {
    pub max_concurrency: u32,
    pub auto_merge_if_clean: bool,
    pub review_rounds_limit: u32,
    /// Whether finished workers automatically report a summary back to the Main Session.
    #[serde(default = "agent_team_auto_feedback_default")]
    #[ts(as = "Option<bool>")]
    #[ts(optional)]
    pub auto_feedback_to_lead: bool,
}

/// Default of [`AgentTeamPolicy::auto_feedback_to_lead`] for a peer that omits the field.
fn agent_team_auto_feedback_default() -> bool {
    true
}

impl Default for AgentTeamPolicy {
    fn default() -> Self {
        Self {
            max_concurrency: DEFAULT_AGENT_TEAM_MAX_CONCURRENCY,
            auto_merge_if_clean: DEFAULT_AGENT_TEAM_AUTO_MERGE_IF_CLEAN,
            review_rounds_limit: DEFAULT_AGENT_TEAM_REVIEW_ROUNDS_LIMIT,
            auto_feedback_to_lead: true,
        }
    }
}

/// Result of one host-executed verification command in the Agent Worker workspace.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
pub struct AgentTeamVerificationResult {
    pub command: String,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub exit_code: Option<i32>,
    pub passed: bool,
    #[serde(default)]
    pub timed_out: bool,
    pub duration_ms: u64,
    pub output_preview: String,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub log_blob_sha256: Option<String>,
}

/// One failed tool call recorded for an Agent Worker turn.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
pub struct AgentTeamToolFailure {
    pub tool_call_id: String,
    pub name: String,
    pub error: String,
}

/// Deterministic summary of failed tool calls and successful evidence tool calls.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
pub struct AgentTeamToolExecutionSummary {
    #[serde(default)]
    pub failed_calls: Vec<AgentTeamToolFailure>,
    #[serde(default)]
    pub evidence_count: u32,
}

/// Persisted projection of one Agent Worker attached to a parent thread.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
pub struct AgentTeamWorkerSummary {
    pub worker_id: String,
    /// Human-readable short id used by `@worker:<short_id>` mentions.
    #[serde(default)]
    pub short_id: String,
    pub parent_thread_id: String,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub parent_turn_id: Option<String>,
    pub trigger_source: AgentTeamTriggerSource,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub agent_id: Option<String>,
    pub title: String,
    pub provider: String,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub provider_session_id: Option<String>,
    pub model: String,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub reasoning_effort: Option<String>,
    pub permission_policy: AgentTeamPermissionPolicy,
    pub isolation_mode: AgentTeamIsolationMode,
    pub workspace_id: String,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub worktree_branch: Option<String>,
    pub worktree_merge_state: AgentTeamWorktreeMergeState,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub merge_conflict: Option<MergeConflict>,
    pub task_packet: AgentTeamTaskPacket,
    pub status: AgentTeamWorkerStatus,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub verdict: Option<AgentTeamVerdict>,
    /// Verdict parsed from the worker report before host completion gating.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub reported_verdict: Option<AgentTeamVerdict>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub result_summary: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub error_code: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub error_message: Option<String>,
    /// Usage of the most recent worker turn.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub usage: Option<TurnUsage>,
    /// Cumulative usage across every follow-up turn of this worker.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub total_usage: Option<TurnUsage>,
    #[serde(default)]
    pub changed_files: Vec<ToolFileChange>,
    /// Deterministic verification gate results recorded by the host.
    #[serde(default)]
    pub verification_results: Vec<AgentTeamVerificationResult>,
    /// Deterministic summary of failed tool calls and successful evidence tool calls.
    #[serde(default)]
    #[ts(as = "Option<AgentTeamToolExecutionSummary>")]
    #[ts(optional)]
    pub tool_execution: AgentTeamToolExecutionSummary,
    /// Persisted heterogeneous routing explanation when a provider was switched.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub routing_note: Option<String>,
    pub review_round: u32,
    pub summarized_to_lead: bool,
    /// Whether the result was already consumed by an `agent_team_wait` caller.
    #[serde(default)]
    pub consumed_by_wait: bool,
    pub item_count: i64,
    #[serde(default)]
    pub turn_count: i64,
    pub last_sequence: i64,
    pub created_at: i64,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub started_at: Option<i64>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub finished_at: Option<i64>,
    /// Parent worker when this worker was spawned by another Agent Worker.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub parent_worker_id: Option<String>,
    /// Nesting depth of this worker; Main Session spawned workers sit at depth 1.
    #[serde(default)]
    pub depth: u32,
    /// Whether this worker auto-feedbacks its result to its parent when it finishes.
    #[serde(default)]
    pub auto_feedback: bool,
    /// Playbook run that owns this worker, when dispatched by a playbook stage.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub playbook_run_id: Option<String>,
    /// Orchestrator direction this worker executes, when assigned by the leader.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub direction: Option<String>,
    /// Playbook stage that dispatched this worker, when it belongs to one.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub stage_id: Option<String>,
    /// Latest human-readable progress line reported by this worker.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub latest_progress: Option<String>,
    /// Latest progress percentage (0-100) reported by this worker.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub latest_progress_percent: Option<u8>,
    /// Host time (epoch ms) of the latest progress report.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub progress_updated_at: Option<i64>,
    /// Pending escalation decision this worker is waiting on, when it is blocked on one.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub pending_decision: Option<AgentTeamWorkerDecision>,
}

/// One escalation decision requested by an Agent Worker and resolved by the leader or user.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
pub struct AgentTeamWorkerDecision {
    pub decision_id: String,
    pub worker_id: String,
    pub parent_thread_id: String,
    pub turn_ordinal: i64,
    pub question: String,
    #[serde(default)]
    pub options: Vec<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub recommended_option: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub impact: Option<String>,
    #[serde(default)]
    pub status: AgentTeamWorkerDecisionStatus,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub answer_text: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub answered_by: Option<String>,
    pub created_at: i64,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub resolved_at: Option<i64>,
}

/// One progress, decision or leader-reply event recorded for an Agent Worker.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
pub struct AgentTeamWorkerEvent {
    pub event_id: String,
    pub worker_id: String,
    pub parent_thread_id: String,
    #[serde(default)]
    pub kind: AgentTeamWorkerEventKind,
    pub summary: String,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub percent: Option<u32>,
    #[serde(default)]
    #[ts(optional = nullable, type = "Record<string, unknown> | null")]
    pub payload: Option<serde_json::Value>,
    pub created_at: i64,
}

/// One ordered legacy trace item recorded for an Agent Worker.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
pub struct AgentTeamWorkerItem {
    pub worker_id: String,
    pub sequence: i64,
    pub kind: AgentTeamWorkerItemKind,
    pub text: String,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub tool_name: Option<String>,
    pub created_at: i64,
}

/// One structured turn of an Agent Worker, reusing the Main Session item, tool and usage shapes.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
pub struct AgentTeamWorkerTurn {
    pub turn_id: String,
    pub worker_id: String,
    pub ordinal: i64,
    pub status: TurnStatus,
    /// Prompt the user or host sent into this turn.
    #[serde(default)]
    pub user_message: UserMessage,
    /// Ordered items reusing the Main Session [`TurnItem`] shape.
    #[serde(default)]
    pub items: Vec<TurnItem>,
    /// Structured tool calls reusing [`ToolCallProgress`] and [`crate::domain::ToolCallMetadata`].
    #[serde(default)]
    pub tool_calls: Vec<ToolCallProgress>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub usage: Option<TurnUsage>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub assistant_message: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub reasoning_summary: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub error_code: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub error_message: Option<String>,
    #[serde(default)]
    pub auth_required: bool,
    #[serde(default)]
    pub created_at: i64,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub started_at: Option<i64>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub finished_at: Option<i64>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub first_token_at: Option<i64>,
}

/// In-memory merged hot snapshot of a streaming Agent Worker turn.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
pub struct AgentTeamWorkerHotSnapshot {
    pub worker_id: String,
    pub turn_id: String,
    pub delta_seq: u64,
    #[serde(default)]
    pub base_seq: i64,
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
    #[serde(default)]
    #[ts(optional = nullable)]
    pub overflow_blob_sha256: Option<String>,
    pub overflow_truncated: bool,
}

/// One incremental delta event for a streaming Agent Worker turn.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
pub struct AgentTeamWorkerTurnDelta {
    pub worker_id: String,
    pub turn_id: String,
    pub delta_seq: u64,
    pub kind: AgentTeamWorkerDeltaKind,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub segment_id: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub text_delta: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub reasoning_delta: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub item: Option<TurnItem>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub tool: Option<ToolCallProgress>,
    #[serde(default)]
    pub status: Option<TurnStatus>,
    #[serde(default)]
    pub done: bool,
}

/// Persisted thread artifact that can be pinned as default handoff context.
///
/// This type belongs to the generic thread/session model, not to the Agent Team plugin.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
pub struct ThreadArtifact {
    pub artifact_id: String,
    pub thread_id: String,
    pub path: String,
    pub title: String,
    pub kind: ThreadArtifactKind,
    pub source: ThreadArtifactSource,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub source_worker_id: Option<String>,
    pub pinned: bool,
    pub created_at: i64,
    pub updated_at: i64,
}

/// One stage definition inside an Agent Team playbook.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
pub struct AgentTeamPlaybookStageDefinition {
    pub stage_id: String,
    pub title: String,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub description: Option<String>,
    pub gate: AgentTeamPlaybookGateKind,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub agent_id: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub expected_verdict: Option<String>,
}

/// Built-in or custom Agent Team collaboration playbook definition.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
pub struct AgentTeamPlaybookDefinition {
    pub playbook_id: String,
    pub display_name: String,
    pub description: String,
    pub builtin: bool,
    #[serde(default)]
    pub stages: Vec<AgentTeamPlaybookStageDefinition>,
}

/// One business direction planned for the implementation stage.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
pub struct AgentTeamPlanDirection {
    pub direction: String,
    pub goal: String,
    #[serde(default)]
    pub write_scope: Vec<String>,
    #[serde(default)]
    pub verify_commands: Vec<String>,
}

/// Persisted state of one stage inside an Agent Team playbook run.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
pub struct AgentTeamPlaybookStageState {
    pub stage_id: String,
    pub status: AgentTeamPlaybookStageStatus,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub worker_id: Option<String>,
    /// Every worker dispatched for this stage, in dispatch order.
    #[serde(default)]
    #[ts(as = "Option<Vec<String>>")]
    #[ts(optional)]
    pub worker_ids: Vec<String>,
    /// Persisted artifact id of the confirmed plan for this stage, when one exists.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub plan_artifact_id: Option<String>,
    /// Structured implementation directions submitted with the plan.
    #[serde(default)]
    #[ts(as = "Option<Vec<AgentTeamPlanDirection>>")]
    #[ts(optional)]
    pub plan_directions: Vec<AgentTeamPlanDirection>,
    /// Static write_scope overlap diagnostics computed for the submitted directions.
    #[serde(default)]
    #[ts(as = "Option<Vec<String>>")]
    #[ts(optional)]
    pub plan_scope_conflicts: Vec<String>,
    /// Number of rework dispatches this stage already consumed.
    #[serde(default)]
    #[ts(as = "Option<u32>")]
    #[ts(optional)]
    pub rework_count: u32,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub started_at: Option<i64>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub completed_at: Option<i64>,
}

/// Persisted progress of one Agent Team playbook execution on a thread.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
pub struct AgentTeamPlaybookRun {
    pub playbook_run_id: String,
    pub thread_id: String,
    pub playbook_id: String,
    pub status: AgentTeamPlaybookRunStatus,
    pub current_stage_index: u32,
    #[serde(default)]
    pub stages: Vec<AgentTeamPlaybookStageState>,
    pub review_round: u32,
    pub review_rounds_limit: u32,
    pub started_at: i64,
    pub updated_at: i64,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub completed_at: Option<i64>,
}
