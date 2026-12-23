//! Deterministic `ts-rs` binding exporter for `packages/protocol-ts`.
//!
//! Running without arguments regenerates the five declaration modules and the barrel file.
//! `--check` regenerates everything in memory and exits non-zero when any on-disk file drifts.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use ts_rs::{Config, TS};

use braid_protocol::browser::{
    AllowLocalServerRequest, BrowserActRequest, BrowserActResponse, BrowserAction,
    BrowserActionEffects, BrowserActionKind, BrowserActionPermission, BrowserActionResult,
    BrowserAppearanceMode, BrowserAppearanceRequest, BrowserApproval, BrowserApprovalActionKind,
    BrowserApprovalRespondRequest, BrowserApprovalResponse, BrowserApprovalStatus,
    BrowserApprovalsResponse, BrowserAuditResponse, BrowserAuthNotice, BrowserAuthNoticeKind,
    BrowserCapabilities, BrowserCapabilitiesResponse, BrowserClearCookiesRequest,
    BrowserConsoleEntry, BrowserConsoleLevel, BrowserCookieImportRequest,
    BrowserCookieImportResponse, BrowserCookieInput, BrowserDisplayMode, BrowserDownload,
    BrowserDownloadProgress, BrowserDownloadResponse, BrowserDownloadStatus,
    BrowserDownloadsResponse, BrowserErrorCode, BrowserExtensionEntry, BrowserExtensionsResponse,
    BrowserFindRequest, BrowserFindResponse, BrowserGrabHoverRequest, BrowserGrabHoverResponse,
    BrowserGrabPayload, BrowserGrabRect, BrowserGrabRequest, BrowserGrabResponse,
    BrowserHistoryResponse, BrowserHostFacts, BrowserIdentityRequest, BrowserInputEvent,
    BrowserLeaseResponse, BrowserLocalServerEntry, BrowserLocalServersResponse,
    BrowserMemorySaverConfig, BrowserMuteRequest, BrowserNavigateResponse, BrowserNavigationError,
    BrowserNavigationErrorKind, BrowserNetworkEntry, BrowserNetworkResponse, BrowserPagePrompt,
    BrowserPasswordSummary, BrowserPasswordsResponse, BrowserPolicy, BrowserPrepareRuntimeRequest,
    BrowserProfileScope, BrowserPromptKind, BrowserPromptRespondRequest, BrowserPromptsResponse,
    BrowserReleaseControlRequest, BrowserRuntimeInstallStatus, BrowserRuntimeStatus,
    BrowserRuntimeStatusResponse, BrowserScreenshotRequest, BrowserScreenshotResponse,
    BrowserSession, BrowserSessionResponse, BrowserSessionStatus, BrowserSessionsResponse,
    BrowserSnapshot, BrowserSnapshotDiff, BrowserSnapshotFormat, BrowserSnapshotNode,
    BrowserSnapshotRequest, BrowserSnapshotResponse, BrowserSpace, BrowserSpaceResponse,
    BrowserSpaceStatus, BrowserSpacesResponse, BrowserSubagentAction,
    BrowserSubagentDetailResponse, BrowserSubagentHostFacts, BrowserSubagentMessageRequest,
    BrowserSubagentRun, BrowserSubagentRunResponse, BrowserSubagentRunsResponse,
    BrowserSubagentStatus, BrowserSubagentStep, BrowserTakeoverRequest, BrowserUploadStageRequest,
    BrowserUploadStagedFile, BrowserUploadSubmitRequest, BrowserUploadSubmitResponse,
    BrowserUploadsResponse, BrowserUserAgentMode, BrowserViewportRequest, BrowserVisitEntry,
    BrowserVisitsResponse, BrowserWaitRequest, BrowserWaitResponse, BrowserZoomRequest,
    BrowserZoomResponse, ClearBrowserVisitsRequest, ClientToHost, ControlLease,
    CreateBrowserSpaceRequest, HostToClient, LeaseOwnerKind, LeaseStatus,
    LoadBrowserExtensionRequest, NavigateBrowserRequest, OpenBrowserSessionRequest, PolicyDecision,
    ReloadBrowserRequest, RestoreBrowserVisitsRequest, RevealBrowserPasswordResponse,
    SaveBrowserPasswordRequest, StartBrowserSubagentRequest, ToggleBrowserExtensionRequest,
    TrustLocalCertificateRequest, UpdateBrowserPolicyRequest, UrlPolicyRule,
};
use braid_protocol::collab::{
    CollabIsolationMode, CollabItemKind, CollabPermissionPolicy, CollabPolicy, CollabRoleProfile,
    CollabRoleScopeKind, CollabRoleUpsertInput, CollabRunItem, CollabRunStatus, CollabRunSummary,
    CollabTaskPacket, CollabTriggerSource, CollabVerdict, CollabWorktreeMergeState,
};
use braid_protocol::domain::{
    ActionApproval, ActionApprovalOutcome, ActionApprovalRespondResult, ActionApprovalStatus,
    Activity, ActivityKind, Approval, ApprovalDecision, ApprovalKind, ApprovalOutcome,
    ApprovalRequest, ApprovalStatus, BackgroundTaskClass, BackgroundTaskKind, BackgroundTaskSource,
    BackgroundTaskStatus, BackgroundTaskSummary, BackgroundTaskWakePolicy, CheckpointKind,
    CheckpointRecord, CheckpointRestoreResult, CheckpointUndoResult, ContextCompactionPayload,
    DeliveryIntent, DispatchMode, InteractionMode, MergeConflict, PermissionMode, Project,
    PromoteDispatchOutcome, PromoteToSteerResult, QueueReorderResult, QuickActionCommand,
    QuickActionRunResult, QuickActionSummary, QuickActionTrustStatus, RestoreMode, ReviewNote,
    ReviewNoteSide, ReviewNoteStatus, ServerEvent, SubagentCapabilities, SubagentItem,
    SubagentItemKind, SubagentRun, SubagentStatus, SubagentSummary, Thread, ThreadStatus,
    ToolCallCategory, ToolCallMetadata, ToolCallProgress, ToolCallStatus, ToolCompactionMetadata,
    ToolFileChange, ToolSearchMetadata, ToolSkillMetadata, ToolTodoItem, ToolTodoStatus,
    ToolWebMetadata, ToolWebResult, TrustWarning, Turn, TurnItem, TurnItemKind, TurnOrigin,
    TurnStatus, TurnUsage, TurnWaitKind, TurnWaitSummary, UserMessage, Workspace,
    WorkspaceCleanResult, WorkspaceFinishResult, WorkspaceKind, WorkspaceMergeResult,
    WorkspaceMode, WorkspaceReopenResult, WorkspaceSetupGate, WorkspaceStatus,
    WorktreeBootstrapSkipped, WorktreeRisk, WorktreeSetupAction, WorktreeSetupPayload,
    WorktreeSetupStartup, WorktreeSetupStatus,
};
use braid_protocol::error::ErrorCode;
use braid_protocol::host::{
    HostCapabilities, HostDescriptor, HostKind, ModelDescriptor, ProviderCapabilities,
    ProviderHealth, ProviderHealthStatus, ProviderSummary,
};
use braid_protocol::http::{
    AgentExtensionEntry, AgentExtensionKind, AgentExtensionList, AgentExtensionSource,
    ArchivedSessionCleanupItem, ArchivedSessionCleanupResponse, ArchivedSessionCleanupRules,
    AttachmentInfo, AttachmentsResponse, AuthTokenInfo, AuthTokensResponse, BraidSkillTarget,
    CheckpointsResponse, CliControlStatus, CommitMessageRequest, CommitMessageResponse,
    CreateProjectRequest, CreateRemoteHostRequest, DiagnosticsBundle, DiagnosticsRuntimeSummary,
    DiffFilePatch, DiffFileSummary, ErrorBody, FileSearchEntry, FileSearchResponse,
    ForgeAnalysisRunner, FsListEntry, FsListEntryKind, FsListResponse, HealthResponse,
    InitProjectRequest, IssueSummary, LogoutResponse, MergePullRequestResponse, NetworkProxyStatus,
    OpenPreviewRequest, OpenPreviewResponse, PaginatedDiffResponse, PairRequest, PairResponse,
    PrereviewRequest, PrereviewResponse, PrereviewResult, ProjectBranch, ProjectBranchesResponse,
    ProjectDefaultsResponse, ProjectIssues, ProjectPullRequests, ProjectRepositoryResponse,
    ProjectsResponse, ProviderQuotaGroup, ProviderQuotaRefreshRequest, ProviderQuotaSnapshot,
    ProviderQuotaStatus, ProviderQuotaWindow, ProviderQuotasResponse, PtyClientMessage,
    PtyCreateRequest, PtyServerMessage, PtySessionInfo, PtySessionStatus, PtySessionsResponse,
    PullRequestRecord, PullRequestState, PullRequestSummary, PullRequestsResponse, PushCommit,
    PushPreviewResponse, QuickActionsResponse, RemoteHostCredentialsResponse, RemoteHostSummary,
    RemoteHostsResponse, ResearchRequest, ResearchResponse, ResearchResult, ReviewNotesResponse,
    RunningBackgroundTasksResponse, TextGenerationSource, ThreadMatchKind, ThreadSearchResponse,
    ThreadSearchResult, ThreadsResponse, TurnsResponse, UpdateArchivedSessionCleanupRulesRequest,
    UpdateCliControlRequest, UpdateNetworkProxyRequest, UpdateProjectRequest,
    UpdateRemoteHostRequest, UpdateWorktreeCleanupRulesRequest, UpdateWorktreeConfigRequest,
    UsageBucket, UsageCost, UsageGroup, UsageSummary, WorkspacesResponse, WorktreeCleanupRules,
    WorktreeConfigResponse, WorktreeResource, WorktreeResourcesResponse,
};
use braid_protocol::rpc::{
    AgentSessionCandidate, AgentSessionPreviewMessage, AgentSessionProjectCandidate,
    AgentSessionsHistoryAdoptParams, AgentSessionsHistoryAdoptResult,
    AgentSessionsHistoryScanResult, AgentSessionsImportParams, AgentSessionsImportResult,
    AgentSessionsScanResult, CollabPolicyUpdateParams, CollabRoleDeleteParams,
    CollabRoleListParams, CollabRoleListResult, CollabRolePreviewPromptParams,
    CollabRolePreviewPromptResult, CollabRoleResetParams, CollabRoleResetResult,
    CollabRoleUpsertParams, CollabRoleUpsertResult, CollabRunCancelParams, CollabRunFollowupParams,
    CollabRunHandoffParams, CollabRunHistoryParams, CollabRunHistoryResult, CollabRunRetryParams,
    CollabRunSpawnParams, CollabRunSpawnResult, CollabRunSpawnTarget, CollabRunSteerParams,
    CollabWorktreeDiscardParams, CollabWorktreeMergeParams, CollabWorktreeMergeResult, Command,
    CommandEnvelope, CommandResponse, CommandStatus, EventEnvelope, GlobalSubscribeResult,
    HelloParams, HelloResult, MessageSubmitParams, PongResult, ProviderRefreshResult,
    ProviderUpdateCheck, ProviderUpdateCheckResult, ProviderUpdateStart, ProviderUpdateStartParams,
    ProviderUpdateStatusParams, RpcErrorObject, RpcErrorResponse, RpcId, RpcRequest, RpcSuccess,
    SubagentHistoryResult, ThreadCreateParams, ThreadSubscribeParams, ThreadSubscribeResult,
    TurnHotSnapshot, UpdateAvailability, UpdateJob, UpdateJobStatus,
};

