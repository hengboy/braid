//! Browser automation wire schema: spaces, sessions, snapshots, leases, policy, approvals, runtime
//! management, WebSocket control frames and REST API DTOs.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use ts_rs::TS;

wire_enum! {
    /// Lifecycle of one isolated browser space.
    #[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
    BrowserSpaceStatus {
        Active => "active",
        Idle => "idle",
        Starting => "starting",
        Crashed => "crashed",
        Closed => "closed",
    }
}

wire_enum! {
    /// Whether a browser space renders a visible window or runs headless.
    #[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
    BrowserDisplayMode {
        Headful => "headful",
        Headless => "headless",
    }
}

wire_enum! {
    /// Lifecycle of one browser session.
    #[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
    BrowserSessionStatus {
        Active => "active",
        Idle => "idle",
        WaitingHuman => "waiting_human",
        Closed => "closed",
        Crashed => "crashed",
    }
}

wire_enum! {
    /// Whether a control lease is held by a human or by an agent.
    #[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
    LeaseOwnerKind {
        Human => "human",
        Agent => "agent",
    }
}

wire_enum! {
    /// Lifecycle of one browser control lease.
    #[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
    LeaseStatus {
        Active => "active",
        Released => "released",
        Expired => "expired",
        Revoked => "revoked",
    }
}

wire_enum! {
    /// Shape of a browser snapshot capture.
    #[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
    BrowserSnapshotFormat {
        AxTree => "ax_tree",
        DomSnapshot => "dom_snapshot",
        Combined => "combined",
    }
}

wire_enum! {
    /// Kind of one browser action recorded in the audit log.
    #[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
    BrowserActionKind {
        Snapshot => "snapshot",
        Navigate => "navigate",
        Back => "back",
        Forward => "forward",
        Reload => "reload",
        Click => "click",
        /// The wire spelling is the single token `dblclick`, not `dbl_click`.
        #[serde(rename = "dblclick")]
        DblClick => "dblclick",
        Hover => "hover",
        Type => "type",
        Press => "press",
        Select => "select",
        Scroll => "scroll",
        Drag => "drag",
        Wait => "wait",
        Screenshot => "screenshot",
        Network => "network",
        Upload => "upload",
        Download => "download",
        ScriptEvaluate => "script_evaluate",
        ControlAcquire => "control_acquire",
        ControlRelease => "control_release",
        RequestHuman => "request_human",
    }
}

wire_enum! {
    /// Outcome of one browser action.
    #[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
    BrowserActionResult {
        Ok => "ok",
        Denied => "denied",
        Blocked => "blocked",
        Failed => "failed",
        WaitingApproval => "waiting_approval",
        ControlRevoked => "control_revoked",
        StaleSnapshot => "stale_snapshot",
    }
}

wire_enum! {
    /// Permission class a URL policy rule applies to.
    #[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
    BrowserActionPermission {
        ReadUrl => "read_url",
        ExecuteUrl => "execute_url",
        DownloadUrl => "download_url",
        UploadFile => "upload_file",
    }
}

wire_enum! {
    /// Decision a URL policy returns for a browser operation.
    #[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
    PolicyDecision {
        Allow => "allow",
        Ask => "ask",
        Deny => "deny",
    }
}

wire_enum! {
    /// Lifecycle of one browser download.
    #[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
    BrowserDownloadStatus {
        Pending => "pending",
        PendingApproval => "pending_approval",
        Downloading => "downloading",
        Completed => "completed",
        Denied => "denied",
        Failed => "failed",
        Cancelled => "cancelled",
    }
}

wire_enum! {
    /// Kind of browser action that needs explicit human approval.
    #[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
    BrowserApprovalActionKind {
        UploadFile => "upload_file",
        DownloadFile => "download_file",
        ScriptEvaluation => "script_evaluation",
        CrossOriginSubmit => "cross_origin_submit",
        Payment => "payment",
        RequestHuman => "request_human",
    }
}

wire_enum! {
    /// Resolution state of a browser approval request.
    #[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
    BrowserApprovalStatus {
        Pending => "pending",
        Approved => "approved",
        Denied => "denied",
        Expired => "expired",
    }
}

wire_enum! {
    /// Lifecycle of one browser human handoff request, independent of action approvals.
    #[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
    BrowserHandoffStatus {
        Waiting => "waiting",
        HumanProcessing => "human_processing",
        Completed => "completed",
        Cancelled => "cancelled",
        Expired => "expired",
    }
}

wire_enum! {
    /// Installation state of the managed browser runtime.
    #[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
    BrowserRuntimeInstallStatus {
        NotInstalled => "not_installed",
        Downloading => "downloading",
        Verifying => "verifying",
        Installing => "installing",
        Ready => "ready",
        Failed => "failed",
    }
}

wire_enum! {
    /// Stable machine-readable browser error identifiers shared with clients.
    #[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
    BrowserErrorCode {
        ControlRevoked => "control_revoked",
        StaleSnapshot => "stale_snapshot",
        PolicyDenied => "policy_denied",
        HumanHandoffRequired => "human_handoff_required",
        ApprovalRequired => "approval_required",
        SessionClosed => "session_closed",
        UploadClearedOnCrossDomain => "upload_cleared_on_cross_domain",
        ResourceLimitExceeded => "resource_limit_exceeded",
        BrowserNotInstalled => "browser_not_installed",
        InvalidRequest => "invalid_request",
        NotFound => "not_found",
        LeaseExpired => "lease_expired",
        Internal => "internal",
    }
}

wire_enum! {
    /// Severity of one browser console entry.
    #[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
    BrowserConsoleLevel {
        Debug => "debug",
        Info => "info",
        Warning => "warning",
        Error => "error",
    }
}

wire_enum! {
    /// Kind of one page-level prompt awaiting a human or agent decision.
    #[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
    BrowserPromptKind {
        Alert => "alert",
        Confirm => "confirm",
        Prompt => "prompt",
        HttpAuth => "http_auth",
        Permission => "permission",
    }
}

wire_enum! {
    /// Structured authentication or sign-in page notice detected after an action.
    #[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
    BrowserAuthNoticeKind {
        HttpAuthError => "http_auth_error",
        SignInPage => "sign_in_page",
        NotFoundSignInPrompt => "not_found_sign_in_prompt",
    }
}

/// One pending page-level prompt such as a JavaScript dialog or site permission request.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
pub struct BrowserPagePrompt {
    pub prompt_id: String,
    pub session_id: String,
    pub kind: BrowserPromptKind,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub default_value: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub origin: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub permission: Option<String>,
    pub created_at: i64,
}

/// Pending page-level prompts of one browser session.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
pub struct BrowserPromptsResponse {
    pub prompts: Vec<BrowserPagePrompt>,
}

/// Response to one pending page-level prompt.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
pub struct BrowserPromptRespondRequest {
    pub accept: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub prompt_text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub username: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub password: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub remember_site: Option<bool>,
}

/// Idle memory-saver configuration for browser sessions.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
pub struct BrowserMemorySaverConfig {
    pub enabled: bool,
    pub idle_timeout_ms: i64,
}

impl Default for BrowserMemorySaverConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            idle_timeout_ms: 4 * 60 * 60 * 1000,
        }
    }
}

/// Structured authentication or sign-in notice detected on a page.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
pub struct BrowserAuthNotice {
    pub kind: BrowserAuthNoticeKind,
    pub url: String,
    pub message: String,
}

/// Observable page effects summarized after one browser action settles.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
pub struct BrowserActionEffects {
    pub url: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub http_status: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub auth_notice: Option<BrowserAuthNotice>,
    pub console_errors: Vec<String>,
    pub new_downloads: Vec<String>,
    pub settled: bool,
}

wire_enum! {
    /// Structured classification of a browser navigation failure.
    #[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
    BrowserNavigationErrorKind {
        ConnectionRefused => "connection_refused",
        DnsFailed => "dns_failed",
        TimedOut => "timed_out",
        CertInvalid => "cert_invalid",
        Offline => "offline",
        ConnectionReset => "connection_reset",
        Blocked => "blocked",
        Other => "other",
    }
}

wire_enum! {
    /// Preferred color scheme emulated for a browser session.
    #[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
    BrowserAppearanceMode {
        System => "system",
        Light => "light",
        Dark => "dark",
    }
}

/// Structured navigation failure captured when a browser page cannot load.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
pub struct BrowserNavigationError {
    pub kind: BrowserNavigationErrorKind,
    pub url: String,
    pub error_code: String,
    pub message: String,
    #[serde(default)]
    pub can_proceed_unsafe: bool,
    #[serde(default)]
    pub auto_retry_eligible: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub challenge_id: Option<String>,
    pub occurred_at: i64,
}

/// URL policy applied to operations inside one browser space.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
pub struct BrowserPolicy {
    pub default_read: PolicyDecision,
    pub default_execute: PolicyDecision,
    pub default_download: PolicyDecision,
    pub default_upload: PolicyDecision,
    pub allow_script_evaluation: bool,
    pub trusted_dev_origins: Vec<String>,
    pub allowed_origins: Vec<String>,
    pub blocked_origins: Vec<String>,
    pub allowed_localhost_ports: Vec<u16>,
    pub rules: Vec<UrlPolicyRule>,
    pub updated_at: i64,
}

impl Default for BrowserPolicy {
    fn default() -> Self {
        Self {
            default_read: PolicyDecision::Allow,
            default_execute: PolicyDecision::Allow,
            default_download: PolicyDecision::Allow,
            default_upload: PolicyDecision::Allow,
            allow_script_evaluation: true,
            trusted_dev_origins: Vec::new(),
            allowed_origins: Vec::new(),
            blocked_origins: Vec::new(),
            allowed_localhost_ports: Vec::new(),
            rules: Vec::new(),
            updated_at: 0,
        }
    }
}

/// One explicit URL pattern rule overriding the default policy decision.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
pub struct UrlPolicyRule {
    pub rule_id: String,
    pub url_pattern: String,
    pub action: BrowserActionPermission,
    pub decision: PolicyDecision,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub reason: Option<String>,
}

/// One isolated browser profile bound to a project.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
pub struct BrowserSpace {
    pub space_id: String,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub project_id: Option<String>,
    pub name: String,
    pub profile_dir_name: String,
    pub display_mode: BrowserDisplayMode,
    pub policy: BrowserPolicy,
    pub status: BrowserSpaceStatus,
    /// Profile sharing scope persisted in profile metadata; None for legacy spaces.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub profile_scope: Option<BrowserProfileScope>,
    /// User-agent identity mode persisted in profile metadata; None for legacy spaces.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub user_agent_mode: Option<BrowserUserAgentMode>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub browser_version: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub pid: Option<u32>,
    pub created_at: i64,
    pub updated_at: i64,
}

