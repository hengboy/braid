//! HTTP request and response bodies for the `/api/*` data plane.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::domain::{
    ActionApproval, CheckpointRecord, Project, QuickActionSummary, Thread, TrustWarning, Turn,
    Workspace,
};
use crate::error::ErrorCode;

/// Liveness and compatibility summary returned by `GET /api/health`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/http.d.ts")]
pub struct HealthResponse {
    pub status: String,
    pub version: String,
    pub protocol_version: u32,
    pub host_id: String,
}

/// One-time pairing code redemption request.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/http.d.ts")]
pub struct PairRequest {
    pub pairing_code: String,
    pub device_name: String,
}

/// Device token minted by a successful pairing.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/http.d.ts")]
pub struct PairResponse {
    pub token: String,
    pub token_id: String,
    pub device_name: String,
}

/// Public metadata about one persisted device token.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/http.d.ts")]
pub struct AuthTokenInfo {
    pub token_id: String,
    pub device_name: String,
    pub created_at: i64,
    pub last_used_at: Option<i64>,
    pub revoked_at: Option<i64>,
}

/// Device token listing returned by `GET /api/auth/tokens`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/http.d.ts")]
pub struct AuthTokensResponse {
    pub tokens: Vec<AuthTokenInfo>,
}

/// Acknowledgement returned by `POST /api/auth/logout`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/http.d.ts")]
pub struct LogoutResponse {
    pub ok: bool,
}

/// Request body for registering a local project.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/http.d.ts")]
pub struct CreateProjectRequest {
    pub name: String,
    pub root_path: String,
    pub default_branch: String,
}

/// Project listing returned by `GET /api/projects`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/http.d.ts")]
pub struct ProjectsResponse {
    pub projects: Vec<Project>,
}

/// Thread listing returned by `GET /api/projects/:id/threads`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/http.d.ts")]
pub struct ThreadsResponse {
    pub threads: Vec<Thread>,
}

/// Turn listing returned by `GET /api/threads/:id/turns`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/http.d.ts")]
pub struct TurnsResponse {
    pub turns: Vec<Turn>,
}

/// Request body for updating mutable project settings, sent to `PATCH /api/projects/:id`.
///
/// Every field is optional; an empty body is an idempotent no-op.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/http.d.ts")]
pub struct UpdateProjectRequest {
    #[serde(default)]
    #[ts(optional = nullable)]
    pub auto_worktree: Option<bool>,
}

/// Workspace listing returned by `GET /api/projects/:id/workspaces`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/http.d.ts")]
pub struct WorkspacesResponse {
    pub workspaces: Vec<Workspace>,
}

/// Checkpoint listing returned by `GET /api/threads/:id/checkpoints`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/http.d.ts")]
pub struct CheckpointsResponse {
    pub checkpoints: Vec<CheckpointRecord>,
}

/// Declared Quick Actions, trust warnings and pending approvals of one workspace.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/http.d.ts")]
pub struct QuickActionsResponse {
    pub workspace_id: String,
    pub actions: Vec<QuickActionSummary>,
    pub warnings: Vec<TrustWarning>,
    pub pending_approvals: Vec<ActionApproval>,
}

/// Per-file diff counts shown in the file navigator.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/http.d.ts")]
pub struct DiffFileSummary {
    pub path: String,
    pub additions: u32,
    pub deletions: u32,
}

/// The unified patch of one changed file.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/http.d.ts")]
pub struct DiffFilePatch {
    pub path: String,
    pub patch: String,
}

/// One page of a workspace diff.
///
/// A non-empty `next_cursor` names the offset of the following page.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/http.d.ts")]
pub struct PaginatedDiffResponse {
    pub files: Vec<DiffFileSummary>,
    pub patches: Vec<DiffFilePatch>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub next_cursor: Option<String>,
    pub has_more: bool,
}

/// Metadata of one uploaded attachment.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/http.d.ts")]
pub struct AttachmentInfo {
    pub attachment_id: String,
    pub thread_id: String,
    pub name: String,
    pub mime_type: String,
    pub size_bytes: u64,
    pub sha256: String,
    pub created_at: i64,
}

/// Attachment listing returned by `GET /api/threads/:id/attachments`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/http.d.ts")]
pub struct AttachmentsResponse {
    pub attachments: Vec<AttachmentInfo>,
}

wire_enum! {
    /// Whether a PTY session still owns a child process.
    #[ts(export_to = "../../packages/protocol-ts/src/http.d.ts")]
    PtySessionStatus {
        Running => "running",
        Exited => "exited",
    }
}