/// Header written at the top of every generated file.
const HEADER: &str = "// This file was generated by ts-rs. Do not edit manually.\n";

/// Header emitted by `ts-rs::TS::export_to_string`, stripped before merging chunks.
const TS_RS_NOTE: &str = "// This file was generated by [ts-rs](https://github.com/Aleph-Alpha/ts-rs). Do not edit this file manually.\n";

fn main() {
    let check = std::env::args().skip(1).any(|arg| arg == "--check");

    let cfg = Config::new().with_large_int("number");
    let output_dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join("packages/protocol-ts/src");

    let files = vec![
        ("browser.d.ts", browser_module(&cfg)),
        ("host.d.ts", host_module(&cfg)),
        ("domain.d.ts", domain_module(&cfg)),
        ("rpc.d.ts", rpc_module(&cfg)),
        ("http.d.ts", http_module(&cfg)),
        ("error.d.ts", error_module(&cfg)),
        ("index.ts", index_module()),
    ];

    if check {
        let mut drift = Vec::new();
        for (name, contents) in &files {
            let path = output_dir.join(name);
            match fs::read_to_string(&path) {
                Ok(existing) if existing == *contents => {}
                Ok(_) => drift.push(format!("drift: {}", path.display())),
                Err(_) => drift.push(format!("missing: {}", path.display())),
            }
        }
        if drift.is_empty() {
            println!(
                "protocol-ts: {} generated files match the Rust definitions",
                files.len()
            );
        } else {
            eprintln!(
                "protocol-ts: generated bindings are out of date; run `cargo run -p braid-protocol --bin export-ts`"
            );
            for entry in drift {
                eprintln!("  {entry}");
            }
            std::process::exit(1);
        }
    } else {
        for (name, contents) in &files {
            write_atomic(&output_dir.join(name), contents);
        }
        println!("protocol-ts: wrote {} generated files", files.len());
    }
}