/// One live browser page inside a space.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
pub struct BrowserSession {
    pub session_id: String,
    pub space_id: String,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub thread_id: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub target_id: Option<String>,
    pub url: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub favicon_url: Option<String>,
    #[serde(default)]
    pub muted: bool,
    #[serde(default)]
    pub loading: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub discarded: Option<bool>,
    pub status: BrowserSessionStatus,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub last_snapshot_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub last_error: Option<BrowserNavigationError>,
    /// Latest human handoff of this session, if one has been requested.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub handoff: Option<BrowserHandoff>,
    pub created_at: i64,
    pub updated_at: i64,
}

/// One fencing-token control lease over a browser session.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
pub struct ControlLease {
    pub session_id: String,
    pub lease_id: String,
    pub owner_kind: LeaseOwnerKind,
    pub owner_id: String,
    pub fencing_token: u64,
    pub status: LeaseStatus,
    pub acquired_at: i64,
    pub expires_at: i64,
    pub updated_at: i64,
}

/// One interactive or visible node of a browser snapshot.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
pub struct BrowserSnapshotNode {
    #[serde(rename = "ref")]
    pub node_ref: String,
    pub frame_id: String,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub backend_node_id: Option<i64>,
    pub role: String,
    pub name: String,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub value: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub url: Option<String>,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub visible: bool,
    pub interactive: bool,
    pub disabled: bool,
}

/// A captured browser snapshot with generation metadata and optional diff.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
pub struct BrowserSnapshot {
    pub snapshot_id: String,
    pub session_id: String,
    pub generation: u64,
    pub url: String,
    pub title: String,
    pub format: BrowserSnapshotFormat,
    pub nodes: Vec<BrowserSnapshotNode>,
    pub node_count: u32,
    pub text_excerpt: String,
    pub text_truncated: bool,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub screenshot_blob_sha256: Option<String>,
    pub captured_at: i64,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub diff: Option<BrowserSnapshotDiff>,
}

/// Difference between a browser snapshot and its base snapshot.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
pub struct BrowserSnapshotDiff {
    pub base_snapshot_id: String,
    pub added: Vec<BrowserSnapshotNode>,
    pub removed_refs: Vec<String>,
    pub changed: Vec<BrowserSnapshotNode>,
    pub unchanged_count: u32,
}

/// Host-observed facts recorded with one browser action.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
pub struct BrowserHostFacts {
    pub facts: Vec<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub final_url: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub origin: Option<String>,
    pub navigation_hops: Vec<String>,
    pub blocked_redirect_count: u32,
    pub uploads_cleared: bool,
    /// Whether the host masked sensitive page pixels or snapshot content for this action.
    #[serde(default)]
    pub masked: bool,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub download_path: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub screenshot_blob_sha256: Option<String>,
}

/// One audited browser action with its computed result.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
pub struct BrowserAction {
    pub action_id: String,
    pub session_id: String,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub turn_id: Option<String>,
    pub actor: String,
    pub tool: String,
    pub origin: String,
    pub action_kind: BrowserActionKind,
    pub input_digest: String,
    pub result_status: BrowserActionResult,
    pub host_facts: BrowserHostFacts,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub approval_id: Option<String>,
    pub trace_id: String,
    pub started_at: i64,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub finished_at: Option<i64>,
}

/// One download tracked by a browser session.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
pub struct BrowserDownload {
    pub download_id: String,
    pub session_id: String,
    pub url: String,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub redirect_origin: Option<String>,
    pub filename: String,
    pub mime: String,
    pub size_bytes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub total_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub received_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub guid: Option<String>,
    pub sandbox_path: String,
    pub status: BrowserDownloadStatus,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub approval_id: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

/// One staged upload file waiting for submission.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
pub struct BrowserUploadStagedFile {
    pub staged_file_id: String,
    pub session_id: String,
    pub filename: String,
    pub mime: String,
    pub size_bytes: u64,
    pub sandbox_path: String,
    pub sha256: String,
    pub staged_at: i64,
}

/// One browser human handoff request awaiting, undergoing or finishing human work.
///
/// Handoffs are independent of [`BrowserApproval`]: they track whether a human finished a task,
/// not whether an action is permitted.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
pub struct BrowserHandoff {
    pub handoff_id: String,
    pub session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub thread_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub turn_id: Option<String>,
    pub reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub next_step: Option<String>,
    pub status: BrowserHandoffStatus,
    pub requested_by: String,
    pub created_at: i64,
    pub updated_at: i64,
    pub expires_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub completed_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub completed_by: Option<String>,
}

/// One browser approval request awaiting a human decision.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
pub struct BrowserApproval {
    pub approval_id: String,
    pub session_id: String,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub thread_id: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub turn_id: Option<String>,
    pub action_kind: BrowserApprovalActionKind,
    pub target_origin: String,
    #[ts(type = "unknown")]
    pub payload_summary: Value,
    pub status: BrowserApprovalStatus,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub decided_by: Option<String>,
    pub created_at: i64,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub decided_at: Option<i64>,
}

/// One redacted network request observed by a browser session.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
pub struct BrowserNetworkEntry {
    pub request_id: String,
    pub session_id: String,
    pub url: String,
    pub method: String,
    pub resource_type: String,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub status: Option<u16>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub status_text: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub mime_type: Option<String>,
    pub started_at: i64,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub duration_ms: Option<u64>,
    pub failed: bool,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub failure_reason: Option<String>,
    pub redacted_headers: BTreeMap<String, String>,
}

/// One console message captured from a browser session.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
pub struct BrowserConsoleEntry {
    pub entry_id: String,
    pub session_id: String,
    pub level: BrowserConsoleLevel,
    pub text: String,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub url: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub line: Option<u32>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub column: Option<u32>,
    pub timestamp: i64,
}

/// Progress of the managed browser runtime download and install.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
pub struct BrowserDownloadProgress {
    pub runtime: BrowserRuntimeInstallStatus,
    pub source: String,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub version: Option<String>,
    pub bytes_downloaded: u64,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub total_bytes: Option<u64>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub percent: Option<f64>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub message: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub error: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub install_path: Option<String>,
    pub updated_at: i64,
}

/// Discovery and runtime status of the managed browser engine.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
pub struct BrowserRuntimeStatus {
    pub browser_found: bool,
    pub engine: String,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub executable_path: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub installed_version: Option<String>,
    pub source: String,
    pub cft_available: bool,
    pub cft_installed: bool,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub cft_version: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub cft_path: Option<String>,
    pub download_in_progress: bool,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub download_progress: Option<BrowserDownloadProgress>,
    pub platform: String,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub detail: Option<String>,
    pub capabilities: BrowserCapabilities,
}

/// Browser-related capability bits advertised by a host.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
pub struct BrowserCapabilities {
    pub supports_browser: bool,
    pub browser_engine: String,
    pub supports_native_browser_window: bool,
    pub supports_browser_screencast: bool,
    pub supports_browser_downloads: bool,
    pub supports_browser_devtools: bool,
    pub supports_cft_download: bool,
}

/// Magic prefix of a binary screencast frame header.
pub const SCREENCAST_FRAME_MAGIC: [u8; 4] = *b"BRWF";

/// Wire version of the binary screencast frame header.
pub const SCREENCAST_FRAME_VERSION: u8 = 1;

/// Header flag marking a keyframe.
pub const SCREENCAST_FRAME_FLAG_KEYFRAME: u8 = 0x01;

/// Codec byte for JPEG payloads.
pub const SCREENCAST_FRAME_FORMAT_JPEG: u8 = 1;

/// Codec byte for WebP payloads.
pub const SCREENCAST_FRAME_FORMAT_WEBP: u8 = 2;

/// Codec byte for lossless PNG payloads.
pub const SCREENCAST_FRAME_FORMAT_PNG: u8 = 3;

/// Fixed byte length of [`ScreencastFrameHeader`].
pub const SCREENCAST_FRAME_HEADER_LEN: usize = 29;

/// Fixed-size little-endian header preceding binary screencast frame payloads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScreencastFrameHeader {
    pub magic: [u8; 4],
    pub version: u8,
    pub flags: u8,
    pub seq: u64,
    pub width: u32,
    pub height: u32,
    pub dpr_x100: u16,
    pub format: u8,
    pub payload_len: u32,
}

impl ScreencastFrameHeader {
    /// Encode this header into its 29-byte little-endian wire form.
    pub fn encode(&self) -> [u8; SCREENCAST_FRAME_HEADER_LEN] {
        let mut out = [0u8; SCREENCAST_FRAME_HEADER_LEN];
        out[0..4].copy_from_slice(&self.magic);
        out[4] = self.version;
        out[5] = self.flags;
        out[6..14].copy_from_slice(&self.seq.to_le_bytes());
        out[14..18].copy_from_slice(&self.width.to_le_bytes());
        out[18..22].copy_from_slice(&self.height.to_le_bytes());
        out[22..24].copy_from_slice(&self.dpr_x100.to_le_bytes());
        out[24] = self.format;
        out[25..29].copy_from_slice(&self.payload_len.to_le_bytes());
        out
    }

    /// Decode a header from the start of `bytes`, rejecting short input and bad magic or version.
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() < SCREENCAST_FRAME_HEADER_LEN {
            return None;
        }
        let magic: [u8; 4] = bytes[0..4].try_into().ok()?;
        if magic != SCREENCAST_FRAME_MAGIC {
            return None;
        }
        let version = bytes[4];
        if version != SCREENCAST_FRAME_VERSION {
            return None;
        }
        Some(Self {
            magic,
            version,
            flags: bytes[5],
            seq: u64::from_le_bytes(bytes[6..14].try_into().ok()?),
            width: u32::from_le_bytes(bytes[14..18].try_into().ok()?),
            height: u32::from_le_bytes(bytes[18..22].try_into().ok()?),
            dpr_x100: u16::from_le_bytes(bytes[22..24].try_into().ok()?),
            format: bytes[24],
            payload_len: u32::from_le_bytes(bytes[25..29].try_into().ok()?),
        })
    }
}

