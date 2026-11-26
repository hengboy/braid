//! JSON-RPC 2.0 frames, command envelopes and subscription results.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use ts_rs::TS;

use crate::domain::{
    Approval, ApprovalDecision, DispatchMode, DeliveryIntent, InteractionMode, PermissionMode,
    ServerEvent, Thread, ToolCallProgress, Turn, UserMessage,
};
use crate::host::HostDescriptor;
use crate::http::ErrorBody;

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
}

/// Parameters for subscribing to a thread from a committed sequence number.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/rpc.d.ts")]
pub struct ThreadSubscribeParams {
    pub thread_id: String,
    pub last_seq: i64,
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
}

/// All client-to-host commands accepted over `/ws/rpc`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, TS)]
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
    },
    /// Forward-compatibility fallback for methods introduced by a newer client.
    #[serde(other)]
    Unknown,
}

impl Default for Command {
    fn default() -> Self {
        Self::Unknown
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
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export_to = "../../packages/protocol-ts/src/rpc.d.ts")]
pub enum CommandStatus {
    Accepted,
    Rejected,
    AlreadyAccepted,
    /// Forward-compatibility fallback for statuses introduced by a newer host.
    #[serde(other)]
    Unknown,
}

impl Default for CommandStatus {
    fn default() -> Self {
        Self::Unknown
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
    pub text: String,
    pub reasoning: String,
    pub active_tools: Vec<ToolCallProgress>,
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
}