fn browser_module(cfg: &Config) -> String {
    let mut out = render_module(&[
        chunk::<AllowLocalServerRequest>(cfg),
        chunk::<BrowserActRequest>(cfg),
        chunk::<BrowserActResponse>(cfg),
        chunk::<BrowserAction>(cfg),
        chunk::<BrowserActionEffects>(cfg),
        chunk::<BrowserActionKind>(cfg),
        chunk::<BrowserActionPermission>(cfg),
        chunk::<BrowserActionResult>(cfg),
        chunk::<BrowserAppearanceMode>(cfg),
        chunk::<BrowserAppearanceRequest>(cfg),
        chunk::<BrowserApproval>(cfg),
        chunk::<BrowserApprovalActionKind>(cfg),
        chunk::<BrowserApprovalRespondRequest>(cfg),
        chunk::<BrowserApprovalResponse>(cfg),
        chunk::<BrowserApprovalStatus>(cfg),
        chunk::<BrowserApprovalsResponse>(cfg),
        chunk::<BrowserAuditResponse>(cfg),
        chunk::<BrowserAuthNotice>(cfg),
        chunk::<BrowserAuthNoticeKind>(cfg),
        chunk::<BrowserCapabilities>(cfg),
        chunk::<BrowserCapabilitiesResponse>(cfg),
        chunk::<BrowserClearCookiesRequest>(cfg),
        chunk::<BrowserConsoleEntry>(cfg),
        chunk::<BrowserConsoleLevel>(cfg),
        chunk::<BrowserCookieImportRequest>(cfg),
        chunk::<BrowserCookieImportResponse>(cfg),
        chunk::<BrowserCookieInput>(cfg),
        chunk::<BrowserDisplayMode>(cfg),
        chunk::<BrowserDownload>(cfg),
        chunk::<BrowserDownloadProgress>(cfg),
        chunk::<BrowserDownloadResponse>(cfg),
        chunk::<BrowserDownloadStatus>(cfg),
        chunk::<BrowserDownloadsResponse>(cfg),
        chunk::<BrowserErrorCode>(cfg),
        chunk::<BrowserExtensionEntry>(cfg),
        chunk::<BrowserExtensionsResponse>(cfg),
        chunk::<BrowserFindRequest>(cfg),
        chunk::<BrowserFindResponse>(cfg),
        chunk::<BrowserGrabHoverRequest>(cfg),
        chunk::<BrowserGrabHoverResponse>(cfg),
        chunk::<BrowserGrabPayload>(cfg),
        chunk::<BrowserGrabRect>(cfg),
        chunk::<BrowserGrabRequest>(cfg),
        chunk::<BrowserGrabResponse>(cfg),
        chunk::<BrowserHistoryResponse>(cfg),
        chunk::<BrowserHostFacts>(cfg),
        chunk::<BrowserIdentityRequest>(cfg),
        chunk::<BrowserInputEvent>(cfg),
        chunk::<BrowserLeaseResponse>(cfg),
        chunk::<BrowserLocalServerEntry>(cfg),
        chunk::<BrowserLocalServersResponse>(cfg),
        chunk::<BrowserMemorySaverConfig>(cfg),
        chunk::<BrowserMuteRequest>(cfg),
        chunk::<BrowserNavigateResponse>(cfg),
        chunk::<BrowserNavigationError>(cfg),
        chunk::<BrowserNavigationErrorKind>(cfg),
        chunk::<BrowserNetworkEntry>(cfg),
        chunk::<BrowserNetworkResponse>(cfg),
        chunk::<BrowserPagePrompt>(cfg),
        chunk::<BrowserPasswordSummary>(cfg),
        chunk::<BrowserPasswordsResponse>(cfg),
        chunk::<BrowserPolicy>(cfg),
        chunk::<BrowserPrepareRuntimeRequest>(cfg),
        chunk::<BrowserProfileScope>(cfg),
        chunk::<BrowserPromptKind>(cfg),
        chunk::<BrowserPromptRespondRequest>(cfg),
        chunk::<BrowserPromptsResponse>(cfg),
        chunk::<BrowserReleaseControlRequest>(cfg),
        chunk::<BrowserRuntimeInstallStatus>(cfg),
        chunk::<BrowserRuntimeStatus>(cfg),
        chunk::<BrowserRuntimeStatusResponse>(cfg),
        chunk::<BrowserScreenshotRequest>(cfg),
        chunk::<BrowserScreenshotResponse>(cfg),
        chunk::<BrowserSession>(cfg),
        chunk::<BrowserSessionResponse>(cfg),
        chunk::<BrowserSessionStatus>(cfg),
        chunk::<BrowserSessionsResponse>(cfg),
        chunk::<BrowserSnapshot>(cfg),
        chunk::<BrowserSnapshotDiff>(cfg),
        chunk::<BrowserSnapshotFormat>(cfg),
        chunk::<BrowserSnapshotNode>(cfg),
        chunk::<BrowserSnapshotRequest>(cfg),
        chunk::<BrowserSnapshotResponse>(cfg),
        chunk::<BrowserSpace>(cfg),
        chunk::<BrowserSpaceResponse>(cfg),
        chunk::<BrowserSpaceStatus>(cfg),
        chunk::<BrowserSpacesResponse>(cfg),
        chunk::<BrowserSubagentAction>(cfg),
        chunk::<BrowserSubagentDetailResponse>(cfg),
        chunk::<BrowserSubagentHostFacts>(cfg),
        chunk::<BrowserSubagentMessageRequest>(cfg),
        chunk::<BrowserSubagentRun>(cfg),
        chunk::<BrowserSubagentRunResponse>(cfg),
        chunk::<BrowserSubagentRunsResponse>(cfg),
        chunk::<BrowserSubagentStatus>(cfg),
        chunk::<BrowserSubagentStep>(cfg),
        chunk::<BrowserTakeoverRequest>(cfg),
        chunk::<BrowserUploadStageRequest>(cfg),
        chunk::<BrowserUploadStagedFile>(cfg),
        chunk::<BrowserUploadSubmitRequest>(cfg),
        chunk::<BrowserUploadSubmitResponse>(cfg),
        chunk::<BrowserUploadsResponse>(cfg),
        chunk::<BrowserUserAgentMode>(cfg),
        chunk::<BrowserViewportRequest>(cfg),
        chunk::<BrowserVisitEntry>(cfg),
        chunk::<BrowserVisitsResponse>(cfg),
        chunk::<BrowserWaitRequest>(cfg),
        chunk::<BrowserWaitResponse>(cfg),
        chunk::<BrowserZoomRequest>(cfg),
        chunk::<BrowserZoomResponse>(cfg),
        chunk::<ClearBrowserVisitsRequest>(cfg),
        chunk::<ClientToHost>(cfg),
        chunk::<ControlLease>(cfg),
        chunk::<CreateBrowserSpaceRequest>(cfg),
        chunk::<HostToClient>(cfg),
        chunk::<LeaseOwnerKind>(cfg),
        chunk::<LeaseStatus>(cfg),
        chunk::<LoadBrowserExtensionRequest>(cfg),
        chunk::<NavigateBrowserRequest>(cfg),
        chunk::<OpenBrowserSessionRequest>(cfg),
        chunk::<PolicyDecision>(cfg),
        chunk::<ReloadBrowserRequest>(cfg),
        chunk::<RestoreBrowserVisitsRequest>(cfg),
        chunk::<RevealBrowserPasswordResponse>(cfg),
        chunk::<SaveBrowserPasswordRequest>(cfg),
        chunk::<StartBrowserSubagentRequest>(cfg),
        chunk::<ToggleBrowserExtensionRequest>(cfg),
        chunk::<TrustLocalCertificateRequest>(cfg),
        chunk::<UpdateBrowserPolicyRequest>(cfg),
        chunk::<UrlPolicyRule>(cfg),
    ]);
    out.push_str(
        "\n/** Canonical alias for browser control frames sent from a client to the host. */\n\
         export type BrowserWsClientMessage = ClientToHost;\n\
         /** Canonical alias for browser control frames pushed from the host to a client. */\n\
         export type BrowserWsServerMessage = HostToClient;\n\
         /** Alias for the browser subagent start request. */\n\
         export type BrowserSubagentStartRequest = StartBrowserSubagentRequest;\n",
    );
    out
}

