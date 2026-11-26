//! Domain projections, lifecycle enums, approvals and server-pushed events.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use ts_rs::TS;

use crate::rpc::TurnHotSnapshot;

wire_enum! {
    /// Whether tool execution always pauses for human approval.
    #[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
    PermissionMode {
        Supervised => "supervised",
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
    pub created_at: i64,
    pub started_at: Option<i64>,
    pub finished_at: Option<i64>,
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

/// Everything a host pushes to subscribed clients over `/ws/rpc`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(tag = "type", rename_all = "snake_case")]
#[ts(export_to = "../../packages/protocol-ts/src/domain.d.ts")]
pub enum ServerEvent {
    ThreadCreated { thread: Thread },
    ThreadUpdated { thread: Thread },
    TurnQueued { turn: Turn },
    TurnStarted { turn: Turn },
    TurnUpdated { turn: Turn },
    TurnCompleted { turn: Turn },
    TurnInterrupted { thread_id: String, turn_id: String },
    TextDelta {
        thread_id: String,
        turn_id: String,
        delta_seq: u64,
        text: String,
    },
    ReasoningDelta {
        thread_id: String,
        turn_id: String,
        delta_seq: u64,
        text: String,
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
    Activity { activity: Activity },
    ApprovalRequested { approval: Approval },
    ApprovalResolved { approval: Approval },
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
    },
    /// Forward-compatibility fallback for event types introduced by a newer peer.
    #[serde(other)]
    #[default]
    Unknown,
}