/// Pointer or keyboard input forwarded to a browser session window.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
pub enum BrowserInputEvent {
    Click {
        x: f64,
        y: f64,
        #[serde(default)]
        #[ts(optional = nullable)]
        button: Option<String>,
    },
    DblClick {
        x: f64,
        y: f64,
    },
    Move {
        x: f64,
        y: f64,
    },
    Scroll {
        x: f64,
        y: f64,
        delta_x: f64,
        delta_y: f64,
    },
    Key {
        key: String,
        modifiers: Vec<String>,
    },
    Paste {
        text: String,
    },
    Resize {
        width: u32,
        height: u32,
        // Device pixel ratio in hundredths (`200` = 2x Retina); omitted means `100`.
        #[serde(default)]
        #[ts(optional = nullable)]
        dpr_x100: Option<u32>,
    },
    /// Forward-compatibility fallback for input kinds introduced by a newer client.
    #[default]
    #[serde(other)]
    Unknown,
}

/// A browser control frame sent from a client to the host.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(tag = "type", rename_all = "snake_case")]
#[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
pub enum ClientToHost {
    Subscribe {
        session_id: String,
    },
    Unsubscribe {
        session_id: String,
    },
    Ping,
    TakeControl {
        session_id: String,
        #[serde(default)]
        #[ts(optional = nullable)]
        actor_id: Option<String>,
    },
    ReturnControl {
        session_id: String,
    },
    OpenNativeWindow {
        session_id: String,
    },
    StartScreencast {
        session_id: String,
        #[serde(default)]
        #[ts(optional = nullable)]
        max_width: Option<u32>,
        #[serde(default)]
        #[ts(optional = nullable)]
        max_height: Option<u32>,
        #[serde(default)]
        #[ts(optional = nullable)]
        max_fps: Option<u32>,
        /// Device pixel ratio in hundredths (`200` = 2x Retina); omitted means `100`.
        #[serde(default)]
        #[ts(optional = nullable)]
        dpr_x100: Option<u32>,
    },
    StopScreencast {
        session_id: String,
    },
    Input {
        session_id: String,
        event: BrowserInputEvent,
    },
    /// Forward-compatibility fallback for frames introduced by a newer client.
    #[default]
    #[serde(other)]
    Unknown,
}

/// A browser control frame pushed from the host to a client.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(tag = "type", rename_all = "snake_case")]
#[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
pub enum HostToClient {
    Pong {
        server_time: i64,
    },
    Subscribed {
        session: BrowserSession,
        #[serde(default)]
        #[ts(optional = nullable)]
        lease: Option<ControlLease>,
    },
    SessionUpdated {
        session: BrowserSession,
    },
    LeaseChanged {
        session_id: String,
        #[serde(default)]
        #[ts(optional = nullable)]
        lease: Option<ControlLease>,
    },
    ApprovalRequested {
        approval: BrowserApproval,
    },
    ApprovalResolved {
        approval: BrowserApproval,
    },
    DownloadUpdated {
        download: BrowserDownload,
    },
    RuntimeDownloadProgress {
        progress: BrowserDownloadProgress,
    },
    ScreencastState {
        session_id: String,
        active: bool,
        #[serde(default)]
        #[ts(optional = nullable)]
        max_width: Option<u32>,
        #[serde(default)]
        #[ts(optional = nullable)]
        max_height: Option<u32>,
    },
    PagePrompt {
        prompt: BrowserPagePrompt,
    },
    PagePromptResolved {
        session_id: String,
        prompt_id: String,
    },
    Error {
        code: String,
        message: String,
    },
    SubagentUpdated {
        run: BrowserSubagentRun,
    },
    SubagentStepRecorded {
        run_id: String,
        step: BrowserSubagentStep,
    },
    AgentCursor {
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
    /// Forward-compatibility fallback for frames introduced by a newer host.
    #[default]
    #[serde(other)]
    Unknown,
}

/// Alias for browser frames sent from a client to the host.
pub type BrowserClientToHost = ClientToHost;

/// Alias for browser frames pushed from the host to a client.
pub type BrowserHostToClient = HostToClient;

/// Canonical name of browser control frames sent from a client to the host.
pub type BrowserWsClientMessage = ClientToHost;

/// Canonical name of browser control frames pushed from the host to a client.
pub type BrowserWsServerMessage = HostToClient;

/// Space listing returned by `GET /api/browser/spaces`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
pub struct BrowserSpacesResponse {
    pub spaces: Vec<BrowserSpace>,
}

/// Request body for creating a browser space.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
pub struct CreateBrowserSpaceRequest {
    #[serde(default)]
    #[ts(optional = nullable)]
    pub project_id: Option<String>,
    pub name: String,
    pub display_mode: BrowserDisplayMode,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub policy: Option<BrowserPolicy>,
}

/// Request body for replacing a browser space policy.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
pub struct UpdateBrowserPolicyRequest {
    pub policy: BrowserPolicy,
}

/// One browser space response.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
pub struct BrowserSpaceResponse {
    pub space: BrowserSpace,
}

/// Session listing returned by `GET /api/browser/sessions`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
pub struct BrowserSessionsResponse {
    pub sessions: Vec<BrowserSession>,
}

/// Request body for opening a browser session in a space.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
pub struct OpenBrowserSessionRequest {
    pub space_id: String,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub thread_id: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub url: Option<String>,
}

/// One browser session response.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
pub struct BrowserSessionResponse {
    pub session: BrowserSession,
}

/// Request body for navigating a browser session.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
pub struct NavigateBrowserRequest {
    pub url: String,
}

/// Navigation result carrying the updated session, optional snapshot, and optional load error.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
pub struct BrowserNavigateResponse {
    pub session: BrowserSession,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub snapshot: Option<BrowserSnapshot>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub navigation_error: Option<BrowserNavigationError>,
}

/// One local loopback development server discovered on the host.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
pub struct BrowserLocalServerEntry {
    pub port: u16,
    pub url: String,
    pub origin: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub process_name: Option<String>,
    #[serde(default)]
    pub allowed: bool,
}

/// Listing of discovered local loopback development servers for one browser space.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
pub struct BrowserLocalServersResponse {
    pub servers: Vec<BrowserLocalServerEntry>,
}

/// Request body for allowing a local loopback development server in a browser space.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
pub struct AllowLocalServerRequest {
    pub port: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub origin: Option<String>,
}

/// Request body for temporarily approving a local loopback self-signed certificate challenge.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
pub struct TrustLocalCertificateRequest {
    pub challenge_id: String,
}

/// Request body for capturing a browser snapshot.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
pub struct BrowserSnapshotRequest {
    pub include_diff: bool,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub max_nodes: Option<u32>,
}

/// One captured browser snapshot response.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
pub struct BrowserSnapshotResponse {
    pub snapshot: BrowserSnapshot,
}

/// Request body for executing one browser action against a snapshot reference.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
pub struct BrowserActRequest {
    pub fencing_token: u64,
    pub snapshot_id: String,
    #[serde(rename = "ref")]
    pub node_ref: String,
    pub kind: BrowserActionKind,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub text: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub url: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub x: Option<f64>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub y: Option<f64>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub delta_x: Option<f64>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub delta_y: Option<f64>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub key: Option<String>,
    pub select_values: Vec<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub wait_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub button: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub modifiers: Vec<String>,
}

/// Browser action result carrying the audited action and optional follow-up snapshot.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
pub struct BrowserActResponse {
    pub action: BrowserAction,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub snapshot: Option<BrowserSnapshot>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub effects: Option<BrowserActionEffects>,
}

/// Request body for waiting on a browser page condition.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
pub struct BrowserWaitRequest {
    #[serde(default)]
    #[ts(optional = nullable)]
    pub snapshot_id: Option<String>,
    pub wait_for: String,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub timeout_ms: Option<u64>,
}

/// Browser wait result with the matched flag and optional action and snapshot.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
pub struct BrowserWaitResponse {
    pub matched: bool,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub action: Option<BrowserAction>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub snapshot: Option<BrowserSnapshot>,
}

/// Request body for capturing a browser screenshot.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
pub struct BrowserScreenshotRequest {
    #[serde(default)]
    #[serde(rename = "ref")]
    #[ts(optional = nullable)]
    pub node_ref: Option<String>,
    pub full_page: bool,
}

/// Screenshot blob metadata returned by a browser screenshot request.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
pub struct BrowserScreenshotResponse {
    pub blob_sha256: String,
    pub mime: String,
    pub width: u32,
    pub height: u32,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub action: Option<BrowserAction>,
}

/// Network and console entries captured from a browser session.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
pub struct BrowserNetworkResponse {
    pub entries: Vec<BrowserNetworkEntry>,
    pub console: Vec<BrowserConsoleEntry>,
}

/// Request body for taking over control of a browser session.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
pub struct BrowserTakeoverRequest {
    #[serde(default)]
    #[ts(optional = nullable)]
    pub actor_id: Option<String>,
}

/// Request body for releasing control of a browser session.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
pub struct BrowserReleaseControlRequest {
    #[serde(default)]
    #[ts(optional = nullable)]
    pub actor_id: Option<String>,
}

/// Current control lease of one browser session.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
pub struct BrowserLeaseResponse {
    pub session_id: String,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub lease: Option<ControlLease>,
    /// Whether the caller is waiting in the session control queue without a usable lease.
    #[serde(default)]
    pub queued: bool,
    /// One-based queue position while `queued` is true.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub queue_position: Option<u32>,
}

/// Request body for completing the active handoff and returning control to the agent.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
pub struct BrowserHandoffCompleteRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub by: Option<String>,
}

/// Request body for cancelling the active handoff without returning Agent control.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
pub struct BrowserHandoffCancelRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub by: Option<String>,
}

/// Request body for extending the active handoff deadline.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
pub struct BrowserHandoffExtendRequest {
    /// Milliseconds to add to the current deadline; omitted extends by the configured default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub extend_ms: Option<u64>,
}

/// Session, handoff and lease snapshot returned by handoff endpoints.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
pub struct BrowserHandoffResponse {
    pub session: BrowserSession,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub handoff: Option<BrowserHandoff>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub lease: Option<ControlLease>,
}

/// Request body for staging one upload file.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
pub struct BrowserUploadStageRequest {
    pub filename: String,
    pub mime: String,
    pub source_path: String,
}

/// Staged upload file listing of one browser session.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
pub struct BrowserUploadsResponse {
    pub files: Vec<BrowserUploadStagedFile>,
}