fn host_module(cfg: &Config) -> String {
    render_module(&[
        chunk::<HostCapabilities>(cfg),
        chunk::<HostDescriptor>(cfg),
        chunk::<HostKind>(cfg),
        chunk::<ModelDescriptor>(cfg),
        chunk::<ProviderCapabilities>(cfg),
        chunk::<ProviderHealth>(cfg),
        chunk::<ProviderHealthStatus>(cfg),
        chunk::<ProviderSummary>(cfg),
    ])
}

fn domain_module(cfg: &Config) -> String {
    render_module(&[
        chunk::<ActionApproval>(cfg),
        chunk::<ActionApprovalOutcome>(cfg),
        chunk::<ActionApprovalRespondResult>(cfg),
        chunk::<ActionApprovalStatus>(cfg),
        chunk::<Activity>(cfg),
        chunk::<ActivityKind>(cfg),
        chunk::<BackgroundTaskClass>(cfg),
        chunk::<BackgroundTaskKind>(cfg),
        chunk::<BackgroundTaskSource>(cfg),
        chunk::<BackgroundTaskStatus>(cfg),
        chunk::<BackgroundTaskSummary>(cfg),
        chunk::<BackgroundTaskWakePolicy>(cfg),
        chunk::<ContextCompactionPayload>(cfg),
        chunk::<Approval>(cfg),
        chunk::<ApprovalDecision>(cfg),
        chunk::<ApprovalKind>(cfg),
        chunk::<ApprovalOutcome>(cfg),
        chunk::<ApprovalRequest>(cfg),
        chunk::<ApprovalStatus>(cfg),
        chunk::<CheckpointKind>(cfg),
        chunk::<CheckpointRecord>(cfg),
        chunk::<CheckpointRestoreResult>(cfg),
        chunk::<CheckpointUndoResult>(cfg),
        chunk::<CollabItemKind>(cfg),
        chunk::<CollabIsolationMode>(cfg),
        chunk::<CollabPermissionPolicy>(cfg),
        chunk::<CollabPolicy>(cfg),
        chunk::<CollabRoleProfile>(cfg),
        chunk::<CollabRoleScopeKind>(cfg),
        chunk::<CollabRoleUpsertInput>(cfg),
        chunk::<CollabRunItem>(cfg),
        chunk::<CollabRunStatus>(cfg),
        chunk::<CollabRunSummary>(cfg),
        chunk::<CollabTaskPacket>(cfg),
        chunk::<CollabTriggerSource>(cfg),
        chunk::<CollabVerdict>(cfg),
        chunk::<CollabWorktreeMergeState>(cfg),
        chunk::<DeliveryIntent>(cfg),
        chunk::<DispatchMode>(cfg),
        chunk::<InteractionMode>(cfg),
        chunk::<MergeConflict>(cfg),
        chunk::<PermissionMode>(cfg),
        chunk::<Project>(cfg),
        chunk::<PromoteDispatchOutcome>(cfg),
        chunk::<PromoteToSteerResult>(cfg),
        chunk::<QuickActionCommand>(cfg),
        chunk::<QuickActionRunResult>(cfg),
        chunk::<QuickActionSummary>(cfg),
        chunk::<QuickActionTrustStatus>(cfg),
        chunk::<QueueReorderResult>(cfg),
        chunk::<RestoreMode>(cfg),
        chunk::<ReviewNote>(cfg),
        chunk::<ReviewNoteSide>(cfg),
        chunk::<ReviewNoteStatus>(cfg),
        chunk::<ServerEvent>(cfg),
        chunk::<SubagentCapabilities>(cfg),
        chunk::<SubagentItem>(cfg),
        chunk::<SubagentItemKind>(cfg),
        chunk::<SubagentRun>(cfg),
        chunk::<SubagentStatus>(cfg),
        chunk::<SubagentSummary>(cfg),
        chunk::<Thread>(cfg),
        chunk::<ThreadStatus>(cfg),
        chunk::<ToolCallCategory>(cfg),
        chunk::<ToolCallMetadata>(cfg),
        chunk::<ToolCallProgress>(cfg),
        chunk::<ToolCallStatus>(cfg),
        chunk::<ToolCompactionMetadata>(cfg),
        chunk::<ToolFileChange>(cfg),
        chunk::<ToolSearchMetadata>(cfg),
        chunk::<ToolSkillMetadata>(cfg),
        chunk::<ToolTodoItem>(cfg),
        chunk::<ToolTodoStatus>(cfg),
        chunk::<ToolWebMetadata>(cfg),
        chunk::<ToolWebResult>(cfg),
        chunk::<TrustWarning>(cfg),
        chunk::<Turn>(cfg),
        chunk::<TurnItem>(cfg),
        chunk::<TurnItemKind>(cfg),
        chunk::<TurnOrigin>(cfg),
        chunk::<TurnStatus>(cfg),
        chunk::<TurnUsage>(cfg),
        chunk::<TurnWaitKind>(cfg),
        chunk::<TurnWaitSummary>(cfg),
        chunk::<UserMessage>(cfg),
        chunk::<Workspace>(cfg),
        chunk::<WorkspaceCleanResult>(cfg),
        chunk::<WorkspaceFinishResult>(cfg),
        chunk::<WorkspaceKind>(cfg),
        chunk::<WorkspaceMergeResult>(cfg),
        chunk::<WorkspaceMode>(cfg),
        chunk::<WorkspaceReopenResult>(cfg),
        chunk::<WorkspaceSetupGate>(cfg),
        chunk::<WorkspaceStatus>(cfg),
        chunk::<WorktreeBootstrapSkipped>(cfg),
        chunk::<WorktreeRisk>(cfg),
        chunk::<WorktreeSetupAction>(cfg),
        chunk::<WorktreeSetupPayload>(cfg),
        chunk::<WorktreeSetupStartup>(cfg),
        chunk::<WorktreeSetupStatus>(cfg),
    ])
}

