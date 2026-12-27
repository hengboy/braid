//! Multi-agent Agent Team thread domain types, role profiles and run projections.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::domain::{MergeConflict, ToolFileChange, TurnUsage};

wire_enum! {
    /// Permission policy governing whether an Agent Team child run may mutate files.
    #[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
    AgentTeamPermissionPolicy {
        ReadOnly => "read_only",
        AutoWrite => "auto_write",
        IsolatedWrite => "isolated_write",
        FullAccess => "full_access",
    }
}

wire_enum! {
    /// Workspace isolation strategy chosen for one Agent Team child run.
    #[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
    AgentTeamIsolationMode {
        SharedRead => "shared_read",
        SharedWrite => "shared_write",
        IsolatedWorktree => "isolated_worktree",
    }
}

wire_enum! {
    /// Origin that initiated an Agent Team child run.
    #[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
    AgentTeamTriggerSource {
        LeadMcp => "lead_mcp",
        UserMention => "user_mention",
        CrossReview => "cross_review",
    }
}

wire_enum! {
    /// Persisted lifecycle state of an Agent Team child run.
    #[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
    AgentTeamRunStatus {
        Queued => "queued",
        Preparing => "preparing",
        Running => "running",
        WaitingApproval => "waiting_approval",
        Completed => "completed",
        Failed => "failed",
        Cancelled => "cancelled",
        Interrupted => "interrupted",
    }
}

wire_enum! {
    /// Structured completion verdict reported by an Agent Team child run.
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
    /// Merge lifecycle of an isolated worktree created for an Agent Team child run.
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
    /// Override precedence scope for persisted Agent Team role profiles.
    #[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
    AgentTeamRoleScopeKind {
        Global => "global",
        Project => "project",
        Thread => "thread",
    }
}

wire_enum! {
    /// Kind of ordered evidence item emitted inside one Agent Team child run.
    #[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
    AgentTeamItemKind {
        Reasoning => "reasoning",
        AssistantText => "assistant_text",
        ToolCall => "tool_call",
        UserSteer => "user_steer",
        UserFollowup => "user_followup",
        GuardrailBlocked => "guardrail_blocked",
        SystemNote => "system_note",
    }
}

/// Structured task delegation packet delivered to an Agent Team child run.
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
    #[serde(default)]
    #[ts(optional = nullable)]
    pub expected_verdict: Option<String>,
}

/// Effective Agent Team role profile resolved across builtin, global, project and thread layers.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
pub struct AgentTeamRoleProfile {
    pub role_id: String,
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
    pub prompt_source: String,
    pub inherited_from: String,
    pub updated_at: i64,
    /// Whether this role may delegate work to child runs.
    #[serde(default)]
    pub can_delegate: bool,
    /// Maximum nesting depth of runs this role may delegate before delegation stops.
    #[serde(default)]
    pub max_child_depth: u32,
}

/// Sparse override payload used to create or update one Agent Team role profile at a scope.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
pub struct AgentTeamRoleUpsertInput {
    pub scope_kind: AgentTeamRoleScopeKind,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub scope_id: Option<String>,
    pub role_id: String,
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

/// Default per-thread concurrency limit for Agent Team child runs.
pub const DEFAULT_AGENT_TEAM_MAX_CONCURRENCY: u32 = 4;

/// Default maximum cross-review rounds permitted for one agent-team thread.
pub const DEFAULT_AGENT_TEAM_REVIEW_ROUNDS_LIMIT: u32 = 2;

/// Per-thread agent-team scheduling and review policy.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
pub struct AgentTeamPolicy {
    pub max_concurrency: u32,
    pub auto_merge_if_clean: bool,
    pub review_rounds_used: u32,
    pub review_rounds_limit: u32,
    /// Whether finished child runs automatically report a summary back to the lead thread.
    ///
    /// A peer that predates this field omits it, which decodes as `true`: an older host had no
    /// auto-feedback toggle and always summarized child results back to the lead.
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
            auto_merge_if_clean: false,
            review_rounds_used: 0,
            review_rounds_limit: DEFAULT_AGENT_TEAM_REVIEW_ROUNDS_LIMIT,
            auto_feedback_to_lead: true,
        }
    }
}

/// Persisted projection of one Agent Team child run attached to a parent thread.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
pub struct AgentTeamRunSummary {
    pub run_id: String,
    pub parent_thread_id: String,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub parent_turn_id: Option<String>,
    pub trigger_source: AgentTeamTriggerSource,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub role_id: Option<String>,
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
    pub status: AgentTeamRunStatus,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub verdict: Option<AgentTeamVerdict>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub result_summary: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub error_code: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub error_message: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub usage: Option<TurnUsage>,
    #[serde(default)]
    pub changed_files: Vec<ToolFileChange>,
    pub review_round: u32,
    pub summarized_to_lead: bool,
    pub item_count: i64,
    pub last_sequence: i64,
    pub created_at: i64,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub started_at: Option<i64>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub finished_at: Option<i64>,
    /// Parent child run when this run was spawned by another Agent Team child run.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub parent_run_id: Option<String>,
    /// Nesting depth of this run; lead-spawned runs sit at depth 1.
    #[serde(default)]
    pub depth: u32,
    /// Whether this run auto-feedback its result to its parent when it finishes.
    #[serde(default)]
    pub auto_feedback: bool,
}

/// One ordered trace item recorded for an Agent Team child run.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
pub struct AgentTeamRunItem {
    pub run_id: String,
    pub sequence: i64,
    pub kind: AgentTeamItemKind,
    pub text: String,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub tool_name: Option<String>,
    pub created_at: i64,
}