/// Request body for submitting staged upload files to a file input.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
pub struct BrowserUploadSubmitRequest {
    pub staged_file_ids: Vec<String>,
    pub fencing_token: u64,
}

/// Result of submitting staged upload files.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
pub struct BrowserUploadSubmitResponse {
    pub action: BrowserAction,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub approval_id: Option<String>,
}

/// Download listing of a browser session.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
pub struct BrowserDownloadsResponse {
    pub downloads: Vec<BrowserDownload>,
}

/// One browser download response.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
pub struct BrowserDownloadResponse {
    pub download: BrowserDownload,
}

/// Pending browser approval listing.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
pub struct BrowserApprovalsResponse {
    pub approvals: Vec<BrowserApproval>,
}

/// Request body for resolving one browser approval.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
pub struct BrowserApprovalRespondRequest {
    pub approved: bool,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub decided_by: Option<String>,
}

/// One resolved browser approval response.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
pub struct BrowserApprovalResponse {
    pub approval: BrowserApproval,
}

/// Browser capabilities advertised by the host.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
pub struct BrowserCapabilitiesResponse {
    pub capabilities: BrowserCapabilities,
}

/// Request body for preparing the managed browser runtime.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
pub struct BrowserPrepareRuntimeRequest {
    #[serde(default)]
    #[ts(optional = nullable)]
    pub version: Option<String>,
    pub force: bool,
}

/// Status of the managed browser runtime together with host capabilities.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
pub struct BrowserRuntimeStatusResponse {
    pub status: BrowserRuntimeInstallStatus,
    pub capabilities: BrowserCapabilities,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub progress: Option<BrowserDownloadProgress>,
}

/// Audited browser actions of a session.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
pub struct BrowserAuditResponse {
    pub actions: Vec<BrowserAction>,
}

/// Request body for searching text on the current page of a browser session.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
pub struct BrowserFindRequest {
    pub text: String,
    pub forward: bool,
    pub find_next: bool,
}

/// Match count and active match ordinal of an in-page find.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
pub struct BrowserFindResponse {
    pub matches_count: u32,
    pub active_match_ordinal: u32,
}

/// Request body for setting the page zoom percentage of a browser session.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
pub struct BrowserZoomRequest {
    pub percent: u32,
}

impl Default for BrowserZoomRequest {
    fn default() -> Self {
        Self { percent: 100 }
    }
}

/// Effective page zoom percentage of a browser session.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
pub struct BrowserZoomResponse {
    pub percent: u32,
}

impl Default for BrowserZoomResponse {
    fn default() -> Self {
        Self { percent: 100 }
    }
}

/// Navigation availability and zoom state of a browser session.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
pub struct BrowserHistoryResponse {
    pub can_go_back: bool,
    pub can_go_forward: bool,
    pub zoom_percent: u32,
}

impl Default for BrowserHistoryResponse {
    fn default() -> Self {
        Self {
            can_go_back: false,
            can_go_forward: false,
            zoom_percent: 100,
        }
    }
}

/// Optional request body for reloading a browser session.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
pub struct ReloadBrowserRequest {
    #[serde(default)]
    pub ignore_cache: bool,
}

/// Request body for toggling tab audio mute on a browser session.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
pub struct BrowserMuteRequest {
    #[serde(default)]
    pub muted: bool,
}

/// Request body for overriding or resetting the emulated viewport of a browser session.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
pub struct BrowserViewportRequest {
    pub width: u32,
    pub height: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub dpr_x100: Option<u32>,
    #[serde(default)]
    pub mobile: bool,
    #[serde(default)]
    pub touch: bool,
    #[serde(default)]
    pub reset: bool,
}

/// Request body for setting the emulated site appearance mode of a browser session.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
pub struct BrowserAppearanceRequest {
    pub mode: BrowserAppearanceMode,
}

/// One persisted page visit in a browser space's sanitized visit history.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
pub struct BrowserVisitEntry {
    pub visit_id: String,
    pub space_id: String,
    pub url: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub favicon_url: Option<String>,
    pub visit_count: i64,
    pub last_visited_at: i64,
    pub created_at: i64,
}

/// Listing or deleted snapshot of browser space visit history entries.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
pub struct BrowserVisitsResponse {
    pub visits: Vec<BrowserVisitEntry>,
}

/// Request body for clearing browser space visit history.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
pub struct ClearBrowserVisitsRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub since_ms: Option<i64>,
}

/// Request body for restoring previously cleared browser space visit history entries.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
pub struct RestoreBrowserVisitsRequest {
    pub visits: Vec<BrowserVisitEntry>,
}

wire_enum! {
    /// Lifecycle of one isolated browser subagent run.
    #[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
    BrowserSubagentStatus {
        Running => "running",
        WaitingHuman => "waiting_human",
        Idle => "idle",
        Completed => "completed",
        Failed => "failed",
        Cancelled => "cancelled",
    }
}

/// Host-observed facts recorded for one browser subagent run.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
pub struct BrowserSubagentHostFacts {
    pub visited_origins: Vec<String>,
    pub blocked_origins: Vec<String>,
    pub denied_approvals: u32,
    pub masked_pages: u32,
    pub uploads_cleared: u32,
    pub action_count: u32,
    pub final_url: String,
    pub screenshot_blob_sha256s: Vec<String>,
}

/// One recorded step of a browser subagent run.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
pub struct BrowserSubagentStep {
    pub step_id: String,
    pub run_id: String,
    pub seq: u32,
    pub tool: String,
    pub origin: String,
    pub status: String,
    pub summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub console_errors: Option<Vec<String>>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub screenshot_blob_sha256: Option<String>,
    pub host_facts: BrowserHostFacts,
    pub created_at: i64,
    pub duration_ms: u64,
}

/// One isolated browser subagent run bound to a space and session.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
pub struct BrowserSubagentRun {
    pub run_id: String,
    pub space_id: String,
    pub session_id: String,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub project_id: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub thread_id: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub parent_turn_id: Option<String>,
    pub actor: String,
    pub task: String,
    pub status: BrowserSubagentStatus,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub fencing_token: Option<u64>,
    pub isolated_tools_only: bool,
    pub step_count: u32,
    pub final_url: String,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub untrusted_summary: Option<String>,
    pub host_facts: BrowserSubagentHostFacts,
    pub screenshot_blob_sha256s: Vec<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub error: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub finished_at: Option<i64>,
}

/// One deterministic action in a scripted browser subagent run.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
pub struct BrowserSubagentAction {
    #[serde(alias = "action", alias = "tool", alias = "type")]
    pub kind: BrowserActionKind,
    #[serde(
        default,
        rename = "ref",
        alias = "node_ref",
        skip_serializing_if = "Option::is_none"
    )]
    #[ts(optional = nullable)]
    pub node_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub snapshot_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub x: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub y: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub wait_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub select_values: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub key: Option<String>,
}

/// Request body for starting one browser subagent run.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
pub struct StartBrowserSubagentRequest {
    #[serde(default)]
    #[ts(optional = nullable)]
    pub project_id: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub space_id: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub thread_id: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub parent_turn_id: Option<String>,
    pub task: String,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub url: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub max_steps: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub steps: Option<Vec<BrowserSubagentAction>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub actions: Option<Vec<BrowserSubagentAction>>,
}

/// Alias keeping the newer descriptive name usable without breaking existing callers.
pub type BrowserSubagentStartRequest = StartBrowserSubagentRequest;

/// Request body for sending a follow-up message to a browser subagent run.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
pub struct BrowserSubagentMessageRequest {
    pub message: String,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub url: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub max_steps: Option<u32>,
}

/// One browser subagent run response.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
pub struct BrowserSubagentRunResponse {
    pub run: BrowserSubagentRun,
}

/// Browser subagent run listing.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
pub struct BrowserSubagentRunsResponse {
    pub runs: Vec<BrowserSubagentRun>,
}

/// One browser subagent run with its recorded steps.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
pub struct BrowserSubagentDetailResponse {
    pub run: BrowserSubagentRun,
    pub steps: Vec<BrowserSubagentStep>,
}

/// Viewport bounding rectangle of one inspected or grabbed DOM element.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
pub struct BrowserGrabRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// Request body for probing the element under viewport coordinates `(x, y)`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
pub struct BrowserGrabHoverRequest {
    pub x: f64,
    pub y: f64,
}

/// Lightweight metadata of the hovered element for visual overlay highlighting.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
pub struct BrowserGrabHoverResponse {
    pub found: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub rect: Option<BrowserGrabRect>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub tag_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub role: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub component_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub source_file: Option<String>,
}

/// Request body for grabbing structured context of the element at `(x, y)`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
pub struct BrowserGrabRequest {
    pub x: f64,
    pub y: f64,
    #[serde(default)]
    pub include_screenshot: bool,
}

/// Host-clamped and redacted structured DOM, style and framework context of one grabbed element.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
pub struct BrowserGrabPayload {
    pub url: String,
    pub title: String,
    pub tag_name: String,
    pub selector: String,
    pub element_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub role: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub accessible_name: Option<String>,
    #[serde(default)]
    pub text_snippet: String,
    #[serde(default)]
    pub html_snippet: String,
    #[serde(default)]
    pub css_classes: Vec<String>,
    #[serde(default)]
    pub react_components: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub source_file: Option<String>,
    #[serde(default)]
    pub computed_styles: BTreeMap<String, String>,
    #[serde(default)]
    pub nearby_text: String,
    pub rect: BrowserGrabRect,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub screenshot_blob_sha256: Option<String>,
    pub captured_at: i64,
}

/// Response wrapper returning one grabbed element payload.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
pub struct BrowserGrabResponse {
    pub payload: BrowserGrabPayload,
}

wire_enum! {
    /// How many threads share one isolated browser profile.
    #[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
    BrowserProfileScope {
        Shared => "shared",
        PerProject => "per_project",
        PerThread => "per_thread",
    }
}

wire_enum! {
    /// Which user-agent identity a space presents to pages.
    #[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
    BrowserUserAgentMode {
        Native => "native",
        Clean => "clean",
    }
}

/// Request body for updating a browser space identity and user-agent mode.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
pub struct BrowserIdentityRequest {
    pub user_agent_mode: BrowserUserAgentMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub profile_scope: Option<BrowserProfileScope>,
}

/// One imported cookie entry.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
pub struct BrowserCookieInput {
    pub name: String,
    pub value: String,
    pub domain: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub secure: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub http_only: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub same_site: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub expires: Option<i64>,
}