fn rpc_module(cfg: &Config) -> String {
    render_module(&[
        chunk::<AgentSessionCandidate>(cfg),
        chunk::<AgentSessionPreviewMessage>(cfg),
        chunk::<AgentSessionProjectCandidate>(cfg),
        chunk::<AgentSessionsHistoryAdoptParams>(cfg),
        chunk::<AgentSessionsHistoryAdoptResult>(cfg),
        chunk::<AgentSessionsHistoryScanResult>(cfg),
        chunk::<AgentSessionsImportParams>(cfg),
        chunk::<AgentSessionsImportResult>(cfg),
        chunk::<AgentSessionsScanResult>(cfg),
        chunk::<CollabPolicyUpdateParams>(cfg),
        chunk::<CollabRoleDeleteParams>(cfg),
        chunk::<CollabRoleListParams>(cfg),
        chunk::<CollabRoleListResult>(cfg),
        chunk::<CollabRolePreviewPromptParams>(cfg),
        chunk::<CollabRolePreviewPromptResult>(cfg),
        chunk::<CollabRoleResetParams>(cfg),
        chunk::<CollabRoleResetResult>(cfg),
        chunk::<CollabRoleUpsertParams>(cfg),
        chunk::<CollabRoleUpsertResult>(cfg),
        chunk::<CollabRunCancelParams>(cfg),
        chunk::<CollabRunFollowupParams>(cfg),
        chunk::<CollabRunHandoffParams>(cfg),
        chunk::<CollabRunHistoryParams>(cfg),
        chunk::<CollabRunHistoryResult>(cfg),
        chunk::<CollabRunRetryParams>(cfg),
        chunk::<CollabRunSpawnParams>(cfg),
        chunk::<CollabRunSpawnResult>(cfg),
        chunk::<CollabRunSpawnTarget>(cfg),
        chunk::<CollabRunSteerParams>(cfg),
        chunk::<CollabWorktreeDiscardParams>(cfg),
        chunk::<CollabWorktreeMergeParams>(cfg),
        chunk::<CollabWorktreeMergeResult>(cfg),
        chunk::<Command>(cfg),
        chunk::<CommandEnvelope>(cfg),
        chunk::<CommandResponse>(cfg),
        chunk::<CommandStatus>(cfg),
        chunk::<EventEnvelope>(cfg),
        chunk::<GlobalSubscribeResult>(cfg),
        chunk::<HelloParams>(cfg),
        chunk::<HelloResult>(cfg),
        chunk::<MessageSubmitParams>(cfg),
        chunk::<PongResult>(cfg),
        chunk::<ProviderRefreshResult>(cfg),
        chunk::<ProviderUpdateCheck>(cfg),
        chunk::<ProviderUpdateCheckResult>(cfg),
        chunk::<ProviderUpdateStart>(cfg),
        chunk::<ProviderUpdateStartParams>(cfg),
        chunk::<ProviderUpdateStatusParams>(cfg),
        chunk::<RpcErrorObject>(cfg),
        chunk::<RpcErrorResponse>(cfg),
        chunk::<RpcId>(cfg),
        chunk::<RpcRequest>(cfg),
        chunk::<RpcSuccess>(cfg),
        chunk::<SubagentHistoryResult>(cfg),
        chunk::<ThreadCreateParams>(cfg),
        chunk::<ThreadSubscribeParams>(cfg),
        chunk::<ThreadSubscribeResult>(cfg),
        chunk::<TurnHotSnapshot>(cfg),
        chunk::<UpdateAvailability>(cfg),
        chunk::<UpdateJob>(cfg),
        chunk::<UpdateJobStatus>(cfg),
    ])
}

