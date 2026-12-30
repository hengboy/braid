//! HTTP request and response bodies for the `/api/*` data plane.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::agent_team::{
    AgentTeamWorkerSummary, ThreadArtifact, ThreadArtifactKind, ThreadArtifactSource,
};
use crate::domain::{
    ActionApproval, BackgroundTaskSummary, CheckpointRecord, Project, QuickActionCommand,
    QuickActionSummary, ReviewNote, Thread, TrustWarning, Turn, TurnUsage, Workspace, WorktreeRisk,
    WorktreeSetupStartup,
};
use crate::error::ErrorCode;
use crate::host::HostDescriptor;

pub use crate::browser::*;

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

/// Default projects directory advertised by `GET /api/projects/defaults`.
///
/// `null` means this host could derive no directory that lies inside its allowed project roots and
/// outside its own data directory, so a caller has to choose a parent directory itself.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/http.d.ts")]
pub struct ProjectDefaultsResponse {
    #[serde(default)]
    #[ts(optional = nullable)]
    pub default_projects_dir: Option<String>,
}

/// Whether one project's root is a Git repository this host can isolate worktrees from.
///
/// Returned by `GET /api/projects/:id/repository`. The answer follows the working tree, so a
/// project becomes isolatable as soon as `git init` runs in its root. `remote_url` reports the
/// repository's `origin` remote and is absent when none is configured.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/http.d.ts")]
pub struct ProjectRepositoryResponse {
    pub is_repository: bool,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub remote_url: Option<String>,
}

/// One local branch of a project's Git repository together with its last usage hint.
///
/// `last_used_at` is a unix timestamp in seconds and is absent when neither the `HEAD` reflog nor
/// the branch's committer date yields a time. `last_used_source` names where that timestamp came
/// from: `"reflog"` for a recorded `checkout`, or `"commit"` for the fallback committer date.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/http.d.ts")]
pub struct ProjectBranch {
    pub name: String,
    pub is_default: bool,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub last_used_at: Option<i64>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub last_used_source: Option<String>,
}

/// Local branches of one project, with the repository's default branch named when known.
///
/// Returned by `GET /api/projects/:id/branches`. A project whose root is not a Git repository
/// reports `is_repository: false` with an empty branch list.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/http.d.ts")]
pub struct ProjectBranchesResponse {
    pub is_repository: bool,
    pub default_branch: String,
    pub branches: Vec<ProjectBranch>,
}

/// One local commit a checkout would push to its origin remote.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/http.d.ts")]
pub struct PushCommit {
    pub sha: String,
    pub subject: String,
    /// Commit time in unix milliseconds.
    pub committed_at: i64,
}

/// Commits one checkout would push to its origin, bounded to one page.
///
/// Returned by `GET /api/workspaces/:id/push`. The compare base is a local ref only — the
/// configured upstream, then the local `origin/<branch>` and `origin/HEAD` tracking refs — so the
/// answer never performs a network fetch and may lag a remote that moved since the last fetch.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/http.d.ts")]
pub struct PushPreviewResponse {
    pub branch: String,
    pub ahead: u32,
    pub commits: Vec<PushCommit>,
    /// More commits are ahead than the returned page lists.
    pub has_more: bool,
}

/// Request body for initializing a new local Git project.
///
/// `parent_dir` falls back to the host's advertised default projects directory, and
/// `default_branch` to `main`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/http.d.ts")]
pub struct InitProjectRequest {
    pub name: String,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub parent_dir: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub default_branch: Option<String>,
}

/// One regular file matched by a bounded recursive file search.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/http.d.ts")]
pub struct FileSearchEntry {
    /// Path relative to the searched workspace or project root, `/`-separated.
    pub path: String,
    /// File name without its directories.
    pub name: String,
}

/// Bounded file search answer for one workspace or project root.
///
/// `truncated` reports that a scan, depth or result bound stopped the traversal early.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/http.d.ts")]
pub struct FileSearchResponse {
    pub entries: Vec<FileSearchEntry>,
    pub truncated: bool,
}

wire_enum! {
    /// Whether an agent extension is a skill or a reusable command.
    #[ts(export_to = "../../packages/protocol-ts/src/http.d.ts")]
    AgentExtensionKind {
        Skill => "skill",
        Command => "command",
    }
}