/// Request body for importing cookies into a browser space.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
pub struct BrowserCookieImportRequest {
    pub cookies: Vec<BrowserCookieInput>,
}

/// Result of importing cookies into a browser space.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
pub struct BrowserCookieImportResponse {
    pub imported_count: u32,
    pub skipped_count: u32,
    pub warnings: Vec<String>,
}

/// Request body for clearing browser space cookies, optionally filtered by domain.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
pub struct BrowserClearCookiesRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub domain: Option<String>,
}

/// One unpacked browser extension managed for a space profile.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
pub struct BrowserExtensionEntry {
    pub extension_id: String,
    pub name: String,
    pub version: String,
    pub path: String,
    pub enabled: bool,
}

/// Listing of extensions configured for a browser space profile.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
pub struct BrowserExtensionsResponse {
    pub extensions: Vec<BrowserExtensionEntry>,
}

/// Request body for loading an unpacked MV3 extension directory.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
pub struct LoadBrowserExtensionRequest {
    pub path: String,
}

/// Request body for toggling one extension.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
pub struct ToggleBrowserExtensionRequest {
    pub enabled: bool,
}

/// Redacted saved-password entry returned by list and save operations.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
pub struct BrowserPasswordSummary {
    pub entry_id: String,
    pub origin: String,
    pub username: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub note: Option<String>,
    pub updated_at: i64,
}

/// Listing of saved-password summaries for one browser space.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
pub struct BrowserPasswordsResponse {
    pub entries: Vec<BrowserPasswordSummary>,
}

/// Request body for saving or updating one browser password entry.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
pub struct SaveBrowserPasswordRequest {
    pub origin: String,
    pub username: String,
    pub password: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub note: Option<String>,
}

/// Plaintext password returned only by an explicit human reveal request.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/browser.d.ts")]
pub struct RevealBrowserPasswordResponse {
    pub entry_id: String,
    pub origin: String,
    pub username: String,
    pub password: String,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::domain::ServerEvent;

    #[test]
    fn unknown_browser_enum_strings_degrade_to_unknown() {
        let status: BrowserSpaceStatus = serde_json::from_value(json!("hibernating")).unwrap();
        assert_eq!(status, BrowserSpaceStatus::Unknown);
        let decision: PolicyDecision = serde_json::from_value(json!("maybe")).unwrap();
        assert_eq!(decision, PolicyDecision::Unknown);
        let session: BrowserSessionStatus = serde_json::from_value(json!("paused")).unwrap();
        assert_eq!(session, BrowserSessionStatus::Unknown);
    }

    #[test]
    fn known_browser_enum_strings_round_trip() {
        assert_eq!(
            serde_json::to_value(BrowserSpaceStatus::Active).unwrap(),
            json!("active")
        );
        assert_eq!(
            serde_json::to_value(PolicyDecision::Allow).unwrap(),
            json!("allow")
        );
        assert_eq!(
            serde_json::to_value(BrowserSessionStatus::WaitingHuman).unwrap(),
            json!("waiting_human")
        );
        assert_eq!(
            serde_json::from_value::<BrowserActionKind>(json!("dblclick")).unwrap(),
            BrowserActionKind::DblClick
        );
        assert_eq!(
            serde_json::to_value(BrowserActionKind::DblClick).unwrap(),
            json!("dblclick")
        );
    }

    #[test]
    fn browser_policy_defaults_are_safe() {
        let policy: BrowserPolicy = serde_json::from_value(json!({})).unwrap();
        assert_eq!(policy, BrowserPolicy::default());
        assert_eq!(policy.default_read, PolicyDecision::Allow);
        assert_eq!(policy.default_execute, PolicyDecision::Allow);
        assert_eq!(policy.default_download, PolicyDecision::Allow);
        assert_eq!(policy.default_upload, PolicyDecision::Allow);
        assert!(policy.allow_script_evaluation);
        assert!(policy.trusted_dev_origins.is_empty());
        assert!(policy.allowed_origins.is_empty());
        assert!(policy.blocked_origins.is_empty());
        assert!(policy.allowed_localhost_ports.is_empty());
        assert!(policy.rules.is_empty());
        assert_eq!(policy.updated_at, 0);
    }

    #[test]
    fn browser_capabilities_default_to_false_and_empty() {
        let caps: BrowserCapabilities = serde_json::from_value(json!({})).unwrap();
        assert_eq!(caps, BrowserCapabilities::default());
        assert!(!caps.supports_browser);
        assert!(caps.browser_engine.is_empty());
        assert!(!caps.supports_native_browser_window);
        assert!(!caps.supports_browser_screencast);
        assert!(!caps.supports_browser_downloads);
        assert!(!caps.supports_browser_devtools);
        assert!(!caps.supports_cft_download);
    }

    #[test]
    fn screencast_frame_header_round_trips() {
        let header = ScreencastFrameHeader {
            magic: SCREENCAST_FRAME_MAGIC,
            version: SCREENCAST_FRAME_VERSION,
            flags: SCREENCAST_FRAME_FLAG_KEYFRAME,
            seq: 0x0102_0304_0506_0708,
            width: 1280,
            height: 720,
            dpr_x100: 200,
            format: SCREENCAST_FRAME_FORMAT_WEBP,
            payload_len: 4096,
        };
        let encoded = header.encode();
        assert_eq!(encoded.len(), SCREENCAST_FRAME_HEADER_LEN);
        assert_eq!(&encoded[0..4], &SCREENCAST_FRAME_MAGIC);
        assert_eq!(ScreencastFrameHeader::decode(&encoded), Some(header));
    }

    #[test]
    fn screencast_frame_header_rejects_bad_input() {
        let mut header = ScreencastFrameHeader {
            magic: SCREENCAST_FRAME_MAGIC,
            version: SCREENCAST_FRAME_VERSION,
            flags: 0,
            seq: 1,
            width: 10,
            height: 10,
            dpr_x100: 100,
            format: SCREENCAST_FRAME_FORMAT_JPEG,
            payload_len: 3,
        };
        let mut encoded = header.encode();
        encoded[0] = b'X';
        assert_eq!(ScreencastFrameHeader::decode(&encoded), None);

        let mut encoded = header.encode();
        encoded[4] = 2;
        assert_eq!(ScreencastFrameHeader::decode(&encoded), None);

        assert_eq!(ScreencastFrameHeader::decode(&[0u8; 28]), None);

        header.version = SCREENCAST_FRAME_VERSION;
        assert_eq!(
            ScreencastFrameHeader::decode(&header.encode()),
            Some(header)
        );
    }

    #[test]
    fn browser_control_frames_unknown_tags_degrade_to_unknown() {
        let client: ClientToHost =
            serde_json::from_value(json!({ "type": "future_client_frame" })).unwrap();
        assert_eq!(client, ClientToHost::Unknown);

        let host: HostToClient =
            serde_json::from_value(json!({ "type": "future_host_frame" })).unwrap();
        assert_eq!(host, HostToClient::Unknown);

        let input: BrowserInputEvent =
            serde_json::from_value(json!({ "kind": "future_input" })).unwrap();
        assert_eq!(input, BrowserInputEvent::Unknown);
    }

    #[test]
    fn browser_control_frames_round_trip() {
        let client: ClientToHost = serde_json::from_value(json!({
            "type": "start_screencast",
            "session_id": "s-1",
            "max_width": 800
        }))
        .unwrap();
        assert_eq!(
            client,
            ClientToHost::StartScreencast {
                session_id: "s-1".to_owned(),
                max_width: Some(800),
                max_height: None,
                max_fps: None,
                dpr_x100: None,
            }
        );
        assert_eq!(
            serde_json::to_value(&client).unwrap(),
            json!({
                "type": "start_screencast",
                "session_id": "s-1",
                "max_width": 800,
                "max_height": null,
                "max_fps": null,
                "dpr_x100": null
            })
        );
        let retina: ClientToHost = serde_json::from_value(json!({
            "type": "start_screencast",
            "session_id": "s-1",
            "max_width": 1280,
            "max_height": 800,
            "dpr_x100": 200
        }))
        .unwrap();
        assert_eq!(
            retina,
            ClientToHost::StartScreencast {
                session_id: "s-1".to_owned(),
                max_width: Some(1280),
                max_height: Some(800),
                max_fps: None,
                dpr_x100: Some(200),
            }
        );

        let host: HostToClient = serde_json::from_value(json!({
            "type": "error",
            "code": "forbidden",
            "message": "nope"
        }))
        .unwrap();
        assert_eq!(
            host,
            HostToClient::Error {
                code: "forbidden".to_owned(),
                message: "nope".to_owned(),
            }
        );
    }

    #[test]
    fn browser_snapshot_node_serializes_ref_field() {
        let node = BrowserSnapshotNode {
            node_ref: "n-1".to_owned(),
            ..Default::default()
        };
        let value = serde_json::to_value(&node).unwrap();
        assert_eq!(value["ref"], json!("n-1"));
        assert!(value.get("node_ref").is_none());

        let act: BrowserActRequest =
            serde_json::from_value(json!({ "ref": "n-1", "kind": "click" })).unwrap();
        assert_eq!(act.node_ref, "n-1");
        assert_eq!(act.kind, BrowserActionKind::Click);
        assert_eq!(act.button, None);
        assert!(act.modifiers.is_empty());

        let act_json = serde_json::to_value(&act).unwrap();
        assert!(act_json.get("button").is_none());
        assert!(act_json.get("modifiers").is_none());

        let act_with_inputs = BrowserActRequest {
            kind: BrowserActionKind::Press,
            key: Some("c".to_owned()),
            button: Some("right".to_owned()),
            modifiers: vec!["Meta".to_owned(), "Shift".to_owned()],
            ..Default::default()
        };
        let encoded = serde_json::to_value(&act_with_inputs).unwrap();
        assert_eq!(encoded["button"], json!("right"));
        assert_eq!(encoded["modifiers"], json!(["Meta", "Shift"]));
        let decoded: BrowserActRequest = serde_json::from_value(encoded).unwrap();
        assert_eq!(decoded, act_with_inputs);
    }