fn http_module(cfg: &Config) -> String {
    render_module(&[
        chunk::<AttachmentInfo>(cfg),
        chunk::<AttachmentsResponse>(cfg),
        chunk::<AgentExtensionEntry>(cfg),
        chunk::<AgentExtensionKind>(cfg),
        chunk::<AgentExtensionList>(cfg),
        chunk::<AgentExtensionSource>(cfg),
        chunk::<AuthTokenInfo>(cfg),
        chunk::<AuthTokensResponse>(cfg),
        chunk::<BraidSkillTarget>(cfg),
        chunk::<CheckpointsResponse>(cfg),
        chunk::<CliControlStatus>(cfg),
        chunk::<CommitMessageRequest>(cfg),
        chunk::<CommitMessageResponse>(cfg),
        chunk::<CreateProjectRequest>(cfg),
        chunk::<CreateRemoteHostRequest>(cfg),
        chunk::<DiagnosticsBundle>(cfg),
        chunk::<DiagnosticsRuntimeSummary>(cfg),
        chunk::<DiffFilePatch>(cfg),
        chunk::<DiffFileSummary>(cfg),
        chunk::<ErrorBody>(cfg),
        chunk::<FsListEntry>(cfg),
        chunk::<FsListEntryKind>(cfg),
        chunk::<FsListResponse>(cfg),
        chunk::<FileSearchEntry>(cfg),
        chunk::<FileSearchResponse>(cfg),
        chunk::<ForgeAnalysisRunner>(cfg),
        chunk::<HealthResponse>(cfg),
        chunk::<InitProjectRequest>(cfg),
        chunk::<IssueSummary>(cfg),
        chunk::<LogoutResponse>(cfg),
        chunk::<MergePullRequestResponse>(cfg),
        chunk::<NetworkProxyStatus>(cfg),
        chunk::<OpenPreviewRequest>(cfg),
        chunk::<OpenPreviewResponse>(cfg),
        chunk::<PaginatedDiffResponse>(cfg),
        chunk::<PairRequest>(cfg),
        chunk::<PairResponse>(cfg),
        chunk::<PrereviewRequest>(cfg),
        chunk::<PrereviewResult>(cfg),
        chunk::<PrereviewResponse>(cfg),
        chunk::<ProjectBranch>(cfg),
        chunk::<ProjectBranchesResponse>(cfg),
        chunk::<ProjectIssues>(cfg),
        chunk::<ProviderQuotaGroup>(cfg),
        chunk::<ProviderQuotaRefreshRequest>(cfg),
        chunk::<ProviderQuotaSnapshot>(cfg),
        chunk::<ProviderQuotaStatus>(cfg),
        chunk::<ProviderQuotaWindow>(cfg),
        chunk::<ProviderQuotasResponse>(cfg),
        chunk::<ProjectDefaultsResponse>(cfg),
        chunk::<ProjectPullRequests>(cfg),
        chunk::<ProjectRepositoryResponse>(cfg),
        chunk::<ProjectsResponse>(cfg),
        chunk::<PtyClientMessage>(cfg),
        chunk::<PtyCreateRequest>(cfg),
        chunk::<PtyServerMessage>(cfg),
        chunk::<PtySessionInfo>(cfg),
        chunk::<PtySessionStatus>(cfg),
        chunk::<PtySessionsResponse>(cfg),
        chunk::<PullRequestRecord>(cfg),
        chunk::<PullRequestState>(cfg),
        chunk::<PullRequestSummary>(cfg),
        chunk::<PullRequestsResponse>(cfg),
        chunk::<PushCommit>(cfg),
        chunk::<PushPreviewResponse>(cfg),
        chunk::<QuickActionsResponse>(cfg),
        chunk::<RemoteHostCredentialsResponse>(cfg),
        chunk::<RemoteHostSummary>(cfg),
        chunk::<RemoteHostsResponse>(cfg),
        chunk::<ResearchRequest>(cfg),
        chunk::<ResearchResult>(cfg),
        chunk::<ResearchResponse>(cfg),
        chunk::<ReviewNotesResponse>(cfg),
        chunk::<RunningBackgroundTasksResponse>(cfg),
        chunk::<TextGenerationSource>(cfg),
        chunk::<ThreadMatchKind>(cfg),
        chunk::<ThreadSearchResponse>(cfg),
        chunk::<ThreadSearchResult>(cfg),
        chunk::<ThreadsResponse>(cfg),
        chunk::<TurnsResponse>(cfg),
        chunk::<UpdateProjectRequest>(cfg),
        chunk::<UpdateRemoteHostRequest>(cfg),
        chunk::<UpdateCliControlRequest>(cfg),
        chunk::<UpdateNetworkProxyRequest>(cfg),
        chunk::<UpdateWorktreeConfigRequest>(cfg),
        chunk::<UsageCost>(cfg),
        chunk::<UsageBucket>(cfg),
        chunk::<UsageGroup>(cfg),
        chunk::<UsageSummary>(cfg),
        chunk::<WorktreeConfigResponse>(cfg),
        chunk::<ArchivedSessionCleanupRules>(cfg),
        chunk::<ArchivedSessionCleanupItem>(cfg),
        chunk::<ArchivedSessionCleanupResponse>(cfg),
        chunk::<UpdateArchivedSessionCleanupRulesRequest>(cfg),
        chunk::<WorktreeCleanupRules>(cfg),
        chunk::<WorktreeResource>(cfg),
        chunk::<WorktreeResourcesResponse>(cfg),
        chunk::<UpdateWorktreeCleanupRulesRequest>(cfg),
        chunk::<WorkspacesResponse>(cfg),
    ])
}