/// One workspace PTY session.
///
/// An `exited` session keeps its replay buffer until it is closed or evicted, and reports the
/// child's exit code once known.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/http.d.ts")]
pub struct PtySessionInfo {
    pub session_id: String,
    pub status: PtySessionStatus,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub exit_code: Option<i32>,
}

/// PTY session listing returned by `GET /api/workspaces/:id/pty`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/http.d.ts")]
pub struct PtySessionsResponse {
    pub sessions: Vec<PtySessionInfo>,
}

/// Request body for `POST /api/workspaces/:id/pty`.
///
/// Omitted dimensions use the host default terminal size.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/http.d.ts")]
pub struct PtyCreateRequest {
    pub workspace_id: String,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub cols: Option<u16>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub rows: Option<u16>,
}

/// A client text control frame sent over `/ws/pty/:session_id`, tagged by `type`.
///
/// An unrecognized `type` degrades to the `Unknown` fallback, while a known frame with a
/// malformed payload is still rejected.
#[derive(Serialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(tag = "type", rename_all = "snake_case")]
#[ts(export_to = "../../packages/protocol-ts/src/http.d.ts")]
pub enum PtyClientMessage {
    Resize {
        cols: u16,
        rows: u16,
    },
    /// Forward-compatibility fallback for frames introduced by a newer client.
    #[default]
    Unknown,
}

/// Wire frame tags this build understands, matching [`PtyClientMessage`]'s renaming.
const KNOWN_PTY_CLIENT_FRAMES: &[&str] = &["resize"];

/// Decodable mirror of the known [`PtyClientMessage`] variants.
#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum KnownPtyClientMessage {
    Resize { cols: u16, rows: u16 },
}

impl From<KnownPtyClientMessage> for PtyClientMessage {
    fn from(message: KnownPtyClientMessage) -> Self {
        match message {
            KnownPtyClientMessage::Resize { cols, rows } => Self::Resize { cols, rows },
        }
    }
}

impl<'de> Deserialize<'de> for PtyClientMessage {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let value = serde_json::Value::deserialize(deserializer)?;
        if value
            .get("type")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|tag| !KNOWN_PTY_CLIENT_FRAMES.contains(&tag))
        {
            return Ok(Self::Unknown);
        }
        serde_json::from_value::<KnownPtyClientMessage>(value)
            .map(Into::into)
            .map_err(serde::de::Error::custom)
    }
}

/// A server text control frame sent over `/ws/pty/:session_id`, tagged by `type`.
///
/// `exit` is emitted after the session's output has drained, and an unrecognized `type`
/// degrades to the `Unknown` fallback.
#[derive(Serialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(tag = "type", rename_all = "snake_case")]
#[ts(export_to = "../../packages/protocol-ts/src/http.d.ts")]
pub enum PtyServerMessage {
    Exit {
        #[serde(default)]
        #[ts(optional = nullable)]
        exit_code: Option<i32>,
    },
    Error {
        code: ErrorCode,
        message: String,
    },
    /// Forward-compatibility fallback for frames introduced by a newer host.
    #[default]
    Unknown,
}

/// Wire frame tags this build understands, matching [`PtyServerMessage`]'s renaming.
const KNOWN_PTY_SERVER_FRAMES: &[&str] = &["exit", "error"];

/// Decodable mirror of the known [`PtyServerMessage`] variants.
#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum KnownPtyServerMessage {
    Exit {
        #[serde(default)]
        exit_code: Option<i32>,
    },
    Error {
        code: ErrorCode,
        message: String,
    },
}

impl From<KnownPtyServerMessage> for PtyServerMessage {
    fn from(message: KnownPtyServerMessage) -> Self {
        match message {
            KnownPtyServerMessage::Exit { exit_code } => Self::Exit { exit_code },
            KnownPtyServerMessage::Error { code, message } => Self::Error { code, message },
        }
    }
}

impl<'de> Deserialize<'de> for PtyServerMessage {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let value = serde_json::Value::deserialize(deserializer)?;
        if value
            .get("type")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|tag| !KNOWN_PTY_SERVER_FRAMES.contains(&tag))
        {
            return Ok(Self::Unknown);
        }
        serde_json::from_value::<KnownPtyServerMessage>(value)
            .map(Into::into)
            .map_err(serde::de::Error::custom)
    }
}

/// The structured error body used by every HTTP endpoint.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/http.d.ts")]
pub struct ErrorBody {
    pub code: ErrorCode,
    pub message: String,
    pub detail: Option<String>,
}