    #[test]
    fn browser_server_events_decode_known_and_unknown() {
        let known: ServerEvent = serde_json::from_value(json!({
            "type": "browser_session_updated",
            "session": { "session_id": "s-1", "status": "active" }
        }))
        .unwrap();
        assert!(matches!(known, ServerEvent::BrowserSessionUpdated { .. }));
        let value = serde_json::to_value(&known).unwrap();
        assert_eq!(value["type"], json!("browser_session_updated"));
        assert_eq!(value["session"]["session_id"], json!("s-1"));

        let lease: ServerEvent = serde_json::from_value(json!({
            "type": "browser_lease_changed",
            "session_id": "s-1"
        }))
        .unwrap();
        assert_eq!(
            lease,
            ServerEvent::BrowserLeaseChanged {
                session_id: "s-1".to_owned(),
                lease: None,
            }
        );

        let progress: ServerEvent = serde_json::from_value(json!({
            "type": "browser_runtime_download_progress",
            "progress": { "runtime": "downloading" }
        }))
        .unwrap();
        assert!(matches!(
            progress,
            ServerEvent::BrowserRuntimeDownloadProgress { .. }
        ));

        let unknown: ServerEvent =
            serde_json::from_value(json!({ "type": "browser_future_event" })).unwrap();
        assert_eq!(unknown, ServerEvent::Unknown);
    }

    #[test]
    fn browser_subagent_server_events_round_trip() {
        let updated: ServerEvent = serde_json::from_value(json!({
            "type": "browser_subagent_updated",
            "run": { "run_id": "r-1", "status": "completed", "isolated_tools_only": true }
        }))
        .unwrap();
        match &updated {
            ServerEvent::BrowserSubagentUpdated { run } => {
                assert_eq!(run.run_id, "r-1");
                assert_eq!(run.status, BrowserSubagentStatus::Completed);
                assert!(run.isolated_tools_only);
            }
            other => panic!("unexpected event: {other:?}"),
        }
        assert_eq!(
            serde_json::to_value(&updated).unwrap()["type"],
            json!("browser_subagent_updated")
        );

        let recorded: ServerEvent = serde_json::from_value(json!({
            "type": "browser_subagent_step_recorded",
            "run_id": "r-1",
            "step": { "step_id": "st-1", "seq": 1, "tool": "browser_snapshot" }
        }))
        .unwrap();
        match &recorded {
            ServerEvent::BrowserSubagentStepRecorded { run_id, step } => {
                assert_eq!(run_id, "r-1");
                assert_eq!(step.step_id, "st-1");
                assert_eq!(step.seq, 1);
                assert_eq!(step.tool, "browser_snapshot");
            }
            other => panic!("unexpected event: {other:?}"),
        }
    }

    #[test]
    fn browser_subagent_status_round_trips_and_degrades() {
        let unknown: BrowserSubagentStatus = serde_json::from_value(json!("paused")).unwrap();
        assert_eq!(unknown, BrowserSubagentStatus::Unknown);
        assert_eq!(
            serde_json::to_value(BrowserSubagentStatus::WaitingHuman).unwrap(),
            json!("waiting_human")
        );
        assert_eq!(
            serde_json::from_value::<BrowserSubagentStatus>(json!("waiting_human")).unwrap(),
            BrowserSubagentStatus::WaitingHuman
        );
        for (variant, text) in [
            (BrowserSubagentStatus::Running, "running"),
            (BrowserSubagentStatus::WaitingHuman, "waiting_human"),
            (BrowserSubagentStatus::Idle, "idle"),
            (BrowserSubagentStatus::Completed, "completed"),
            (BrowserSubagentStatus::Failed, "failed"),
            (BrowserSubagentStatus::Cancelled, "cancelled"),
        ] {
            assert_eq!(serde_json::to_value(variant).unwrap(), json!(text));
            assert_eq!(
                serde_json::from_value::<BrowserSubagentStatus>(json!(text)).unwrap(),
                variant
            );
        }
    }

    #[test]
    fn browser_subagent_dtos_default_and_round_trip_with_missing_fields() {
        let run: BrowserSubagentRun = serde_json::from_value(json!({
            "run_id": "r-1",
            "space_id": "sp-1",
            "session_id": "s-1",
            "task": "open example",
            "status": "running"
        }))
        .unwrap();
        assert_eq!(run.run_id, "r-1");
        assert_eq!(run.status, BrowserSubagentStatus::Running);
        assert_eq!(run.project_id, None);
        assert_eq!(run.fencing_token, None);
        assert!(!run.isolated_tools_only);
        assert_eq!(run.host_facts, BrowserSubagentHostFacts::default());
        assert!(run.screenshot_blob_sha256s.is_empty());

        let value = serde_json::to_value(&run).unwrap();
        let decoded: BrowserSubagentRun = serde_json::from_value(value).unwrap();
        assert_eq!(decoded, run);

        let step: BrowserSubagentStep = serde_json::from_value(json!({
            "step_id": "st-1",
            "run_id": "r-1",
            "tool": "browser_navigate"
        }))
        .unwrap();
        assert_eq!(step.seq, 0);
        assert_eq!(step.screenshot_blob_sha256, None);
        assert_eq!(step.host_facts, BrowserHostFacts::default());
        assert_eq!(
            serde_json::from_value::<BrowserSubagentStep>(serde_json::to_value(&step).unwrap())
                .unwrap(),
            step
        );

        let start: StartBrowserSubagentRequest =
            serde_json::from_value(json!({ "task": "open example" })).unwrap();
        assert_eq!(start.task, "open example");
        assert_eq!(start.space_id, None);
        assert_eq!(start.max_steps, None);
        assert_eq!(
            serde_json::from_value::<StartBrowserSubagentRequest>(
                serde_json::to_value(&start).unwrap()
            )
            .unwrap(),
            start
        );

        let message: BrowserSubagentMessageRequest =
            serde_json::from_value(json!({ "message": "next" })).unwrap();
        assert_eq!(message.message, "next");
        assert_eq!(message.url, None);
        assert_eq!(
            serde_json::from_value::<BrowserSubagentMessageRequest>(
                serde_json::to_value(&message).unwrap()
            )
            .unwrap(),
            message
        );

        let run_response: BrowserSubagentRunResponse =
            serde_json::from_value(json!({ "run": { "run_id": "r-1" } })).unwrap();
        assert_eq!(run_response.run.run_id, "r-1");

        let runs_response: BrowserSubagentRunsResponse =
            serde_json::from_value(json!({ "runs": [{ "run_id": "r-1" }] })).unwrap();
        assert_eq!(runs_response.runs.len(), 1);

        let detail: BrowserSubagentDetailResponse = serde_json::from_value(json!({
            "run": { "run_id": "r-1" },
            "steps": [{ "step_id": "st-1" }]
        }))
        .unwrap();
        assert_eq!(detail.steps.len(), 1);
    }

    #[test]
    fn browser_subagent_host_frames_decode() {
        let updated: HostToClient = serde_json::from_value(json!({
            "type": "subagent_updated",
            "run": { "run_id": "r-1", "status": "waiting_human" }
        }))
        .unwrap();
        match &updated {
            HostToClient::SubagentUpdated { run } => {
                assert_eq!(run.run_id, "r-1");
                assert_eq!(run.status, BrowserSubagentStatus::WaitingHuman);
            }
            other => panic!("unexpected frame: {other:?}"),
        }
        let value = serde_json::to_value(&updated).unwrap();
        assert_eq!(value["type"], json!("subagent_updated"));

        let recorded: HostToClient = serde_json::from_value(json!({
            "type": "subagent_step_recorded",
            "run_id": "r-1",
            "step": { "step_id": "st-1", "seq": 2 }
        }))
        .unwrap();
        match &recorded {
            HostToClient::SubagentStepRecorded { run_id, step } => {
                assert_eq!(run_id, "r-1");
                assert_eq!(step.step_id, "st-1");
                assert_eq!(step.seq, 2);
                assert_eq!(step.screenshot_blob_sha256, None);
            }
            other => panic!("unexpected frame: {other:?}"),
        }
    }

    #[test]
    fn browser_agent_cursor_frames_and_server_events_round_trip() {
        let minimal_frame: HostToClient = serde_json::from_value(json!({
            "type": "agent_cursor",
            "session_id": "s-1",
            "x": 120.5,
            "y": 240.25,
            "timestamp_ms": 1700000000000i64
        }))
        .unwrap();
        assert_eq!(
            minimal_frame,
            HostToClient::AgentCursor {
                session_id: "s-1".to_owned(),
                x: 120.5,
                y: 240.25,
                action_kind: None,
                label: None,
                timestamp_ms: 1_700_000_000_000,
            }
        );
        let minimal_json = serde_json::to_value(&minimal_frame).unwrap();
        assert_eq!(minimal_json["type"], json!("agent_cursor"));
        assert!(minimal_json.get("action_kind").is_none());
        assert!(minimal_json.get("label").is_none());

        let full_event: ServerEvent = serde_json::from_value(json!({
            "type": "browser_agent_cursor",
            "session_id": "s-1",
            "x": 320.0,
            "y": 180.0,
            "action_kind": "click",
            "label": "Click e1",
            "timestamp_ms": 1700000000123i64
        }))
        .unwrap();
        assert_eq!(
            full_event,
            ServerEvent::BrowserAgentCursor {
                session_id: "s-1".to_owned(),
                x: 320.0,
                y: 180.0,
                action_kind: Some(BrowserActionKind::Click),
                label: Some("Click e1".to_owned()),
                timestamp_ms: 1_700_000_000_123,
            }
        );
        let full_json = serde_json::to_value(&full_event).unwrap();
        assert_eq!(full_json["type"], json!("browser_agent_cursor"));
        assert_eq!(full_json["action_kind"], json!("click"));
        assert_eq!(full_json["label"], json!("Click e1"));
    }

    #[test]
    fn browser_find_zoom_history_dtos_default_and_round_trip() {
        let find: BrowserFindRequest = serde_json::from_value(json!({})).unwrap();
        assert_eq!(
            find,
            BrowserFindRequest {
                text: String::new(),
                forward: false,
                find_next: false,
            }
        );
        let find_request = BrowserFindRequest {
            text: "needle".to_owned(),
            forward: true,
            find_next: true,
        };
        assert_eq!(
            serde_json::from_value::<BrowserFindRequest>(
                serde_json::to_value(&find_request).unwrap()
            )
            .unwrap(),
            find_request
        );
        let find_response = BrowserFindResponse {
            matches_count: 4,
            active_match_ordinal: 2,
        };
        assert_eq!(
            serde_json::from_value::<BrowserFindResponse>(
                serde_json::to_value(&find_response).unwrap()
            )
            .unwrap(),
            find_response
        );

        let zoom: BrowserZoomRequest = serde_json::from_value(json!({})).unwrap();
        assert_eq!(zoom.percent, 100);
        assert_eq!(BrowserZoomRequest::default().percent, 100);
        assert_eq!(
            serde_json::to_value(BrowserZoomRequest { percent: 150 }).unwrap(),
            json!({ "percent": 150 })
        );
        let zoom_response: BrowserZoomResponse = serde_json::from_value(json!({})).unwrap();
        assert_eq!(zoom_response.percent, 100);
        assert_eq!(BrowserZoomResponse::default().percent, 100);

        let history: BrowserHistoryResponse =
            serde_json::from_value(json!({ "can_go_back": true })).unwrap();
        assert_eq!(
            history,
            BrowserHistoryResponse {
                can_go_back: true,
                can_go_forward: false,
                zoom_percent: 100,
            }
        );
        let history = BrowserHistoryResponse {
            can_go_back: false,
            can_go_forward: true,
            zoom_percent: 125,
        };
        assert_eq!(
            serde_json::from_value::<BrowserHistoryResponse>(
                serde_json::to_value(&history).unwrap()
            )
            .unwrap(),
            history
        );
    }