fn error_module(cfg: &Config) -> String {
    render_module(&[chunk::<ErrorCode>(cfg)])
}

fn index_module() -> String {
    let mut out = String::from(HEADER);
    out.push('\n');
    // Kept alphabetically sorted so `biome check`'s organize-exports assist passes.
    out.push_str("export * from \"./browser\";\n");
    out.push_str("export * from \"./domain\";\n");
    out.push_str("export * from \"./error\";\n");
    out.push_str("export * from \"./host\";\n");
    out.push_str("export * from \"./http\";\n");
    out.push_str("export * from \"./rpc\";\n");
    out
}

fn chunk<T: TS + 'static>(cfg: &Config) -> String {
    T::export_to_string(cfg)
        .unwrap_or_else(|error| panic!("failed to export {}: {error}", std::any::type_name::<T>()))
}

/// Merges single-type `ts-rs` chunks into one module with de-duplicated, stable imports.
fn render_module(chunks: &[String]) -> String {
    let mut imports: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut declarations = Vec::new();

    for chunk in chunks {
        let (chunk_imports, declaration) = parse_chunk(chunk);
        for (path, names) in chunk_imports {
            imports.entry(path).or_default().extend(names);
        }
        declarations.push(declaration);
    }

    let mut out = String::from(HEADER);
    for (path, names) in &imports {
        let names = names.iter().cloned().collect::<Vec<_>>().join(", ");
        out.push_str(&format!("import type {{ {names} }} from \"{path}\";\n"));
    }
    out.push('\n');
    out.push_str(&declarations.join("\n\n"));
    out.push('\n');
    out
}