wire_enum! {
    /// Whether an agent extension comes from the user's home or the project checkout.
    #[ts(export_to = "../../packages/protocol-ts/src/http.d.ts")]
    AgentExtensionSource {
        User => "user",
        Project => "project",
    }
}

/// One skill or command the selected agent loads from disk.
///
/// `invocation` is the harness-native text that names this extension in a prompt, so the workbench
/// never has to know each agent's slash-command syntax.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/http.d.ts")]
pub struct AgentExtensionEntry {
    pub kind: AgentExtensionKind,
    pub name: String,
    pub description: String,
    pub source: AgentExtensionSource,
    pub invocation: String,
}

/// Skills and commands discoverable for one agent, in display order.
///
/// `supported` is false for a provider with no documented extension directories, so the client can
/// keep the slash menu closed instead of showing an empty list.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/http.d.ts")]
pub struct AgentExtensionList {
    pub extensions: Vec<AgentExtensionEntry>,
    pub supported: bool,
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

/// Background task listing returned by `GET /api/background-tasks/running`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/http.d.ts")]
pub struct RunningBackgroundTasksResponse {
    pub background_tasks: Vec<BackgroundTaskSummary>,
}

/// Agent Team worker listing returned by `GET /api/agent-team-workers`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/http.d.ts")]
pub struct AgentTeamWorkersResponse {
    pub workers: Vec<AgentTeamWorkerSummary>,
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

/// Normalized worktree bootstrap and setup/archive action configuration of one project.
///
/// Returned by `GET /api/projects/:id/worktree-config`. `editable` is false when the project root
/// is missing, not a Git repository or cannot accept a `.braid/config.toml`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/http.d.ts")]
pub struct WorktreeConfigResponse {
    pub project_id: String,
    pub copy: Vec<String>,
    pub shared_directories: Vec<String>,
    pub setup_startup: WorktreeSetupStartup,
    pub setup_actions: Vec<QuickActionSummary>,
    pub archive_actions: Vec<QuickActionSummary>,
    pub warnings: Vec<TrustWarning>,
    pub editable: bool,
}

/// Request body for updating a project's `.braid/config.toml` worktree settings.
///
/// Every field is optional: an omitted field keeps what the file already declares.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/http.d.ts")]
pub struct UpdateWorktreeConfigRequest {
    #[serde(default)]
    #[ts(optional = nullable)]
    pub copy: Option<Vec<String>>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub shared_directories: Option<Vec<String>>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub setup_startup: Option<WorktreeSetupStartup>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub setup_actions: Option<Vec<QuickActionCommand>>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub archive_actions: Option<Vec<QuickActionCommand>>,
}

/// Review notes of one workspace, oldest first.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/http.d.ts")]
pub struct ReviewNotesResponse {
    pub notes: Vec<ReviewNote>,
}

/// One workspace row of the host worktree resource manager.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/http.d.ts")]
pub struct WorktreeResource {
    pub workspace_id: String,
    pub project_id: String,
    pub project_name: String,
    pub branch_name: String,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub thread_id: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub thread_title: Option<String>,
    pub kind: crate::domain::WorkspaceKind,
    pub workspace_status: crate::domain::WorkspaceStatus,
    pub archived: bool,
    pub size_bytes: u64,
    pub dirty_files: u32,
    pub unmerged_commits: u32,
    pub last_activity_ms: i64,
    pub risk: WorktreeRisk,
    pub eligible: bool,
}

/// Host-wide automatic cleanup rule state.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/http.d.ts")]
pub struct WorktreeCleanupRules {
    pub enabled: bool,
    pub idle_days: u32,
    pub updated_at: i64,
}

/// Request body for updating the host-wide worktree cleanup rules.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/http.d.ts")]
pub struct UpdateWorktreeCleanupRulesRequest {
    pub enabled: bool,
    pub idle_days: u32,
}

/// Host-wide automatic archived-session cleanup rule state.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/http.d.ts")]
pub struct ArchivedSessionCleanupRules {
    pub enabled: bool,
    pub retention_days: u32,
    pub updated_at: i64,
}

/// Request body for updating the host-wide archived-session cleanup rules.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/http.d.ts")]
pub struct UpdateArchivedSessionCleanupRulesRequest {
    pub enabled: bool,
    pub retention_days: u32,
}

/// One archived session inspected or removed by archived-session cleanup.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/http.d.ts")]
pub struct ArchivedSessionCleanupItem {
    pub thread_id: String,
    pub title: String,
    pub provider: String,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub provider_session_id: Option<String>,
    pub provider_status: String,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub provider_detail: Option<String>,
    pub worktree_status: String,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub worktree_detail: Option<String>,
    pub thread_deleted: bool,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub error: Option<String>,
}

/// Result of one archived-session cleanup run.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/http.d.ts")]
pub struct ArchivedSessionCleanupResponse {
    pub items: Vec<ArchivedSessionCleanupItem>,
    pub deleted_threads: u32,
    pub failed_threads: u32,
}

/// Worktree resource rows plus the active automatic cleanup rules.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/http.d.ts")]
pub struct WorktreeResourcesResponse {
    pub worktrees: Vec<WorktreeResource>,
    pub rules: WorktreeCleanupRules,
}

/// One agent skill target inspected by the CLI settings surface.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/http.d.ts")]
pub struct BraidSkillTarget {
    pub target: String,
    pub path: String,
    pub installed: bool,
    pub up_to_date: bool,
}

/// CLI control-channel and Braid skill status of one host.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/http.d.ts")]
pub struct CliControlStatus {
    pub available: bool,
    pub enabled: bool,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub url: Option<String>,
    pub skill_targets: Vec<BraidSkillTarget>,
}

/// Request body for enabling or disabling the local CLI control channel.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/http.d.ts")]
pub struct UpdateCliControlRequest {
    pub enabled: bool,
}

/// Outbound network proxy state of one host.
///
/// `mode` is `auto` or `manual`; `source` names where the effective proxy came from:
/// `manual`, `system`, `environment` or `none`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/http.d.ts")]
pub struct NetworkProxyStatus {
    pub mode: String,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub manual_url: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub effective_url: Option<String>,
    pub source: String,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub error: Option<String>,
}

/// Request body for changing a host's outbound network proxy setting.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/http.d.ts")]
pub struct UpdateNetworkProxyRequest {
    pub mode: String,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub manual_url: Option<String>,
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
/// A non-empty `next_cursor` names the offset of the following page. The `total_*` fields describe
/// the whole diff, not only the returned page, and stay absent on older hosts.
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
    #[serde(default)]
    #[ts(optional = nullable)]
    pub total_files: Option<u32>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub total_additions: Option<u32>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub total_deletions: Option<u32>,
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

/// Public metadata of one remote host in the federation registry.
///
/// Credentials never travel in this summary; only the secret store holds them.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/http.d.ts")]
pub struct RemoteHostSummary {
    pub host_id: String,
    pub display_name: String,
    pub base_url: String,
    pub ws_url: String,
    pub token_id: String,
    pub enabled: bool,
    pub created_at: i64,
    pub updated_at: i64,
}

/// Remote host listing returned by `GET /api/remote-hosts`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/http.d.ts")]
pub struct RemoteHostsResponse {
    pub hosts: Vec<RemoteHostSummary>,
}

/// Request body for registering a remote host, sent to `POST /api/remote-hosts`.
///
/// A supplied pairing code is redeemed for a device token; an explicit token skips pairing.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/http.d.ts")]
pub struct CreateRemoteHostRequest {
    pub display_name: String,
    pub base_url: String,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub pairing_code: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub token: Option<String>,
}

/// Request body for updating a remote host, sent to `PATCH /api/remote-hosts/:id`.
///
/// Every field is optional; an empty body is an idempotent no-op. A credential is only needed when
/// the edit moves the peer to another origin, and at most one of `pairing_code` and `token` may be
/// supplied in a single request.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/http.d.ts")]
pub struct UpdateRemoteHostRequest {
    #[serde(default)]
    #[ts(optional = nullable)]
    pub display_name: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub base_url: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub enabled: Option<bool>,
    /// One-time pairing code redeemed on the peer for a fresh device token.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub pairing_code: Option<String>,
    /// Explicit device token that replaces the stored one without contacting the peer.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub token: Option<String>,
}

/// The connection endpoints and device token of one remote host.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/http.d.ts")]
pub struct RemoteHostCredentialsResponse {
    pub host_id: String,
    pub base_url: String,
    pub ws_url: String,
    pub token: String,
}

wire_enum! {
    /// Whether a directory entry is a regular file or a directory.
    #[ts(export_to = "../../packages/protocol-ts/src/http.d.ts")]
    FsListEntryKind {
        File => "file",
        Directory => "directory",
    }
}

/// One entry of a directory listing.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/http.d.ts")]
pub struct FsListEntry {
    pub name: String,
    pub path: String,
    pub kind: FsListEntryKind,
}

/// One directory listing inside the configured project roots.
///
/// A single-root listing reports its absolute `current_path`; the multi-root virtual view uses an
/// empty `current_path` and one directory entry per allowed root.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/http.d.ts")]
pub struct FsListResponse {
    pub current_path: String,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub parent_path: Option<String>,
    pub roots: Vec<String>,
    pub entries: Vec<FsListEntry>,
}

wire_enum! {
    /// Review state of a stacked pull request.
    #[ts(export_to = "../../packages/protocol-ts/src/http.d.ts")]
    PullRequestState {
        Open => "open",
        Draft => "draft",
        Merged => "merged",
        Closed => "closed",
    }
}

/// One pull request of a thread's branch stack.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/http.d.ts")]
pub struct PullRequestRecord {
    pub number: i64,
    pub title: String,
    pub state: PullRequestState,
    pub head_branch: String,
    pub base_branch: String,
    pub stack_order: i64,
    pub url: String,
}

/// Pull request listing for one thread.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/http.d.ts")]
pub struct PullRequestsResponse {
    pub pull_requests: Vec<PullRequestRecord>,
}

wire_enum! {
    /// Why one thread matched a search query.
    #[ts(export_to = "../../packages/protocol-ts/src/http.d.ts")]
    ThreadMatchKind {
        Title => "title",
        Message => "message",
    }
}

/// One thread returned by `GET /api/threads/search`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/http.d.ts")]
pub struct ThreadSearchResult {
    pub thread_id: String,
    pub project_id: String,
    pub title: String,
    pub match_kind: ThreadMatchKind,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub archived_at: Option<i64>,
    pub updated_at: i64,
}

/// Bounded thread search answer, newest title match first.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/http.d.ts")]
pub struct ThreadSearchResponse {
    pub results: Vec<ThreadSearchResult>,
}

/// Cost reporting coverage for aggregated usage: the sum of every finite per-turn
/// cost, how many included turns reported one (even a zero cost) and how many
/// included turns omitted one.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/http.d.ts")]
pub struct UsageCost {
    pub reported_usd: f64,
    pub reported_turns: u64,
    pub missing_turns: u64,
}

/// One day or one week bucket of the usage trend. `key` is the local calendar
/// start date `YYYY-MM-DD` (a day for daily buckets, the Monday for weekly buckets).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/http.d.ts")]
pub struct UsageBucket {
    pub key: String,
    pub usage: TurnUsage,
    pub cost: UsageCost,
}

/// Token and cost usage of one group or of the whole period.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/http.d.ts")]
pub struct UsageGroup {
    pub key: String,
    pub usage: TurnUsage,
    pub cost: UsageCost,
}

wire_enum! {
    /// Chain that produced one usage record: the Main Session or Agent Team workers.
    #[ts(export_to = "../../packages/protocol-ts/src/http.d.ts")]
    UsageSource {
        MainSession => "main_session",
        AgentTeam => "agent_team",
    }
}

/// Usage and cost totals for one usage source.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/http.d.ts")]
pub struct UsageSourceUsage {
    pub source: UsageSource,
    pub usage: TurnUsage,
    pub cost: UsageCost,
}

/// Aggregated turn usage over one trailing period, grouped by source, agent, provider, model and project.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/http.d.ts")]
pub struct UsageSummary {
    pub days: i64,
    pub totals: TurnUsage,
    /// Source split between Main Session turns and Agent Team workers.
    #[serde(default)]
    pub sources: Vec<UsageSourceUsage>,
    /// Cost distribution keyed by agent id, with `main_session` for Main Session turns.
    #[serde(default)]
    pub by_agent: Vec<UsageGroup>,
    pub providers: Vec<UsageGroup>,
    pub models: Vec<UsageGroup>,
    pub projects: Vec<UsageGroup>,
    pub cost: UsageCost,
    pub daily: Vec<UsageBucket>,
    pub weekly: Vec<UsageBucket>,
}

/// Response body listing persisted thread artifacts.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/http.d.ts")]
pub struct ThreadArtifactsResponse {
    pub artifacts: Vec<ThreadArtifact>,
}

/// Response body carrying one persisted thread artifact and its file content.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/http.d.ts")]
pub struct ThreadArtifactContentResponse {
    pub artifact: ThreadArtifact,
    pub content: String,
}

/// Request body to create or update one persisted thread artifact.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/http.d.ts")]
pub struct UpsertThreadArtifactRequest {
    pub path: String,
    pub title: String,
    pub kind: ThreadArtifactKind,
    pub source: ThreadArtifactSource,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub source_worker_id: Option<String>,
    pub pinned: bool,
}

/// Request body to change the pinned flag of one persisted thread artifact.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/http.d.ts")]
pub struct SetThreadArtifactPinnedRequest {
    pub pinned: bool,
}

/// One open pull request of a project.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/http.d.ts")]
pub struct PullRequestSummary {
    pub number: i64,
    pub title: String,
    pub state: PullRequestState,
    pub head_branch: String,
    pub base_branch: String,
    pub url: String,
}

/// One open issue of a project.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/http.d.ts")]
pub struct IssueSummary {
    pub number: i64,
    pub title: String,
    pub labels: Vec<String>,
    pub url: String,
}

/// Live pull request listing for one project, or its explicit unavailable state.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/http.d.ts")]
pub struct ProjectPullRequests {
    pub project_id: String,
    pub pull_requests: Vec<PullRequestSummary>,
    pub unavailable: bool,
}

/// Live issue listing for one project, or its explicit unavailable state.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/http.d.ts")]
pub struct ProjectIssues {
    pub project_id: String,
    pub issues: Vec<IssueSummary>,
    pub unavailable: bool,
}

/// Runner preference for one host-side forge analysis job.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/http.d.ts")]
pub struct ForgeAnalysisRunner {
    #[serde(default)]
    #[ts(optional = nullable)]
    pub provider_id: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub model_id: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub reasoning_effort: Option<String>,
}

/// Request body for one pull request pre-review analysis.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/http.d.ts")]
pub struct PrereviewRequest {
    #[serde(default)]
    #[ts(optional = nullable)]
    pub runner: Option<ForgeAnalysisRunner>,
}

/// Structured pre-review assessment of one pull request.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/http.d.ts")]
pub struct PrereviewResult {
    pub risk: String,
    pub summary: String,
    pub files: Vec<String>,
    pub ci_note: String,
    pub focus: Vec<String>,
}

/// Pre-review result together with the source that produced it.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/http.d.ts")]
pub struct PrereviewResponse {
    pub result: PrereviewResult,
    pub provider_id: String,
    pub created_at: i64,
}

/// Request body for one issue research analysis.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/http.d.ts")]
pub struct ResearchRequest {
    #[serde(default)]
    #[ts(optional = nullable)]
    pub runner: Option<ForgeAnalysisRunner>,
}

/// Structured implementation research for one issue.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/http.d.ts")]
pub struct ResearchResult {
    pub feasible: String,
    pub summary: String,
    pub files: Vec<String>,
    pub plan: Vec<String>,
    pub risks: Vec<String>,
    pub split: Vec<String>,
    pub estimate: String,
}

/// Research result together with the source that produced it.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/http.d.ts")]
pub struct ResearchResponse {
    pub result: ResearchResult,
    pub provider_id: String,
    pub created_at: i64,
}

/// Outcome of merging one pull request.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/http.d.ts")]
pub struct MergePullRequestResponse {
    pub merged: bool,
}

wire_enum! {
    /// Where generated short text such as a commit message came from.
    #[ts(export_to = "../../packages/protocol-ts/src/http.d.ts")]
    TextGenerationSource {
        ProviderFast => "provider_fast",
        LocalFallback => "local_fallback",
    }
}

/// Request body for generating a commit message from a workspace or thread.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/http.d.ts")]
pub struct CommitMessageRequest {
    #[serde(default)]
    #[ts(optional = nullable)]
    pub workspace_id: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub thread_id: Option<String>,
}

/// A generated commit message together with the generator that produced it.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/http.d.ts")]
pub struct CommitMessageResponse {
    pub message: String,
    pub source: TextGenerationSource,
}

/// Bounded counters describing the running host.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/http.d.ts")]
pub struct DiagnosticsRuntimeSummary {
    pub uptime_ms: u64,
    pub thread_count: u64,
    pub turn_count: u64,
    pub pending_approval_count: u64,
    pub device_token_count: u64,
    /// Actor command queue wait p50 in milliseconds.
    pub actor_command_wait_p50_ms: u64,
    /// Actor command queue wait p95 in milliseconds.
    pub actor_command_wait_p95_ms: u64,
    /// Actor command queue wait p99 in milliseconds.
    pub actor_command_wait_p99_ms: u64,
    /// Commands currently waiting in the actor queue.
    pub actor_queue_depth: u64,
    /// SQLite reads executed on the streaming delta path.
    pub delta_sql_queries: u64,
    /// Persisted write transactions opened by the host core.
    pub persist_tx_count: u64,
    /// Bytes written to the content-addressed blob store.
    pub blob_bytes_written: u64,
    /// Written blob bytes divided by logical payload bytes.
    pub blob_write_amplification: f64,
    /// Provider subprocesses currently alive.
    pub provider_processes: u64,
    /// Thread subscription snapshot p50 in milliseconds.
    pub subscribe_p50_ms: u64,
    /// Thread subscription snapshot p95 in milliseconds.
    pub subscribe_p95_ms: u64,
    /// Thread subscription snapshot p99 in milliseconds.
    pub subscribe_p99_ms: u64,
    /// WebSocket frames written to clients.
    pub ws_frames_out: u64,
    /// Delta frames collapsed by server-side merging.
    pub delta_frames_merged: u64,
}

/// Redacted host diagnostics exported for support.
///
/// `config_toml` and `log_tail` pass through the shared redaction pass before export.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/http.d.ts")]
pub struct DiagnosticsBundle {
    pub generated_at: i64,
    pub host: HostDescriptor,
    pub config_toml: String,
    pub runtime: DiagnosticsRuntimeSummary,
    pub log_tail: String,
}

/// Request body for opening one local HTML or SVG preview in the built-in browser.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/http.d.ts")]
pub struct OpenPreviewRequest {
    #[serde(default)]
    #[ts(optional = nullable)]
    pub workspace_id: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub project_id: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub thread_id: Option<String>,
    pub path: String,
}

/// Loopback URL, origin and port of a served local preview.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/http.d.ts")]
pub struct OpenPreviewResponse {
    pub url: String,
    pub origin: String,
    pub port: u16,
}

wire_enum! {
    /// Availability of one provider's official-plan quota read.
    #[ts(export_to = "../../packages/protocol-ts/src/http.d.ts")]
    ProviderQuotaStatus {
        Ready => "ready",
        AuthRequired => "auth_required",
        ApiKeyOnly => "api_key_only",
        NotInstalled => "not_installed",
        Unsupported => "unsupported",
        Error => "error",
    }
}

/// One quota window reported by a provider's official plan.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/http.d.ts")]
pub struct ProviderQuotaWindow {
    pub id: String,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub window_minutes: Option<i64>,
    pub remaining_percent: f64,
    pub used_percent: f64,
    /// Unix timestamp in seconds when this window resets.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub resets_at: Option<i64>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub reset_text: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub label: Option<String>,
}

/// A named group of quota windows, such as one model family.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/http.d.ts")]
pub struct ProviderQuotaGroup {
    pub id: String,
    pub name: String,
    pub windows: Vec<ProviderQuotaWindow>,
}

/// Last known official-plan quota for one provider.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/http.d.ts")]
pub struct ProviderQuotaSnapshot {
    pub provider_id: String,
    pub display_name: String,
    pub status: ProviderQuotaStatus,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub plan: Option<String>,
    pub source: String,
    pub groups: Vec<ProviderQuotaGroup>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub message: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub hint: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub raw_output: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub duration_ms: Option<i64>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub exit_code: Option<i32>,
    /// Unix timestamp in milliseconds of the last successful read.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub updated_at: Option<i64>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub last_attempt_at: Option<i64>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub refresh_allowed_at: Option<i64>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub next_refresh_at: Option<i64>,
    pub stale: bool,
    pub consecutive_failures: u32,
}

/// Official-plan quota snapshots for every known provider.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/http.d.ts")]
pub struct ProviderQuotasResponse {
    pub generated_at: i64,
    pub manual_cooldown_secs: i64,
    pub auto_refresh_secs: i64,
    pub cache_ttl_secs: i64,
    pub snapshots: Vec<ProviderQuotaSnapshot>,
}

/// Request body for refreshing one provider's quota, or every provider when absent.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/http.d.ts")]
pub struct ProviderQuotaRefreshRequest {
    #[serde(default)]
    #[ts(optional = nullable)]
    pub provider_id: Option<String>,
}