    #[test]
    fn browser_session_additive_ux_fields_and_visit_dtos_round_trip() {
        let legacy: BrowserSession = serde_json::from_value(json!({
            "session_id": "s-legacy",
            "space_id": "sp-1",
            "url": "https://example.com",
            "title": "Example",
            "status": "active"
        }))
        .unwrap();
        assert_eq!(legacy.favicon_url, None);
        assert!(!legacy.muted);
        assert!(!legacy.loading);
        let legacy_json = serde_json::to_value(&legacy).unwrap();
        assert!(legacy_json.get("favicon_url").is_none());
        assert_eq!(legacy_json["muted"], json!(false));
        assert_eq!(legacy_json["loading"], json!(false));

        let rich = BrowserSession {
            session_id: "s-rich".to_owned(),
            space_id: "sp-1".to_owned(),
            url: "https://example.com".to_owned(),
            title: "Example".to_owned(),
            favicon_url: Some("https://example.com/favicon.ico".to_owned()),
            muted: true,
            loading: true,
            status: BrowserSessionStatus::Active,
            ..Default::default()
        };
        let encoded = serde_json::to_value(&rich).unwrap();
        assert_eq!(
            encoded["favicon_url"],
            json!("https://example.com/favicon.ico")
        );
        assert_eq!(encoded["muted"], json!(true));
        assert_eq!(encoded["loading"], json!(true));
        assert_eq!(
            serde_json::from_value::<BrowserSession>(encoded).unwrap(),
            rich
        );

        let reload_default: ReloadBrowserRequest = serde_json::from_value(json!({})).unwrap();
        assert!(!reload_default.ignore_cache);
        let reload_hard = ReloadBrowserRequest { ignore_cache: true };
        assert_eq!(
            serde_json::from_value::<ReloadBrowserRequest>(
                serde_json::to_value(&reload_hard).unwrap()
            )
            .unwrap(),
            reload_hard
        );

        let mute_req: BrowserMuteRequest =
            serde_json::from_value(json!({ "muted": true })).unwrap();
        assert!(mute_req.muted);

        let visit = BrowserVisitEntry {
            visit_id: "v-1".to_owned(),
            space_id: "sp-1".to_owned(),
            url: "https://example.com/docs".to_owned(),
            title: "Docs".to_owned(),
            favicon_url: Some("https://example.com/favicon.ico".to_owned()),
            visit_count: 3,
            last_visited_at: 2_000,
            created_at: 1_000,
        };
        let visits_resp = BrowserVisitsResponse {
            visits: vec![visit.clone()],
        };
        assert_eq!(
            serde_json::from_value::<BrowserVisitsResponse>(
                serde_json::to_value(&visits_resp).unwrap()
            )
            .unwrap(),
            visits_resp
        );

        let clear_all: ClearBrowserVisitsRequest = serde_json::from_value(json!({})).unwrap();
        assert_eq!(clear_all.since_ms, None);
        assert!(
            serde_json::to_value(&clear_all)
                .unwrap()
                .get("since_ms")
                .is_none()
        );

        let clear_since = ClearBrowserVisitsRequest {
            since_ms: Some(1_500),
        };
        assert_eq!(
            serde_json::from_value::<ClearBrowserVisitsRequest>(
                serde_json::to_value(&clear_since).unwrap()
            )
            .unwrap(),
            clear_since
        );

        let restore = RestoreBrowserVisitsRequest {
            visits: vec![visit],
        };
        assert_eq!(
            serde_json::from_value::<RestoreBrowserVisitsRequest>(
                serde_json::to_value(&restore).unwrap()
            )
            .unwrap(),
            restore
        );
    }

    #[test]
    fn navigation_error_local_servers_and_trust_cert_dtos_round_trip() {
        let unknown_kind: BrowserNavigationErrorKind =
            serde_json::from_value(json!("quantum_flux")).unwrap();
        assert_eq!(unknown_kind, BrowserNavigationErrorKind::Unknown);
        assert_eq!(
            serde_json::to_value(BrowserNavigationErrorKind::CertInvalid).unwrap(),
            json!("cert_invalid")
        );

        let nav_error = BrowserNavigationError {
            kind: BrowserNavigationErrorKind::CertInvalid,
            url: "https://localhost:8443/".to_owned(),
            error_code: "ERR_CERT_AUTHORITY_INVALID".to_owned(),
            message: "Local certificate is untrusted".to_owned(),
            can_proceed_unsafe: true,
            auto_retry_eligible: false,
            challenge_id: Some("chal-1".to_owned()),
            occurred_at: 1_700_000_000_000,
        };
        let encoded = serde_json::to_value(&nav_error).unwrap();
        assert_eq!(
            serde_json::from_value::<BrowserNavigationError>(encoded).unwrap(),
            nav_error
        );

        let legacy_session: BrowserSession = serde_json::from_value(json!({
            "session_id": "s-1",
            "space_id": "sp-1",
            "url": "https://example.com",
            "title": "Example",
            "status": "active"
        }))
        .unwrap();
        assert_eq!(legacy_session.last_error, None);
        assert!(
            serde_json::to_value(&legacy_session)
                .unwrap()
                .get("last_error")
                .is_none()
        );

        let nav_resp = BrowserNavigateResponse {
            session: BrowserSession {
                session_id: "s-1".to_owned(),
                last_error: Some(nav_error.clone()),
                ..Default::default()
            },
            snapshot: None,
            navigation_error: Some(nav_error),
        };
        assert_eq!(
            serde_json::from_value::<BrowserNavigateResponse>(
                serde_json::to_value(&nav_resp).unwrap()
            )
            .unwrap(),
            nav_resp
        );

        let servers = BrowserLocalServersResponse {
            servers: vec![BrowserLocalServerEntry {
                port: 5173,
                url: "http://localhost:5173".to_owned(),
                origin: "http://localhost:5173".to_owned(),
                title: "Vite App".to_owned(),
                process_name: None,
                allowed: true,
            }],
        };
        let servers_json = serde_json::to_value(&servers).unwrap();
        assert!(servers_json["servers"][0].get("process_name").is_none());
        assert_eq!(
            serde_json::from_value::<BrowserLocalServersResponse>(servers_json).unwrap(),
            servers
        );

        let allow_req: AllowLocalServerRequest =
            serde_json::from_value(json!({ "port": 3000 })).unwrap();
        assert_eq!(allow_req.port, 3000);
        assert_eq!(allow_req.origin, None);

        let trust_req: TrustLocalCertificateRequest =
            serde_json::from_value(json!({ "challenge_id": "chal-1" })).unwrap();
        assert_eq!(trust_req.challenge_id, "chal-1");
    }

    #[test]
    fn viewport_appearance_and_additive_download_fields_round_trip() {
        let unknown_mode: BrowserAppearanceMode =
            serde_json::from_value(json!("high_contrast")).unwrap();
        assert_eq!(unknown_mode, BrowserAppearanceMode::Unknown);
        for (variant, wire) in [
            (BrowserAppearanceMode::System, "system"),
            (BrowserAppearanceMode::Light, "light"),
            (BrowserAppearanceMode::Dark, "dark"),
        ] {
            assert_eq!(serde_json::to_value(variant).unwrap(), json!(wire));
            assert_eq!(
                serde_json::from_value::<BrowserAppearanceMode>(json!(wire)).unwrap(),
                variant
            );
        }

        let viewport: BrowserViewportRequest = serde_json::from_value(
            json!({ "width": 390, "height": 844, "mobile": true, "touch": true }),
        )
        .unwrap();
        assert_eq!(viewport.width, 390);
        assert_eq!(viewport.height, 844);
        assert_eq!(viewport.dpr_x100, None);
        assert!(viewport.mobile);
        assert!(viewport.touch);
        assert!(!viewport.reset);
        let encoded_viewport = serde_json::to_value(&viewport).unwrap();
        assert!(encoded_viewport.get("dpr_x100").is_none());

        let reset_viewport: BrowserViewportRequest =
            serde_json::from_value(json!({ "reset": true })).unwrap();
        assert!(reset_viewport.reset);
        assert_eq!(reset_viewport.width, 0);

        let appearance = BrowserAppearanceRequest {
            mode: BrowserAppearanceMode::Dark,
        };
        assert_eq!(
            serde_json::from_value::<BrowserAppearanceRequest>(
                serde_json::to_value(&appearance).unwrap()
            )
            .unwrap(),
            appearance
        );

        let legacy_download: BrowserDownload = serde_json::from_value(json!({
            "download_id": "dl-1",
            "session_id": "s-1",
            "url": "https://example.com/a.pdf",
            "filename": "a.pdf",
            "mime": "application/pdf",
            "size_bytes": 128,
            "sandbox_path": "/sandbox/a.pdf",
            "status": "completed"
        }))
        .unwrap();
        assert_eq!(legacy_download.total_bytes, None);
        assert_eq!(legacy_download.received_bytes, None);
        assert_eq!(legacy_download.guid, None);
        let legacy_json = serde_json::to_value(&legacy_download).unwrap();
        assert!(legacy_json.get("total_bytes").is_none());
        assert!(legacy_json.get("received_bytes").is_none());
        assert!(legacy_json.get("guid").is_none());

        let rich_download = BrowserDownload {
            total_bytes: Some(1024),
            received_bytes: Some(512),
            guid: Some("guid-1".to_owned()),
            ..legacy_download
        };
        let rich_json = serde_json::to_value(&rich_download).unwrap();
        assert_eq!(rich_json["total_bytes"], json!(1024));
        assert_eq!(rich_json["received_bytes"], json!(512));
        assert_eq!(rich_json["guid"], json!("guid-1"));
        assert_eq!(
            serde_json::from_value::<BrowserDownload>(rich_json).unwrap(),
            rich_download
        );
    }