fn parse_chunk(chunk: &str) -> (Vec<(String, Vec<String>)>, String) {
    let body = chunk
        .strip_prefix(TS_RS_NOTE)
        .expect("ts-rs chunk must start with its generated-file header");
    let (imports_part, declaration) = match body.split_once("\n\n") {
        Some((imports, declaration)) => (imports, declaration),
        None => ("", body.trim_start_matches('\n')),
    };

    let mut imports = Vec::new();
    for line in imports_part
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
    {
        let rest = line
            .strip_prefix("import type { ")
            .expect("unexpected ts-rs import line");
        let (names, path) = rest
            .split_once(" } from ")
            .expect("unexpected ts-rs import line");
        let path = path
            .trim_end_matches(';')
            .trim_matches('"')
            .trim_end_matches(".d")
            .to_owned();
        let names = names.split(", ").map(str::to_owned).collect();
        imports.push((path, names));
    }

    (imports, declaration.trim_end_matches('\n').to_owned())
}

fn write_atomic(path: &Path, contents: &str) {
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .expect("generated path must have a file name");
    let tmp: PathBuf = path.with_file_name(format!(".{file_name}.tmp"));
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create generated binding directory");
    }
    fs::write(&tmp, contents).expect("write temporary generated binding");
    fs::rename(&tmp, path).expect("replace generated binding");
}
