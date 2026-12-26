//! Multi-agent collaborative thread domain types, role profiles and run projections.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::domain::{MergeConflict, ToolFileChange, TurnUsage};

wire_enum! {
    /// Permission policy governing whether a collaborative child run may mutate files.
    #[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
    CollabPermissionPolicy {
        ReadOnly => "read_only",
        AutoWrite => "auto_write",
        IsolatedWrite => "isolated_write",
    }
}

wire_enum! {
    /// Workspace isolation strategy chosen for one collaborative child run.
    #[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
    CollabIsolationMode {
        SharedRead => "shared_read",
        SharedWrite => "shared_write",
        IsolatedWorktree => "isolated_worktree",
    }
}

wire_enum! {
    /// Origin that initiated a collaborative child run.
    #[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
    CollabTriggerSource {
        LeadMcp => "lead_mcp",
        UserMention => "user_mention",
        CrossReview => "cross_review",
    }
}

wire_enum! {
    /// Persisted lifecycle state of a collaborative child run.
    #[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
    CollabRunStatus {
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
    /// Structured completion verdict reported by a collaborative child run.
    #[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
    CollabVerdict {
        Done => "done",
        Blocked => "blocked",
        Gap => "gap",
        Approved => "approved",
        ChangesRequested => "changes_requested",
    }
}

wire_enum! {
    /// Merge lifecycle of an isolated worktree created for a collaborative child run.
    #[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
    CollabWorktreeMergeState {
        None => "none",
        Pending => "pending",
        Merged => "merged",
        Conflict => "conflict",
        Discarded => "discarded",
    }
}

wire_enum! {
    /// Override precedence scope for persisted collaborative role profiles.
    #[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
    CollabRoleScopeKind {
        Global => "global",
        Project => "project",
        Thread => "thread",
    }
}

wire_enum! {
    /// Kind of ordered evidence item emitted inside one collaborative child run.
    #[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
    CollabItemKind {
        Reasoning => "reasoning",
        AssistantText => "assistant_text",
        ToolCall => "tool_call",
        UserSteer => "user_steer",
        UserFollowup => "user_followup",
        GuardrailBlocked => "guardrail_blocked",
        SystemNote => "system_note",
    }
}

/// Structured task delegation packet delivered to a collaborative child run.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
pub struct CollabTaskPacket {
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

/// Effective collaborative role profile resolved across builtin, global, project and thread layers.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
pub struct CollabRoleProfile {
    pub role_id: String,
    pub display_name: String,
    pub builtin: bool,
    pub provider: String,
    pub model: String,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub reasoning_effort: Option<String>,
    pub permission_policy: CollabPermissionPolicy,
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

/// Sparse override payload used to create or update one collaborative role profile at a scope.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
pub struct CollabRoleUpsertInput {
    pub scope_kind: CollabRoleScopeKind,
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
    pub permission_policy: Option<CollabPermissionPolicy>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub prefer_heterogeneous: Option<bool>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub system_prompt: Option<String>,
}

/// Default per-thread concurrency limit for collaborative child runs.
pub const DEFAULT_COLLAB_MAX_CONCURRENCY: u32 = 4;

/// Default maximum cross-review rounds permitted for one collaborative thread.
pub const DEFAULT_COLLAB_REVIEW_ROUNDS_LIMIT: u32 = 2;

/// Per-thread collaboration scheduling and review policy.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
pub struct CollabPolicy {
    pub max_concurrency: u32,
    pub auto_merge_if_clean: bool,
    pub review_rounds_used: u32,
    pub review_rounds_limit: u32,
    /// Whether finished child runs automatically report a summary back to the lead thread.
    ///
    /// A peer that predates this field omits it, which decodes as `true`: an older host had no
    /// auto-feedback toggle and always summarized child results back to the lead.
    #[serde(default = "collab_auto_feedback_default")]
    #[ts(as = "Option<bool>")]
    #[ts(optional)]
    pub auto_feedback_to_lead: bool,
}

/// Default of [`CollabPolicy::auto_feedback_to_lead`] for a peer that omits the field.
fn collab_auto_feedback_default() -> bool {
    true
}

impl Default for CollabPolicy {
    fn default() -> Self {
        Self {
            max_concurrency: DEFAULT_COLLAB_MAX_CONCURRENCY,
            auto_merge_if_clean: false,
            review_rounds_used: 0,
            review_rounds_limit: DEFAULT_COLLAB_REVIEW_ROUNDS_LIMIT,
            auto_feedback_to_lead: true,
        }
    }
}

/// Persisted projection of one collaborative child run attached to a parent thread.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
pub struct CollabRunSummary {
    pub run_id: String,
    pub parent_thread_id: String,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub parent_turn_id: Option<String>,
    pub trigger_source: CollabTriggerSource,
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
    pub permission_policy: CollabPermissionPolicy,
    pub isolation_mode: CollabIsolationMode,
    pub workspace_id: String,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub worktree_branch: Option<String>,
    pub worktree_merge_state: CollabWorktreeMergeState,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub merge_conflict: Option<MergeConflict>,
    pub task_packet: CollabTaskPacket,
    pub status: CollabRunStatus,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub verdict: Option<CollabVerdict>,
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
    /// Parent child run when this run was spawned by another collaborative child run.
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

/// One ordered trace item recorded for a collaborative child run.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
pub struct CollabRunItem {
    pub run_id: String,
    pub sequence: i64,
    pub kind: CollabItemKind,
    pub text: String,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub tool_name: Option<String>,
    pub created_at: i64,
}