    #[test]
    fn browser_grab_dtos_default_and_round_trip() {
        let hover_req: BrowserGrabHoverRequest =
            serde_json::from_value(json!({ "x": 12.5, "y": 34.0 })).unwrap();
        assert_eq!(hover_req.x, 12.5);
        assert_eq!(hover_req.y, 34.0);

        let empty_hover: BrowserGrabHoverResponse = serde_json::from_value(json!({})).unwrap();
        assert!(!empty_hover.found);
        assert_eq!(empty_hover.rect, None);
        let empty_hover_json = serde_json::to_value(&empty_hover).unwrap();
        assert!(empty_hover_json.get("rect").is_none());
        assert!(empty_hover_json.get("tag_name").is_none());
        assert!(empty_hover_json.get("component_name").is_none());

        let rich_hover = BrowserGrabHoverResponse {
            found: true,
            rect: Some(BrowserGrabRect {
                x: 10.0,
                y: 20.0,
                width: 120.0,
                height: 40.0,
            }),
            tag_name: Some("button".to_owned()),
            role: Some("button".to_owned()),
            label: Some("Submit".to_owned()),
            component_name: Some("SubmitButton".to_owned()),
            source_file: Some("src/App.tsx:42".to_owned()),
        };
        assert_eq!(
            serde_json::from_value::<BrowserGrabHoverResponse>(
                serde_json::to_value(&rich_hover).unwrap()
            )
            .unwrap(),
            rich_hover
        );

        let grab_req: BrowserGrabRequest =
            serde_json::from_value(json!({ "x": 100.0, "y": 200.0 })).unwrap();
        assert!(!grab_req.include_screenshot);

        let mut styles = BTreeMap::new();
        styles.insert("display".to_owned(), "flex".to_owned());
        let payload = BrowserGrabPayload {
            url: "https://example.com".to_owned(),
            title: "Example".to_owned(),
            tag_name: "button".to_owned(),
            selector: "#save".to_owned(),
            element_path: "main > button#save".to_owned(),
            role: Some("button".to_owned()),
            accessible_name: Some("Save".to_owned()),
            text_snippet: "Save".to_owned(),
            html_snippet: "<button id=\"save\">Save</button>".to_owned(),
            css_classes: vec!["btn".to_owned()],
            react_components: vec!["SaveButton".to_owned()],
            source_file: Some("src/SaveButton.tsx:12".to_owned()),
            computed_styles: styles,
            nearby_text: "Cancel Save".to_owned(),
            rect: BrowserGrabRect {
                x: 10.0,
                y: 20.0,
                width: 80.0,
                height: 32.0,
            },
            screenshot_blob_sha256: Some("abc123".to_owned()),
            captured_at: 1_700_000_000_000,
        };
        let resp = BrowserGrabResponse { payload };
        assert_eq!(
            serde_json::from_value::<BrowserGrabResponse>(serde_json::to_value(&resp).unwrap())
                .unwrap(),
            resp
        );
    }

    #[test]
    fn browser_identity_cookie_extension_and_password_dtos_are_additive() {
        let legacy_space: BrowserSpace = serde_json::from_value(json!({
            "space_id": "space-legacy",
            "name": "Legacy",
            "profile_dir_name": "project-legacy",
            "display_mode": "headless",
            "status": "idle",
            "created_at": 1,
            "updated_at": 1
        }))
        .unwrap();
        assert_eq!(legacy_space.profile_scope, None);
        assert_eq!(legacy_space.user_agent_mode, None);
        let legacy_json = serde_json::to_value(&legacy_space).unwrap();
        assert!(legacy_json.get("profile_scope").is_none());
        assert!(legacy_json.get("user_agent_mode").is_none());

        let identity = BrowserIdentityRequest {
            user_agent_mode: BrowserUserAgentMode::Clean,
            profile_scope: Some(BrowserProfileScope::PerThread),
        };
        assert_eq!(
            serde_json::from_value::<BrowserIdentityRequest>(
                serde_json::to_value(&identity).unwrap()
            )
            .unwrap(),
            identity
        );

        let cookie: BrowserCookieInput = serde_json::from_value(json!({
            "name": "SID",
            "value": "value",
            "domain": ".example.com"
        }))
        .unwrap();
        assert_eq!(cookie.secure, None);
        assert_eq!(cookie.http_only, None);
        assert_eq!(cookie.path, None);

        let summary = BrowserPasswordSummary {
            entry_id: "entry-1".to_owned(),
            origin: "https://example.com".to_owned(),
            username: "alice".to_owned(),
            note: None,
            updated_at: 2,
        };
        let summary_json = serde_json::to_value(&summary).unwrap();
        assert!(summary_json.get("password").is_none());
        assert!(summary_json.get("note").is_none());

        let extension = BrowserExtensionEntry {
            extension_id: "ext-1".to_owned(),
            name: "Demo".to_owned(),
            version: "1.0.0".to_owned(),
            path: "/tmp/demo".to_owned(),
            enabled: true,
        };
        assert_eq!(
            serde_json::from_value::<BrowserExtensionEntry>(
                serde_json::to_value(&extension).unwrap()
            )
            .unwrap(),
            extension
        );
    }

    #[test]
    fn browser_handoff_dtos_are_additive_and_round_trip() {
        assert_eq!(
            serde_json::from_value::<BrowserHandoffStatus>(json!("waiting")).unwrap(),
            BrowserHandoffStatus::Waiting
        );
        assert_eq!(
            serde_json::from_value::<BrowserHandoffStatus>(json!("human_processing")).unwrap(),
            BrowserHandoffStatus::HumanProcessing
        );
        assert_eq!(
            serde_json::from_value::<BrowserHandoffStatus>(json!("completed")).unwrap(),
            BrowserHandoffStatus::Completed
        );
        assert_eq!(
            serde_json::from_value::<BrowserHandoffStatus>(json!("cancelled")).unwrap(),
            BrowserHandoffStatus::Cancelled
        );
        assert_eq!(
            serde_json::from_value::<BrowserHandoffStatus>(json!("expired")).unwrap(),
            BrowserHandoffStatus::Expired
        );
        assert_eq!(
            serde_json::from_value::<BrowserHandoffStatus>(json!("future_status")).unwrap(),
            BrowserHandoffStatus::Unknown
        );

        let legacy_session: BrowserSession = serde_json::from_value(json!({
            "session_id": "s-legacy",
            "space_id": "sp-1",
            "url": "https://example.com",
            "title": "Example",
            "status": "active"
        }))
        .unwrap();
        assert_eq!(legacy_session.handoff, None);
        assert!(
            serde_json::to_value(&legacy_session)
                .unwrap()
                .get("handoff")
                .is_none()
        );

        let handoff = BrowserHandoff {
            handoff_id: "h-1".to_owned(),
            session_id: "s-1".to_owned(),
            thread_id: Some("t-1".to_owned()),
            turn_id: Some("turn-1".to_owned()),
            reason: "finish 2FA".to_owned(),
            next_step: Some("continue checkout".to_owned()),
            status: BrowserHandoffStatus::HumanProcessing,
            requested_by: "agent-1".to_owned(),
            created_at: 1_000,
            updated_at: 2_000,
            expires_at: 901_000,
            completed_at: None,
            completed_by: None,
        };
        let encoded = serde_json::to_value(&handoff).unwrap();
        assert_eq!(encoded["status"], json!("human_processing"));
        assert!(
            encoded.get("completed_at").is_none(),
            "unset terminal fields stay omitted"
        );
        assert_eq!(
            serde_json::from_value::<BrowserHandoff>(encoded).unwrap(),
            handoff
        );
        let minimal_handoff: BrowserHandoff = serde_json::from_value(json!({
            "handoff_id": "h-legacy",
            "session_id": "s-1",
            "reason": "help",
            "status": "waiting",
            "requested_by": "agent",
            "created_at": 1,
            "updated_at": 1,
            "expires_at": 2
        }))
        .unwrap();
        assert_eq!(minimal_handoff.next_step, None);
        assert_eq!(minimal_handoff.completed_at, None);
        assert_eq!(minimal_handoff.completed_by, None);

        let legacy_lease: BrowserLeaseResponse = serde_json::from_value(json!({
            "session_id": "s-1",
            "lease": null
        }))
        .unwrap();
        assert!(!legacy_lease.queued);
        assert_eq!(legacy_lease.queue_position, None);
        let legacy_lease_json = serde_json::to_value(&legacy_lease).unwrap();
        assert_eq!(legacy_lease_json["queued"], json!(false));
        assert!(legacy_lease_json.get("queue_position").is_none());
        let queued_lease = BrowserLeaseResponse {
            session_id: "s-1".to_owned(),
            lease: None,
            queued: true,
            queue_position: Some(2),
        };
        assert_eq!(
            serde_json::from_value::<BrowserLeaseResponse>(
                serde_json::to_value(&queued_lease).unwrap()
            )
            .unwrap(),
            queued_lease
        );

        let complete: BrowserHandoffCompleteRequest = serde_json::from_value(json!({})).unwrap();
        assert_eq!(complete.by, None);
        let complete = BrowserHandoffCompleteRequest {
            by: Some("human:test".to_owned()),
        };
        assert_eq!(
            serde_json::from_value::<BrowserHandoffCompleteRequest>(
                serde_json::to_value(&complete).unwrap()
            )
            .unwrap(),
            complete
        );
        let cancel: BrowserHandoffCancelRequest = serde_json::from_value(json!({})).unwrap();
        assert_eq!(cancel.by, None);
        let extend: BrowserHandoffExtendRequest = serde_json::from_value(json!({})).unwrap();
        assert_eq!(extend.extend_ms, None);
        let extend = BrowserHandoffExtendRequest {
            extend_ms: Some(60_000),
        };
        assert_eq!(
            serde_json::from_value::<BrowserHandoffExtendRequest>(
                serde_json::to_value(&extend).unwrap()
            )
            .unwrap(),
            extend
        );

        let response = BrowserHandoffResponse {
            session: BrowserSession {
                session_id: "s-1".to_owned(),
                handoff: Some(handoff),
                ..Default::default()
            },
            handoff: Some(BrowserHandoff::default()),
            lease: None,
        };
        assert_eq!(
            serde_json::from_value::<BrowserHandoffResponse>(
                serde_json::to_value(&response).unwrap()
            )
            .unwrap(),
            response
        );
    }
}
