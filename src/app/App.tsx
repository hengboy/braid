import type {
  AnalysisRunnerPreferences,
  DiffQueryParams,
  HooksConfigResponse,
  PendingBrowserAgentOpen,
  TurnsQuery,
} from "@braid/client-runtime";
import {
  agentTeamKeys,
  asRecord,
  type BraidState,
  type BraidStoreApi,
  BrowserClient,
  type ComposerDefaultPreferences,
  checkpointKeys,
  DEFAULT_COMPOSER_UNDO_SHORTCUT,
  DEFAULT_NEW_THREAD_SHORTCUT,
  diffKeys,
  EMPTY_PLUGIN_STATE,
  type HttpClient,
  HttpError,
  NO_PROJECT_ID,
  type PendingHostApproval,
  pluginKeys,
  projectBranchesKeys,
  projectKeys,
  resolveUpdateChecksPreferences,
  threadKeys,
  workspaceKeys,
} from "@braid/client-runtime";
import type {
  Activity,
  AgentExtensionList,
  AgentSessionCandidate,
  AgentSessionPreviewMessage,
  AgentSessionsHistoryAdoptResult,
  AgentSessionsHistoryScanResult,
  AgentTeamAgentPreviewPromptResult,
  AgentTeamAgentProfile,
  AgentTeamAgentUpsertInput,
  AgentTeamPlaybookDefinition,
  AgentTeamPlaybookRun,
  AgentTeamPolicy,
  AgentTeamPolicyUpdateParams,
  AgentTeamWorkerDecision,
  AgentTeamWorkerEvent,
  AgentTeamWorkerHotSnapshot,
  AgentTeamWorkerListEventsParams,
  AgentTeamWorkerListEventsResult,
  AgentTeamWorkerReplyDecisionParams,
  AgentTeamWorkerReplyDecisionResult,
  AgentTeamWorkerSummary,
  AgentTeamWorkerTurn,
  AgentTeamWorkerTurnsParams,
  AgentTeamWorkerTurnsResult,
  Approval,
  ApprovalDecision,
  ArchivedSessionCleanupResponse,
  ArchivedSessionCleanupRules,
  AttachmentInfo,
  AuthTokenInfo,
  BackgroundTaskSummary,
  CheckpointRecord,
  CliControlStatus,
  CommitMessageRequest,
  CommitMessageResponse,
  CreateProjectRequest,
  CreateRemoteHostRequest,
  EventEnvelope,
  FileSearchResponse,
  ForgeAnalysisRunner,
  FsListResponse,
  HealthResponse,
  InitProjectRequest,
  MergePullRequestResponse,
  NetworkProxyStatus,
  OpenPreviewRequest,
  OpenPreviewResponse,
  PaginatedDiffResponse,
  PairRequest,
  PairResponse,
  PluginCommandInvokeRequest,
  PluginListResponse,
  PluginUiDialog,
  PluginUiNavigation,
  PrereviewResponse,
  Project,
  ProjectBranchesResponse,
  ProjectDefaultsResponse,
  ProjectIssues,
  ProjectPullRequests,
  ProjectRepositoryResponse,
  ProviderQuotasResponse,
  ProviderSummary,
  PushPreviewResponse,
  ResearchResponse,
  SubagentHistoryResult,
  SubagentItem,
  SubagentSummary,
  Thread,
  ThreadArtifact,
  ThreadSearchResponse,
  ThreadSearchResult,
  ThreadSubscribeResult,
  Turn,
  UpdateArchivedSessionCleanupRulesRequest,
  UpdateNetworkProxyRequest,
  UpdateProjectRequest,
  UpdateRemoteHostRequest,
  UpdateWorktreeConfigRequest,
  UsageSummary,
  Workspace,
  WorktreeCleanupRules,
  WorktreeConfigResponse,
  WorktreeResourcesResponse,
} from "@braid/protocol-ts";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import {
  FolderPlus,
  PanelLeft,
  Plus,
  Puzzle,
  Search,
  Settings,
} from "lucide-react";
import {
  type ComponentType,
  lazy,
  Suspense,
  useCallback,
  useEffect,
  useMemo,
  useReducer,
  useRef,
  useState,
} from "react";
import { Group, Panel, Separator, usePanelRef } from "react-resizable-panels";
import {
  externalFilePath,
  type OpenFileHandler,
} from "../components/agentic/open-file";
import { SessionLinkProvider } from "../components/agentic/session-link-context";
import { Button } from "../components/ui/button";
import { Dialog } from "../components/ui/dialog";
import { useEscapeDismiss } from "../components/ui/escape-layer";
import {
  type AgentSetupCompleteResult,
  AgentSetupPage,
  type AgentSetupSummary,
  providerDisplayName,
} from "../features/agent-setup";
import type {
  BrowserOpenUrlRequest,
  BrowserTimelineNotice,
} from "../features/browser";
import { useBrowserFollowAgent } from "../features/browser/follow-agent";
import { buildPaletteItems } from "../features/command-palette/paletteItems";
import { BrandMark } from "../features/host-status/BrandMark";
import { HostHeader } from "../features/host-status/HostHeader";
import { SidebarUpdateCenter } from "../features/host-status/SidebarUpdateCenter";
import { useUpdateCenter } from "../features/host-status/useUpdateCenter";
import {
  type AgentTeamSettingsClient,
  type HostConnectionStatus,
  type HostSettingsContext,
  type HostSwitcherHost,
  type RemoteHostDialogMode,
  type SettingsCategory,
  useDesktopUpdate,
} from "../features/hosts";
import { HostSwitcher } from "../features/hosts/HostSwitcher";
import { RemoteHostDialog } from "../features/hosts/RemoteHostDialog";
import { PairDialog } from "../features/pairing/PairDialog";
import {
  countAvailablePluginUpdates,
  countInstalledPlugins,
  getActiveComposerMentions,
  getActivePluginCommands,
  getActivePluginPanelTitle,
  getPluginPrimarySettingsCategory,
  PluginComponentsRenderer,
  type PluginMarketplaceClient,
  PluginMarketplacePage,
  type PluginPanelClient,
  type PluginSettingsClient,
  pluginDialogWidthClass,
} from "../features/plugins";
import { ArchiveNoticeStack } from "../features/projects/ArchiveNoticeStack";
import { NewProjectDialog } from "../features/projects/NewProjectDialog";
import { ProjectPickerDialog } from "../features/projects/ProjectPickerDialog";
import { ProjectSidebar } from "../features/projects/ProjectSidebar";
import {
  SidebarFooter,
  type SidebarTool,
} from "../features/projects/SidebarFooter";
import {
  SidebarProjectFilter,
  type SidebarProjectFilterHostGroup,
} from "../features/projects/SidebarProjectFilter";
import { providerQuotaQueryKey } from "../features/provider-quota";
import type { BrowserTab, WorkbenchTab } from "../features/review";
import { useThreadDraftIds } from "../features/thread/composer-drafts";
import {
  resolveAnalysisRunner,
  resolveComposerDefaults,
} from "../features/thread/composerDefaults";
import type { ThreadErrorHint } from "../features/thread/ThreadErrorPeek";
import { ThreadErrorHintsProvider } from "../features/thread/ThreadListColumn";
import { ThreadSearchDialog } from "../features/thread/ThreadSearchDialog";
import {
  ThreadWorkspace,
  type ThreadWorkspaceProps,
} from "../features/thread/ThreadWorkspace";
import { useThreadCompletion } from "../features/thread/thread-completion";
import {
  groupThreadsByProject,
  hostScopedKey,
  type SidebarHostGroup,
} from "../features/thread/thread-sections";
import { turnErrorReason } from "../features/thread/turn-error";
import type { ThreadSearchHostSource } from "../features/thread/useThreadSearch";
import {
  IssuesPanel,
  PullRequestsPanel,
  type StartWorkflowSessionInput,
  type StartWorkflowSessionResult,
  type ToolNavigateTarget,
  type ToolNavTarget,
  UsagePanel,
  useToolWorkflowState,
  WorktreeResourcesPanel,
} from "../features/tools";
import type { ComposerAnnotation } from "../lib/composer-annotations";
import {
  describeError,
  failureOf,
  isRejectedCommandResult,
} from "../lib/errors";
import {
  I18nProvider,
  type Language,
  normalizeLanguage,
  useI18n,
} from "../lib/i18n";
import { useMediaQuery } from "../lib/media";
import { useTheme } from "../lib/theme";
import { isHttpUrl } from "../lib/url";
import { cn } from "../lib/utils";
import type { ApprovalOpenTarget, TrayAction } from "../platform";
import { getPlatform, platformMode } from "../platform";
import {
  getDesktopBrowserBridge,
  hasDesktopBrowserBridge,
} from "../platform/desktop-browser-bridge";
import { createdThreadFromCommand, nextCommandId } from "./command-results";
import {
  eventMatchesShortcut,
  formatShortcut,
  isMacPlatform,
  resolvedComposerUndoShortcut,
  resolvedNewThreadShortcut,
} from "./keyboard-shortcuts";
import { MultiHostSidebarHydrator } from "./multi-host-sidebar-hydrator";
import { planTrayAction } from "./tray-menu";
import {
  buildApprovalPopoverRows,
  useApprovalPopover,
} from "./use-approval-popover";
import { useBraidSlice } from "./use-braid-slice";
import { useDesktopEnvironment } from "./use-desktop-environment";
import {
  placeholderWorkspace,
  useHostProjections,
  useSidebarWorkspaces,
} from "./use-host-projections";
import { useProjectActions } from "./use-project-actions";
import {
  DRAWER_MAX_REGION_PERCENT,
  DRAWER_MIN_REGION_PERCENT,
  DRAWER_WIDE_REGION_PERCENT,
  drawerGroupPercent,
  useReviewDrawer,
} from "./use-review-drawer";
import { useThreadArrangements } from "./use-thread-arrangements";
import { useThreadNavigation } from "./use-thread-navigation";
import { useTrayMenu } from "./use-tray-menu";

export type AppHttp = {
  health: () => Promise<HealthResponse>;
  listProjects: () => Promise<Project[]>;
  createProject: (request: CreateProjectRequest) => Promise<Project>;
  /** Reads the host's default parent directory for new local projects. */
  getProjectDefaults?: () => Promise<ProjectDefaultsResponse>;
  /** Creates and registers a new local Git project. */
  initProject?: (request: InitProjectRequest) => Promise<Project>;
  /** Reads the hidden "No Project" scratch space; absent until registered. */
  getNoProject?: () => Promise<Project | null>;
  /** Ensures the hidden "No Project" scratch space exists. */
  ensureNoProject?: () => Promise<Project>;
  /** Persists a project policy, including its isolated-worktree default. */
  updateProject?: (
    projectId: string,
    request: UpdateProjectRequest,
  ) => Promise<Project>;
  listThreads: (projectId: string) => Promise<Thread[]>;
  /** Archived threads across every project, including the hidden scratch space. */
  listArchivedThreads?: () => Promise<Thread[]>;
  /** Host-wide automatic archived-session cleanup rules. */
  getArchivedSessionCleanupRules?: () => Promise<ArchivedSessionCleanupRules>;
  /** Updates the automatic archived-session cleanup rules. */
  updateArchivedSessionCleanupRules?: (
    rules: UpdateArchivedSessionCleanupRulesRequest,
  ) => Promise<ArchivedSessionCleanupRules>;
  /** Deletes every archived session past the retention period. */
  cleanupExpiredArchivedSessions?: () => Promise<ArchivedSessionCleanupResponse>;
  /** Deletes one archived session with its agent state and worktree. */
  cleanupArchivedSession?: (
    threadId: string,
  ) => Promise<ArchivedSessionCleanupResponse>;
  /** Most recent threads across every project of this host, newest first. */
  listRecentThreads?: (limit?: number) => Promise<Thread[]>;
  /** Bounded title and message search across every project of this host. */
  searchThreads?: (
    query: string,
    projectIds?: string[],
    limit?: number,
  ) => Promise<ThreadSearchResponse>;
  /** Aggregated token and cost usage over the host's optional trailing period. */
  getUsage?: (days?: number) => Promise<UsageSummary>;
  /** Local-only official plan quota snapshots. */
  getProviderQuotas?: () => Promise<ProviderQuotasResponse>;
  /** Refreshes one or every provider's official plan quota snapshot. */
  refreshProviderQuotas?: (
    providerId?: string,
  ) => Promise<ProviderQuotasResponse>;
  /** Worktree cold-start configuration of one project. */
  getWorktreeConfig?: (projectId: string) => Promise<WorktreeConfigResponse>;
  updateWorktreeConfig?: (
    projectId: string,
    body: UpdateWorktreeConfigRequest,
  ) => Promise<WorktreeConfigResponse>;
  /** Worktree resource manager rows and cleanup rules. */
  getWorktreeResources?: () => Promise<WorktreeResourcesResponse>;
  updateWorktreeCleanupRules?: (rules: {
    enabled: boolean;
    idle_days: number;
  }) => Promise<WorktreeCleanupRules>;
  /** Local CLI control channel and Braid skill status. */
  getCliControl?: () => Promise<CliControlStatus>;
  updateCliControl?: (enabled: boolean) => Promise<CliControlStatus>;
  installBraidSkill?: () => Promise<CliControlStatus>;
  /** Outbound network proxy mode and effective upstream of this host. */
  getNetworkProxy?: () => Promise<NetworkProxyStatus>;
  updateNetworkProxy?: (
    body: UpdateNetworkProxyRequest,
  ) => Promise<NetworkProxyStatus>;
  /** Active hook configuration and whether this host allows editing it. */
  getHooks?: () => Promise<HooksConfigResponse>;
  /** Validates and writes a candidate hooks.toml on the local embedded host. */
  updateHooks?: (contents: string) => Promise<HooksConfigResponse>;
  /** Re-reads hooks.toml from disk on the local embedded host. */
  reloadHooks?: () => Promise<HooksConfigResponse>;
  /** Live open pull requests of one project, or its unavailable state. */
  getProjectPullRequests?: (projectId: string) => Promise<ProjectPullRequests>;
  /** Live open issues of one project, or its unavailable state. */
  getProjectIssues?: (projectId: string) => Promise<ProjectIssues>;
  /** Independent pre-review analysis for one pull request. */
  prereviewPullRequest?: (
    projectId: string,
    number: number,
    runner?: ForgeAnalysisRunner,
  ) => Promise<PrereviewResponse>;
  /** Independent research analysis for one issue. */
  researchIssue?: (
    projectId: string,
    number: number,
    runner?: ForgeAnalysisRunner,
  ) => Promise<ResearchResponse>;
  /** Merges one pull request through the host's forge write path. */
  mergePullRequest?: (
    projectId: string,
    number: number,
  ) => Promise<MergePullRequestResponse>;
  listTurns: (threadId: string, query?: TurnsQuery) => Promise<Turn[]>;
  getBlob: (sha256: string) => Promise<Blob>;
  /** Reads one workspace file as raw bytes for the preview surfaces. */
  getWorkspaceFile?: (workspaceId: string, path: string) => Promise<Blob>;
  /** Reads one registered project file as raw bytes, confined to its root. */
  getProjectFile?: (projectId: string, path: string) => Promise<Blob>;
  /** Opens one local HTML/SVG preview in the built-in browser. */
  openFilePreview?: (
    request: OpenPreviewRequest,
  ) => Promise<OpenPreviewResponse>;
  pair: (request: PairRequest) => Promise<PairResponse>;
  listWorkspaces?: (projectId: string) => Promise<Workspace[]>;
  /** Whether a project's root is a Git repository the host can isolate. */
  getProjectRepository?: (
    projectId: string,
  ) => Promise<ProjectRepositoryResponse>;
  /** Local branches of one project, with their last-checkout recency. */
  getProjectBranches?: (projectId: string) => Promise<ProjectBranchesResponse>;
  /** Commits `HEAD` would push to the workspace's origin. */
  getPushPreview?: (workspaceId: string) => Promise<PushPreviewResponse>;
  getDiff?: (
    projectId: string,
    params?: DiffQueryParams,
  ) => Promise<PaginatedDiffResponse>;
  listAttachments?: (threadId: string) => Promise<AttachmentInfo[]>;
  uploadAttachment?: (threadId: string, file: File) => Promise<AttachmentInfo>;
  getAttachment?: (attachmentId: string) => Promise<Blob>;
  listCheckpoints?: (threadId: string) => Promise<CheckpointRecord[]>;
  /** Generates a commit message from the project's current diff. */
  generateCommitMessage?: (
    projectId: string,
    request: CommitMessageRequest,
  ) => Promise<CommitMessageResponse>;
  closePtySession?: (sessionId: string) => Promise<void>;
  /** Paired device tokens the host reports for device settings. */
  listTokens?: () => Promise<AuthTokenInfo[]>;
  revokeToken?: (tokenId: string) => Promise<void>;
  /** Redacted diagnostics export served as a downloadable artifact. */
  downloadDiagnostics?: () => Promise<{ blob: Blob; filename: string }>;
  /** Directory listing under the host's project roots. */
  listFs?: (path?: string) => Promise<FsListResponse>;
  /** Bounded recursive file search inside one workspace root. */
  searchWorkspaceFiles?: (
    workspaceId: string,
    query: string,
    limit?: number,
  ) => Promise<FileSearchResponse>;
  /** Bounded recursive file search inside one registered project root. */
  searchProjectFiles?: (
    projectId: string,
    query: string,
    limit?: number,
  ) => Promise<FileSearchResponse>;
  /** Skills and commands the selected agent loads for one project. */
  listAgentExtensions?: (
    provider: string,
    projectId: string,
  ) => Promise<AgentExtensionList>;
  /** Effective global Agent Team agent profiles. */
  listAgentTeamAgents?: () => Promise<AgentTeamAgentProfile[]>;
  /** Built-in and custom Agent Team playbooks. */
  listAgentTeamPlaybooks?: () => Promise<AgentTeamPlaybookDefinition[]>;
  /** Changed files and patches of one Agent Worker's isolated worktree. */
  getAgentTeamWorkerDiff?: (
    threadId: string,
    workerId: string,
  ) => Promise<PaginatedDiffResponse>;
  /** Persisted artifacts of one generic thread. */
  listThreadArtifacts?: HttpClient["listThreadArtifacts"];
  upsertThreadArtifact?: HttpClient["upsertThreadArtifact"];
  setThreadArtifactPinned?: HttpClient["setThreadArtifactPinned"];
  /** Reads one persisted thread artifact's content for inline preview. */
  readThreadArtifact?: HttpClient["readThreadArtifact"];
  deleteThreadArtifact?: HttpClient["deleteThreadArtifact"];
  /** Plugin marketplace and plugin-panel HTTP surface. */
  listPlugins?: HttpClient["listPlugins"];
  refreshPlugins?: HttpClient["refreshPlugins"];
  validatePlugin?: HttpClient["validatePlugin"];
  installPlugin?: HttpClient["installPlugin"];
  enablePlugin?: HttpClient["enablePlugin"];
  disablePlugin?: HttpClient["disablePlugin"];
  updatePlugin?: HttpClient["updatePlugin"];
  rollbackPlugin?: HttpClient["rollbackPlugin"];
  uninstallPlugin?: HttpClient["uninstallPlugin"];
  getPluginSettings?: HttpClient["getPluginSettings"];
  updatePluginSettings?: HttpClient["updatePluginSettings"];
  renderPluginPanel?: HttpClient["renderPluginPanel"];
  invokePluginPanelAction?: HttpClient["invokePluginPanelAction"];
  invokePluginCommand?: HttpClient["invokePluginCommand"];
};

/** Structural client contract the workbench drives. */
export type BraidClient = {
  hostId: string;
  store: BraidStoreApi;
  submit: (command: Record<string, unknown>) => Promise<unknown>;
  subscribeThread: (threadId: string) => Promise<unknown>;
  /** Names the thread whose frames the client should keep, or clears it for a draft. */
  setActiveThread?: (threadId: string | null) => void;
  /** Reads one child run's history without replacing the parent subscription. */
  subagentHistory?: (
    threadId: string,
    subagentId: string,
    afterSequence?: number,
  ) => Promise<SubagentHistoryResult>;
  /** Reads one Agent Worker's structured turns and live hot snapshot. */
  agentTeamWorkerTurns?: (
    params: AgentTeamWorkerTurnsParams,
  ) => Promise<AgentTeamWorkerTurnsResult>;
  /** Reads one thread's Agent Worker progress and decision events. */
  agentTeamWorkerListEvents?: (
    params: AgentTeamWorkerListEventsParams,
  ) => Promise<AgentTeamWorkerListEventsResult>;
  /** Answers one pending Worker escalation decision and resumes it. */
  agentTeamWorkerReplyDecision?: (
    params: AgentTeamWorkerReplyDecisionParams,
  ) => Promise<AgentTeamWorkerReplyDecisionResult>;
  /** Updates the global agent-team scheduling and review policy. */
  agentTeamPolicyUpdate?: (
    params: AgentTeamPolicyUpdateParams,
  ) => Promise<{ policy: AgentTeamPolicy }>;
  /** Re-establishes the RPC session, honouring a freshly set session cookie. */
  reconnect?: () => Promise<unknown>;
  /** Websocket origin of the host; the PTY channel is derived from it. */
  wsUrl?: string;
  /** Device token the PTY channel presents as its `auth.<token>` subprotocol. */
  ptyToken?: string;
  baseUrl?: string;
  http: AppHttp;
  onEvent?: (listener: (envelope: EventEnvelope) => void) => () => void;
};

/**
 * Structural multi-host manager the desktop shell injects. The workbench only
 * needs the host rows, the aggregated pending count and change notifications;
 * the optional methods route switcher interactions back to the manager, which
 * performs the registry requests on the local host and re-reads the pool.
 */
export type AppHostManager = {
  hosts: () => HostSwitcherHost[];
  totalPendingApprovals: () => number;
  /** Pending tool approvals across every pooled host, with their origin. */
  pendingApprovals: () => PendingHostApproval[];
  onUpdate: (listener: () => void) => () => void;
  activeHostId?: () => string | undefined;
  selectHost?: (hostId: string) => void;
  /** Client for one pooled host, active or inactive. */
  clientForHost?: (hostId: string) => BraidClient | undefined;
  addHost?: (request: CreateRemoteHostRequest) => Promise<unknown>;
  editHost?: (
    hostId: string,
    request: UpdateRemoteHostRequest,
  ) => Promise<unknown>;
  toggleHost?: (hostId: string, enabled: boolean) => Promise<unknown>;
  removeHost?: (hostId: string) => Promise<unknown>;
};

/** Host rows and pending approval count the multi-host manager currently reports. */
type HostBlockerSnapshot = {
  hosts: HostSwitcherHost[];
  total: number;
};

/**
 * Copies the multi-host manager's mutable rows into one snapshot. The version
 * argument is a cache-busting dependency: reading the manager during render
 * alone would let the compiler keep the first snapshot forever.
 */
function readHostSnapshot(
  manager: AppHostManager | undefined,
  version: number,
): HostBlockerSnapshot {
  void version;
  if (!manager) {
    return {
      hosts: [],
      total: 0,
    };
  }
  return {
    hosts: manager.hosts(),
    total: manager.totalPendingApprovals(),
  };
}

export type AppProps = {
  client: BraidClient;
  /** Present only when the desktop shell manages more than one host. */
  manager?: AppHostManager;
};

/** Registry dialog the desktop shell opens from the host switcher. */
type HostDialogState = {
  mode: RemoteHostDialogMode;
  hostId?: string;
};

/** Subscription phase of the selected thread's first snapshot. */
type SelectedThreadSync = {
  threadId: string;
  phase: "loading" | "ready" | "error";
};

/** Context forwarded when a plugin command is invoked from a host surface. */
type PluginCommandContext = {
  projectId?: string | null;
  threadId?: string | null;
  scope?: string | null;
  tab?: string | null;
};

/** Open command-returned dialog plus the invocation that produced it. */
type PluginCommandDialogState = {
  pluginKey: string;
  commandId: string;
  context: PluginCommandContext;
  dialog: PluginUiDialog;
};

/** Transient feedback returned by a plugin command invocation. */
type PluginToastState = {
  tone: string;
  message: string;
};

function normalizePluginCommandScope(
  raw: string | null | undefined,
): "global" | "project" | "thread" {
  return raw === "project" || raw === "thread" ? raw : "global";
}

function pluginToastRole(tone: string): "alert" | "status" {
  const normalized = tone.toLowerCase();
  return normalized === "error" || normalized === "danger" ? "alert" : "status";
}

function pluginToastClass(tone: string): string {
  switch (tone.toLowerCase()) {
    case "success":
      return "border-success/35 bg-success-surface text-success";
    case "warning":
      return "border-warning/35 bg-warning-surface text-warning";
    case "error":
    case "danger":
      return "border-danger/35 bg-danger-surface text-danger";
    default:
      return "border-accent/35 bg-accent/15 text-accent";
  }
}

const ACTIVE_STATUSES = new Set<Turn["status"]>([
  "preparing",
  "running",
  "waiting_approval",
]);

const DEFAULT_SIDEBAR_PERCENT = 19;
/**
 * Sidebar bounds in CSS pixels. A pixel width is what keeps the pane stable
 * when the window resizes, so min/max can no longer be relative.
 */
const MIN_SIDEBAR_WIDTH = 240;
const MAX_SIDEBAR_WIDTH = 480;
const DEFAULT_WORKSPACE_PERCENT = 76;

const WEB_PREVIEW_EXTENSIONS = new Set(["html", "htm", "xhtml", "svg"]);

/** Whether a Cmd/Ctrl-click should preview this file in the built-in browser. */
function isWebPreviewPath(path: string): boolean {
  const base = path.split(/[\\/]/).pop() ?? path;
  const dot = base.lastIndexOf(".");
  return (
    dot > 0 &&
    dot < base.length - 1 &&
    WEB_PREVIEW_EXTENSIONS.has(base.slice(dot + 1).toLowerCase())
  );
}

function clampSidebarWidth(width: number): number {
  return Math.min(
    MAX_SIDEBAR_WIDTH,
    Math.max(MIN_SIDEBAR_WIDTH, Math.round(width)),
  );
}

/**
 * Whether a provider entry carries the fields the cascade reads: identity,
 * display label, health, capabilities and a model list.
 */
function isProviderSummary(value: unknown): value is ProviderSummary {
  const provider = asRecord(value);
  const health = asRecord(provider?.health);
  const capabilities = asRecord(provider?.capabilities);
  return Boolean(
    provider &&
      typeof provider.provider_id === "string" &&
      typeof provider.display_name === "string" &&
      health &&
      typeof health.status === "string" &&
      capabilities &&
      Array.isArray(provider.models),
  );
}

/** Whether a refresh answer carries provider summaries a descriptor can hold. */
function isProviderSummaryList(value: unknown): value is ProviderSummary[] {
  return Array.isArray(value) && value.every(isProviderSummary);
}

/** Merges one imported project row over the stored list by id or root path. */
function mergeProjectRow(
  projects: readonly Project[],
  project: Project,
): Project[] {
  const merged = [...projects];
  const index = merged.findIndex(
    (entry) =>
      entry.project_id === project.project_id ||
      entry.root_path === project.root_path,
  );
  if (index >= 0) {
    merged[index] = project;
  } else {
    merged.push(project);
  }
  return merged;
}

/** Whether one preview message row carries a role and text the panel renders. */
function isAgentSessionPreviewMessage(
  value: unknown,
): value is AgentSessionPreviewMessage {
  const message = asRecord(value);
  return Boolean(
    message &&
      typeof message.role === "string" &&
      typeof message.text === "string",
  );
}

/** Whether one scanned native session carries the fields the guide renders. */
function isAgentSessionCandidate(
  value: unknown,
): value is AgentSessionCandidate {
  const session = asRecord(value);
  if (!session) {
    return false;
  }
  const optionalString = (field: unknown): boolean =>
    field === undefined || field === null || typeof field === "string";
  const optionalNumber = (field: unknown): boolean =>
    field === undefined || field === null || typeof field === "number";
  return Boolean(
    typeof session.key === "string" &&
      typeof session.source === "string" &&
      typeof session.session_id === "string" &&
      typeof session.title === "string" &&
      typeof session.cwd === "string" &&
      typeof session.message_count === "number" &&
      typeof session.subagent_count === "number" &&
      typeof session.file_path === "string" &&
      typeof session.resume_command === "string" &&
      Array.isArray(session.preview_messages) &&
      session.preview_messages.every(isAgentSessionPreviewMessage) &&
      typeof session.resumable === "boolean" &&
      typeof session.already_imported === "boolean" &&
      typeof session.new_turns === "number" &&
      optionalString(session.branch) &&
      optionalString(session.model) &&
      optionalString(session.first_prompt) &&
      optionalString(session.project_id) &&
      optionalString(session.thread_id) &&
      optionalNumber(session.updated_at),
  );
}

/** Reads the native session history scan reply, rejecting malformed rows. */
function readAgentSessionsHistoryScanResult(
  value: unknown,
): AgentSessionsHistoryScanResult | null {
  const record = asRecord(value);
  if (
    !record ||
    !Array.isArray(record.sessions) ||
    !record.sessions.every(isAgentSessionCandidate)
  ) {
    return null;
  }
  return {
    sessions: record.sessions,
    truncated: record.truncated === true,
  };
}

/** Whether one returned import project row carries the fields the store keeps. */
function isImportedProject(value: unknown): value is Project {
  const project = asRecord(value);
  return Boolean(
    project &&
      typeof project.project_id === "string" &&
      typeof project.name === "string" &&
      typeof project.root_path === "string" &&
      typeof project.default_branch === "string" &&
      typeof project.created_at === "number" &&
      typeof project.updated_at === "number",
  );
}

/** Reads the native session adopt reply, rejecting malformed rows. */
function readAgentSessionsHistoryAdoptResult(
  value: unknown,
): AgentSessionsHistoryAdoptResult | null {
  const record = asRecord(value);
  if (
    !record ||
    !isImportedProject(record.project) ||
    typeof record.thread_id !== "string" ||
    typeof record.created_thread !== "boolean" ||
    typeof record.added_turns !== "number" ||
    typeof record.total_turns !== "number"
  ) {
    return null;
  }
  return {
    project: record.project,
    thread_id: record.thread_id,
    created_thread: record.created_thread,
    added_turns: record.added_turns,
    total_turns: record.total_turns,
  };
}

/** Whether one provider summary carries a usable authoritative model catalog. */
function isAuthoritativeCatalog(provider: ProviderSummary): boolean {
  return (
    provider.catalog_is_authoritative !== false && provider.models.length > 0
  );
}

/**
 * Merges a refresh answer over the catalog currently stored for the issuing
 * host. A non-authoritative answer for an installed provider never replaces an
 * authoritative catalog that a newer push already delivered; the answer still
 * refreshes that provider's health, version and capabilities.
 */
function mergeProviderCatalog(
  current: readonly ProviderSummary[],
  incoming: ProviderSummary[],
): ProviderSummary[] {
  return incoming.map((provider) => {
    const previous = current.find(
      (candidate) => candidate.provider_id === provider.provider_id,
    );
    if (
      previous &&
      isAuthoritativeCatalog(previous) &&
      provider.health.status !== "not_installed" &&
      !isAuthoritativeCatalog(provider)
    ) {
      return {
        ...provider,
        models: previous.models,
        catalog_is_authoritative: true,
      };
    }
    return provider;
  });
}

/** Recognizes a subscribe response so a client may hand back the snapshot. */
function isThreadSubscribeResult(
  value: unknown,
): value is ThreadSubscribeResult {
  const record = asRecord(value);
  const thread = asRecord(record?.thread);
  return Boolean(
    record &&
      thread &&
      typeof thread.thread_id === "string" &&
      Array.isArray(record.turns),
  );
}

/**
 * Heavy right-pane and dialog surfaces load as separate chunks at their mount
 * points. Feature `index.ts` barrels keep their synchronous exports for direct
 * consumers; the workbench imports the modules through `React.lazy` and warms
 * them on pointer/focus/key intent so opening one rarely shows the fallback.
 */
const importWorkbenchPanel = () =>
  import("../features/review/WorkbenchPanel").then((module) => ({
    default: module.WorkbenchPanel,
  }));
const importSubagentPanel = () =>
  import("../features/thread/SubagentPanel").then((module) => ({
    default: module.SubagentPanel,
  }));
const importCommandPalette = () =>
  import("../features/command-palette/CommandPalette").then((module) => ({
    default: module.CommandPalette,
  }));
const importHostSettingsDialog = () =>
  import("../features/hosts/HostSettingsDialog").then((module) => ({
    default: module.HostSettingsDialog,
  }));

/**
 * A React.lazy panel with an explicit preload. Once the chunk promise has
 * resolved, a later mount renders the loaded component synchronously instead
 * of paying one extra Suspense pass.
 */
function lazyWithPreload<P extends object>(
  loader: () => Promise<{ default: ComponentType<P> }>,
): { Component: ComponentType<P>; preload: () => void } {
  // React.lazy already caches the module promise. The wrapper only exposes the same
  // loader for eager warm-up, so the rendered element type is always React's lazy
  // component rather than a custom wrapper whose identity can drift under compilation.
  const Lazy = lazy(loader);
  return {
    Component: Lazy,
    preload: () => {
      void loader();
    },
  };
}

const workbenchPanel = lazyWithPreload(importWorkbenchPanel);
const subagentPanel = lazyWithPreload(importSubagentPanel);
const commandPalette = lazyWithPreload(importCommandPalette);
const hostSettingsDialog = lazyWithPreload(importHostSettingsDialog);
const WorkbenchPanel = workbenchPanel.Component;
const SubagentPanel = subagentPanel.Component;
const CommandPalette = commandPalette.Component;
const HostSettingsDialog = hostSettingsDialog.Component;

function preloadLazyPanels(): void {
  workbenchPanel.preload();
  subagentPanel.preload();
  commandPalette.preload();
  hostSettingsDialog.preload();
}

// Start the async chunk warm-up with the module, before the first interaction.
preloadLazyPanels();

/** Stable empty references so missing slices never jitter memoized children. */
/** Host-wide tool pages the workspace pane can replace itself with. */
type AppToolPage = SidebarTool | "plugins";

const EMPTY_PROJECTS: Project[] = [];
const EMPTY_THREADS: Thread[] = [];
const EMPTY_ARCHIVED_THREADS: Record<string, Thread> = {};
const EMPTY_TURNS: Turn[] = [];
const EMPTY_APPROVALS: Approval[] = [];
const EMPTY_ATTACHMENTS: AttachmentInfo[] = [];
const EMPTY_ACTIVITIES: Activity[] = [];
const EMPTY_SUBAGENTS: SubagentSummary[] = [];
const EMPTY_AGENT_TEAM_WORKERS: AgentTeamWorkerSummary[] = [];
const EMPTY_AGENT_TEAM_WORKERS_BY_THREAD: Record<
  string,
  AgentTeamWorkerSummary[]
> = {};
const EMPTY_AGENT_TEAM_AGENTS: AgentTeamAgentProfile[] = [];
const EMPTY_AGENT_TEAM_POLICY_BY_THREAD: Record<string, AgentTeamPolicy> = {};
const EMPTY_WORKER_TURNS: Record<string, AgentTeamWorkerTurn[]> = {};
const EMPTY_WORKER_HOT_SNAPSHOTS: Record<string, AgentTeamWorkerHotSnapshot> =
  {};
const EMPTY_WORKER_EVENTS: Record<string, AgentTeamWorkerEvent[]> = {};
const EMPTY_WORKER_DECISIONS: Record<string, AgentTeamWorkerDecision[]> = {};
const EMPTY_THREAD_ARTIFACTS_BY_THREAD: Record<string, ThreadArtifact[]> = {};
const EMPTY_PLAYBOOK_RUNS_BY_THREAD: Record<string, AgentTeamPlaybookRun[]> =
  {};
const EMPTY_BACKGROUND_TASKS: BackgroundTaskSummary[] = [];
const EMPTY_BACKGROUND_RUNNING_THREAD_IDS: ReadonlySet<string> = new Set();
const EMPTY_SUBAGENT_ITEMS: Record<string, SubagentItem[]> = {};
const EMPTY_SUBAGENT_HISTORY_COMPLETE: Record<string, true> = {};
const EMPTY_WORKSPACES_BY_PROJECT: Record<string, Workspace[]> = {};
const EMPTY_TURNS_BY_THREAD: Record<string, Turn[]> = {};
const EMPTY_HAS_OLDER_TURNS: Record<string, boolean> = {};
const EMPTY_QUEUED_TURNS: Record<string, Turn[]> = {};
const EMPTY_APPROVALS_BY_THREAD: Record<string, Approval[]> = {};
const EMPTY_ATTACHMENTS_BY_THREAD: Record<string, AttachmentInfo[]> = {};
const EMPTY_ACTIVITIES_BY_THREAD: Record<string, Activity[]> = {};
const EMPTY_SUBAGENTS_BY_THREAD: Record<string, SubagentSummary[]> = {};
const EMPTY_BACKGROUND_BY_THREAD: Record<string, BackgroundTaskSummary[]> = {};
const EMPTY_PENDING_BROWSER_AGENT_OPENS: PendingBrowserAgentOpen[] = [];
const EMPTY_BROWSER_SESSIONS: BraidState["hosts"][string]["browser"]["sessions"] =
  [];
const EMPTY_BROWSER_APPROVALS: BraidState["hosts"][string]["browser"]["approvalsById"] =
  {};
const EMPTY_BROWSER_LEASES: BraidState["hosts"][string]["browser"]["leasesBySessionId"] =
  {};
const EMPTY_BROWSER_SPACES: BraidState["hosts"][string]["browser"]["spaces"] =
  [];
const EMPTY_BROWSER_SUBAGENTS: BraidState["hosts"][string]["browser"]["subagentsById"] =
  {};
const EMPTY_BROWSER_NOTICES: BrowserTimelineNotice[] = [];

/** Stable key for one browser session within its host. */
function browserSessionKey(hostId: string, sessionId: string): string {
  return `${hostId}:${sessionId}`;
}

/** Whether focus currently sits in a text entry so auto-focus must yield. */
function isEditableElementFocused(): boolean {
  if (typeof document === "undefined") {
    return false;
  }
  const active = document.activeElement as HTMLElement | null;
  if (!active) {
    return false;
  }
  const tag = active.tagName?.toUpperCase();
  if (tag === "SELECT") {
    return true;
  }
  if (tag === "INPUT") {
    const type = (active.getAttribute("type") ?? "text").toLowerCase();
    if (
      [
        "button",
        "submit",
        "reset",
        "checkbox",
        "radio",
        "file",
        "range",
        "color",
        "hidden",
      ].includes(type)
    ) {
      return true;
    }
    return (active as HTMLInputElement).value.trim().length > 0;
  }
  if (tag === "TEXTAREA") {
    return (active as HTMLTextAreaElement).value.trim().length > 0;
  }
  if (active.isContentEditable) {
    return (active.textContent ?? "").trim().length > 0;
  }
  const editable = active.closest?.("[contenteditable]");
  if (!editable) {
    return false;
  }
  const value = editable.getAttribute("contenteditable");
  if (value !== null && value.toLowerCase() === "false") {
    return false;
  }
  return (editable.textContent ?? "").trim().length > 0;
}

/** Projects only the per-host thread status lists completion tracking reads. */
function selectCompletionHosts(
  state: BraidState,
): Record<string, { threads: Thread[] }> {
  const result: Record<string, { threads: Thread[] }> = {};
  for (const [hostId, host] of Object.entries(state.hosts)) {
    result[hostId] = { threads: host.threads };
  }
  return result;
}

function sameCompletionHosts(
  left: Record<string, { threads: Thread[] }>,
  right: Record<string, { threads: Thread[] }>,
): boolean {
  const leftKeys = Object.keys(left);
  if (leftKeys.length !== Object.keys(right).length) {
    return false;
  }
  for (const key of leftKeys) {
    if (left[key]?.threads !== right[key]?.threads) {
      return false;
    }
  }
  return true;
}

/** Compares scoped subagent item slices by each run's array identity. */
function sameSubagentItemsByRun(
  left: Record<string, SubagentItem[]>,
  right: Record<string, SubagentItem[]>,
): boolean {
  const leftKeys = Object.keys(left);
  if (leftKeys.length !== Object.keys(right).length) {
    return false;
  }
  for (const key of leftKeys) {
    if (left[key] !== right[key]) {
      return false;
    }
  }
  return true;
}

/** Compares scoped subagent completion markers by membership only. */
function sameSubagentHistoryCompleteByRun(
  left: Record<string, true>,
  right: Record<string, true>,
): boolean {
  if (left === right) {
    return true;
  }
  const leftKeys = Object.keys(left);
  if (leftKeys.length !== Object.keys(right).length) {
    return false;
  }
  for (const key of leftKeys) {
    if (right[key] !== true) {
      return false;
    }
  }
  return true;
}

/** Compares two thread-id sets by membership, not identity. */
function sameStringSets(
  left: ReadonlySet<string>,
  right: ReadonlySet<string>,
): boolean {
  if (left === right) {
    return true;
  }
  if (left.size !== right.size) {
    return false;
  }
  for (const value of left) {
    if (!right.has(value)) {
      return false;
    }
  }
  return true;
}

/** Per-host sidebar slices aggregated for grouped multi-host rendering. */
type HostSidebarSlice = {
  projects: Project[];
  threads: Thread[];
  archivedThreads: Record<string, Thread>;
  workspacesByProject: Record<string, Workspace[]>;
  backgroundRunningThreadIds: ReadonlySet<string>;
  agentTeamWorkersByThread: Record<string, AgentTeamWorkerSummary[]>;
};

const EMPTY_HOST_SIDEBAR_SLICE: HostSidebarSlice = {
  projects: EMPTY_PROJECTS,
  threads: EMPTY_THREADS,
  archivedThreads: EMPTY_ARCHIVED_THREADS,
  workspacesByProject: EMPTY_WORKSPACES_BY_PROJECT,
  backgroundRunningThreadIds: EMPTY_BACKGROUND_RUNNING_THREAD_IDS,
  agentTeamWorkersByThread: EMPTY_AGENT_TEAM_WORKERS_BY_THREAD,
};

/** Localized catalog keys for each pooled host status label. */
const HOST_STATUS_LABEL_KEYS: Record<HostConnectionStatus, string> = {
  connected: "Connected",
  connecting: "Connecting",
  reconnecting: "Reconnecting",
  incompatible: "Incompatible",
  offline: "Offline",
};

/** Picks only each host's sidebar slices; streaming hot deltas leave them be. */
function selectHostSidebarSlices(
  state: BraidState,
  hostIds: readonly string[],
): Record<string, HostSidebarSlice> {
  const slices: Record<string, HostSidebarSlice> = {};
  for (const id of hostIds) {
    const host = state.hosts[id];
    slices[id] = host
      ? {
          projects: host.projects ?? EMPTY_PROJECTS,
          threads: host.threads ?? EMPTY_THREADS,
          archivedThreads: host.archivedThreads ?? EMPTY_ARCHIVED_THREADS,
          workspacesByProject:
            host.workspacesByProject ?? EMPTY_WORKSPACES_BY_PROJECT,
          backgroundRunningThreadIds: runningBackgroundThreadIds(
            host.backgroundTasksByThread ?? EMPTY_BACKGROUND_BY_THREAD,
          ),
          agentTeamWorkersByThread:
            host.agentTeamWorkers ?? EMPTY_AGENT_TEAM_WORKERS_BY_THREAD,
        }
      : EMPTY_HOST_SIDEBAR_SLICE;
  }
  return slices;
}

function sameHostSidebarSlices(
  left: Record<string, HostSidebarSlice>,
  right: Record<string, HostSidebarSlice>,
): boolean {
  const leftKeys = Object.keys(left);
  if (leftKeys.length !== Object.keys(right).length) {
    return false;
  }
  for (const key of leftKeys) {
    const leftSlice = left[key];
    const rightSlice = right[key];
    if (leftSlice === rightSlice) {
      continue;
    }
    if (
      !leftSlice ||
      !rightSlice ||
      leftSlice.projects !== rightSlice.projects ||
      leftSlice.threads !== rightSlice.threads ||
      leftSlice.archivedThreads !== rightSlice.archivedThreads ||
      leftSlice.workspacesByProject !== rightSlice.workspacesByProject ||
      !sameStringSets(
        leftSlice.backgroundRunningThreadIds,
        rightSlice.backgroundRunningThreadIds,
      ) ||
      leftSlice.agentTeamWorkersByThread !== rightSlice.agentTeamWorkersByThread
    ) {
      return false;
    }
  }
  return true;
}

function nonArchivedThreads(rows: readonly Thread[]): Thread[] {
  return rows.filter(
    (thread) => thread.archived_at === null || thread.archived_at === undefined,
  );
}

function uniqueThreadRows(rows: readonly Thread[]): Thread[] {
  const byId = new Map<string, Thread>();
  for (const row of rows) {
    byId.set(row.thread_id, row);
  }
  return [...byId.values()];
}

function flattenWorkspacesById(
  workspacesByProject: Readonly<Record<string, Workspace[]>>,
): Record<string, Workspace> {
  const byId: Record<string, Workspace> = {};
  for (const rows of Object.values(workspacesByProject)) {
    for (const row of rows) {
      byId[row.workspace_id] = row;
    }
  }
  return byId;
}

/** Threads whose turn ended with a background task still running. */
function runningBackgroundThreadIds(
  backgroundTasksByThread: Readonly<Record<string, BackgroundTaskSummary[]>>,
): ReadonlySet<string> {
  const ids = new Set<string>();
  for (const [threadId, tasks] of Object.entries(backgroundTasksByThread)) {
    if (tasks.some((task) => task.status === "running")) {
      ids.add(threadId);
    }
  }
  return ids;
}

/**
 * Subscribes to the live hot turn's identity and active tools for the selected
 * thread, not its streaming text. A text delta leaves this summary unchanged,
 * so it reaches only the timeline's own hot subscription instead of
 * re-rendering the workspace, composer and context panel.
 */
function HotThreadWorkspace({
  store,
  hostId,
  hotThreadId,
  ...props
}: Omit<
  ThreadWorkspaceProps,
  "store" | "hostId" | "hotThreadId" | "hotTurnId" | "hotActiveTools"
> & {
  store: BraidStoreApi;
  hostId: string;
  hotThreadId?: string;
}) {
  const summary = useBraidSlice(
    store,
    (state) => {
      const hot = hotThreadId
        ? state.hosts[hostId]?.hotByThread[hotThreadId]
        : undefined;
      return hot
        ? { turnId: hot.turn_id, activeTools: hot.active_tools }
        : null;
    },
    (left, right) => {
      if (left === right) return true;
      if (!left || !right) return false;
      return (
        left.turnId === right.turnId && left.activeTools === right.activeTools
      );
    },
  );
  return (
    <ThreadWorkspace
      {...props}
      store={store}
      hostId={hostId}
      hotThreadId={hotThreadId}
      hotTurnId={summary?.turnId ?? null}
      hotActiveTools={summary?.activeTools}
    />
  );
}

/**
 * Root workbench. It subscribes to the shared client store through
 * and wires RPC commands, thread subscriptions and committed event
 * application. Query results are invalidated only after a mutation, never for
 * streaming deltas, which arrive over the event stream instead.
 */
export function App({ client, manager }: AppProps) {
  const languagePreference = useBraidSlice(client.store, (state) =>
    normalizeLanguage(state.preferences.language),
  );
  const handleLanguageChange = useCallback(
    (next: Language) => {
      client.store.setPreferences({ language: normalizeLanguage(next) });
    },
    [client.store],
  );
  return (
    <I18nProvider
      language={languagePreference}
      onLanguageChange={handleLanguageChange}
    >
      <AppContent
        client={client}
        manager={manager}
        languagePreference={languagePreference}
        onLanguagePreferenceChange={handleLanguageChange}
      />
    </I18nProvider>
  );
}

function AppContent({
  client,
  manager,
  languagePreference,
  onLanguagePreferenceChange,
}: AppProps & {
  languagePreference: Language;
  onLanguagePreferenceChange: (language: Language) => void;
}) {
  const { language, t } = useI18n();
  const queryClient = useQueryClient();
  const store = client.store;
  const hostId = client.hostId;
  // Each slice keeps its own reference; an update to another host or slice
  // (including streaming hot deltas) never re-renders the root workbench.
  const preferences = useBraidSlice(store, (state) => state.preferences);
  const descriptor = useBraidSlice(
    store,
    (state) => state.hosts[hostId]?.descriptor,
  );
  const pluginsState = useBraidSlice(
    store,
    (state) => state.hosts[hostId]?.plugins ?? EMPTY_PLUGIN_STATE,
  );
  const supportsPlugins = descriptor?.capabilities.supports_plugins === true;
  const pluginsQuery = useQuery({
    queryKey: [
      ...pluginKeys.list(client.hostId).queryKey,
      pluginsState.revision,
    ],
    queryFn: async () => {
      const listPlugins = client.http.listPlugins;
      if (!listPlugins) {
        return {
          revision: pluginsState.revision,
          plugins: [],
          catalog_sources: [],
          catalog_status: null,
        } satisfies PluginListResponse;
      }
      const response = await client.http.listPlugins!();
      client.store.setPlugins(client.hostId, response);
      return response;
    },
    enabled: supportsPlugins && Boolean(client.http.listPlugins),
  });
  const installedPluginCount = countInstalledPlugins(pluginsState.items);
  const pluginUpdateCount = countAvailablePluginUpdates(pluginsState.items);
  const pluginMarketplaceClient = useMemo<PluginMarketplaceClient>(() => {
    const http = client.http;
    const missing = () =>
      Promise.reject(new Error("Plugin actions are unavailable on this host."));
    const refreshPlugins = http.refreshPlugins;
    return {
      listPlugins: () => http.listPlugins?.() ?? missing(),
      ...(refreshPlugins ? { refreshPlugins: () => refreshPlugins() } : {}),
      validatePlugin: (request) => http.validatePlugin?.(request) ?? missing(),
      installPlugin: (request) => http.installPlugin?.(request) ?? missing(),
      enablePlugin: (key) => http.enablePlugin?.(key) ?? missing(),
      disablePlugin: (key) => http.disablePlugin?.(key) ?? missing(),
      updatePlugin: (key, request) =>
        http.updatePlugin?.(key, request) ?? missing(),
      rollbackPlugin: (key) => http.rollbackPlugin?.(key) ?? missing(),
      uninstallPlugin: (key, options) =>
        http.uninstallPlugin?.(key, options) ?? missing(),
      getPluginSettings: (key) => http.getPluginSettings?.(key) ?? missing(),
      updatePluginSettings: (key, request) =>
        http.updatePluginSettings?.(key, request) ?? missing(),
    };
  }, [client.http]);
  const pluginSettingsClient = useMemo<PluginSettingsClient | null>(() => {
    const http = client.http;
    if (!http.getPluginSettings || !http.updatePluginSettings) {
      return null;
    }
    return {
      getPluginSettings: (key) => http.getPluginSettings!(key),
      updatePluginSettings: (key, request) =>
        http.updatePluginSettings!(key, request),
    };
  }, [client.http]);
  const pluginPanelClient = useMemo<PluginPanelClient | null>(() => {
    const http = client.http;
    if (!http.renderPluginPanel || !http.invokePluginPanelAction) {
      return null;
    }
    return {
      renderPluginPanel: (key, panelId, request) =>
        http.renderPluginPanel!(key, panelId, request),
      invokePluginPanelAction: (key, panelId, request) =>
        http.invokePluginPanelAction!(key, panelId, request),
    };
  }, [client.http]);
  const agentTeamSettingsClient =
    useMemo<AgentTeamSettingsClient | null>(() => {
      const http = client.http;
      if (!http.listAgentTeamAgents || !http.listAgentTeamPlaybooks) {
        return null;
      }
      const refreshAgentTeam = () =>
        void queryClient.invalidateQueries({
          queryKey: agentTeamKeys.all(client.hostId),
        });
      return {
        listAgents: () => http.listAgentTeamAgents!(),
        listPlaybooks: () => http.listAgentTeamPlaybooks!(),
        upsertAgent: async (input) => {
          const result = (await client.submit({
            method: "agent_team_agent_upsert",
            input,
            command_id: nextCommandId(),
          })) as { agent: AgentTeamAgentProfile };
          refreshAgentTeam();
          return result.agent;
        },
        resetAgent: async (agentId) => {
          const result = (await client.submit({
            method: "agent_team_agent_reset",
            agent_id: agentId ?? null,
            command_id: nextCommandId(),
          })) as { agents: AgentTeamAgentProfile[] };
          refreshAgentTeam();
          return result.agents;
        },
        deleteAgent: async (agentId) => {
          await client.submit({
            method: "agent_team_agent_delete",
            agent_id: agentId,
            command_id: nextCommandId(),
          });
          refreshAgentTeam();
        },
        previewAgentPrompt: (params) =>
          client.submit({
            method: "agent_team_agent_preview_prompt",
            ...params,
            command_id: nextCommandId(),
          }) as Promise<AgentTeamAgentPreviewPromptResult>,
        updatePolicy: async (params) => {
          const result = (await client.submit({
            method: "agent_team_policy_update",
            ...params,
            command_id: nextCommandId(),
          })) as { policy: AgentTeamPolicy };
          refreshAgentTeam();
          return result.policy;
        },
      };
    }, [client, queryClient]);
  const pluginPaletteCommands = useMemo(
    () => getActivePluginCommands(pluginsState.items, "palette"),
    [pluginsState.items],
  );
  const pluginThreadActionCommands = useMemo(
    () => getActivePluginCommands(pluginsState.items, "thread_actions"),
    [pluginsState.items],
  );
  const pluginSessionContextCommands = useMemo(
    () => getActivePluginCommands(pluginsState.items, "session_context"),
    [pluginsState.items],
  );
  const pluginComposerMentions = useMemo(
    () => getActiveComposerMentions(pluginsState.items),
    [pluginsState.items],
  );
  const handlePluginsChanged = useCallback(
    (response: PluginListResponse) => {
      client.store.setPlugins(client.hostId, response);
      void queryClient.invalidateQueries({
        queryKey: pluginKeys.all(client.hostId),
      });
    },
    [client, queryClient],
  );
  const projects = useBraidSlice(
    store,
    (state) => state.hosts[hostId]?.projects ?? EMPTY_PROJECTS,
  );
  const pendingBrowserAgentOpens = useBraidSlice(
    store,
    (state) =>
      state.hosts[hostId]?.browser.pendingAgentOpens ??
      EMPTY_PENDING_BROWSER_AGENT_OPENS,
  );
  const browserSessions = useBraidSlice(
    store,
    (state) => state.hosts[hostId]?.browser.sessions ?? EMPTY_BROWSER_SESSIONS,
  );
  const browserApprovalsById = useBraidSlice(
    store,
    (state) =>
      state.hosts[hostId]?.browser.approvalsById ?? EMPTY_BROWSER_APPROVALS,
  );
  const browserLeasesBySessionId = useBraidSlice(
    store,
    (state) =>
      state.hosts[hostId]?.browser.leasesBySessionId ?? EMPTY_BROWSER_LEASES,
  );
  const browserSpaces = useBraidSlice(
    store,
    (state) => state.hosts[hostId]?.browser.spaces ?? EMPTY_BROWSER_SPACES,
  );
  const browserSubagentsById = useBraidSlice(
    store,
    (state) =>
      state.hosts[hostId]?.browser.subagentsById ?? EMPTY_BROWSER_SUBAGENTS,
  );
  const hostThreads = useBraidSlice(
    store,
    (state) => state.hosts[hostId]?.threads ?? EMPTY_THREADS,
  );
  const archivedThreads = useBraidSlice(
    store,
    (state) => state.hosts[hostId]?.archivedThreads ?? EMPTY_ARCHIVED_THREADS,
  );
  const workspacesByProject = useBraidSlice(
    store,
    (state) =>
      state.hosts[hostId]?.workspacesByProject ?? EMPTY_WORKSPACES_BY_PROJECT,
  );
  const turnsByThread = useBraidSlice(
    store,
    (state) => state.hosts[hostId]?.turnsByThread ?? EMPTY_TURNS_BY_THREAD,
  );
  const hasOlderTurnsByThread = useBraidSlice(
    store,
    (state) =>
      state.hosts[hostId]?.hasOlderTurnsByThread ?? EMPTY_HAS_OLDER_TURNS,
  );
  const queuedTurnsByThread = useBraidSlice(
    store,
    (state) => state.hosts[hostId]?.queuedTurns ?? EMPTY_QUEUED_TURNS,
  );
  const approvalsByThread = useBraidSlice(
    store,
    (state) =>
      state.hosts[hostId]?.approvalsByThread ?? EMPTY_APPROVALS_BY_THREAD,
  );
  const attachmentsByThread = useBraidSlice(
    store,
    (state) =>
      state.hosts[hostId]?.attachmentsByThread ?? EMPTY_ATTACHMENTS_BY_THREAD,
  );
  const activitiesByThread = useBraidSlice(
    store,
    (state) =>
      state.hosts[hostId]?.activitiesByThread ?? EMPTY_ACTIVITIES_BY_THREAD,
  );
  const subagentRunsByThread = useBraidSlice(
    store,
    (state) =>
      state.hosts[hostId]?.subagentRunsByThread ?? EMPTY_SUBAGENTS_BY_THREAD,
  );
  // Running-task membership only: progress updates for unrelated threads
  // produce an equal set, so they never re-render the root workbench.
  const backgroundRunningThreadIds = useBraidSlice(
    store,
    (state) =>
      runningBackgroundThreadIds(
        state.hosts[hostId]?.backgroundTasksByThread ??
          EMPTY_BACKGROUND_BY_THREAD,
      ),
    sameStringSets,
  );
  const agentTeamWorkersByThread = useBraidSlice(
    store,
    (state) =>
      state.hosts[hostId]?.agentTeamWorkers ??
      EMPTY_AGENT_TEAM_WORKERS_BY_THREAD,
  );
  const workerTurnsByWorker = useBraidSlice(
    store,
    (state) => state.hosts[hostId]?.workerTurns ?? EMPTY_WORKER_TURNS,
  );
  const workerHotSnapshotsByWorker = useBraidSlice(
    store,
    (state) =>
      state.hosts[hostId]?.workerHotSnapshots ?? EMPTY_WORKER_HOT_SNAPSHOTS,
  );
  const agentTeamWorkerEventsByWorker = useBraidSlice(
    store,
    (state) =>
      state.hosts[hostId]?.agentTeamWorkerEvents ?? EMPTY_WORKER_EVENTS,
  );
  const agentTeamWorkerDecisionsByWorker = useBraidSlice(
    store,
    (state) =>
      state.hosts[hostId]?.agentTeamWorkerDecisions ?? EMPTY_WORKER_DECISIONS,
  );
  const threadArtifactsByThread = useBraidSlice(
    store,
    (state) =>
      state.hosts[hostId]?.threadArtifacts ?? EMPTY_THREAD_ARTIFACTS_BY_THREAD,
  );
  const playbookRunsByThread = useBraidSlice(
    store,
    (state) =>
      state.hosts[hostId]?.playbookRuns ?? EMPTY_PLAYBOOK_RUNS_BY_THREAD,
  );
  const agentTeamPolicyByThread = useBraidSlice(
    store,
    (state) =>
      state.hosts[hostId]?.agentTeamPolicyByThread ??
      EMPTY_AGENT_TEAM_POLICY_BY_THREAD,
  );
  const agentTeamPolicyGlobal = useBraidSlice(
    store,
    (state) => state.hosts[hostId]?.agentTeamPolicy ?? null,
  );
  // An archived row never reaches the visible groups or the implicit selection
  // fallback, but an explicit selection may still name one: opening an archived
  // thread from the Archived group shows it read-only without unarchiving it.
  const threads = useMemo(
    () =>
      hostThreads.filter(
        (thread) =>
          thread.archived_at === null || thread.archived_at === undefined,
      ),
    [hostThreads],
  );
  // A finished run stays "Done" on its card until the reader opens that
  // conversation; the marks live in browser storage so a reload keeps them.
  const completionHosts = useBraidSlice(
    store,
    selectCompletionHosts,
    sameCompletionHosts,
  );
  const { marksByHost, markSeen } = useThreadCompletion(completionHosts);
  const hostCompletionMarks = marksByHost[hostId];
  // Conversations with browser-local unsent text keep a Draft card mark.
  const draftThreadIds = useThreadDraftIds();
  // One failure hint per thread for the sidebar peek, reduced from the latest
  // failed turn of the active host's per-thread turn list.
  const threadErrorHints = useMemo<Record<string, ThreadErrorHint>>(() => {
    const hints: Record<string, ThreadErrorHint> = {};
    for (const [threadId, turns] of Object.entries(turnsByThread)) {
      let latest: Turn | null = null;
      for (const turn of turns) {
        if (turn.status !== "failed") {
          continue;
        }
        if (
          latest === null ||
          turn.ordinal > latest.ordinal ||
          (turn.ordinal === latest.ordinal &&
            (turn.finished_at ?? 0) > (latest.finished_at ?? 0))
        ) {
          latest = turn;
        }
      }
      if (latest === null) {
        continue;
      }
      hints[threadId] = {
        reason: turnErrorReason(latest, t),
        code: latest.error_code ?? null,
        ordinal: latest.ordinal,
        finishedAt: latest.finished_at ?? null,
      };
    }
    return hints;
  }, [turnsByThread, language]);
  // The multi-host manager owns its rows outside the single-client store, so a
  // version counter re-reads them whenever the manager reports a change.
  const [hostVersion, refreshManagedHosts] = useReducer(
    (version: number) => version + 1,
    0,
  );
  useEffect(() => {
    if (!manager) return;
    return manager.onUpdate(() => refreshManagedHosts());
  }, [manager]);
  const hostSnapshot = readHostSnapshot(manager, hostVersion);
  const managedHosts = hostSnapshot.hosts;
  const totalPendingApprovals = hostSnapshot.total;
  /** Connection state per managed host, used to refetch reconnected sidebars. */
  const statusByHostId: Record<string, HostConnectionStatus | undefined> = {};
  for (const row of managedHosts) {
    statusByHostId[row.hostId] = row.status;
  }
  // Grouped host rendering activates when the desktop manager exposes
  // per-host clients and has at least one managed host, so a desktop running
  // only the local host still shows its host section; browser runtimes without
  // per-host clients stay on the legacy single-host path.
  const multiHostMode =
    Boolean(manager?.clientForHost) && managedHosts.length > 0;
  /** Resolved client per pooled host in manager order; unpooled rows are absent. */
  const multiHostClientByHostId = new Map<string, BraidClient>();
  if (multiHostMode) {
    for (const row of managedHosts) {
      if (multiHostClientByHostId.has(row.hostId)) continue;
      const hostClient =
        row.hostId === client.hostId
          ? client
          : manager?.clientForHost?.(row.hostId);
      if (hostClient) {
        multiHostClientByHostId.set(row.hostId, hostClient);
      }
    }
    if (!multiHostClientByHostId.has(client.hostId)) {
      multiHostClientByHostId.set(client.hostId, client);
    }
  }
  const sidebarHostIdsKey = multiHostMode
    ? [...multiHostClientByHostId.keys()].join("\n")
    : "";
  const selectSidebarSlices = useCallback(
    (state: BraidState) =>
      selectHostSidebarSlices(
        state,
        sidebarHostIdsKey === "" ? [] : sidebarHostIdsKey.split("\n"),
      ),
    [sidebarHostIdsKey],
  );
  // One keyed subscription reads only the sidebar slices of every available
  // host, so streaming hot deltas never re-render the root workbench.
  const hostSidebarSlices = useBraidSlice(
    store,
    selectSidebarSlices,
    sameHostSidebarSlices,
  );
  /** Chosen project ids; an empty list keeps every project in view. */
  const [filterProjectIds, setFilterProjectIds] = useState<string[]>([]);
  /** Chosen hosts in grouped multi-host mode; empty keeps every host. */
  const [selectedHostIds, setSelectedHostIds] = useState<string[]>([]);
  /** Chosen `${hostId}:${projectId}` keys in grouped multi-host mode. */
  const [selectedProjectKeys, setSelectedProjectKeys] = useState<string[]>([]);
  const archivedRows = useMemo(
    () => Object.values(archivedThreads),
    [archivedThreads],
  );
  // Every known row, archived included, so an explicit selection resolves to
  // the same workspace identity the row reports.
  const knownThreadRows = useMemo(
    () => [...threads, ...archivedRows],
    [threads, archivedRows],
  );
  // A host switch names different project ids, so the previous host's filter
  // would hide every row; the filter starts clear on each host. Grouped
  // multi-host filters belong to the whole sidebar and survive host switches.
  useEffect(() => {
    if (multiHostMode) return;
    setFilterProjectIds([]);
  }, [client.hostId, multiHostMode]);
  // The filter narrows only what the sidebar renders; the workspace keeps its
  // complete project projection so selection and review are unaffected.
  const sidebarThreadsByProject = useMemo(() => {
    const allowed =
      filterProjectIds.length > 0 ? new Set(filterProjectIds) : null;
    return groupThreadsByProject(
      allowed
        ? threads.filter((thread) => allowed.has(thread.project_id))
        : threads,
    );
  }, [filterProjectIds, threads]);
  const noProjectVisible =
    filterProjectIds.length === 0 || filterProjectIds.includes(NO_PROJECT_ID);
  // A fresh draft and a newly created thread both start from the last-used
  // posture the active host can still offer.
  const resolvedComposerDefaults = useMemo(
    () =>
      resolveComposerDefaults(
        preferences.composerDefaults,
        descriptor?.available_providers ?? [],
      ),
    [preferences.composerDefaults, descriptor],
  );
  const resolvedAnalysisRunner = useMemo(
    () =>
      resolveAnalysisRunner(
        preferences.analysisRunner,
        preferences.composerDefaults,
        descriptor?.available_providers ?? [],
      ),
    [preferences.analysisRunner, preferences.composerDefaults, descriptor],
  );
  // The seasonal composer effect defaults on, so a first launch decorates the
  // composer without writing a preference first.
  const seasonalEffects = preferences.appearance?.seasonalEffects ?? true;
  const setSeasonalEffects = (enabled: boolean) => {
    client.store.setPreferences({ appearance: { seasonalEffects: enabled } });
  };

  const { macTitlebar } = useDesktopEnvironment(manager, totalPendingApprovals);
  const theme = useTheme();

  // Warm the lazy right-pane and dialog chunks after first paint so opening
  // one is immediate while the initial workbench bundle stays small.
  useEffect(() => {
    preloadLazyPanels();
  }, []);

  // Pending approvals across every pooled host become reminder rows. The
  // manager owns that list outside the single-client store, so the host version
  // re-derives the rows whenever the pool reports a change.
  const approvalPopoverRows = useMemo(
    () =>
      buildApprovalPopoverRows({
        pending: manager ? manager.pendingApprovals() : [],
        hosts: manager ? manager.hosts() : [],
        threads,
        t,
      }),
    [manager, hostVersion, threads, t, language],
  );
  useApprovalPopover({ manager, entries: approvalPopoverRows });

  /** Sidebar panel handle, so a double-click can restore the default width. */
  const sidebarPanelRef = usePanelRef();
  /** Group element used to translate percent layouts into pixel widths. */
  const groupElementRef = useRef<HTMLDivElement | null>(null);
  /** Review panel handle, so the header toggle can widen and restore it. */
  const drawerPanelRef = usePanelRef();
  /** Whether the review panel currently occupies the widened width. */
  const [paired, setPaired] = useState(false);
  const [layoutMeasured, setLayoutMeasured] = useState(false);
  const [settingsOpen, setSettingsOpen] = useState(false);
  const [settingsCategory, setSettingsCategory] =
    useState<SettingsCategory>("appearance");
  const [settingsContext, setSettingsContext] = useState<HostSettingsContext>({
    scope: "global",
    tab: null,
  });
  const [agentSetupOpen, setAgentSetupOpen] = useState<{
    open: boolean;
    providerId?: string;
  }>({ open: false });
  const [agentSetupSummary, setAgentSetupSummary] =
    useState<AgentSetupSummary | null>(null);
  const [providerRefreshSettled, setProviderRefreshSettled] = useState(false);
  /** Keyboard-invoked command palette visibility. */
  const [paletteOpen, setPaletteOpen] = useState(false);
  const [searchOpen, setSearchOpen] = useState(false);
  /** Project card the settings dialog focuses when opened from its row. */
  const [focusedProjectId, setFocusedProjectId] = useState<string | null>(null);
  const [hostsOpen, setHostsOpen] = useState(false);
  const [sidebarOpen, setSidebarOpen] = useState(true);
  const narrow = useMediaQuery("(max-width: 900px)");
  const [hostDialog, setHostDialog] = useState<HostDialogState | null>(null);
  const [newProjectOpen, setNewProjectOpen] = useState(false);
  const [projectPickerOpen, setProjectPickerOpen] = useState(false);
  const collapsedProjectIds = useMemo<Record<string, boolean>>(() => {
    const map: Record<string, boolean> = {};
    for (const projectId of preferences.sidebar?.collapsedProjects ?? []) {
      map[projectId] = true;
    }
    return map;
  }, [preferences.sidebar?.collapsedProjects]);
  /** Tool page currently replacing the thread workspace, if any. */
  const [toolPage, setToolPage] = useState<AppToolPage | null>(null);
  const pluginsViewOpen = toolPage === "plugins";
  const [toolNavTarget, setToolNavTarget] = useState<ToolNavTarget | null>(
    null,
  );
  const toolWorkflow = useToolWorkflowState(client.hostId);
  /** Host the shell was last rendered for, so a switch runs its landing once. */

  // A tool page and the collapsed-project filter belong to the host that
  // opened them; navigation state resets inside useThreadNavigation.
  const previousHostId = useRef(client.hostId);
  useEffect(() => {
    if (previousHostId.current === client.hostId) {
      return;
    }
    previousHostId.current = client.hostId;
    setToolPage(null);
    setToolNavTarget(null);
    setAgentSetupOpen({ open: false });
    setAgentSetupSummary(null);
    if (multiHostMode) {
      return;
    }
    if (
      (client.store.getState().preferences.sidebar?.collapsedProjects?.length ??
        0) > 0
    ) {
      client.store.setPreferences({ sidebar: { collapsedProjects: [] } });
    }
  }, [client.hostId, multiHostMode]);

  /** Expands a project group so a target conversation becomes visible. */
  const revealProject = (projectId: string) => {
    const scopedId = multiHostMode
      ? hostScopedKey(client.hostId, projectId)
      : projectId;
    const current =
      client.store.getState().preferences.sidebar?.collapsedProjects ?? [];
    if (!current.includes(scopedId)) {
      return;
    }
    client.store.setPreferences({
      sidebar: {
        collapsedProjects: current.filter((id) => id !== scopedId),
      },
    });
  };

  const toggleProjectCollapsed = (
    projectId: string,
    collapsed: boolean,
    targetHostId?: string,
  ) => {
    const scopedId = multiHostMode
      ? hostScopedKey(targetHostId ?? client.hostId, projectId)
      : projectId;
    const current =
      client.store.getState().preferences.sidebar?.collapsedProjects ?? [];
    const hasId = current.includes(scopedId);
    if (collapsed && !hasId) {
      client.store.setPreferences({
        sidebar: { collapsedProjects: [...current, scopedId] },
      });
    } else if (!collapsed && hasId) {
      client.store.setPreferences({
        sidebar: {
          collapsedProjects: current.filter((id) => id !== scopedId),
        },
      });
    }
  };

  /** Restores the default pane width from a double-click on its edge. */
  const resetSidebarWidth = () => {
    const groupWidth =
      groupElementRef.current?.getBoundingClientRect().width ?? 0;
    // Before the shell is measured the panel has no pixel size to reset to;
    // the relative default still restores the same starting proportion.
    if (groupWidth <= 0) {
      sidebarPanelRef.current?.resize(`${DEFAULT_SIDEBAR_PERCENT}%`);
      client.store.setPreferences({
        layout: { sidebarPercent: DEFAULT_SIDEBAR_PERCENT },
      });
      return;
    }
    const width = clampSidebarWidth(
      (groupWidth * DEFAULT_SIDEBAR_PERCENT) / 100,
    );
    sidebarPanelRef.current?.resize(width);
    client.store.setPreferences({ layout: { sidebarWidth: width } });
  };

  // A narrow viewport turns the sidebar into an overlay instead of a pane. The
  // media query is observed so a resize across the breakpoint re-lays out the
  // shell without a reload; widening restores the pane, whose `Show sidebar`
  // control only exists below the breakpoint.
  useEffect(() => {
    if (!narrow) {
      setSidebarOpen(true);
    }
  }, [narrow]);

  // The desktop collapse preference persists across reloads; the narrow
  // overlay keeps its own ephemeral visibility so widening the window restores
  // the pane. Both paths share one toggle for the collapse control and Mod+B.
  const sidebarCollapsed = preferences.layout?.sidebarCollapsed === true;
  const sidebarVisible = narrow ? sidebarOpen : !sidebarCollapsed;
  const setSidebarCollapsed = (collapsed: boolean) => {
    if (narrow) {
      setSidebarOpen(!collapsed);
      return;
    }
    client.store.setPreferences({ layout: { sidebarCollapsed: collapsed } });
  };

  const browserToggleRef = useRef<() => void>(() => {});
  // A shortcut listener outlives individual renders, so it reads the latest
  // handlers through a ref instead of re-registering on every state change.
  const keyboardHandlers = useRef({
    toggleSidebar: () => {},
    back: () => {},
    forward: () => {},
    togglePalette: () => {},
    toggleBrowser: () => {},
    paletteBlocked: false,
  });
  useEffect(() => {
    keyboardHandlers.current = {
      toggleSidebar: () => setSidebarCollapsed(sidebarVisible),
      back: navigateBack,
      forward: navigateForward,
      togglePalette: () => setPaletteOpen((current) => !current),
      toggleBrowser: () => browserToggleRef.current(),
      // A blocking modal already owns the keyboard; Mod+K stays inert.
      paletteBlocked:
        settingsOpen ||
        hostDialog !== null ||
        newProjectOpen ||
        projectPickerOpen,
    };
  });
  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      const modifier = event.metaKey || event.ctrlKey;
      if (
        modifier &&
        event.shiftKey &&
        !event.altKey &&
        event.key.toLowerCase() === "b"
      ) {
        if (!keyboardHandlers.current.paletteBlocked) {
          event.preventDefault();
          keyboardHandlers.current.toggleBrowser();
        }
        return;
      }
      if (modifier && !event.altKey && !event.shiftKey) {
        const key = event.key.toLowerCase();
        if (key === "b") {
          event.preventDefault();
          keyboardHandlers.current.toggleSidebar();
          return;
        }
        if (key === "k") {
          if (keyboardHandlers.current.paletteBlocked) {
            return;
          }
          // Warm the palette chunk before the state update opens it.
          commandPalette.preload();
          event.preventDefault();
          keyboardHandlers.current.togglePalette();
          return;
        }
      }
      if (!event.altKey || event.metaKey || event.ctrlKey) {
        return;
      }
      if (event.key === "ArrowLeft") {
        event.preventDefault();
        keyboardHandlers.current.back();
      } else if (event.key === "ArrowRight") {
        event.preventDefault();
        keyboardHandlers.current.forward();
      }
    };
    document.addEventListener("keydown", onKeyDown);
    return () => document.removeEventListener("keydown", onKeyDown);
  }, []);

  const [commandError, setCommandError] = useState<string | null>(null);
  const [pluginToast, setPluginToast] = useState<PluginToastState | null>(null);
  const [pluginCommandDialog, setPluginCommandDialog] =
    useState<PluginCommandDialogState | null>(null);
  const [selectedThreadSync, setSelectedThreadSync] =
    useState<SelectedThreadSync | null>(null);
  const [threadSyncNonce, setThreadSyncNonce] = useState(0);
  const [browserOpenRequestsByTabId, setBrowserOpenRequestsByTabId] = useState<
    Record<string, BrowserOpenUrlRequest>
  >({});
  const browserOpenRequestIdRef = useRef(0);
  /** Sessions whose first agent open/navigation has already been handled. */
  const agentAutoOpenHandledRef = useRef<Set<string>>(new Set());
  /** Agent sessions whose Browser tab the user closed or detached. */
  const agentDetachedSessionsRef = useRef<Set<string>>(new Set());
  const { followAgent: followBrowserAgent } = useBrowserFollowAgent();

  const sidebarWidth = preferences.layout?.sidebarWidth;
  const sidebarPercent = preferences.layout?.sidebarPercent;

  // react-resizable-panels sizes are percentages of the whole group, so the
  // region right of the sidebar is converted back to a group size here; a
  // hidden sidebar contributes no pixels.
  const drawerSizeForRegion = useCallback(
    (regionPercent: number): string | null => {
      const groupWidth =
        groupElementRef.current?.getBoundingClientRect().width ?? 0;
      const panelPixels = sidebarPanelRef.current?.getSize()?.inPixels;
      const sidebarPixels = sidebarVisible
        ? panelPixels !== undefined && panelPixels > 0
          ? panelPixels
          : (sidebarWidth ??
            (groupWidth * (sidebarPercent ?? DEFAULT_SIDEBAR_PERCENT)) / 100)
        : 0;
      const percent = drawerGroupPercent(
        regionPercent,
        groupWidth,
        sidebarPixels,
      );
      if (percent === null) {
        return null;
      }
      return `${Math.round(percent * 100) / 100}%`;
    },
    [sidebarPercent, sidebarVisible, sidebarWidth],
  );

  const {
    projectsQuery,
    noProjectKey,
    noProjectProject,
    sidebarArchivedThreads,
    sidebarStoredArchivedThreads,
    knownProjects,
    sidebarProjects,
  } = useHostProjections({
    client,
    queryClient,
    projects,
    threads,
    archivedRows,
    filterProjectIds,
  });

  const {
    setAtHome,
    explicitThreadId,
    setExplicitThreadId,
    setExplicitProjectId,
    setNewThreadProjectId,
    selectedProjectId,
    selectedThreadId,
    selectedThread,
    projectThreads,
    threadsByProject,
    newThreadProjectTarget,
    selectThread,
    openNewThreadDraft,
    goToHome,
    navigateBack,
    navigateForward,
    setPendingJump,
  } = useThreadNavigation({
    client,
    threads,
    knownThreadRows,
    knownProjects,
    markSeen,
    revealProject,
    leaveToolPage: () => setToolPage(null),
    manager,
  });
  const turns = selectedThreadId
    ? (turnsByThread[selectedThreadId] ?? EMPTY_TURNS)
    : EMPTY_TURNS;
  const hasOlderTurns = selectedThreadId
    ? (hasOlderTurnsByThread[selectedThreadId] ?? false)
    : false;
  const loadOlderTurns = useCallback(() => {
    if (!selectedThreadId) {
      return;
    }
    void store
      .loadOlderTurns(hostId, selectedThreadId, (query) =>
        client.http.listTurns(selectedThreadId, query),
      )
      .catch(() => undefined);
  }, [client, hostId, selectedThreadId, store]);
  const queuedTurns = selectedThreadId
    ? (queuedTurnsByThread[selectedThreadId] ?? EMPTY_TURNS)
    : EMPTY_TURNS;
  // Every recorded approval reaches the timeline so a resolved tool request
  // keeps its outcome visible for the turn it belongs to; the pending-only
  // surfaces filter for themselves.
  const approvals = selectedThreadId
    ? (approvalsByThread[selectedThreadId] ?? EMPTY_APPROVALS)
    : EMPTY_APPROVALS;
  const attachments = selectedThreadId
    ? (attachmentsByThread[selectedThreadId] ?? EMPTY_ATTACHMENTS)
    : EMPTY_ATTACHMENTS;
  const activities: Activity[] = selectedThreadId
    ? (activitiesByThread[selectedThreadId] ?? EMPTY_ACTIVITIES)
    : EMPTY_ACTIVITIES;
  const subagents: SubagentSummary[] = selectedThreadId
    ? (subagentRunsByThread[selectedThreadId] ?? EMPTY_SUBAGENTS)
    : EMPTY_SUBAGENTS;
  // Only the selected thread's subagent item arrays reach the workbench root,
  // so another background thread's streaming deltas cannot re-render it.
  const subagentItemsByRun = useBraidSlice(
    store,
    (state) => {
      if (!selectedThreadId) {
        return EMPTY_SUBAGENT_ITEMS;
      }
      const host = state.hosts[hostId];
      const runs = host?.subagentRunsByThread?.[selectedThreadId];
      const allItems = host?.subagentItemsByRun;
      if (!runs || !allItems) {
        return EMPTY_SUBAGENT_ITEMS;
      }
      const scoped: Record<string, SubagentItem[]> = {};
      let hasItems = false;
      for (const run of runs) {
        const items = allItems[run.subagent_id];
        if (items !== undefined) {
          scoped[run.subagent_id] = items;
          hasItems = true;
        }
      }
      return hasItems ? scoped : EMPTY_SUBAGENT_ITEMS;
    },
    sameSubagentItemsByRun,
  );
  // Only the selected thread's completion markers reach the workbench root,
  // with membership comparison so unrelated threads never re-render it.
  const subagentHistoryCompleteByRun = useBraidSlice(
    store,
    (state) => {
      if (!selectedThreadId) {
        return EMPTY_SUBAGENT_HISTORY_COMPLETE;
      }
      const host = state.hosts[hostId];
      const runs = host?.subagentRunsByThread?.[selectedThreadId];
      const allComplete = host?.subagentHistoryCompleteByRun;
      if (!runs || !allComplete) {
        return EMPTY_SUBAGENT_HISTORY_COMPLETE;
      }
      const scoped: Record<string, true> = {};
      let hasComplete = false;
      for (const run of runs) {
        if (allComplete[run.subagent_id] === true) {
          scoped[run.subagent_id] = true;
          hasComplete = true;
        }
      }
      return hasComplete ? scoped : EMPTY_SUBAGENT_HISTORY_COMPLETE;
    },
    sameSubagentHistoryCompleteByRun,
  );
  const agentTeamWorkers: AgentTeamWorkerSummary[] = selectedThreadId
    ? (agentTeamWorkersByThread[selectedThreadId] ?? EMPTY_AGENT_TEAM_WORKERS)
    : EMPTY_AGENT_TEAM_WORKERS;
  const threadArtifacts: ThreadArtifact[] = selectedThreadId
    ? (threadArtifactsByThread[selectedThreadId] ?? [])
    : [];
  const playbookRuns: AgentTeamPlaybookRun[] = selectedThreadId
    ? (playbookRunsByThread[selectedThreadId] ?? [])
    : [];
  const agentTeamPolicy: AgentTeamPolicy | null =
    (selectedThreadId
      ? agentTeamPolicyByThread[selectedThreadId]
      : undefined) ??
    agentTeamPolicyGlobal ??
    null;
  // Only the selected thread's background task array reaches the workbench
  // root, so another thread's progress updates never re-render it.
  const backgroundTasks = useBraidSlice(store, (state) =>
    selectedThreadId
      ? (state.hosts[hostId]?.backgroundTasksByThread?.[selectedThreadId] ??
        EMPTY_BACKGROUND_TASKS)
      : EMPTY_BACKGROUND_TASKS,
  );
  // Web browsers must pair before any authenticated host query; desktop and
  // already-paired sessions keep querying immediately.
  const pairingPending = platformMode === "web" && !descriptor && !paired;
  const agentTeamAgentsQuery = useQuery<AgentTeamAgentProfile[]>({
    queryKey: agentTeamKeys.agents(client.hostId).queryKey,
    queryFn: async () => {
      const listAgents = client.http.listAgentTeamAgents;
      if (!listAgents) {
        return [];
      }
      return await listAgents();
    },
    enabled: Boolean(client.http.listAgentTeamAgents) && !pairingPending,
  });
  const agentTeamAgents = agentTeamAgentsQuery.data ?? EMPTY_AGENT_TEAM_AGENTS;
  const agentTeamPlaybooksQuery = useQuery<AgentTeamPlaybookDefinition[]>({
    queryKey: agentTeamKeys.playbooks(client.hostId).queryKey,
    queryFn: async () => {
      const listPlaybooks = client.http.listAgentTeamPlaybooks;
      if (!listPlaybooks) {
        return [];
      }
      return await listPlaybooks();
    },
    enabled: Boolean(client.http.listAgentTeamPlaybooks) && !pairingPending,
  });
  const agentTeamPlaybooks = agentTeamPlaybooksQuery.data ?? [];
  const activeTurn =
    turns.find((turn) => ACTIVE_STATUSES.has(turn.status)) ?? undefined;
  useTrayMenu({
    client,
    manager,
    managedHosts,
    descriptor,
    projects,
    projectsData: projectsQuery.data,
    projectsPending: projectsQuery.isPending,
    totalPendingApprovals,
  });

  const sidebarWorkspaces = useSidebarWorkspaces({
    client,
    projects,
    noProjectProject,
  });

  const workspacesQuery = useQuery({
    queryKey: workspaceKeys.byProject(client.hostId, selectedProjectId ?? "")
      .queryKey,
    queryFn: () =>
      client.http.listWorkspaces
        ? client.http.listWorkspaces(selectedProjectId ?? "")
        : Promise.resolve([] as Workspace[]),
    enabled: selectedProjectId !== null,
  });

  // Committed `workspace_updated` events land in the store immediately, while
  // the HTTP projection lags until it is refetched; the store therefore wins
  // for a row both sources know so a status change is visible at once.
  const knownWorkspaces = useMemo(() => {
    const byId = new Map<string, Workspace>();
    for (const row of workspacesQuery.data ?? []) {
      byId.set(row.workspace_id, row);
    }
    for (const row of workspacesByProject[selectedProjectId ?? ""] ?? []) {
      byId.set(row.workspace_id, row);
    }
    return [...byId.values()];
  }, [workspacesByProject, selectedProjectId, workspacesQuery.data]);

  const sidebarWorkspacesById = useMemo(() => {
    const byId: Record<string, Workspace> = {};
    for (const row of sidebarWorkspaces) {
      byId[row.workspace_id] = row;
    }
    for (const row of workspacesQuery.data ?? []) {
      byId[row.workspace_id] = row;
    }
    for (const rows of Object.values(workspacesByProject)) {
      for (const row of rows) {
        byId[row.workspace_id] = row;
      }
    }
    return byId;
  }, [workspacesByProject, sidebarWorkspaces, workspacesQuery.data]);

  const activeHostName =
    managedHosts.find((row) => row.hostId === client.hostId)?.displayName ??
    descriptor?.display_name ??
    client.hostId;

  // The session context panel mirrors the active host's connection state the
  // switcher already reports. Browser mode has one peer it is already talking
  // to, so a present descriptor means connected.
  const activeHostStatus: HostConnectionStatus | undefined =
    managedHosts.find((row) => row.hostId === client.hostId)?.status ??
    (descriptor ? "connected" : undefined);

  // Grouped host sections follow manager row order. Hosts with a pooled client
  // read their own store slices; unpooled or credential-failed rows render a
  // status-only section with the reason and no rows. The active host keeps its
  // existing per-thread maps while inactive hosts receive only their own
  // derived sets, so no active-host map leaks across a host boundary.
  const allHostGroups = useMemo<SidebarHostGroup[]>(() => {
    if (!multiHostMode) {
      return [];
    }
    const statusLabel = (status: HostConnectionStatus): string =>
      t(HOST_STATUS_LABEL_KEYS[status]);
    const unavailableReason = (row: HostSwitcherHost): string => {
      if (row.credentialError) {
        return row.credentialError;
      }
      if (!row.enabled) {
        return t("Disabled. Enable this host to use it again.");
      }
      if (row.status === "incompatible") {
        return t("Incompatible");
      }
      if (row.status === "offline") {
        return t("Offline");
      }
      if (row.status === "reconnecting") {
        return t("Reconnecting");
      }
      if (row.status === "connecting") {
        return t("Connecting");
      }
      return t("Unavailable");
    };
    const buildGroup = (row: HostSwitcherHost): SidebarHostGroup => {
      const groupHostId = row.hostId;
      const isActive = groupHostId === client.hostId;
      const kind = row.kind === "local_embedded" ? "local" : "remote";
      const displayName =
        row.displayName.trim() || (isActive ? activeHostName : groupHostId);
      const hostClient = multiHostClientByHostId.get(groupHostId);
      if (!hostClient) {
        return {
          hostId: groupHostId,
          displayName,
          kind,
          kindLabel: t(kind === "local" ? "Local" : "Remote"),
          status: row.status,
          statusLabel: statusLabel(row.status),
          projects: [],
          threads: [],
          archivedThreads: [],
          unavailableReason: unavailableReason(row),
        };
      }
      const slice = hostSidebarSlices[groupHostId] ?? EMPTY_HOST_SIDEBAR_SLICE;
      return {
        hostId: groupHostId,
        displayName,
        kind,
        kindLabel: t(kind === "local" ? "Local" : "Remote"),
        status: row.status,
        statusLabel: statusLabel(row.status),
        projects:
          isActive && slice.projects.length === 0
            ? knownProjects
            : slice.projects,
        threads: nonArchivedThreads(slice.threads),
        archivedThreads: Object.values(slice.archivedThreads),
        noProjectProject: isActive ? noProjectProject : null,
        workspacesById: isActive
          ? sidebarWorkspacesById
          : flattenWorkspacesById(slice.workspacesByProject),
        activitiesByThread: isActive ? activitiesByThread : undefined,
        turnsByThread: isActive ? turnsByThread : undefined,
        doneThreadTimes: isActive
          ? hostCompletionMarks
          : marksByHost[groupHostId],
        backgroundRunningThreadIds: isActive
          ? backgroundRunningThreadIds
          : slice.backgroundRunningThreadIds,
        agentTeamWorkersByThread: isActive
          ? agentTeamWorkersByThread
          : slice.agentTeamWorkersByThread,
        draftThreadIds,
      };
    };
    const seen = new Set<string>();
    const groups: SidebarHostGroup[] = [];
    for (const row of managedHosts) {
      if (seen.has(row.hostId)) {
        continue;
      }
      seen.add(row.hostId);
      groups.push(buildGroup(row));
    }
    // Keep the active client's section even while manager rows still lag.
    if (!seen.has(client.hostId)) {
      groups.push(
        buildGroup({
          hostId: client.hostId,
          displayName: activeHostName,
          kind:
            descriptor?.kind === "remote_headless"
              ? "remote_headless"
              : "local_embedded",
          status: activeHostStatus ?? "offline",
          pendingApprovals: 0,
          enabled: true,
        }),
      );
    }
    return groups;
  }, [
    activitiesByThread,
    activeHostName,
    activeHostStatus,
    agentTeamWorkersByThread,
    backgroundRunningThreadIds,
    client.hostId,
    descriptor?.kind,
    draftThreadIds,
    hostCompletionMarks,
    hostSidebarSlices,
    knownProjects,
    managedHosts,
    marksByHost,
    multiHostClientByHostId,
    multiHostMode,
    noProjectProject,
    sidebarWorkspacesById,
    t,
    turnsByThread,
  ]);

  // Grouped filters intersect the selected hosts with selected
  // `${hostId}:${projectId}` keys. Hidden project keys stay in state, so
  // switching host chips never drops a selection the operator made elsewhere.
  const filteredHostGroups = useMemo<SidebarHostGroup[]>(() => {
    if (!multiHostMode) {
      return [];
    }
    const allowedHosts =
      selectedHostIds.length > 0 ? new Set(selectedHostIds) : null;
    const projectFilterActive = selectedProjectKeys.length > 0;
    const result: SidebarHostGroup[] = [];
    for (const group of allHostGroups) {
      if (allowedHosts && !allowedHosts.has(group.hostId)) {
        continue;
      }
      if (!projectFilterActive) {
        result.push(group);
        continue;
      }
      if (group.unavailableReason) {
        continue;
      }
      const prefix = `${group.hostId}:`;
      const selectedProjects = new Set(
        selectedProjectKeys
          .filter((key) => key.startsWith(prefix))
          .map((key) => key.slice(prefix.length)),
      );
      const projects = group.projects.filter((project) =>
        selectedProjects.has(project.project_id),
      );
      const threads = group.threads.filter((thread) =>
        selectedProjects.has(thread.project_id),
      );
      const archivedThreads = group.archivedThreads?.filter((thread) =>
        selectedProjects.has(thread.project_id),
      );
      if (
        projects.length === 0 &&
        threads.length === 0 &&
        (archivedThreads?.length ?? 0) === 0
      ) {
        continue;
      }
      result.push({ ...group, projects, threads, archivedThreads });
    }
    return result;
  }, [allHostGroups, multiHostMode, selectedHostIds, selectedProjectKeys]);

  // Host chips and project rows of the multi-host filter popup mirror every
  // managed row, including disabled or credential-failed ones.
  const filterHostGroups = useMemo<SidebarProjectFilterHostGroup[]>(() => {
    if (!multiHostMode) {
      return [];
    }
    const rowsById = new Map(managedHosts.map((row) => [row.hostId, row]));
    return allHostGroups.map((group) => {
      const row = rowsById.get(group.hostId);
      return {
        hostId: group.hostId,
        displayName: group.displayName,
        status: group.status,
        enabled: row?.enabled ?? true,
        credentialError: row?.credentialError ?? null,
        projects: group.projects,
      };
    });
  }, [allHostGroups, managedHosts, multiHostMode]);

  // Search covers every connected client-backed host; offline and unavailable
  // hosts are excluded. Loaded rows let a host without the search route still
  // answer from its cached conversations.
  const searchHostSources = useMemo<ThreadSearchHostSource[]>(() => {
    if (!multiHostMode) {
      return [];
    }
    const sources: ThreadSearchHostSource[] = [];
    for (const group of allHostGroups) {
      if (group.status !== "connected" || group.unavailableReason) {
        continue;
      }
      const hostClient = multiHostClientByHostId.get(group.hostId);
      if (!hostClient) {
        continue;
      }
      const isActive = group.hostId === client.hostId;
      const slice = hostSidebarSlices[group.hostId];
      const rows = isActive
        ? knownThreadRows
        : [
            ...nonArchivedThreads(slice?.threads ?? EMPTY_THREADS),
            ...Object.values(slice?.archivedThreads ?? EMPTY_ARCHIVED_THREADS),
          ];
      sources.push({
        hostId: group.hostId,
        hostLabel: group.displayName,
        http: hostClient.http,
        loadedThreads: uniqueThreadRows(rows),
        projects: group.projects,
      });
    }
    return sources;
  }, [
    allHostGroups,
    client.hostId,
    hostSidebarSlices,
    knownThreadRows,
    multiHostClientByHostId,
    multiHostMode,
  ]);

  const selectedThreadHasSnapshot = selectedThreadId
    ? Object.hasOwn(turnsByThread, selectedThreadId)
    : false;
  const selectedThreadTurns = selectedThreadId
    ? turnsByThread[selectedThreadId]
    : undefined;
  const selectedThreadSyncPhase =
    selectedThreadSync?.threadId === selectedThreadId
      ? selectedThreadSync.phase
      : null;
  const selectedStepsLoading = Boolean(
    selectedThread &&
      selectedThreadId &&
      typeof client.subscribeThread === "function" &&
      selectedThreadSyncPhase !== "error" &&
      selectedThreadSyncPhase !== "ready" &&
      !selectedThreadHasSnapshot,
  );
  const selectedStepsStale = Boolean(
    selectedThread &&
      selectedThreadId &&
      (selectedThreadSyncPhase === "error" ||
        (activeHostStatus !== undefined && activeHostStatus !== "connected")),
  );
  const retrySelectedThread = useCallback(() => {
    if (!selectedThreadId) {
      return;
    }
    setThreadSyncNonce((nonce) => nonce + 1);
  }, [selectedThreadId]);
  // A fresh authoritative snapshot (reconnect or resync replacing the turns
  // slice) is proof the subscription is healthy again, so the stale warning
  // clears without a Retry click; an uncached first-load failure has no slice
  // and keeps its error phase until Retry settles.
  useEffect(() => {
    if (!selectedThreadId || selectedThreadTurns === undefined) {
      return;
    }
    setSelectedThreadSync((current) =>
      current?.threadId === selectedThreadId && current.phase === "error"
        ? { threadId: selectedThreadId, phase: "ready" }
        : current,
    );
  }, [selectedThreadId, selectedThreadTurns]);

  // The Branch menu offers an isolated checkout only where the host can create
  // one. The probe reads the working tree, so a repository initialized after the
  // project was registered becomes selectable without a reload; an older host
  // without the route leaves the entry enabled.
  const repositoryProjectId =
    selectedThread?.project_id ?? newThreadProjectTarget;
  const repositoryQuery = useQuery({
    queryKey: [
      client.hostId,
      "project",
      "repository",
      repositoryProjectId ?? "",
    ],
    queryFn: () =>
      client.http.getProjectRepository?.(repositoryProjectId ?? "") ??
      Promise.resolve(null),
    enabled: Boolean(
      repositoryProjectId &&
        repositoryProjectId !== NO_PROJECT_ID &&
        client.http.getProjectRepository,
    ),
  });
  const repositoryAvailable = repositoryQuery.data?.is_repository;
  // The draft branch picker lists the target project's local branches. A host
  // that already says the root is not a repository skips the read entirely.
  const projectBranchesQuery = useQuery({
    queryKey: projectBranchesKeys.byProject(
      client.hostId,
      newThreadProjectTarget ?? "",
    ).queryKey,
    queryFn: () =>
      client.http.getProjectBranches?.(newThreadProjectTarget ?? "") ??
      Promise.resolve(null),
    enabled: Boolean(
      newThreadProjectTarget &&
        newThreadProjectTarget !== NO_PROJECT_ID &&
        repositoryAvailable !== false &&
        client.http.getProjectBranches,
    ),
    staleTime: 15_000,
  });

  const workspaceFor = (thread: Thread): Workspace => {
    const projectId = thread.project_id || selectedProjectId || "";
    const known = knownWorkspaces.find(
      (candidate) => candidate.workspace_id === thread.workspace_id,
    );
    return known ?? placeholderWorkspace(thread, projectId);
  };

  const workspace = selectedThread ? workspaceFor(selectedThread) : null;
  // The composer's FILES group searches the thread's live workspace, or the
  // draft target project's root before a thread workspace binds one.
  const composerSearchFiles = useMemo(() => {
    const projectId =
      selectedThread?.project_id ?? newThreadProjectTarget ?? null;
    const workspaceId =
      workspace?.workspace_id && workspace.worktree_path
        ? workspace.workspace_id
        : null;
    const searchWorkspace = client.http.searchWorkspaceFiles;
    const searchProject = client.http.searchProjectFiles;
    if (workspaceId && searchWorkspace) {
      return (query: string) => searchWorkspace(workspaceId, query, 20);
    }
    if (projectId && projectId !== NO_PROJECT_ID && searchProject) {
      return (query: string) => searchProject(projectId, query, 20);
    }
    return undefined;
  }, [
    client,
    newThreadProjectTarget,
    selectedThread?.project_id,
    workspace?.workspace_id,
    workspace?.worktree_path,
  ]);
  // A draft has no thread workspace yet, so its branch control follows the
  // target project's main checkout when this host has loaded it and otherwise
  // the registered default branch. The hidden space keeps its branch hidden.
  const draftProject = knownProjects.find(
    (project) => project.project_id === newThreadProjectTarget,
  );
  const draftBranch =
    draftProject === undefined
      ? undefined
      : knownWorkspaces
          .find(
            (candidate) =>
              candidate.project_id === draftProject.project_id &&
              candidate.kind === "main",
          )
          ?.branch_name.trim() ||
        draftProject.default_branch.trim() ||
        undefined;
  // A file restore rewrites the checkout, so it is only safe when this thread
  // is the sole owner of an active isolated worktree.
  const workspaceExclusive = Boolean(
    workspace &&
      workspace.kind === "worktree" &&
      workspace.status === "active" &&
      projectThreads.filter(
        (thread) => thread.workspace_id === workspace.workspace_id,
      ).length === 1,
  );

  // The native folder picker is reachable only from the local desktop host;
  // browser and remote hosts register through the modal's path or browser.
  const localDesktopHost =
    platformMode === "desktop" && descriptor?.kind === "local_embedded";

  const {
    tabs: workbenchTabs,
    activeTabId,
    drawerOpen,
    drawerExpanded,
    drawerProjectId,
    drawerTargetVisible,
    scopeKey: workbenchScopeKey,
    tabsByScope,
    diffActive,
    drawerFiles,
    activateTab,
    closeTab,
    closeOtherTabs,
    closeTabsToRight,
    closeAllTabs,
    toggleReviewTab,
    toggleFilesTab,
    openDiff,
    openFiles,
    canOpenFiles,
    canOpenDiff,
    openFile: openFileInTab,
    openSubagent,
    openAgentTeamWorker,
    openAgentTeamWorkerDiff,
    openPluginPanel,
    openBackgroundTask,
    openToolCall,
    openBlob,
    openAttachment,
    canOpenBrowser,
    openBrowserTab,
    resolveBrowserSession,
    setBrowserTabTitle,
    setBrowserTabFavicon,
    toggleDrawerWidth,
    closeNarrowDrawer,
  } = useReviewDrawer({
    client,
    toolPage,
    selectedThread,
    selectedProjectId,
    workspace,
    knownProjects,
    plugins:
      supportsPlugins && pluginsState.loaded ? pluginsState.items : undefined,
    drawerSizeForRegion,
    drawerPanelRef,
  });

  // The workspace breadcrumb names the project the pane shows: the selected
  // thread's project, or the pending New Thread target while a draft is open.
  // The pending target is what the composer below it shows, so a startup or
  // toolbar draft names No Project there instead of the fallback selection.
  // The hidden No Project space is absent from `knownProjects` and carries the
  // composer's own fixed label until the host reports its row; a real project
  // no list knows yet stays unnamed instead of showing a raw id.
  const headerProjectId = selectedThread?.project_id ?? newThreadProjectTarget;
  const headerProjectName = headerProjectId
    ? headerProjectId === NO_PROJECT_ID
      ? (noProjectProject?.name ?? t("No Project"))
      : knownProjects.find((project) => project.project_id === headerProjectId)
          ?.name
    : undefined;
  const headerProject =
    headerProjectId && headerProjectName
      ? { projectId: headerProjectId, projectName: headerProjectName }
      : null;
  const headerProjectPath = headerProjectId
    ? headerProjectId === NO_PROJECT_ID
      ? noProjectProject?.root_path
      : knownProjects.find((project) => project.project_id === headerProjectId)
          ?.root_path
    : undefined;

  const browserProjectName = useMemo(
    () =>
      headerProject?.projectName ??
      (drawerProjectId === NO_PROJECT_ID ? noProjectProject?.name : undefined),
    [drawerProjectId, headerProject?.projectName, noProjectProject?.name],
  );

  // Agent-owned browser tabs keep their live surface mounted across
  // conversation, tool-page and panel-visibility switches so the Electron
  // webview stays attached and agent control continues; tabs from other
  // scopes render as parked hidden surfaces and return without remounting.
  const workbenchHostKey = client.hostId ?? "local";
  const { parkedBrowserTabs, hasPersistentBrowserTabs } = useMemo(() => {
    const sessionsById = new Map(
      browserSessions.map((session) => [session.session_id, session]),
    );
    const spacesById = new Map(
      browserSpaces.map((space) => [space.space_id, space]),
    );
    const threadProjectById = new Map(
      knownThreadRows.map((row) => [row.thread_id, row.project_id]),
    );
    const parked: BrowserTab[] = [];
    let persistentCount = 0;
    for (const [scopeKey, scoped] of Object.entries(tabsByScope)) {
      for (const tab of scoped.tabs) {
        if (tab.kind !== "browser" || !tab.sessionId) {
          continue;
        }
        const session = sessionsById.get(tab.sessionId);
        if (
          !session ||
          session.status === "closed" ||
          session.status === "crashed"
        ) {
          continue;
        }
        const lease = browserLeasesBySessionId[tab.sessionId] ?? null;
        const activeAgentLease =
          lease?.status === "active" && lease.owner_kind === "agent";
        const runningSubagent = Object.values(browserSubagentsById).some(
          (run) =>
            run.session_id === tab.sessionId &&
            run.status !== "completed" &&
            run.status !== "failed" &&
            run.status !== "cancelled" &&
            run.status !== "unknown",
        );
        if (!activeAgentLease && !runningSubagent) {
          continue;
        }
        persistentCount += 1;
        if (scopeKey === workbenchScopeKey) {
          continue;
        }
        const scopeThreadId = scopeKey.startsWith(`thread:${workbenchHostKey}:`)
          ? scopeKey.slice(`thread:${workbenchHostKey}:`.length)
          : null;
        const threadId =
          tab.threadId !== undefined
            ? tab.threadId
            : (session.thread_id ?? scopeThreadId);
        const projectId =
          tab.projectId ??
          (threadId ? threadProjectById.get(threadId) : undefined) ??
          spacesById.get(session.space_id)?.project_id ??
          null;
        parked.push({ ...tab, threadId, projectId });
      }
    }
    return {
      parkedBrowserTabs: parked,
      hasPersistentBrowserTabs: persistentCount > 0,
    };
  }, [
    browserLeasesBySessionId,
    browserSessions,
    browserSpaces,
    browserSubagentsById,
    knownThreadRows,
    tabsByScope,
    workbenchHostKey,
    workbenchScopeKey,
  ]);

  const browserClient = useMemo(() => {
    if (!client.baseUrl) {
      return null;
    }
    return new BrowserClient({
      baseUrl: client.baseUrl,
      token: client.ptyToken,
      wsUrl: client.wsUrl,
    });
  }, [client.baseUrl, client.ptyToken, client.wsUrl]);

  // Local desktop hosts render browser pages in Electron <webview> guests;
  // remote/headless hosts keep the streamed canvas surface.
  const nativeBrowserSurface = useMemo(
    () =>
      platformMode === "desktop" &&
      descriptor?.kind === "local_embedded" &&
      hasDesktopBrowserBridge(),
    [descriptor?.kind],
  );

  const activeWorkbenchTab = useMemo(
    () =>
      workbenchTabs.find((tab) => tab.id === activeTabId) ??
      (workbenchTabs.length > 0
        ? workbenchTabs[workbenchTabs.length - 1]
        : null),
    [activeTabId, workbenchTabs],
  );

  // Pending link targets belong to the scope that clicked them; switching host,
  // thread or project drops them instead of firing in another conversation.
  useEffect(() => {
    setBrowserOpenRequestsByTabId({});
  }, [client.hostId, selectedThreadId, drawerProjectId]);

  const openNewBrowserTab = useCallback(
    (options?: {
      sessionId?: string | null;
      title?: string;
      agent?: boolean;
      threadId?: string | null;
    }): string | null => {
      if (!canOpenBrowser) {
        return null;
      }
      setToolPage(null);
      setToolNavTarget(null);
      return openBrowserTab({
        sessionId: options?.sessionId ?? null,
        projectId: drawerProjectId,
        threadId: options?.threadId ?? selectedThread?.thread_id ?? null,
        title:
          options?.title ??
          (browserProjectName ? `Browser · ${browserProjectName}` : "Browser"),
        agent: options?.agent ?? false,
      });
    },
    [
      browserProjectName,
      canOpenBrowser,
      drawerProjectId,
      openBrowserTab,
      selectedThread?.thread_id,
    ],
  );

  const openOrFocusBrowserTab = useCallback(() => {
    if (!canOpenBrowser) {
      return;
    }
    // A tool page replaces the workspace pane, so leave it before focusing
    // the workbench browser tab; otherwise the tab would open behind it.
    setToolPage(null);
    setToolNavTarget(null);
    const browserTab =
      activeWorkbenchTab?.kind === "browser"
        ? activeWorkbenchTab
        : [...workbenchTabs].reverse().find((tab) => tab.kind === "browser");
    if (browserTab) {
      activateTab(browserTab.id);
      return;
    }
    openNewBrowserTab();
  }, [
    activateTab,
    activeWorkbenchTab,
    canOpenBrowser,
    openNewBrowserTab,
    workbenchTabs,
  ]);

  const openHumanBrowserUrl = useCallback(
    (
      url: string,
      edit?: { threadId: string; annotation: ComposerAnnotation },
    ): boolean => {
      if (!canOpenBrowser || !isHttpUrl(url)) {
        return false;
      }
      // A tool page replaces the workspace pane, so leave it before focusing
      // the workbench browser tab; otherwise the tab would open behind it.
      setToolPage(null);
      setToolNavTarget(null);
      const threadKey = selectedThread?.thread_id ?? null;
      const existingHumanTab =
        activeWorkbenchTab?.kind === "browser" &&
        activeWorkbenchTab.sessionId &&
        !activeWorkbenchTab.agent &&
        (activeWorkbenchTab.threadId ?? null) === threadKey
          ? activeWorkbenchTab
          : [...workbenchTabs]
              .reverse()
              .find(
                (tab) =>
                  tab.kind === "browser" &&
                  Boolean(tab.sessionId) &&
                  !tab.agent &&
                  (tab.threadId ?? null) === threadKey,
              );
      const tabId = existingHumanTab
        ? existingHumanTab.id
        : openBrowserTab({
            sessionId: null,
            projectId: drawerProjectId,
            threadId: threadKey,
            title: browserProjectName
              ? `Browser · ${browserProjectName}`
              : "Browser",
          });
      if (!tabId) {
        return false;
      }
      if (existingHumanTab) {
        activateTab(existingHumanTab.id);
      }
      setBrowserOpenRequestsByTabId((current) => ({
        ...current,
        [tabId]: {
          id: ++browserOpenRequestIdRef.current,
          url,
          tabId,
          ...(edit ? { editAnnotation: edit } : {}),
        },
      }));
      return true;
    },
    [
      activeWorkbenchTab,
      activateTab,
      browserProjectName,
      canOpenBrowser,
      drawerProjectId,
      openBrowserTab,
      selectedThread?.thread_id,
      workbenchTabs,
    ],
  );

  const openSessionLink = useCallback(
    (url: string): boolean => openHumanBrowserUrl(url),
    [openHumanBrowserUrl],
  );

  const openAnnotationEditor = useCallback(
    (annotation: ComposerAnnotation): boolean => {
      const threadId = selectedThread?.thread_id;
      if (!threadId) {
        return false;
      }
      return openHumanBrowserUrl(annotation.url, {
        threadId,
        annotation,
      });
    },
    [openHumanBrowserUrl, selectedThread?.thread_id],
  );

  // Switching conversations from a browser-session event must always see the
  // latest navigation callbacks and known rows without invalidating the
  // event callbacks on every render.
  const selectThreadRef = useRef(selectThread);
  selectThreadRef.current = selectThread;
  const knownThreadRowsRef = useRef(knownThreadRows);
  knownThreadRowsRef.current = knownThreadRows;

  const openBrowserSession = useCallback(
    (
      sessionId: string,
      agentFlag?: boolean,
      projectIdOverride?: string | null,
    ) => {
      agentAutoOpenHandledRef.current.add(
        browserSessionKey(client.hostId, sessionId),
      );
      agentDetachedSessionsRef.current.delete(
        browserSessionKey(client.hostId, sessionId),
      );
      const browser = client.store.getState().hosts[client.hostId]?.browser;
      const session = browser?.sessions.find(
        (candidate) => candidate.session_id === sessionId,
      );
      const space = browser?.spaces.find(
        (candidate) => candidate.space_id === session?.space_id,
      );
      const lease = browser?.leasesBySessionId[sessionId] ?? null;
      const threadId = session?.thread_id ?? null;
      const ownerThread =
        threadId !== null
          ? knownThreadRowsRef.current.find(
              (candidate) => candidate.thread_id === threadId,
            )
          : undefined;
      const projectId =
        ownerThread?.project_id ??
        space?.project_id ??
        projectIdOverride ??
        drawerProjectId ??
        null;
      // A conversation-bound browser session belongs to the conversation that
      // opened it. Switch to that conversation's detail first so the browser
      // never binds to whichever conversation happened to be on screen.
      if (threadId !== null && threadId !== selectedThreadId) {
        selectThreadRef.current(threadId, projectId ?? NO_PROJECT_ID);
        if (!ownerThread) {
          setPendingJump({
            hostId: client.hostId,
            threadId,
            workspaceId: null,
            projectId,
          });
        }
        setToolPage(null);
        setToolNavTarget(null);
      } else {
        // A tool page replaces the workspace pane, so leave it only when the
        // session's own scope is visible here; background auto-opens keep the
        // current conversation untouched.
        const isCurrentScope =
          threadId !== null
            ? threadId === selectedThreadId
            : selectedThreadId === null &&
              projectId !== null &&
              projectId === drawerProjectId;
        if (isCurrentScope) {
          setToolPage(null);
          setToolNavTarget(null);
        }
      }
      const agent =
        agentFlag === true ||
        Boolean(
          browser &&
            (Object.values(browser.subagentsById).some(
              (run) => run.session_id === sessionId,
            ) ||
              (lease?.status === "active" && lease.owner_kind === "agent")),
        );
      openBrowserTab({
        sessionId,
        projectId,
        threadId,
        title: session?.title.trim() || session?.url.trim() || "Browser",
        agent,
      });
    },
    [
      client.hostId,
      client.store,
      drawerProjectId,
      openBrowserTab,
      selectedThreadId,
    ],
  );

  // The Electron browser hub can only drive a session whose sandboxed <webview>
  // guest is mounted by the renderer. A remount request must never switch the
  // user's conversation or reopen a tab the user detached: it follows the same
  // non-stealing policy as agent opens.
  const handleSessionRemountRequested = useCallback(
    (sessionId: string) => {
      const browser = client.store.getState().hosts[client.hostId]?.browser;
      const session = browser?.sessions.find(
        (candidate) => candidate.session_id === sessionId,
      );
      if (
        !session ||
        session.status === "closed" ||
        session.status === "crashed"
      ) {
        return;
      }
      const space = browser?.spaces.find(
        (candidate) => candidate.space_id === session.space_id,
      );
      const threadId = session.thread_id ?? null;
      const ownerThread =
        threadId !== null
          ? knownThreadRowsRef.current.find(
              (candidate) => candidate.thread_id === threadId,
            )
          : undefined;
      const projectId = ownerThread?.project_id ?? space?.project_id ?? null;
      const title = session.title.trim() || session.url.trim() || "Browser";
      const sessionKey = browserSessionKey(client.hostId, sessionId);
      const detached = agentDetachedSessionsRef.current.has(sessionKey);
      const sameScope =
        threadId !== null
          ? threadId === selectedThreadId
          : selectedThreadId === null &&
            projectId !== null &&
            projectId !== NO_PROJECT_ID &&
            projectId === drawerProjectId;
      const activeTab = activeWorkbenchTab;
      const activeTabIsSession =
        activeTab?.kind === "browser" && activeTab.sessionId === sessionId;
      const anotherTabActive = activeTab !== null && !activeTabIsSession;
      const canFocus =
        followBrowserAgent &&
        sameScope &&
        !detached &&
        !isEditableElementFocused() &&
        toolPage === null &&
        !anotherTabActive;
      if (!canFocus) {
        return;
      }
      agentAutoOpenHandledRef.current.add(sessionKey);
      openBrowserTab({
        sessionId,
        projectId,
        threadId,
        title,
        agent: true,
      });
    },
    [
      activeWorkbenchTab,
      client,
      drawerProjectId,
      followBrowserAgent,
      openBrowserTab,
      selectedThreadId,
      toolPage,
    ],
  );

  useEffect(() => {
    if (!hasDesktopBrowserBridge()) {
      return;
    }
    return getDesktopBrowserBridge().onEvent((message) => {
      if (!message || typeof message !== "object") {
        return;
      }
      const event = message as { type?: unknown; session_id?: unknown };
      if (
        event.type !== "session_remount_requested" ||
        typeof event.session_id !== "string" ||
        !event.session_id
      ) {
        return;
      }
      handleSessionRemountRequested(event.session_id);
    });
  }, [handleSessionRemountRequested]);

  // An agent-opened or agent-navigated session never steals the user's
  // conversation. Its pending open stays queued until the user is in the
  // session's own visible scope, where it opens/focuses the Browser tab at
  // most once while the user is not typing and no other tab or tool page is
  // blocking.
  useEffect(() => {
    if (pendingBrowserAgentOpens.length === 0) {
      return;
    }
    const browser = client.store.getState().hosts[client.hostId]?.browser;
    const sessions = browser?.sessions ?? [];
    const spaces = browser?.spaces ?? [];
    const consumedIds: string[] = [];
    const targets: Array<{
      sessionId: string;
      threadId: string | null;
      projectId: string | null;
      title: string;
    }> = [];
    for (const entry of pendingBrowserAgentOpens) {
      const session = sessions.find(
        (candidate) => candidate.session_id === entry.sessionId,
      );
      if (
        !session ||
        session.status === "closed" ||
        session.status === "crashed"
      ) {
        consumedIds.push(entry.sessionId);
        continue;
      }
      const projectId =
        entry.projectId ??
        spaces.find((space) => space.space_id === session.space_id)
          ?.project_id ??
        null;
      const threadId = session.thread_id ?? null;
      if (
        threadId === null &&
        (projectId === null || projectId === NO_PROJECT_ID)
      ) {
        consumedIds.push(entry.sessionId);
        continue;
      }
      const sameScope =
        threadId !== null
          ? threadId === selectedThreadId
          : selectedThreadId === null &&
            projectId !== null &&
            projectId !== NO_PROJECT_ID &&
            projectId === drawerProjectId;
      if (!sameScope) {
        continue;
      }
      consumedIds.push(entry.sessionId);
      targets.push({
        sessionId: entry.sessionId,
        threadId,
        projectId,
        title: session.title.trim() || session.url.trim() || "Browser",
      });
    }
    if (consumedIds.length > 0) {
      client.store.consumeBrowserAgentOpens(client.hostId, consumedIds);
    }
    for (const target of targets) {
      const sessionKey = browserSessionKey(client.hostId, target.sessionId);
      const alreadyHandled = agentAutoOpenHandledRef.current.has(sessionKey);
      const detached = agentDetachedSessionsRef.current.has(sessionKey);
      agentAutoOpenHandledRef.current.add(sessionKey);
      const activeTab = activeWorkbenchTab;
      const activeTabIsSession =
        activeTab?.kind === "browser" &&
        activeTab.sessionId === target.sessionId;
      const anotherTabActive = activeTab !== null && !activeTabIsSession;
      const canFocus =
        followBrowserAgent &&
        !alreadyHandled &&
        !detached &&
        !isEditableElementFocused() &&
        toolPage === null &&
        !anotherTabActive;
      if (canFocus) {
        openBrowserTab({
          sessionId: target.sessionId,
          projectId: target.projectId,
          threadId: target.threadId,
          title: target.title,
          agent: true,
        });
      }
    }
  }, [
    activeWorkbenchTab,
    client,
    drawerProjectId,
    followBrowserAgent,
    openBrowserTab,
    pendingBrowserAgentOpens,
    selectedThreadId,
    toolPage,
  ]);

  const selectedThreadBrowserNotices = useMemo<BrowserTimelineNotice[]>(() => {
    if (!selectedThread) {
      return EMPTY_BROWSER_NOTICES;
    }
    const threadId = selectedThread.thread_id;
    const notices: BrowserTimelineNotice[] = [];
    const pendingApprovals = Object.values(browserApprovalsById)
      .filter((approval) => approval.status === "pending")
      .sort(
        (left, right) =>
          left.created_at - right.created_at ||
          left.approval_id.localeCompare(right.approval_id),
      );
    for (const approval of pendingApprovals) {
      const session = browserSessions.find(
        (candidate) => candidate.session_id === approval.session_id,
      );
      if (
        session &&
        (session.status === "closed" || session.status === "crashed")
      ) {
        continue;
      }
      const approvalThreadId = approval.thread_id ?? session?.thread_id ?? null;
      if (approvalThreadId !== threadId) {
        continue;
      }
      notices.push({
        kind: "approval",
        sessionId: approval.session_id,
        approval,
      });
    }
    for (const session of browserSessions) {
      if (session.status === "closed" || session.status === "crashed") {
        continue;
      }
      const handoff = session.handoff ?? null;
      if ((session.thread_id ?? handoff?.thread_id ?? null) !== threadId) {
        continue;
      }
      const activeHandoff =
        handoff?.status === "waiting" || handoff?.status === "human_processing";
      const legacyWaiting = !handoff && session.status === "waiting_human";
      if (!activeHandoff && !legacyWaiting) {
        continue;
      }
      notices.push({
        kind: "handoff",
        sessionId: session.session_id,
        handoff,
        legacyWaiting,
        session,
      });
    }
    return notices;
  }, [browserApprovalsById, browserSessions, selectedThread]);

  const handleBrowserOpenUrlHandled = useCallback(
    (id: number, tabId?: string) => {
      setBrowserOpenRequestsByTabId((current) => {
        if (tabId !== undefined) {
          const request = current[tabId];
          if (!request || request.id !== id) {
            return current;
          }
          const next = { ...current };
          delete next[tabId];
          return next;
        }
        const next = { ...current };
        let changed = false;
        for (const [key, request] of Object.entries(next)) {
          if (request.id === id) {
            delete next[key];
            changed = true;
          }
        }
        return changed ? next : current;
      });
    },
    [],
  );

  const browserAttentionSessionIds = useMemo(() => {
    const ids = new Set<string>();
    for (const session of browserSessions) {
      if (session.status === "closed" || session.status === "crashed") {
        continue;
      }
      const handoff = session.handoff ?? null;
      const activeHandoff =
        handoff?.status === "waiting" || handoff?.status === "human_processing";
      if (activeHandoff || session.status === "waiting_human") {
        ids.add(session.session_id);
      }
    }
    for (const approval of Object.values(browserApprovalsById)) {
      if (approval.status !== "pending") {
        continue;
      }
      const session = browserSessions.find(
        (candidate) => candidate.session_id === approval.session_id,
      );
      if (
        session &&
        (session.status === "closed" || session.status === "crashed")
      ) {
        continue;
      }
      ids.add(approval.session_id);
    }
    return ids;
  }, [browserApprovalsById, browserSessions]);

  const closeBrowserSessionsForTabs = useCallback(
    (tabsToClose: WorkbenchTab[]) => {
      for (const tab of tabsToClose) {
        if (tab.kind !== "browser" || !tab.sessionId) {
          continue;
        }
        const sessionId = tab.sessionId;
        const browser = client.store.getState().hosts[client.hostId]?.browser;
        const session = browser?.sessions.find(
          (candidate) => candidate.session_id === sessionId,
        );
        const lease = browser?.leasesBySessionId[sessionId] ?? null;
        const hasSubagentRun = Boolean(
          browser &&
            Object.values(browser.subagentsById).some(
              (run) => run.session_id === sessionId,
            ),
        );
        const sessionClosed =
          session?.status === "closed" || session?.status === "crashed";
        // Closing a tab only detaches the view while an agent still owns the
        // session; the host session and its work stay alive.
        const agentOwned =
          !sessionClosed &&
          ((lease?.status === "active" && lease.owner_kind === "agent") ||
            hasSubagentRun ||
            tab.agent === true);
        if (agentOwned) {
          const sessionKey = browserSessionKey(client.hostId, sessionId);
          agentAutoOpenHandledRef.current.add(sessionKey);
          agentDetachedSessionsRef.current.add(sessionKey);
          continue;
        }
        if (browserClient) {
          void browserClient.closeSession(sessionId).catch(() => {});
        }
        if (typeof client.store.removeBrowserSession === "function") {
          try {
            client.store.removeBrowserSession(client.hostId, sessionId);
          } catch {
            // A store without the browser projection keeps the tab close local.
          }
        }
      }
    },
    [browserClient, client.hostId, client.store],
  );

  const clearBrowserOpenRequestsForClosedTabs = useCallback(
    (closedTabs: WorkbenchTab[]) => {
      if (closedTabs.length === 0) {
        return;
      }
      const closedIds = new Set(closedTabs.map((tab) => tab.id));
      setBrowserOpenRequestsByTabId((current) => {
        let changed = false;
        const next = { ...current };
        for (const id of closedIds) {
          if (id in next) {
            delete next[id];
            changed = true;
          }
        }
        return changed ? next : current;
      });
    },
    [],
  );

  const handleCloseTab = useCallback(
    (tabId: string) => {
      const closingTab = workbenchTabs.find((tab) => tab.id === tabId);
      if (closingTab) {
        closeBrowserSessionsForTabs([closingTab]);
      }
      setBrowserOpenRequestsByTabId((current) => {
        if (!(tabId in current)) {
          return current;
        }
        const next = { ...current };
        delete next[tabId];
        return next;
      });
      closeTab(tabId);
    },
    [closeBrowserSessionsForTabs, closeTab, workbenchTabs],
  );

  const toggleBrowserTab = useCallback(() => {
    if (!canOpenBrowser) {
      return;
    }
    if (activeWorkbenchTab?.kind === "browser" && workbenchTabs.length === 1) {
      handleCloseTab(activeWorkbenchTab.id);
      return;
    }
    if (activeWorkbenchTab?.kind === "browser") {
      setToolPage(null);
      setToolNavTarget(null);
      activateTab(activeWorkbenchTab.id);
      return;
    }
    const browserTab = [...workbenchTabs]
      .reverse()
      .find((tab) => tab.kind === "browser");
    if (browserTab) {
      setToolPage(null);
      setToolNavTarget(null);
      activateTab(browserTab.id);
      return;
    }
    openNewBrowserTab();
  }, [
    activateTab,
    activeWorkbenchTab,
    canOpenBrowser,
    handleCloseTab,
    openNewBrowserTab,
    workbenchTabs,
  ]);
  browserToggleRef.current = toggleBrowserTab;

  const handleCloseOtherTabs = useCallback(
    (tabId: string) => {
      const closing = workbenchTabs.filter((tab) => tab.id !== tabId);
      closeBrowserSessionsForTabs(closing);
      clearBrowserOpenRequestsForClosedTabs(closing);
      closeOtherTabs(tabId);
    },
    [
      clearBrowserOpenRequestsForClosedTabs,
      closeBrowserSessionsForTabs,
      closeOtherTabs,
      workbenchTabs,
    ],
  );

  const handleCloseTabsToRight = useCallback(
    (tabId: string) => {
      const index = workbenchTabs.findIndex((tab) => tab.id === tabId);
      const closing = index === -1 ? [] : workbenchTabs.slice(index + 1);
      closeBrowserSessionsForTabs(closing);
      clearBrowserOpenRequestsForClosedTabs(closing);
      closeTabsToRight(tabId);
    },
    [
      clearBrowserOpenRequestsForClosedTabs,
      closeBrowserSessionsForTabs,
      closeTabsToRight,
      workbenchTabs,
    ],
  );

  const handleCloseAllTabs = useCallback(() => {
    closeBrowserSessionsForTabs(workbenchTabs);
    setBrowserOpenRequestsByTabId({});
    closeAllTabs();
  }, [closeAllTabs, closeBrowserSessionsForTabs, workbenchTabs]);

  const handleOpenBackgroundTask = useCallback(
    (taskId: string) => {
      if (!selectedThread) {
        return;
      }
      const task = backgroundTasks.find((item) => item.task_id === taskId);
      openBackgroundTask(
        selectedThread.thread_id,
        taskId,
        task?.title ?? taskId,
      );
    },
    [backgroundTasks, openBackgroundTask, selectedThread],
  );

  // A Cmd/Ctrl click on a timeline path previews HTML/SVG through the host's
  // loopback preview listener inside the built-in browser; any other path asks
  // the desktop shell to hand the file to the OS default handler. Every other
  // click keeps the right-pane file tab, and a missing preview source, browser
  // scope, unresolved path or failure falls back to that tab.
  const openFile = useCallback<OpenFileHandler>(
    (path, line, options) => {
      if (!options?.external) {
        openFileInTab(path, line);
        return;
      }
      if (isWebPreviewPath(path)) {
        const preview = drawerFiles?.preview;
        if (!preview || !canOpenBrowser) {
          openFileInTab(path, line);
          return;
        }
        void preview(path)
          .then((response) => {
            if (!openSessionLink(response.url)) {
              throw new Error(
                t("Could not open preview in the built-in browser."),
              );
            }
          })
          .catch(() => openFileInTab(path, line));
        return;
      }
      const target = externalFilePath(drawerFiles?.root ?? "", path);
      if (!target || !localDesktopHost) {
        openFileInTab(path, line);
        return;
      }
      void getPlatform()
        .then((platform) => platform.openInExternalEditor(target))
        .catch(() => openFileInTab(path, line));
    },
    [
      canOpenBrowser,
      drawerFiles?.preview,
      drawerFiles?.root,
      localDesktopHost,
      openFileInTab,
      openSessionLink,
      t,
    ],
  );

  const checkpointsQuery = useQuery({
    queryKey: checkpointKeys.list(client.hostId, selectedThreadId ?? "")
      .queryKey,
    queryFn: () =>
      client.http.listCheckpoints?.(selectedThreadId ?? "") ??
      Promise.resolve([] as CheckpointRecord[]),
    enabled: Boolean(selectedThreadId && client.http.listCheckpoints),
  });

  useEffect(() => {
    const layout = preferences.layout;
    // A stored pixel width is authoritative; only a legacy relative width
    // needs freezing at the size the pane currently occupies.
    if (layout?.sidebarWidth !== undefined) {
      return;
    }
    if (!layoutMeasured) {
      // Before the shell is measured (and in layout-less test environments),
      // keep a relative default so the preference still records the layout.
      if (
        layout?.sidebarPercent === undefined &&
        layout?.threadPercent === undefined
      ) {
        client.store.setPreferences({
          layout: { sidebarPercent: DEFAULT_SIDEBAR_PERCENT },
        });
      }
      return;
    }
    const groupWidth =
      groupElementRef.current?.getBoundingClientRect().width ?? 0;
    if (groupWidth <= 0) {
      return;
    }
    const percent = layout?.sidebarPercent ?? DEFAULT_SIDEBAR_PERCENT;
    client.store.setPreferences({
      layout: {
        sidebarWidth: clampSidebarWidth((groupWidth * percent) / 100),
      },
    });
  }, [client, layoutMeasured, preferences.layout]);

  useEffect(() => {
    if (!selectedThreadId) {
      client.setActiveThread?.(null);
      return;
    }
    // A cached thread renders from its retained slices at once; this touch
    // keeps it in the visited LRU while the subscription repairs it in the
    // background.
    client.store.touchThread(client.hostId, selectedThreadId);
    client.setActiveThread?.(selectedThreadId);
    const subscribe = client.subscribeThread?.bind(client);
    if (!subscribe) {
      setSelectedThreadSync(null);
      return;
    }
    const turnsByThread =
      client.store.getState().hosts[client.hostId]?.turnsByThread;
    const hasSnapshot = Boolean(
      turnsByThread && Object.hasOwn(turnsByThread, selectedThreadId),
    );
    setSelectedThreadSync((current) => {
      // A retry (or an in-flight load) for this same thread already set
      // "loading" or "error"; keep it so cached data stays out of the way and
      // the stale strip stays visible until the request settles.
      if (
        current?.threadId === selectedThreadId &&
        (current.phase === "error" || current.phase === "loading")
      ) {
        return current;
      }
      const phase = hasSnapshot ? "ready" : "loading";
      if (current?.threadId === selectedThreadId && current.phase === phase) {
        return current;
      }
      return { threadId: selectedThreadId, phase };
    });
    let active = true;
    void Promise.resolve(subscribe(selectedThreadId))
      .then((result) => {
        if (!active) {
          return;
        }
        // A client may apply the authoritative subscription snapshot itself or
        // return it; applying it here keeps both shapes consistent.
        if (isThreadSubscribeResult(result)) {
          client.store.applySnapshot(client.hostId, selectedThreadId, result);
        }
        // Even a host or fake that resolves without a snapshot settles the
        // load, so the skeleton never hangs.
        setSelectedThreadSync((current) =>
          current?.threadId === selectedThreadId && current.phase === "ready"
            ? current
            : { threadId: selectedThreadId, phase: "ready" },
        );
      })
      .catch(() => {
        if (active) {
          setSelectedThreadSync({
            threadId: selectedThreadId,
            phase: "error",
          });
        }
        // Reconnect and resync handling belongs to the RPC client.
      });
    return () => {
      active = false;
    };
    // An explicit selection re-subscribes even when it names the thread the
    // pane already shows, so re-picking a thread refreshes its snapshot.
  }, [client, explicitThreadId, selectedThreadId, threadSyncNonce]);

  useEffect(() => {
    if (!client.onEvent) {
      return;
    }
    return client.onEvent((envelope) => {
      client.store.applyEvent(client.hostId, envelope);
    });
  }, [client]);

  const measureGroup = (element: HTMLDivElement | null) => {
    groupElementRef.current = element;
    if (element && element.getBoundingClientRect().width > 0) {
      setLayoutMeasured(true);
    }
  };

  const refreshWorkspaceProjection = (command: Record<string, unknown>) => {
    if (
      command.method === "workspace_commit" ||
      command.method === "workspace_push"
    ) {
      const projectId =
        typeof command.project_id === "string" ? command.project_id.trim() : "";
      const workspaceId =
        typeof command.workspace_id === "string"
          ? command.workspace_id.trim()
          : "";
      if (projectId && workspaceId) {
        // Commit and push change live Git state outside the watched worktree
        // Git directory, so refresh the diff and push preview without waiting
        // for a watcher event.
        void queryClient.invalidateQueries({
          queryKey: diffKeys.list(client.hostId, projectId, workspaceId)
            .queryKey,
        });
        void queryClient.invalidateQueries({
          queryKey: [client.hostId, "workspace", workspaceId, "push"],
        });
      }
    }
    if (
      command.method !== "workspace_clean" &&
      command.method !== "workspace_merge" &&
      command.method !== "workspace_reopen" &&
      command.method !== "workspace_dismiss_merge_conflict"
    ) {
      return;
    }
    if (!selectedProjectId) {
      return;
    }
    if (command.method === "workspace_clean") {
      // Cleaning makes the workspace inactive; refresh only the workspace
      // lists so active-only push previews under the same prefix are not
      // refetched into an InvalidState 409.
      void queryClient.invalidateQueries({
        queryKey: workspaceKeys.all(client.hostId),
        predicate: (query) => {
          const scope = query.queryKey[2];
          return scope === "list" || scope === "sidebar";
        },
      });
      return;
    }
    void queryClient.invalidateQueries({
      queryKey: workspaceKeys.all(client.hostId),
    });
  };

  /**
   * Dispatches one RPC command. A failure is announced in the workbench banner
   * while the structured error also returns to the caller, so a surface that
   * owns a dedicated dialog (a dirty worktree, for example) can still inspect
   * the host error code.
   */
  const runCommand = async (
    command: Record<string, unknown>,
  ): Promise<unknown> => {
    // Send, cancel and approval decisions echo locally at once; the host event
    // later confirms them and a rejected command rolls the optimistic state back.
    let rollback: (() => void) | undefined;
    if (command.method === "approval_respond") {
      const decision = asRecord(command.decision) as ApprovalDecision | null;
      if (
        typeof command.thread_id === "string" &&
        typeof command.approval_id === "string" &&
        decision
      ) {
        rollback = client.store.beginOptimisticApproval(
          client.hostId,
          command.thread_id,
          command.approval_id,
          decision,
        );
      }
    } else if (command.method === "turn_cancel") {
      if (
        typeof command.thread_id === "string" &&
        typeof command.turn_id === "string"
      ) {
        rollback = client.store.beginOptimisticCancel(
          client.hostId,
          command.thread_id,
          command.turn_id,
        );
      }
    } else if (command.method === "message_submit") {
      const message = asRecord(command.message);
      if (
        typeof command.thread_id === "string" &&
        message &&
        typeof message.text === "string"
      ) {
        const attachments = Array.isArray(message.attachments)
          ? message.attachments.filter(
              (item): item is string => typeof item === "string",
            )
          : [];
        rollback = client.store.beginOptimisticMessage(
          client.hostId,
          command.thread_id,
          { text: message.text, attachments },
        );
      }
    }
    try {
      const result = await client.submit({
        ...command,
        command_id: nextCommandId(),
      });
      const rejected = isRejectedCommandResult(result);
      if (rejected || command.method === "message_submit") {
        // A send's placeholder lives only for the round trip; the committed
        // turn event owns the real row once the host has accepted it.
        rollback?.();
      }
      if (rejected && command.method !== "approval_respond") {
        const message = failureOf(result);
        if (message) {
          setCommandError(message);
        }
      }
      refreshWorkspaceProjection(command);
      return result;
    } catch (error) {
      rollback?.();
      // An approval decision reports its failure on the surface that owns the
      // request, so the workbench banner does not repeat the same message.
      if (command.method !== "approval_respond") {
        setCommandError(describeError(error));
      }
      return { ok: false, error };
    }
  };

  const {
    undoNotice,
    undoArrangement,
    archiveNotice,
    undoArchiveAll,
    undoArchiveItem,
    toggleArchiveNoticeExpanded,
    collapseArchiveNotice,
    pinThread,
    unpinThread,
    archiveThread,
    unarchiveThread,
  } = useThreadArrangements({ client, runCommand });

  const loadSubagentHistory = useCallback(
    async (threadId: string, subagentId: string): Promise<unknown> => {
      const result = client.subagentHistory
        ? await client.subagentHistory(threadId, subagentId)
        : ((await client.submit({
            method: "subagent_history",
            thread_id: threadId,
            subagent_id: subagentId,
            after_sequence: null,
            command_id: nextCommandId(),
          })) as SubagentHistoryResult);
      client.store.applySubagentHistory(client.hostId, threadId, result);
      return result;
    },
    [client],
  );

  const loadAgentTeamWorkerTurns = useCallback(
    async (threadId: string, workerId: string): Promise<unknown> => {
      const result = client.agentTeamWorkerTurns
        ? await client.agentTeamWorkerTurns({
            thread_id: threadId,
            worker_id: workerId,
          })
        : await client.submit({
            method: "agent_team_worker_turns",
            thread_id: threadId,
            worker_id: workerId,
            command_id: nextCommandId(),
          });
      if (
        result &&
        typeof result === "object" &&
        Array.isArray((result as AgentTeamWorkerTurnsResult).turns)
      ) {
        client.store.applyAgentTeamWorkerTurns(
          client.hostId,
          result as AgentTeamWorkerTurnsResult,
        );
      }
      return result;
    },
    [client],
  );

  const loadAgentTeamWorkerEvents = useCallback(
    async (threadId: string, workerId?: string): Promise<unknown> => {
      const params: AgentTeamWorkerListEventsParams = {
        thread_id: threadId,
        worker_id: workerId ?? null,
        after_created_at: null,
        limit: null,
      };
      const result = client.agentTeamWorkerListEvents
        ? await client.agentTeamWorkerListEvents(params)
        : await client.submit({
            method: "agent_team_worker_list_events",
            ...params,
            command_id: nextCommandId(),
          });
      const applyEvents = (
        client.store as unknown as {
          applyAgentTeamWorkerEvents?: (
            hostId: string,
            payload: AgentTeamWorkerListEventsResult,
          ) => void;
        }
      ).applyAgentTeamWorkerEvents;
      if (
        typeof applyEvents === "function" &&
        result &&
        typeof result === "object" &&
        Array.isArray((result as { events?: unknown }).events)
      ) {
        applyEvents.call(
          client.store,
          client.hostId,
          result as AgentTeamWorkerListEventsResult,
        );
      }
      return result;
    },
    [client],
  );

  const replyAgentTeamWorkerDecision = useCallback(
    async (params: AgentTeamWorkerReplyDecisionParams): Promise<unknown> => {
      if (client.agentTeamWorkerReplyDecision) {
        return await client.agentTeamWorkerReplyDecision(params);
      }
      return await runCommand({
        method: "agent_team_worker_reply_decision",
        thread_id: params.thread_id,
        worker_id: params.worker_id,
        decision_id: params.decision_id ?? null,
        text: params.text,
      });
    },
    [client, runCommand],
  );

  const upsertAgentTeamAgent = useCallback(
    async (input: AgentTeamAgentUpsertInput): Promise<unknown> => {
      if (agentTeamSettingsClient) {
        return await agentTeamSettingsClient.upsertAgent(input);
      }
      const result = await runCommand({
        method: "agent_team_agent_upsert",
        input,
      });
      void queryClient.invalidateQueries({
        queryKey: agentTeamKeys.all(client.hostId),
      });
      return result;
    },
    [agentTeamSettingsClient, client.hostId, queryClient, runCommand],
  );

  const {
    createProject,
    openNewProject,
    selectNoProject,
    createProjectFromDialog,
    loadProjectDefaults,
    initProjectFromDialog,
    toggleAutoWorktree,
    newThreadForProject,
    newThread,
    newThreadInProject,
    startSessionThread,
    pendingProjectDelete,
    requestProjectDelete,
    confirmProjectDelete,
    cancelProjectDelete,
    revealProjectInFileManager,
    submitMessage,
    ensureDraftThread,
  } = useProjectActions({
    client,
    queryClient,
    noProjectKey,
    resolvedComposerDefaults,
    newThreadProjectTarget,
    selectedThread,
    projects,
    revealProject,
    runCommand,
    selectThread,
    setAtHome,
    setNewThreadProjectId,
    setExplicitProjectId,
    setExplicitThreadId,
    setCommandError,
    setNewProjectOpen,
    threadsByProject,
    turnsByThread,
  });

  /**
   * New Thread always asks where to compose first: both the sidebar control
   * and the chord open the project picker and leave the current surface in
   * place, so dismissing the picker changes nothing. The chosen row moves the
   * workspace to the draft it names.
   */
  const openNewThreadPicker = useCallback(() => {
    setProjectPickerOpen(true);
  }, [setProjectPickerOpen]);

  /**
   * The New Thread chord opens the same picker as the sidebar control. Both
   * the blocking surfaces and the resolved chord are read through a ref so the
   * document listener never re-registers as settings or the picker change.
   */
  const newThreadShortcutHandlers = useRef<{
    run: () => void;
    stored: string;
    blocked: boolean;
  }>({ run: () => {}, stored: "", blocked: true });
  useEffect(() => {
    newThreadShortcutHandlers.current = {
      run: () => {
        openNewThreadPicker();
      },
      stored: resolvedNewThreadShortcut(preferences.shortcuts?.newThread),
      // A dialog that owns the keyboard also owns this chord.
      blocked:
        settingsOpen ||
        hostDialog !== null ||
        newProjectOpen ||
        projectPickerOpen ||
        paletteOpen ||
        searchOpen ||
        pendingProjectDelete !== null,
    };
  }, [
    hostDialog,
    newProjectOpen,
    openNewThreadPicker,
    paletteOpen,
    pendingProjectDelete,
    preferences.shortcuts?.newThread,
    projectPickerOpen,
    searchOpen,
    settingsOpen,
  ]);
  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      const handlers = newThreadShortcutHandlers.current;
      // Another workbench binding already consumed the chord, so it must not
      // also create a thread (the sidebar and palette handlers run first).
      // Holding the chord must not stack empty conversations either: the
      // created row is not in the store until the host answers.
      if (
        event.defaultPrevented ||
        event.repeat ||
        handlers.blocked ||
        !eventMatchesShortcut(event, handlers.stored)
      ) {
        return;
      }
      event.preventDefault();
      handlers.run();
    };
    document.addEventListener("keydown", onKeyDown);
    return () => document.removeEventListener("keydown", onKeyDown);
  }, []);

  const renameThread = (threadId: string, title: string) => {
    // Renaming acts on a row, so that row stays the visible thread even when
    // the committed row's timestamp is not the newest in its project.
    setAtHome(false);
    setExplicitThreadId(threadId);
    void runCommand({ method: "thread_rename", thread_id: threadId, title });
  };

  const deleteThread = (threadId: string) => {
    void runCommand({ method: "thread_delete", thread_id: threadId });
  };

  /**
   * Forks one conversation row into a new thread on the same shared workspace
   * and opens the new fork. The host is the authority on eligibility, so its
   * refusal keeps the source row in place and reports the canonical reason.
   */
  const forkThread = async (threadId: string) => {
    const source = knownThreadRows.find((row) => row.thread_id === threadId);
    const sourceProjectId = source?.project_id;
    const result = await runCommand({
      method: "thread_fork",
      thread_id: threadId,
    });
    if (asRecord(result)?.ok === false) {
      return;
    }
    const created = createdThreadFromCommand(result);
    if (!created) {
      return;
    }
    const current = client.store.getState().hosts[client.hostId]?.threads ?? [];
    if (!current.some((thread) => thread.thread_id === created.thread_id)) {
      client.store.setThreads(
        client.hostId,
        created.project_id || sourceProjectId || "",
        [...current, created],
      );
    }
    const projectId = created.project_id || sourceProjectId;
    if (projectId) {
      revealProject(projectId);
      setNewThreadProjectId(projectId);
      setExplicitProjectId(projectId);
      await queryClient.invalidateQueries({
        queryKey: workspaceKeys.all(client.hostId),
      });
    }
    setAtHome(false);
    setExplicitThreadId(created.thread_id);
    // The fork commits a new thread row; a mutation refresh reconciles the
    // merged row with the committed projection.
    await queryClient.invalidateQueries({
      queryKey: threadKeys.all(client.hostId),
    });
  };

  /**
   * Clears a recorded merge conflict from the workspace a sidebar row binds, so
   * the Conflict mark leaves both the card and the session context panel.
   */
  const dismissMergeConflict = (threadId: string) => {
    const thread = knownThreadRows.find((row) => row.thread_id === threadId);
    if (!thread) {
      return;
    }
    void runCommand({
      method: "workspace_dismiss_merge_conflict",
      project_id: thread.project_id,
      workspace_id: thread.workspace_id,
    });
  };

  /**
   * Asks the host that owns this client for a current provider catalog and
   * applies the answer to that issuing host, reading its descriptor again when
   * the answer arrives. A late answer after a host switch therefore never
   * touches the newly selected host, and a rejected or malformed answer leaves
   * the stored catalog in place.
   */
  const refreshProviders = useCallback(async () => {
    const hostId = client.hostId;
    try {
      const result = await client.submit({ method: "provider_refresh" });
      const providers = asRecord(result)?.providers;
      if (!isProviderSummaryList(providers)) {
        return;
      }
      const current = client.store.getState().hosts[hostId]?.descriptor;
      if (!current) {
        return;
      }
      client.store.setHostDescriptor(hostId, {
        ...current,
        available_providers: mergeProviderCatalog(
          current.available_providers ?? [],
          providers,
        ),
      });
    } catch {
      // A host that predates the refresh method keeps its stored catalog.
    }
  }, [client]);

  /** Scans local native agent sessions for importable history. */
  const scanAgentHistorySessions =
    useCallback(async (): Promise<AgentSessionsHistoryScanResult> => {
      const result = await client.submit({
        method: "agent_sessions_history_scan",
      });
      const scan = readAgentSessionsHistoryScanResult(result);
      if (!scan) {
        throw new Error("The session history scan returned an invalid result.");
      }
      return scan;
    }, [client]);

  /** Imports or backfills one native agent session into this host. */
  const adoptAgentHistorySession = useCallback(
    async (key: string): Promise<AgentSessionsHistoryAdoptResult> => {
      const result = await client.submit({
        method: "agent_sessions_history_adopt",
        key,
      });
      const adopted = readAgentSessionsHistoryAdoptResult(result);
      if (!adopted) {
        throw new Error("The session import returned an invalid result.");
      }
      return adopted;
    },
    [client],
  );

  /**
   * Persists the first-run completion record, the chosen default agent posture
   * and any imported history projects, then closes the guide and records the
   * workbench summary banner.
   */
  const completeAgentSetup = useCallback(
    (result: AgentSetupCompleteResult) => {
      const state = client.store.getState();
      const existingCompletedAt = state.preferences.agentSetup?.completedAt;
      client.store.setPreferences({
        agentSetup: { completedAt: existingCompletedAt ?? Date.now() },
      });

      let providerName: string | undefined;
      if (result.providerId) {
        const provider = state.hosts[
          hostId
        ]?.descriptor?.available_providers.find(
          (entry) => entry.provider_id === result.providerId,
        );
        providerName = provider
          ? providerDisplayName(provider)
          : result.providerId;
        const firstModel = provider?.models[0];
        client.store.setPreferences({
          composerDefaults: {
            providerId: result.providerId,
            modelId: firstModel?.model_id ?? "",
            reasoningEffort: firstModel?.default_reasoning_effort ?? null,
          },
        });
      }

      const importedProjects = result.importedProjects ?? [];
      const importedCount =
        result.importedProjectsCount ?? importedProjects.length;
      if (importedProjects.length > 0 || importedCount > 0) {
        if (importedProjects.length > 0) {
          const currentProjects =
            client.store.getState().hosts[hostId]?.projects ?? [];
          let merged = [...currentProjects];
          for (const project of importedProjects) {
            merged = mergeProjectRow(merged, project);
          }
          client.store.setProjects(hostId, merged);
        }
        void queryClient.invalidateQueries({
          queryKey: projectKeys.all(hostId),
        });
        void queryClient.invalidateQueries({
          queryKey: threadKeys.all(hostId),
        });
      }

      if (providerName || importedCount > 0) {
        setAgentSetupSummary({
          providerName,
          importedProjects: importedCount,
          importedThreads: result.importedThreads ?? 0,
          skippedThreads: result.skippedThreads,
        });
      }
      setAgentSetupOpen({ open: false });
    },
    [client, hostId, queryClient],
  );

  /**
   * Opens the thread a fresh history import created: records setup completion,
   * merges the project, refreshes its keys, closes the guide and dialogs and
   * selects the thread, holding a pending jump while its row is not loaded.
   */
  const openImportedHistoryThread = useCallback(
    (result: AgentSessionsHistoryAdoptResult) => {
      const state = client.store.getState();
      const existingCompletedAt = state.preferences.agentSetup?.completedAt;
      client.store.setPreferences({
        agentSetup: { completedAt: existingCompletedAt ?? Date.now() },
      });
      const currentProjects = state.hosts[hostId]?.projects ?? [];
      client.store.setProjects(
        hostId,
        mergeProjectRow(currentProjects, result.project),
      );
      void queryClient.invalidateQueries({
        queryKey: projectKeys.all(hostId),
      });
      void queryClient.invalidateQueries({
        queryKey: threadKeys.all(hostId),
      });
      setAgentSetupOpen({ open: false });
      setSettingsOpen(false);
      setHostDialog(null);
      selectThread(result.thread_id, result.project.project_id);
      if (selectedThreadId === result.thread_id) {
        setThreadSyncNonce((nonce) => nonce + 1);
      }
      const current = client.store.getState().hosts[hostId];
      const known = Boolean(
        current?.threads.some(
          (entry) => entry.thread_id === result.thread_id,
        ) || current?.archivedThreads[result.thread_id],
      );
      setPendingJump(
        known
          ? null
          : {
              hostId,
              threadId: result.thread_id,
              workspaceId: null,
              projectId: result.project.project_id,
            },
      );
    },
    [
      client,
      hostId,
      queryClient,
      selectThread,
      selectedThreadId,
      setPendingJump,
    ],
  );

  /**
   * Opens a session already imported into Braid and closes the setup surfaces.
   * Selecting the thread that is already showing bumps the sync nonce so a
   * backfill written by the guide becomes visible immediately.
   */
  const openHistoryThread = useCallback(
    (threadId: string, projectId: string) => {
      setAgentSetupOpen({ open: false });
      setSettingsOpen(false);
      setHostDialog(null);
      selectThread(threadId, projectId);
      if (selectedThreadId === threadId) {
        setThreadSyncNonce((nonce) => nonce + 1);
      }
      const current = client.store.getState().hosts[hostId];
      const known = Boolean(
        current?.threads.some((entry) => entry.thread_id === threadId) ||
          current?.archivedThreads[threadId],
      );
      setPendingJump(
        known ? null : { hostId, threadId, workspaceId: null, projectId },
      );
    },
    [client, hostId, selectThread, selectedThreadId, setPendingJump],
  );

  // The host hydrates its cached catalog before probing the CLIs out of band, so
  // a descriptor can arrive with a stale not-ready row, an empty list or a
  // degraded placeholder catalog. One refresh per client reconciles it with the
  // settled catalog. The guard records the attempt, not the outcome, so a
  // provider that stays not ready or a rejected answer cannot loop, and a fresh
  // client object is allowed its own single attempt.
  const convergedClients = useRef(new WeakSet<BraidClient>());
  const settlingClients = useRef(new WeakSet<BraidClient>());
  const settlingClient = useRef<BraidClient | null>(null);
  useEffect(() => {
    settlingClient.current = client;
    const providers = descriptor?.available_providers;
    const stale =
      providers !== undefined &&
      (providers.length === 0 ||
        providers.some(
          (provider) =>
            provider.health.status !== "ready" ||
            provider.catalog_is_authoritative === false,
        ));
    if (!stale) {
      if (settlingClients.current.has(client)) {
        return;
      }
      setProviderRefreshSettled(true);
      return;
    }
    if (convergedClients.current.has(client)) {
      return;
    }
    convergedClients.current.add(client);
    settlingClients.current.add(client);
    setProviderRefreshSettled(false);
    void refreshProviders().finally(() => {
      settlingClients.current.delete(client);
      if (settlingClient.current === client) {
        setProviderRefreshSettled(true);
      }
    });
  }, [client, descriptor, refreshProviders]);

  // After the provider catalog settles on a local embedded host, preload the
  // official-plan quota cache once per client object so the composer picker
  // and Usage page reuse the seeded answer. A new client object is allowed its
  // own single attempt; failures stay silent and surfaces read on demand.
  const quotaRefreshedClients = useRef(new WeakSet<BraidClient>());
  useEffect(() => {
    if (!providerRefreshSettled) {
      return;
    }
    if (descriptor?.kind !== "local_embedded") {
      return;
    }
    const providers = descriptor.available_providers;
    if (!providers || providers.length === 0) {
      return;
    }
    if (settlingClients.current.has(client)) {
      return;
    }
    const refreshQuotas = client.http.refreshProviderQuotas;
    if (typeof refreshQuotas !== "function") {
      return;
    }
    if (quotaRefreshedClients.current.has(client)) {
      return;
    }
    quotaRefreshedClients.current.add(client);
    void Promise.resolve()
      .then(() => refreshQuotas.call(client.http))
      .then((response) => {
        if (!response || !Array.isArray(response.snapshots)) {
          return;
        }
        queryClient.setQueryData(
          providerQuotaQueryKey(client.hostId),
          response,
        );
      })
      .catch(() => {
        // The startup quota refresh is best effort.
      });
  }, [client, descriptor, providerRefreshSettled, queryClient]);

  /**
   * Asks the host for a commit message from the thread's diff. An empty diff is
   * answered with `409 invalid_state`, which the drawer reports as "no
   * uncommitted changes" instead of an error.
   */
  const generateCommitMessage = (
    workspaceId: string,
    threadId: string,
  ): Promise<CommitMessageResponse | null> => {
    const generate = client.http.generateCommitMessage;
    if (!generate) {
      return Promise.resolve(null);
    }
    const projectId = threads.find(
      (item) => item.thread_id === threadId,
    )?.project_id;
    return generate(projectId ?? selectedProjectId ?? "", {
      workspace_id: workspaceId,
      thread_id: threadId,
    }).catch((error: unknown) => {
      if (error instanceof HttpError && error.status === 409) {
        return null;
      }
      throw error;
    });
  };

  /** Closes the running setup action's PTY on the host. */
  const closeTerminalSession = (sessionId: string) => {
    const close = client.http.closePtySession;
    if (!close) {
      return;
    }
    void close(sessionId).catch((error: unknown) => {
      setCommandError(describeError(error));
    });
  };

  /**
   * Streams one retained setup PTY's replay and live output to the worktree
   * card. The socket lives on the same origin and authentication as the review
   * drawer's terminal, and the returned cleanup closes only this socket.
   */
  const watchSetupTail = (
    sessionId: string,
    onChunk: (text: string) => void,
  ): (() => void) => {
    const base = (client.wsUrl ?? client.baseUrl ?? "ws://braid.local")
      .replace(/\/+$/, "")
      .replace(/^http:/i, "ws:")
      .replace(/^https:/i, "wss:")
      .replace(/\/ws\/rpc$/i, "");
    const protocols = client.ptyToken
      ? ["braid.v1", `auth.${client.ptyToken}`]
      : ["braid.v1"];
    const decoder = new TextDecoder();
    const socket = new WebSocket(`${base}/ws/pty/${sessionId}`, protocols);
    socket.binaryType = "arraybuffer";
    socket.onmessage = (event) => {
      const data = event.data as unknown;
      if (typeof data === "string") {
        return;
      }
      if (ArrayBuffer.isView(data)) {
        onChunk(decoder.decode(data, { stream: true }));
        return;
      }
      if (typeof data === "object" && data !== null && "byteLength" in data) {
        // A frame from another realm still has an ArrayBuffer body even when
        // `instanceof ArrayBuffer` fails here.
        onChunk(
          decoder.decode(new Uint8Array(data as ArrayBuffer), {
            stream: true,
          }),
        );
      }
    };
    return () => socket.close();
  };

  /** Selects the target named by a source-side fork divider. */
  const openForkThread = (threadId: string) => {
    const target = threads.find((thread) => thread.thread_id === threadId);
    if (!target) {
      return;
    }
    revealProject(target.project_id);
    setNewThreadProjectId(target.project_id);
    setExplicitProjectId(target.project_id);
    setExplicitThreadId(threadId);
  };

  // A star only adds or removes its own pair. The next list is rebuilt from the
  // complete stored array, so favorites whose provider is absent on this host
  // survive a toggle instead of being dropped with the filtered display list.
  const toggleFavoriteModel = (providerId: string, modelId: string) => {
    const stored = client.store.getState().preferences.favoriteModels ?? [];
    const exists = stored.some(
      (favorite) =>
        favorite.providerId === providerId && favorite.modelId === modelId,
    );
    const favoriteModels = exists
      ? stored.filter(
          (favorite) =>
            favorite.providerId !== providerId || favorite.modelId !== modelId,
        )
      : [...stored, { providerId, modelId }];
    client.store.setPreferences({ favoriteModels });
  };

  // An explicit model, effort, permission or submission choice becomes the
  // posture every later fresh draft starts from.
  const updateComposerDefaults = (defaults: ComposerDefaultPreferences) => {
    client.store.setPreferences({ composerDefaults: defaults });
  };

  const updateAnalysisRunner = (runner: AnalysisRunnerPreferences) => {
    client.store.setPreferences({ analysisRunner: runner });
  };

  const navigateTool = useCallback((target: ToolNavigateTarget) => {
    setToolNavTarget((previous) => ({
      kind: target.kind,
      projectId: target.projectId,
      number: target.number,
      nonce: (previous?.nonce ?? 0) + 1,
    }));
    setToolPage(target.kind === "pull-request" ? "pull-requests" : "issues");
  }, []);

  const openToolFromSidebar = useCallback((tool: SidebarTool) => {
    setToolNavTarget(null);
    setToolPage(tool);
  }, []);

  const openPluginsPage = useCallback(() => {
    setToolNavTarget(null);
    setToolPage("plugins");
  }, []);

  const startWorkflowSession = async (
    input: StartWorkflowSessionInput,
  ): Promise<StartWorkflowSessionResult> => {
    const result = await startSessionThread({
      projectId: input.projectId,
      prompt: input.prompt,
      providerId:
        input.runner?.provider_id ?? resolvedComposerDefaults.providerId,
      modelId: input.runner?.model_id ?? resolvedComposerDefaults.modelId,
      reasoningEffort:
        input.runner !== undefined
          ? input.runner.reasoning_effort
          : resolvedComposerDefaults.reasoningEffort,
      workspaceMode: "worktree",
    });
    if (!result) {
      return null;
    }
    return {
      threadId: result.threadId,
      ...(result.worktree ? { worktree: result.worktree } : {}),
    };
  };

  // Escape dismisses the transient host popover, the narrow review overlay and
  // the narrow sidebar overlay, topmost first. The desktop drawer keeps its
  // top-bar toggle and is not affected. A modal sheet or dialog handles the
  // same key first and consumes it, so these layers stay quiet behind one.
  useEscapeDismiss(hostsOpen, () => setHostsOpen(false));
  useEscapeDismiss(narrow && drawerOpen, closeNarrowDrawer);
  useEscapeDismiss(narrow && sidebarOpen, () => setSidebarOpen(false));

  const pair = async (pairingCode: string) => {
    const response = await client.http.pair({
      pairing_code: pairingCode,
      device_name: "browser",
    });
    if (!response.token_id) {
      throw new Error(t("pairing response did not include a token id"));
    }
    // The session cookie is HttpOnly; reconnecting is what authenticates the
    // WebSocket, and the project query then hydrates the host descriptor.
    setPaired(true);
    try {
      await client.reconnect?.();
    } catch {
      // The RPC client keeps retrying on its own; pairing already succeeded.
    }
    await Promise.all([
      queryClient.invalidateQueries({
        queryKey: projectKeys.all(client.hostId),
      }),
      queryClient.invalidateQueries({
        queryKey: agentTeamKeys.all(client.hostId),
      }),
    ]);
  };

  const openSettingsCategory = useCallback(
    (category: SettingsCategory, context?: HostSettingsContext) => {
      hostSettingsDialog.preload();
      setFocusedProjectId(null);
      setSettingsContext({
        projectId: context?.projectId ?? null,
        threadId: context?.threadId ?? null,
        scope:
          context?.scope === "project" || context?.scope === "thread"
            ? context.scope
            : "global",
        tab: context?.tab ?? null,
      });
      setSettingsCategory(category);
      setSettingsOpen(true);
    },
    [],
  );
  const openAgentTeamSettings = useCallback(() => {
    openSettingsCategory("agent-team");
  }, [openSettingsCategory]);

  const dispatchPluginNavigation = useCallback(
    (
      pluginKey: string,
      navigation: PluginUiNavigation,
      context: PluginCommandContext = {},
    ) => {
      switch (navigation.kind) {
        case "open_settings_section": {
          const sectionId = navigation.section_id?.trim();
          const category = (
            sectionId
              ? `plugin:${pluginKey}:${sectionId}`
              : `plugin:${pluginKey}`
          ) as SettingsCategory;
          setPluginCommandDialog(null);
          openSettingsCategory(category, {
            scope: normalizePluginCommandScope(
              navigation.scope ?? context.scope,
            ),
            projectId: context.projectId ?? null,
            threadId: context.threadId ?? null,
            tab: navigation.tab ?? context.tab ?? null,
          });
          break;
        }
        case "open_panel": {
          const panelId = navigation.panel_id?.trim();
          if (!panelId) {
            break;
          }
          const title = getActivePluginPanelTitle(
            pluginsState.items,
            pluginKey,
            panelId,
          );
          setToolNavTarget(null);
          setToolPage(null);
          setSettingsOpen(false);
          setPluginCommandDialog(null);
          openPluginPanel(pluginKey, panelId, title ?? pluginKey);
          break;
        }
        default:
          break;
      }
    },
    [openPluginPanel, openSettingsCategory, pluginsState.items],
  );

  const handlePluginNavigation = useCallback(
    (
      pluginKey: string,
      navigation: PluginUiNavigation,
      context: PluginCommandContext = {},
    ) => {
      dispatchPluginNavigation(pluginKey, navigation, context);
    },
    [dispatchPluginNavigation],
  );

  const runPluginCommand = useCallback(
    async (
      pluginKey: string,
      commandId: string,
      context: PluginCommandContext = {},
      payload?: Record<string, unknown>,
    ): Promise<void> => {
      const invoke = client.http.invokePluginCommand;
      if (!invoke) {
        return;
      }
      setPluginToast(null);
      try {
        const request: PluginCommandInvokeRequest = {
          ...(payload !== undefined ? { payload } : {}),
          project_id: context.projectId ?? null,
          thread_id: context.threadId ?? null,
          scope: context.scope ?? null,
          locale: language,
        };
        const response = await invoke(pluginKey, commandId, request);
        if (response.toast) {
          setPluginToast({
            tone: response.toast.tone,
            message: response.toast.message,
          });
        } else if (response.message) {
          setPluginToast({
            tone: response.ok ? "success" : "error",
            message: response.message,
          });
        } else if (!response.ok) {
          setPluginToast({ tone: "error", message: "Plugin command failed." });
        }
        if (response.dialog) {
          setPluginCommandDialog({
            pluginKey,
            commandId,
            context,
            dialog: response.dialog,
          });
        } else if (response.close_dialog) {
          setPluginCommandDialog(null);
        }
        if (response.navigation) {
          dispatchPluginNavigation(pluginKey, response.navigation, context);
        }
      } catch (caught: unknown) {
        setPluginToast({
          tone: "error",
          message: describeError(caught, "Plugin command failed."),
        });
      }
    },
    [client.http, dispatchPluginNavigation, language],
  );

  const openSettings = () => {
    openSettingsCategory("appearance");
  };

  const openProjectSettings = (projectId: string) => {
    openSettingsCategory("projects");
    setFocusedProjectId(projectId);
  };

  /**
   * Opens one conversation on its owning host. A remote host switches the
   * active host and holds the target as a pending jump until that host's
   * project and thread rows hydrate; the active host selects directly.
   */
  const openHostThread = (
    targetHostId: string,
    projectId: string,
    threadId: string,
  ) => {
    if (targetHostId === client.hostId) {
      selectThread(threadId, projectId);
      return;
    }
    manager?.selectHost?.(targetHostId);
    setSettingsOpen(false);
    setHostDialog(null);
    selectThread(threadId, projectId);
    setPendingJump({
      hostId: targetHostId,
      threadId,
      workspaceId: null,
      projectId,
    });
  };

  /** Routes a grouped sidebar row to its host, keeping legacy single-host clicks. */
  const selectSidebarThread = (
    threadId: string,
    projectId: string,
    targetHostId?: string,
  ) => {
    if (targetHostId === undefined || targetHostId === client.hostId) {
      selectThread(threadId, projectId);
      return;
    }
    openHostThread(targetHostId, projectId, threadId);
  };

  /** Opens one search result on the host that produced it. */
  const openSearchResult = (
    result: ThreadSearchResult,
    targetHostId?: string,
  ) => {
    if (!targetHostId || targetHostId === client.hostId) {
      selectThread(result.thread_id, result.project_id);
      return;
    }
    openHostThread(targetHostId, result.project_id, result.thread_id);
  };

  /**
   * Opens a recent thread from the tray. The target project and thread are
   * named at once, so a thread this host already lists is shown immediately; a
   * cross-project or cross-host target also holds a pending jump until its
   * project's thread list has hydrated.
   */
  const openTrayThread = (
    hostId: string,
    projectId: string,
    threadId: string,
  ) => {
    if (hostId !== client.hostId) {
      manager?.selectHost?.(hostId);
    }
    // Choosing work from the tray reveals it, so a registry or settings dialog
    // opened from the same menu must not keep covering it.
    setSettingsOpen(false);
    setHostDialog(null);
    selectThread(threadId, projectId);
    const known = threads.some(
      (thread) =>
        thread.thread_id === threadId && thread.project_id === projectId,
    );
    if (known) {
      setPendingJump(null);
      return;
    }
    setPendingJump({ hostId, threadId, workspaceId: null, projectId });
  };

  /**
   * Maps one tray action onto the pane it names. Native window items and any
   * kind this build does not know plan to nothing and leave the workbench as is.
   */
  const handleTrayAction = (action: TrayAction) => {
    const intent = planTrayAction(action);
    if (!intent) {
      return;
    }
    switch (intent.kind) {
      case "select_host":
        manager?.selectHost?.(intent.hostId);
        break;
      case "open_settings":
        openSettings();
        break;
      case "add_host":
        openSettingsCategory("hosts");
        setHostDialog({ mode: "create" });
        break;
      case "open_thread":
        openTrayThread(intent.hostId, intent.projectId, intent.threadId);
        break;
    }
  };

  // The shell reports actions through one long-lived listener, so the latest
  // handler travels in a ref and the subscription is established only once.
  const trayActionHandler = useRef(handleTrayAction);
  useEffect(() => {
    trayActionHandler.current = handleTrayAction;
  });
  useEffect(() => {
    if (platformMode !== "desktop") {
      return;
    }
    let unlisten: (() => void) | null = null;
    let mounted = true;
    void getPlatform()
      .then((platform) =>
        platform.onTrayAction((action) => trayActionHandler.current(action)),
      )
      .then((remove) => {
        if (mounted) {
          unlisten = remove;
        } else {
          remove();
        }
      })
      .catch(() => {
        // A missing desktop bridge leaves tray actions unrouted.
      });
    return () => {
      mounted = false;
      unlisten?.();
    };
  }, []);

  /**
   * Opens the session one approval reminder names. A row the workbench already
   * lists is selected at once; an unknown or cross-host target holds a pending
   * jump until that host's projects and threads hydrate.
   */
  const openApprovalEntry = (target: ApprovalOpenTarget) => {
    const projectId =
      target.projectId ??
      threads.find((thread) => thread.thread_id === target.threadId)
        ?.project_id ??
      null;
    if (target.hostId !== client.hostId) {
      manager?.selectHost?.(target.hostId);
    }
    // Choosing work from the reminder reveals it, so a registry or settings
    // dialog opened earlier must not keep covering it.
    setSettingsOpen(false);
    setHostDialog(null);
    if (projectId === null) {
      setPendingJump({
        hostId: target.hostId,
        threadId: target.threadId,
        workspaceId: null,
        projectId: null,
      });
      return;
    }
    selectThread(target.threadId, projectId);
    const known = threads.some(
      (thread) =>
        thread.thread_id === target.threadId && thread.project_id === projectId,
    );
    if (known) {
      setPendingJump(null);
      return;
    }
    setPendingJump({
      hostId: target.hostId,
      threadId: target.threadId,
      workspaceId: null,
      projectId,
    });
  };

  // The shell reports an opened reminder through one long-lived listener, so
  // the latest handler travels in a ref and the subscription is established
  // only once.
  const approvalOpenHandler = useRef(openApprovalEntry);
  useEffect(() => {
    approvalOpenHandler.current = openApprovalEntry;
  });
  useEffect(() => {
    if (platformMode !== "desktop") {
      return;
    }
    let unlisten: (() => void) | null = null;
    let mounted = true;
    void getPlatform()
      .then((platform) =>
        platform.onApprovalOpen((target) =>
          approvalOpenHandler.current(target),
        ),
      )
      .then((remove) => {
        if (mounted) {
          unlisten = remove;
        } else {
          remove();
        }
      })
      .catch(() => {
        // A missing desktop bridge leaves reminder opens unrouted.
      });
    return () => {
      mounted = false;
      unlisten?.();
    };
  }, []);

  const dialogHost =
    hostDialog?.hostId !== undefined
      ? managedHosts.find((row) => row.hostId === hostDialog.hostId)
      : undefined;

  /**
   * Enables or disables a registered peer. The local host re-reads its
   * registry and the pool reconciles in the background, so the row reflects the
   * committed flag on the next manager notification.
   */
  const toggleHost = (hostId: string, enabled: boolean) => {
    const toggle = manager?.toggleHost;
    if (!toggle) {
      return;
    }
    void Promise.resolve(toggle(hostId, enabled)).catch((error: unknown) => {
      setCommandError(describeError(error));
    });
  };

  const uploadAttachment = client.http.uploadAttachment
    ? async (file: File) => {
        let threadId = selectedThread?.thread_id;
        if (!threadId) {
          const target = newThreadProjectTarget;
          const draftThread =
            target !== null ? await ensureDraftThread(target) : null;
          threadId = draftThread?.thread_id;
          if (!threadId) {
            throw new Error(t("attachment upload is unavailable"));
          }
        }
        const uploaded = await client.http.uploadAttachment?.(threadId, file);
        if (!uploaded) {
          throw new Error(t("attachment upload is unavailable"));
        }
        // The persisted row is committed on the thread stream, which a client
        // without a live subscription would not see; caching it here keeps the
        // chip visible without refetching the thread list.
        client.store.addAttachment(client.hostId, threadId, uploaded);
        return uploaded;
      }
    : undefined;
  const getAttachment = client.http.getAttachment
    ? (attachmentId: string) =>
        client.http.getAttachment?.(attachmentId) ??
        Promise.reject(new Error(t("attachment download is unavailable")))
    : undefined;
  const getWorkspaceFile = client.http.getWorkspaceFile
    ? (workspaceId: string, path: string) =>
        client.http.getWorkspaceFile?.(workspaceId, path) ??
        Promise.reject(new Error(t("workspace file read is unavailable")))
    : undefined;

  // The @ menu asks for the selected agent's catalog whenever it opens;
  // the project id follows the thread being composed, or the draft project.
  const loadAgentExtensions = useMemo(() => {
    const http = client.http;
    const projectId = selectedThread?.project_id ?? selectedProjectId;
    return (providerId: string): Promise<AgentExtensionList> => {
      if (!projectId || !http.listAgentExtensions) {
        return Promise.resolve({ extensions: [], supported: false });
      }
      return http.listAgentExtensions(providerId, projectId);
    };
  }, [client.http, selectedProjectId, selectedThread?.project_id]);

  // The directory browser refetches whenever its `http` object changes, so the
  // listing surface is memoized per host HTTP client and survives streaming
  // deltas that re-render the workbench.
  const remoteFs = useMemo(() => {
    const listFs = client.http.listFs;
    return listFs ? { listFs } : undefined;
  }, [client.http]);

  // Device settings callbacks follow the selected host's HTTP client; keeping
  // their identity stable stops the dialog from reloading on unrelated renders.
  const deviceSettings = useMemo(() => {
    const http = client.http;
    return {
      loadTokens: http.listTokens,
      revokeToken: http.revokeToken,
      downloadDiagnostics: http.downloadDiagnostics,
    };
  }, [client.http]);

  const desktopHosts = platformMode === "desktop" && manager ? manager : null;

  // One mounted switcher node serves the composer's host panel; desktop mode
  // offers it even for a single local host so operators can add a peer or open
  // the approval inbox. Browser mode passes none and keeps static status text.
  const hostSwitcherNode = desktopHosts ? (
    <HostSwitcher
      hosts={managedHosts}
      activeHostId={desktopHosts.activeHostId?.() ?? client.hostId}
      onSelect={(hostId) => {
        desktopHosts.selectHost?.(hostId);
        setHostsOpen(false);
      }}
    />
  ) : undefined;

  const updateChecks = resolveUpdateChecksPreferences(preferences.updateChecks);
  const updateCenter = useUpdateCenter(
    client,
    descriptor,
    updateChecks,
    activeHostStatus === "connected",
  );
  const desktopUpdate = useDesktopUpdate({ autoCheck: true });

  /** A grouped sidebar action may target only the active host (or legacy). */
  const hostActionAllowed = (targetHostId?: string) =>
    targetHostId === undefined || targetHostId === client.hostId;
  // The multi-host filter popup lists projects of every host; only rows that
  // belong to the active host may dispatch project actions.
  const activeHostProjectIds = new Set(
    knownProjects.map((project) => project.project_id),
  );

  // The filter and Add project controls live beside the New Thread row in
  // grouped multi-host mode (hosts render directly below the toolbar); the
  // legacy single-host path keeps its Projects heading row unchanged.
  const projectFilterControl = (
    <SidebarProjectFilter
      projects={knownProjects}
      selectedProjectIds={filterProjectIds}
      showNoProject={threads.some(
        (thread) => thread.project_id === NO_PROJECT_ID,
      )}
      noProjectLabel={noProjectProject?.name ?? t("No Project")}
      onSelectionChange={setFilterProjectIds}
      onAddProject={() => setNewProjectOpen(true)}
      onCreateThread={(projectId) => {
        if (multiHostMode && !activeHostProjectIds.has(projectId)) {
          return;
        }
        void newThreadForProject(projectId, "auto");
      }}
      onOpenProjectSettings={(projectId) => {
        if (multiHostMode && !activeHostProjectIds.has(projectId)) {
          return;
        }
        openProjectSettings(projectId);
      }}
      onRevealProject={(project) => {
        if (multiHostMode && !activeHostProjectIds.has(project.project_id)) {
          return;
        }
        void revealProjectInFileManager(project);
      }}
      onDeleteProject={(projectId) => {
        if (multiHostMode && !activeHostProjectIds.has(projectId)) {
          return;
        }
        requestProjectDelete(projectId);
      }}
      showRevealInFinder={
        platformMode === "desktop" && descriptor?.kind !== "remote_headless"
      }
      {...(multiHostMode
        ? {
            hostGroups: filterHostGroups,
            selectedHostIds,
            onHostSelectionChange: setSelectedHostIds,
            selectedProjectKeys,
            onProjectSelectionChange: setSelectedProjectKeys,
          }
        : {
            hosts: desktopHosts ? managedHosts : [],
            activeHostId: desktopHosts?.activeHostId?.() ?? client.hostId,
            onSelectHost: (selectionHostId: string) =>
              desktopHosts?.selectHost?.(selectionHostId),
          })}
    />
  );

  const addProjectButton = (
    <button
      type="button"
      aria-label={t("Add project")}
      title={t("Add project")}
      onClick={() => setNewProjectOpen(true)}
      className="inline-flex size-6 shrink-0 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-foreground/5 hover:text-foreground focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus"
    >
      <FolderPlus aria-hidden="true" className="size-4" />
    </button>
  );

  const projectsHeading = multiHostMode ? null : (
    <div className="flex shrink-0 items-center gap-1 px-2.5 pt-2 pb-1">
      <h2 className="min-w-0 flex-1 truncate text-[13px] font-semibold text-muted-foreground">
        {t("Projects")}
      </h2>
      {projectFilterControl}
      {addProjectButton}
    </div>
  );

  const newThreadShortcutLabel = formatShortcut(
    resolvedNewThreadShortcut(preferences.shortcuts?.newThread),
    isMacPlatform(),
  );

  const sidebarBody = (
    <aside
      aria-label={t("Projects")}
      className="relative flex h-full min-h-0 flex-col overflow-hidden bg-surface"
    >
      <div className="flex items-center justify-end border-b border-border px-3 py-1 min-[901px]:hidden">
        <Button
          size="sm"
          variant="ghost"
          className="px-1.5"
          onClick={() => setSidebarCollapsed(true)}
        >
          {t("Hide sidebar")}
        </Button>
      </div>
      <div className="relative shrink-0">
        <HostHeader
          macTitlebar={macTitlebar}
          onCollapse={() => setSidebarCollapsed(true)}
          onSearch={() => setSearchOpen(true)}
        />
      </div>
      <div
        data-testid="sidebar-toolbar"
        data-fixed="true"
        className="flex shrink-0 flex-col px-2.5 pb-2"
      >
        <div className="flex items-center gap-0.5">
          <button
            type="button"
            aria-label={t("New Thread")}
            title={t("New thread")}
            onClick={openNewThreadPicker}
            className="flex h-[35px] min-w-0 flex-1 items-center gap-2 rounded-lg border border-transparent px-2.5 text-left text-[12.5px] font-medium text-foreground/85 transition-colors hover:bg-foreground/5 hover:text-foreground focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus"
          >
            <Plus
              aria-hidden="true"
              className="size-4 shrink-0 text-muted-foreground"
            />
            <span className="min-w-0 flex-1 truncate">{t("New Thread")}</span>
            <kbd className="shrink-0 font-mono text-[10px] leading-none text-muted-foreground/60">
              {newThreadShortcutLabel}
            </kbd>
          </button>
          {multiHostMode ? (
            <>
              {projectFilterControl}
              {addProjectButton}
            </>
          ) : null}
        </div>
        <button
          type="button"
          aria-label={t("Plugins")}
          title={t("Plugins")}
          aria-pressed={toolPage === "plugins" || pluginsViewOpen}
          onClick={openPluginsPage}
          className={cn(
            "mt-0.5 flex h-[33px] min-w-0 w-full items-center gap-2 rounded-lg border px-2.5 text-left text-[12.5px] transition-colors focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus",
            toolPage === "plugins" || pluginsViewOpen
              ? "border-border bg-surface-raised font-medium text-foreground shadow-sm"
              : "border-transparent font-medium text-foreground/85 hover:bg-foreground/5 hover:text-foreground",
          )}
        >
          <Puzzle
            aria-hidden="true"
            className="size-4 shrink-0 text-muted-foreground"
          />
          <span className="min-w-0 flex-1 truncate">{t("Plugins")}</span>
          <span
            data-testid="plugins-installed-count"
            className="shrink-0 rounded-full border border-border bg-surface-muted px-1.5 py-0.5 text-[10px] font-medium leading-none text-muted-foreground tabular-nums"
          >
            {installedPluginCount}
          </span>
          {pluginUpdateCount > 0 ? (
            <span
              data-testid="plugins-update-dot"
              role="status"
              aria-label={t("{count} plugin updates available", {
                count: pluginUpdateCount,
              })}
              title={t("{count} plugin updates available", {
                count: pluginUpdateCount,
              })}
              className="size-1.5 shrink-0 rounded-full bg-blue-500"
            />
          ) : null}
        </button>
      </div>
      <div className="flex min-h-0 flex-1 flex-col">
        <ThreadErrorHintsProvider hints={threadErrorHints}>
          <ProjectSidebar
            // A host switch replaces the single-host pane so drafts and any
            // open directory browser belong to the host that owns them; the
            // grouped multi-host pane stays mounted so host/archive collapse
            // survives switching the active host.
            key={multiHostMode ? "grouped-sidebar" : client.hostId}
            projects={sidebarProjects}
            hostGroups={multiHostMode ? filteredHostGroups : undefined}
            selectedProjectId={selectedProjectId}
            selectedHostId={client.hostId}
            selectedThreadId={selectedThreadId}
            threadsByProject={sidebarThreadsByProject}
            turnsByThread={turnsByThread}
            agentTeamWorkersByThread={agentTeamWorkersByThread}
            onOpenAgentTeamRun={(threadId, workerId, title, targetHostId) => {
              if (!hostActionAllowed(targetHostId)) {
                return;
              }
              const target = knownThreadRows.find(
                (row) => row.thread_id === threadId,
              );
              if (target && threadId !== selectedThreadId) {
                selectSidebarThread(
                  target.thread_id,
                  target.project_id,
                  targetHostId,
                );
              }
              openAgentTeamWorker(workerId, title, threadId);
            }}
            onSelectProject={(projectId, targetHostId) => {
              if (!hostActionAllowed(targetHostId)) {
                return;
              }
              // A header click only names the next New Thread and composer
              // target; it never opens, navigates or closes a conversation.
              setNewThreadProjectId(projectId);
            }}
            onSelectThread={selectSidebarThread}
            onCreateThread={(projectId, targetHostId) => {
              if (!hostActionAllowed(targetHostId)) {
                return;
              }
              openNewThreadDraft(projectId);
            }}
            onOpenProjectSettings={(projectId, targetHostId) => {
              if (!hostActionAllowed(targetHostId)) {
                return;
              }
              openProjectSettings(projectId);
            }}
            onDeleteProject={(projectId, targetHostId) => {
              if (!hostActionAllowed(targetHostId)) {
                return;
              }
              requestProjectDelete(projectId);
            }}
            onRevealProject={(project, targetHostId) => {
              if (!hostActionAllowed(targetHostId)) {
                return;
              }
              void revealProjectInFileManager(project);
            }}
            collapsedProjectIds={collapsedProjectIds}
            onToggleProjectCollapsed={toggleProjectCollapsed}
            projectsHeading={projectsHeading}
            groupedEmptyState={
              multiHostMode ? (
                <div className="flex flex-col items-start gap-2 px-2.5 py-2 text-xs text-muted-foreground">
                  <p>{t("No conversations match the current filter.")}</p>
                  <Button
                    type="button"
                    size="sm"
                    variant="outline"
                    onClick={() => {
                      setSelectedHostIds([]);
                      setSelectedProjectKeys([]);
                    }}
                  >
                    {t("Clear filters")}
                  </Button>
                </div>
              ) : undefined
            }
            onCreateProject={createProject}
            onAddProject={() => setNewProjectOpen(true)}
            mode={platformMode}
            hostKind={descriptor?.kind}
            hostName={activeHostName}
            providers={descriptor?.available_providers}
            workspacesById={sidebarWorkspacesById}
            activitiesByThread={activitiesByThread}
            capabilities={descriptor?.capabilities}
            remoteFs={remoteFs}
            noProjectThreads={
              noProjectProject && noProjectVisible
                ? (sidebarThreadsByProject[NO_PROJECT_ID] ?? [])
                : undefined
            }
            noProjectProject={noProjectProject}
            archivedThreads={sidebarArchivedThreads}
            archivedCleanupHttp={client.http}
            storedArchivedThreads={sidebarStoredArchivedThreads}
            doneThreadTimes={hostCompletionMarks}
            backgroundRunningThreadIds={backgroundRunningThreadIds}
            draftThreadIds={draftThreadIds}
            onDismissMergeConflict={(threadId, targetHostId) => {
              if (!hostActionAllowed(targetHostId)) {
                return;
              }
              dismissMergeConflict(threadId);
            }}
            onArchiveThread={(threadId, targetHostId) => {
              if (!hostActionAllowed(targetHostId)) {
                return;
              }
              archiveThread(threadId);
            }}
            onUnarchiveThread={(threadId, targetHostId) => {
              if (!hostActionAllowed(targetHostId)) {
                return;
              }
              unarchiveThread(threadId);
            }}
            onRenameThread={(threadId, title, targetHostId) => {
              if (!hostActionAllowed(targetHostId)) {
                return;
              }
              renameThread(threadId, title);
            }}
            onForkThread={(threadId, targetHostId) => {
              if (!hostActionAllowed(targetHostId)) {
                return;
              }
              void forkThread(threadId);
            }}
            onDeleteThread={(threadId, targetHostId) => {
              if (!hostActionAllowed(targetHostId)) {
                return;
              }
              deleteThread(threadId);
            }}
            onPinThread={(threadId, targetHostId) => {
              if (!hostActionAllowed(targetHostId)) {
                return;
              }
              pinThread(threadId);
            }}
            onUnpinThread={(threadId, targetHostId) => {
              if (!hostActionAllowed(targetHostId)) {
                return;
              }
              unpinThread(threadId);
            }}
            pluginThreadActionCommands={pluginThreadActionCommands}
            onPluginThreadAction={(
              pluginKey,
              commandId,
              projectId,
              threadId,
            ) => {
              void runPluginCommand(pluginKey, commandId, {
                projectId,
                threadId,
              });
            }}
          />
        </ThreadErrorHintsProvider>
      </div>
      {archiveNotice ? (
        <div className="pointer-events-none absolute inset-x-2.5 bottom-[50px] z-40">
          <ArchiveNoticeStack
            notice={archiveNotice}
            onUndoAll={undoArchiveAll}
            onUndoItem={undoArchiveItem}
            onToggleExpanded={toggleArchiveNoticeExpanded}
            onCollapse={collapseArchiveNotice}
          />
        </div>
      ) : null}
      <SidebarFooter
        capabilities={descriptor?.capabilities}
        activeTool={toolPage === "plugins" ? null : toolPage}
        onOpenTool={openToolFromSidebar}
        undoNotice={undoNotice ? { summary: undoNotice.summary } : null}
        onUndo={undoArrangement}
        updateControl={
          <SidebarUpdateCenter
            key={client.hostId}
            updateCenter={updateCenter}
            appUpdate={desktopUpdate}
          />
        }
        onOpenSettings={openSettings}
      />
    </aside>
  );

  const toolBack = () => {
    setToolNavTarget(null);
    setToolPage(null);
  };

  const toolBody =
    toolPage === "usage" ? (
      <UsagePanel
        key={`${client.hostId}:usage`}
        hostId={client.hostId}
        projects={knownProjects}
        http={client.http}
        localOnly={descriptor?.kind === "local_embedded"}
        onBack={toolBack}
      />
    ) : toolPage === "pull-requests" ? (
      <PullRequestsPanel
        key={`${client.hostId}:pull-requests`}
        hostId={client.hostId}
        projects={knownProjects}
        http={client.http}
        onBack={toolBack}
        analysisRunner={resolvedAnalysisRunner}
        workflow={toolWorkflow}
        navTarget={toolNavTarget}
        onNavigate={navigateTool}
        onOpenComposerSettings={() => openSettingsCategory("composer")}
        onStartSession={startWorkflowSession}
        onOpenThread={(threadId, projectId) =>
          selectThread(threadId, projectId)
        }
      />
    ) : toolPage === "issues" ? (
      <IssuesPanel
        key={`${client.hostId}:issues`}
        hostId={client.hostId}
        projects={knownProjects}
        http={client.http}
        onBack={toolBack}
        analysisRunner={resolvedAnalysisRunner}
        workflow={toolWorkflow}
        navTarget={toolNavTarget}
        onNavigate={navigateTool}
        onOpenComposerSettings={() => openSettingsCategory("composer")}
        onStartSession={startWorkflowSession}
        onOpenThread={(threadId, projectId) =>
          selectThread(threadId, projectId)
        }
      />
    ) : toolPage === "worktrees" ? (
      <WorktreeResourcesPanel
        key={`${client.hostId}:worktrees`}
        hostId={client.hostId}
        http={client.http}
        onCommand={runCommand}
        onBack={toolBack}
      />
    ) : toolPage === "plugins" ? (
      <PluginMarketplacePage
        key={`${client.hostId}:plugins`}
        client={pluginMarketplaceClient}
        plugins={pluginsState.items}
        loading={
          supportsPlugins &&
          Boolean(client.http.listPlugins) &&
          !pluginsState.loaded &&
          pluginsQuery.isPending
        }
        error={
          pluginsQuery.isError
            ? describeError(pluginsQuery.error, t("Could not load plugins."))
            : null
        }
        revision={pluginsState.revision}
        catalogSources={pluginsState.catalogSources}
        catalogStatus={pluginsState.catalogStatus}
        readOnly={!supportsPlugins || !client.http.listPlugins}
        onReload={() => void pluginsQuery.refetch()}
        onPluginsChanged={handlePluginsChanged}
        onBack={toolBack}
        onOpenPanel={(plugin, panel) => {
          setToolNavTarget(null);
          setToolPage(null);
          openPluginPanel(
            plugin.qualified_key,
            panel.id,
            panel.title || plugin.name,
          );
        }}
        onConfigurePlugin={(plugin) => {
          const category = getPluginPrimarySettingsCategory(plugin);
          if (!category) {
            return;
          }
          setToolNavTarget(null);
          setToolPage(null);
          openSettingsCategory(category);
        }}
      />
    ) : null;

  const getBlob = useCallback(
    (sha256: string) => client.http.getBlob(sha256),
    [client.http],
  );
  const changesSource = useMemo(
    () => ({
      hostId: client.hostId,
      store: client.store,
      getDiff: client.http.getDiff,
    }),
    [client.hostId, client.http.getDiff, client.store],
  );
  const pushSource = useMemo(
    () => ({
      hostId: client.hostId,
      store: client.store,
      getPushPreview: client.http.getPushPreview,
    }),
    [client.hostId, client.http.getPushPreview, client.store],
  );
  const workspaceHosts = useMemo(
    () =>
      desktopHosts
        ? managedHosts.map((row) => ({
            hostId: row.hostId,
            displayName: row.displayName,
          }))
        : descriptor
          ? [
              {
                hostId: client.hostId,
                displayName: descriptor.display_name,
              },
            ]
          : [],
    [client.hostId, descriptor, desktopHosts, managedHosts],
  );
  const handleCloseHosts = useCallback(() => setHostsOpen(false), []);
  const handleToggleHosts = useMemo(
    () => (desktopHosts ? () => setHostsOpen((open) => !open) : undefined),
    [desktopHosts],
  );

  const workspaceBody =
    toolBody ??
    (knownProjects.length > 0 ||
    threads.length > 0 ||
    archivedRows.length > 0 ||
    // The home draft owns the project/No Project entries, so a host that has
    // finished loading with no project still gets it instead of a bare pane.
    (!projectsQuery.isPending && knownProjects.length === 0) ? (
      <HotThreadWorkspace
        // A host switch replaces the pane, while the workspace itself stays
        // mounted across thread switches so a timeline link can select a fork
        // without discarding the pane element; thread-local state and the
        // composer reset from the selected-thread effects below.
        key={client.hostId}
        store={client.store}
        hostId={client.hostId}
        hotThreadId={selectedThread?.thread_id}
        descriptor={descriptor}
        thread={selectedThread}
        turns={turns}
        hasOlderTurns={hasOlderTurns}
        onLoadOlderTurns={loadOlderTurns}
        queuedTurns={queuedTurns}
        approvals={approvals}
        activeTurn={activeTurn}
        onComposerSubmit={submitMessage}
        onCommand={runCommand}
        onGetBlob={getBlob}
        onGetWorkspaceFile={getWorkspaceFile}
        changesSource={changesSource}
        remoteUrl={repositoryQuery.data?.remote_url ?? null}
        pushSource={pushSource}
        workspace={workspace}
        draftBranch={draftBranch}
        repositoryAvailable={repositoryAvailable}
        projectBranches={projectBranchesQuery.data ?? null}
        projectBranchesFetching={projectBranchesQuery.isFetching}
        projectBranchesError={projectBranchesQuery.isError}
        onRefreshProjectBranches={projectBranchesQuery.refetch}
        providerQuotaHttp={client.http}
        providerQuotaLocalOnly={descriptor?.kind === "local_embedded"}
        onOpenUsage={() => openToolFromSidebar("usage")}
        attachments={attachments}
        activities={activities}
        onLoadAgentExtensions={loadAgentExtensions}
        subagents={subagents}
        subagentItemsByRun={subagentItemsByRun}
        subagentHistoryCompleteByRun={subagentHistoryCompleteByRun}
        onLoadSubagentHistory={loadSubagentHistory}
        onUploadAttachment={uploadAttachment}
        onGetAttachment={getAttachment}
        onSearchFiles={composerSearchFiles}
        onRenameThread={renameThread}
        onPinThread={pinThread}
        onUnpinThread={unpinThread}
        onArchiveThread={archiveThread}
        onUnarchiveThread={unarchiveThread}
        onForkThread={(threadId) => void forkThread(threadId)}
        onDeleteThread={deleteThread}
        onDismissMergeConflict={dismissMergeConflict}
        onOpenDiff={openDiff}
        onOpenFiles={openFiles}
        onOpenBrowser={openOrFocusBrowserTab}
        canOpenBrowser={canOpenBrowser}
        onEditAnnotation={canOpenBrowser ? openAnnotationEditor : undefined}
        canOpenFiles={canOpenFiles}
        browserNotices={selectedThreadBrowserNotices}
        browserClient={browserClient}
        onOpenBrowserSession={openBrowserSession}
        onOpenFile={openFile}
        onOpenSubagent={openSubagent}
        agentTeamWorkers={agentTeamWorkers}
        agentTeamWorkerTurns={workerTurnsByWorker}
        agentTeamWorkerHotSnapshots={workerHotSnapshotsByWorker}
        threadArtifacts={threadArtifacts}
        onReadThreadArtifact={client.http.readThreadArtifact}
        playbookRuns={playbookRuns}
        agentTeamAgents={agentTeamAgents}
        agentTeamPlaybooks={agentTeamPlaybooks}
        onLoadAgentTeamAgents={async () =>
          client.http.listAgentTeamAgents
            ? await client.http.listAgentTeamAgents()
            : []
        }
        onLoadAgentTeamPlaybooks={async () =>
          client.http.listAgentTeamPlaybooks
            ? await client.http.listAgentTeamPlaybooks()
            : []
        }
        agentTeamPolicy={agentTeamPolicy}
        onLoadAgentTeamWorkerTurns={loadAgentTeamWorkerTurns}
        onLoadAgentTeamWorkerEvents={loadAgentTeamWorkerEvents}
        onReplyWorkerDecision={replyAgentTeamWorkerDecision}
        onUpsertAgentTeamAgent={upsertAgentTeamAgent}
        onOpenAgentTeamSettings={openAgentTeamSettings}
        onOpenAgentTeamWorker={openAgentTeamWorker}
        onOpenAgentTeamDiff={(threadId, workerId, title) =>
          openAgentTeamWorkerDiff(workerId, title, threadId)
        }
        plugins={pluginsState.items}
        pluginThreadActionCommands={pluginThreadActionCommands}
        onPluginThreadAction={(pluginKey, commandId) => {
          void runPluginCommand(pluginKey, commandId, {
            projectId: selectedThread?.project_id ?? selectedProjectId ?? null,
            threadId: selectedThread?.thread_id ?? null,
          });
        }}
        pluginSessionContextCommands={pluginSessionContextCommands}
        onPluginSessionContextCommand={(pluginKey, commandId) => {
          void runPluginCommand(pluginKey, commandId, {
            projectId: selectedThread?.project_id ?? selectedProjectId ?? null,
            threadId: selectedThread?.thread_id ?? null,
          });
        }}
        onOpenPluginSettings={(plugin) => {
          const category = getPluginPrimarySettingsCategory(plugin);
          if (!category) {
            return;
          }
          setToolNavTarget(null);
          setToolPage(null);
          openSettingsCategory(category);
        }}
        pluginComposerMentions={pluginComposerMentions}
        backgroundTasks={backgroundTasks}
        onOpenBackgroundTask={handleOpenBackgroundTask}
        onOpenToolCall={openToolCall}
        onOpenBlob={openBlob}
        onOpenAttachment={openAttachment}
        onCloseTerminal={closeTerminalSession}
        onWatchSetupTail={watchSetupTail}
        onOpenFork={openForkThread}
        reviewOpen={diffActive}
        onToggleReview={toggleReviewTab}
        drawerOpen={drawerTargetVisible}
        onToggleFiles={toggleFilesTab}
        projectId={headerProject?.projectId}
        projectName={headerProject?.projectName}
        projectPath={headerProjectPath}
        contextPanelHidden={preferences.contextPanel?.hidden}
        onContextPanelHiddenChange={(hidden) =>
          client.store.setPreferences({ contextPanel: { hidden } })
        }
        onNewThreadInProject={(projectId) =>
          void newThreadForProject(projectId, "auto")
        }
        hosts={workspaceHosts}
        activeHostId={desktopHosts?.activeHostId?.() ?? client.hostId}
        onSelectHost={desktopHosts?.selectHost}
        hostName={activeHostName}
        hostStatus={activeHostStatus}
        stepsLoading={selectedStepsLoading}
        stepsStale={selectedStepsStale}
        onRetrySteps={
          selectedThread && typeof client.subscribeThread === "function"
            ? retrySelectedThread
            : undefined
        }
        macTitlebar={macTitlebar}
        macTitlebarInset={macTitlebar && !sidebarVisible}
        hostSwitcher={hostSwitcherNode}
        hostsOpen={hostsOpen}
        onToggleHosts={handleToggleHosts}
        onCloseHosts={handleCloseHosts}
        pendingApprovals={totalPendingApprovals}
        projects={knownProjects}
        selectedProjectId={newThreadProjectTarget}
        onSelectProject={(projectId) => {
          // The composer's project choice moves the workspace too, so it keeps
          // the pending target and the existing explicit selection in step.
          setNewThreadProjectId(projectId);
          setExplicitProjectId(projectId);
        }}
        onSelectNoProject={selectNoProject}
        onNewProject={() => void openNewProject()}
        onOpenProjectPicker={() => setProjectPickerOpen(true)}
        onStartThread={(mode, projectId, worktreeBaseBranch) =>
          newThreadInProject(mode, projectId, worktreeBaseBranch)
        }
        favoriteModels={preferences.favoriteModels}
        onToggleFavoriteModel={toggleFavoriteModel}
        onRefreshProviders={() => void refreshProviders()}
        composerDefaults={preferences.composerDefaults}
        onComposerDefaultsChange={updateComposerDefaults}
        composerUndoShortcut={resolvedComposerUndoShortcut(
          preferences.shortcuts?.composerUndo,
        )}
        seasonalEffects={seasonalEffects}
        onDisableSeasonalEffects={() => setSeasonalEffects(false)}
        offlineReadOnly={
          multiHostMode &&
          activeHostStatus !== undefined &&
          activeHostStatus !== "connected"
        }
        providersSettled={providerRefreshSettled}
        agentSetupSummary={agentSetupSummary}
        onDismissAgentSetupSummary={() => setAgentSetupSummary(null)}
        onOpenAgentSettings={() => openSettingsCategory("providers")}
      />
    ) : (
      <section
        aria-label={t("Workspace")}
        className="flex h-full min-h-0 min-w-0 flex-1 flex-col"
      />
    ));

  const resolveOpenTool = useCallback(
    (toolCallId: string) => {
      const liveHot = selectedThreadId
        ? client.store.getState().hosts[client.hostId]?.hotByThread[
            selectedThreadId
          ]
        : undefined;
      const liveMatch = liveHot?.active_tools.find(
        (tool) => tool.tool_call_id === toolCallId,
      );
      if (liveMatch) {
        return liveMatch;
      }
      for (let i = turns.length - 1; i >= 0; i -= 1) {
        const match = turns[i]?.tool_calls.find(
          (tool) => tool.tool_call_id === toolCallId,
        );
        if (match) {
          return match;
        }
      }
      return undefined;
    },
    [client, selectedThreadId, turns],
  );

  const resolveOpenAttachment = useCallback(
    (attachmentId: string) =>
      attachments.find((item) => item.attachment_id === attachmentId),
    [attachments],
  );

  const resolveSubagentMeta = useCallback(
    (subagentId: string) => {
      const run = subagents.find(
        (candidate) => candidate.subagent_id === subagentId,
      );
      const hasPendingApproval = approvals.some(
        (approval) =>
          approval.subagent_id === subagentId && approval.status === "pending",
      );
      if (!run && !hasPendingApproval) {
        return undefined;
      }
      return {
        title: run?.title,
        provider: run?.provider,
        status: run?.status,
        hasPendingApproval,
      };
    },
    [approvals, subagents],
  );

  const resolveAgentTeamWorkerMeta = useCallback(
    (workerId: string) => {
      const worker = agentTeamWorkers.find(
        (candidate) => candidate.worker_id === workerId,
      );
      const hasPendingApproval = approvals.some(
        (approval) =>
          approval.agent_team_worker_id === workerId &&
          approval.status === "pending",
      );
      if (!worker && !hasPendingApproval) {
        return undefined;
      }
      const agentId = worker?.agent_id?.trim();
      const direction = worker?.direction?.trim();
      const handle = agentId
        ? direction
          ? `@${agentId}/${direction}`
          : `@${agentId}`
        : undefined;
      return {
        title: worker?.title,
        handle,
        provider: worker?.provider,
        status: worker?.status,
        hasPendingApproval,
      };
    },
    [approvals, agentTeamWorkers],
  );

  const resolveBackgroundTask = useCallback(
    (taskId: string) => backgroundTasks.find((task) => task.task_id === taskId),
    [backgroundTasks],
  );

  const drawerMounted = drawerTargetVisible || hasPersistentBrowserTabs;
  const drawerBody = drawerMounted ? (
    <Suspense
      fallback={
        drawerTargetVisible ? (
          <div
            className="min-h-0 flex-1 border-l border-border bg-surface/60"
            aria-hidden="true"
          />
        ) : null
      }
    >
      <WorkbenchPanel
        open={drawerTargetVisible}
        tabs={workbenchTabs}
        activeTabId={activeTabId}
        client={client}
        projectId={drawerProjectId ?? undefined}
        threadId={selectedThread?.thread_id}
        workspace={workspace ?? undefined}
        workspaceExclusive={workspaceExclusive}
        checkpoints={checkpointsQuery.data ?? []}
        onGenerateCommitMessage={generateCommitMessage}
        browserClient={browserClient}
        nativeBrowserSurface={nativeBrowserSurface}
        browserProjectName={browserProjectName}
        openUrlRequests={browserOpenRequestsByTabId}
        onOpenUrlHandled={handleBrowserOpenUrlHandled}
        onBrowserTitleChange={setBrowserTabTitle}
        onBrowserFaviconChange={setBrowserTabFavicon}
        onBrowserSessionResolved={resolveBrowserSession}
        onOpenBrowserSession={openBrowserSession}
        browserAttentionSessionIds={browserAttentionSessionIds}
        parkedBrowserTabs={parkedBrowserTabs}
        onActivateTab={activateTab}
        onCloseTab={handleCloseTab}
        onCloseOtherTabs={handleCloseOtherTabs}
        onCloseTabsToRight={handleCloseTabsToRight}
        onCloseAllTabs={handleCloseAllTabs}
        onOpenDiff={openDiff}
        onOpenFiles={openFiles}
        onOpenBrowser={() => {
          openNewBrowserTab();
        }}
        canOpenBrowser={canOpenBrowser}
        canOpenFiles={canOpenFiles}
        canOpenDiff={canOpenDiff}
        onOpenFile={openFile}
        onOpenBrowserUrl={openSessionLink}
        onOpenBlob={openBlob}
        expanded={drawerExpanded}
        onToggleExpand={toggleDrawerWidth}
        onCommand={runCommand}
        files={drawerFiles}
        getBlob={(sha256) => client.http.getBlob(sha256)}
        getAttachmentBlob={getAttachment}
        resolveTool={resolveOpenTool}
        resolveAttachment={resolveOpenAttachment}
        resolveSubagentMeta={resolveSubagentMeta}
        resolveAgentTeamWorkerMeta={resolveAgentTeamWorkerMeta}
        agentTeamWorkers={agentTeamWorkers}
        agentTeamWorkerTurns={workerTurnsByWorker}
        agentTeamWorkerHotSnapshots={workerHotSnapshotsByWorker}
        agentTeamWorkerEvents={agentTeamWorkerEventsByWorker}
        agentTeamWorkerDecisions={agentTeamWorkerDecisionsByWorker}
        agentTeamApprovals={approvals}
        agentTeamPolicy={agentTeamPolicy}
        pluginPanelClient={pluginPanelClient}
        pluginRevision={pluginsState.revision}
        onPluginNavigation={handlePluginNavigation}
        onLoadAgentTeamWorkerTurns={loadAgentTeamWorkerTurns}
        onLoadAgentTeamWorkerEvents={loadAgentTeamWorkerEvents}
        onReplyAgentTeamWorkerDecision={replyAgentTeamWorkerDecision}
        onOpenAgentTeamDiff={(threadId, workerId, title) =>
          openAgentTeamWorkerDiff(workerId, title, threadId)
        }
        onOpenToolCall={openToolCall}
        resolveBackgroundTask={resolveBackgroundTask}
        renderSubagent={(tab) => {
          const run = subagents.find(
            (candidate) => candidate.subagent_id === tab.subagentId,
          );
          const items = subagentItemsByRun[tab.subagentId] ?? [];
          const launcherTool = run?.parent_tool_call_id
            ? resolveOpenTool(run.parent_tool_call_id)
            : undefined;
          let promptFallback: string | null = null;
          if (!run?.prompt && launcherTool?.input) {
            try {
              const parsed = JSON.parse(launcherTool.input) as Record<
                string,
                unknown
              >;
              if (typeof parsed.prompt === "string" && parsed.prompt.trim()) {
                promptFallback = parsed.prompt.trim();
              }
            } catch {
              // Ignore non-JSON tool input.
            }
          }
          return (
            <Suspense fallback={null}>
              <SubagentPanel
                key={tab.subagentId}
                embedded
                threadId={tab.threadId}
                subagentId={tab.subagentId}
                run={run}
                promptFallback={promptFallback}
                items={items}
                approvals={approvals}
                onCommand={runCommand}
                onLoadHistory={loadSubagentHistory}
                historyComplete={
                  subagentHistoryCompleteByRun[tab.subagentId] === true
                }
                onGetBlob={(sha256) => client.http.getBlob(sha256)}
                workspace={workspace}
                onGetWorkspaceFile={
                  client.http.getWorkspaceFile
                    ? (workspaceId, path) =>
                        client.http.getWorkspaceFile?.(workspaceId, path) ??
                        Promise.reject(
                          new Error(t("Workspace file read unavailable")),
                        )
                    : undefined
                }
                onOpenFile={openFile}
                onOpenDiff={openDiff}
                onOpenBlob={openBlob}
                onOpenBrowserSession={(sessionId) =>
                  openBrowserSession(sessionId, true)
                }
              />
            </Suspense>
          );
        }}
      />
    </Suspense>
  ) : null;

  // Palette entries derive from the same handlers the sidebar, header and
  // drawers already use, so the palette adds no parallel source of truth.
  const paletteItems = buildPaletteItems({
    capabilities: descriptor?.capabilities,
    projects: knownProjects.map((project) => ({
      project_id: project.project_id,
      name: project.name,
    })),
    threads: threads.map((thread) => ({
      thread_id: thread.thread_id,
      title: thread.title,
    })),
    hosts: managedHosts.map((row) => ({
      hostId: row.hostId,
      displayName: row.displayName,
    })),
    t,
    handlers: {
      new_thread: () => void newThread("auto"),
      add_project: () => void openNewProject(),
      open_settings: openSettings,
      usage: () => openToolFromSidebar("usage"),
      pull_requests: () => openToolFromSidebar("pull-requests"),
      issues: () => openToolFromSidebar("issues"),
      open_files: openFiles,
      open_diff: () => openDiff(),
      open_project: (projectId) => {
        if (!projectId) {
          return;
        }
        // Opening a project returns to the draft composer with that project as
        // its target, so the next thread starts in the chosen project.
        revealProject(projectId);
        setAtHome(true);
        setNewThreadProjectId(projectId);
        setExplicitProjectId(projectId);
      },
      open_thread: (threadId) => {
        const target = threads.find((thread) => thread.thread_id === threadId);
        if (target) {
          selectThread(target.thread_id, target.project_id);
        }
      },
      switch_host: (hostId) => {
        if (hostId) {
          manager?.selectHost?.(hostId);
        }
      },
    },
  });
  for (const entry of pluginPaletteCommands) {
    const { plugin, command } = entry;
    const description = command.description ? t(command.description) : "";
    const keywords = [plugin.name, description, command.description].filter(
      (value): value is string => typeof value === "string" && value.length > 0,
    );
    paletteItems.push({
      id: `plugin:${plugin.qualified_key}:${command.id}`,
      label: t(command.title),
      group: t("Plugins"),
      keywords,
      run: () => {
        void runPluginCommand(plugin.qualified_key, command.id, {
          projectId: selectedThread?.project_id ?? selectedProjectId ?? null,
          threadId: selectedThread?.thread_id ?? null,
        });
      },
    });
  }
  paletteItems.push({
    id: "agent_team_settings",
    label: t("Agent Team settings..."),
    group: t("Navigate"),
    keywords: ["agent", "team", "agents", "playbooks", "orchestration"],
    run: () => openSettingsCategory("agent-team"),
  });
  if (canOpenBrowser) {
    paletteItems.push({
      id: "open_browser",
      label: "Open Browser",
      group: "Navigate",
      keywords: ["browser", "web", "globe", "chrome"],
      run: () => openOrFocusBrowserTab(),
    });
  }

  const agentSetupCompleted = preferences.agentSetup?.completedAt !== undefined;
  const showAgentSetup =
    descriptor?.kind === "local_embedded" &&
    (agentSetupOpen.open || !agentSetupCompleted);

  const appRoot = (
    <div
      className="relative flex h-screen flex-col bg-background text-foreground"
      data-titlebar={macTitlebar ? "macos" : undefined}
      onPointerEnter={preloadLazyPanels}
      onFocusCapture={preloadLazyPanels}
    >
      {multiHostMode ? (
        <MultiHostSidebarHydrator
          clients={[...multiHostClientByHostId.values()]}
          activeHostId={client.hostId}
          statusByHostId={statusByHostId}
        />
      ) : null}
      {!sidebarVisible ? (
        <div
          className="fixed top-1/2 left-0 z-20 flex -translate-y-1/2 flex-col items-center gap-1 rounded-r-md border border-l-0 border-border bg-surface-raised/95 px-1.5 py-2 text-muted-foreground shadow-lg"
          data-testid="collapsed-sidebar-strip"
          data-drag-region={macTitlebar ? "deep" : undefined}
        >
          <BrandMark className="pointer-events-none mb-0.5 size-5 shrink-0 select-none text-foreground/90" />
          <button
            type="button"
            aria-label={t("Show sidebar")}
            title={t("Show sidebar")}
            onClick={() => setSidebarCollapsed(false)}
            className="flex size-6 items-center justify-center rounded-sm transition-colors hover:bg-surface-muted hover:text-foreground focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus"
          >
            <PanelLeft aria-hidden="true" className="size-4" />
          </button>
          <button
            type="button"
            aria-label={t("New Thread")}
            title={t("New thread")}
            onClick={openNewThreadPicker}
            className="flex size-6 items-center justify-center rounded-sm transition-colors hover:bg-surface-muted hover:text-foreground focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus"
          >
            <Plus aria-hidden="true" className="size-4" />
          </button>
          <button
            type="button"
            aria-label={t("Search threads")}
            title={t("Search threads")}
            onClick={() => setSearchOpen(true)}
            className="flex size-6 items-center justify-center rounded-sm transition-colors hover:bg-surface-muted hover:text-foreground focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus"
          >
            <Search aria-hidden="true" className="size-4" />
          </button>
          <button
            type="button"
            aria-label={t("Settings")}
            title={t("Settings")}
            onClick={openSettings}
            className="mt-1 flex size-6 items-center justify-center rounded-sm transition-colors hover:bg-surface-muted hover:text-foreground focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus"
          >
            <Settings aria-hidden="true" className="size-4" />
          </button>
        </div>
      ) : null}
      {commandError ? (
        <div
          role="alert"
          className="flex items-center justify-between gap-2 border-b border-danger/60 bg-danger-surface px-4 py-1 text-xs text-danger"
        >
          <span className="min-w-0 truncate" title={commandError}>
            {commandError}
          </span>
          <Button
            size="sm"
            variant="ghost"
            onClick={() => setCommandError(null)}
          >
            {t("Dismiss")}
          </Button>
        </div>
      ) : null}
      {pluginToast ? (
        <div
          role={pluginToastRole(pluginToast.tone)}
          className={cn(
            "flex items-center justify-between gap-2 border-b px-4 py-1 text-xs",
            pluginToastClass(pluginToast.tone),
          )}
        >
          <span className="min-w-0 truncate" title={pluginToast.message}>
            {pluginToast.message}
          </span>
          <Button
            size="sm"
            variant="ghost"
            onClick={() => setPluginToast(null)}
          >
            {t("Dismiss")}
          </Button>
        </div>
      ) : null}
      {narrow ? (
        <div className="relative flex min-h-0 flex-1">
          <div className="flex min-h-0 flex-1 flex-col overflow-hidden">
            <div className="min-h-0 flex-1">{workspaceBody}</div>
          </div>
          {drawerBody ? (
            <>
              {drawerTargetVisible ? (
                <div
                  className="absolute inset-0 z-20 bg-scrim backdrop-blur-sm"
                  onClick={closeNarrowDrawer}
                  aria-hidden="true"
                />
              ) : null}
              <div
                aria-hidden={!drawerTargetVisible || undefined}
                className={
                  drawerTargetVisible
                    ? "absolute inset-y-0 right-0 z-30 flex w-[85vw] max-w-[420px] flex-col border-l border-border bg-surface shadow-2xl"
                    : "pointer-events-none invisible absolute inset-0 overflow-hidden"
                }
              >
                {drawerBody}
              </div>
            </>
          ) : null}
          {sidebarVisible ? (
            <>
              <div
                className="absolute inset-0 z-30 bg-scrim backdrop-blur-sm"
                onClick={() => setSidebarOpen(false)}
                aria-hidden="true"
              />
              <div className="absolute inset-y-0 left-0 z-40 flex w-[320px] max-w-[86vw] flex-col border-r border-border-strong bg-surface shadow-2xl">
                {sidebarBody}
              </div>
            </>
          ) : null}
        </div>
      ) : (
        <Group
          orientation="horizontal"
          className="min-h-0 flex-1"
          // A group without a measurable extent has no meaningful hit regions,
          // and its full-width separator hit testing would consume pointer
          // presses meant for the panes. Enable resizing once it is measured.
          disabled={!layoutMeasured}
          elementRef={measureGroup}
          onLayoutChanged={() => {
            const size = sidebarPanelRef.current?.getSize();
            if (!size || !Number.isFinite(size.inPixels)) {
              return;
            }
            // Persist the panel's actual pixel width. A window resize keeps it
            // unchanged, so a real drag is what moves this value.
            const nextSidebarWidth = clampSidebarWidth(size.inPixels);
            const stored = client.store.getState().preferences.layout;
            if (stored?.sidebarWidth === nextSidebarWidth) {
              return;
            }
            client.store.setPreferences({
              layout: { sidebarWidth: nextSidebarWidth },
            });
          }}
        >
          {sidebarVisible ? (
            <>
              <Panel
                id="sidebar"
                panelRef={sidebarPanelRef}
                minSize={MIN_SIDEBAR_WIDTH}
                maxSize={MAX_SIDEBAR_WIDTH}
                defaultSize={
                  sidebarWidth ??
                  `${sidebarPercent ?? DEFAULT_SIDEBAR_PERCENT}%`
                }
                groupResizeBehavior="preserve-pixel-size"
              >
                {sidebarBody}
              </Panel>
              <Separator
                aria-label={t("Resize sidebar")}
                data-sidebar-resize="true"
                disableDoubleClick
                onDoubleClick={resetSidebarWidth}
                className="w-px bg-border"
              />
            </>
          ) : null}
          <Panel
            id="workspace"
            minSize={
              drawerBody
                ? (drawerSizeForRegion(DRAWER_MIN_REGION_PERCENT) ?? "30%")
                : "30%"
            }
            defaultSize={`${DEFAULT_WORKSPACE_PERCENT}%`}
          >
            {workspaceBody}
          </Panel>
          {drawerBody ? (
            <>
              <Separator
                aria-hidden={!drawerTargetVisible || undefined}
                className={drawerTargetVisible ? "w-px bg-border" : "hidden"}
              />
              <Panel
                id="review"
                panelRef={drawerPanelRef}
                collapsible
                collapsedSize={0}
                minSize={
                  drawerSizeForRegion(DRAWER_MIN_REGION_PERCENT) ?? "30%"
                }
                maxSize={
                  drawerSizeForRegion(DRAWER_MAX_REGION_PERCENT) ?? "70%"
                }
                defaultSize={
                  drawerTargetVisible
                    ? (drawerSizeForRegion(DRAWER_WIDE_REGION_PERCENT) ?? "60%")
                    : 0
                }
              >
                {drawerBody}
              </Panel>
            </>
          ) : null}
        </Group>
      )}
      <Dialog
        open={pendingProjectDelete !== null}
        onOpenChange={(next) => {
          if (!next) {
            cancelProjectDelete();
          }
        }}
        title={t("Delete project")}
        description={
          pendingProjectDelete
            ? t(
                "Remove {name} from Braid? Its threads and checkpoints are deleted; files on disk stay.",
                { name: pendingProjectDelete.name },
              )
            : undefined
        }
      >
        <div className="flex justify-end gap-2">
          <Button
            size="sm"
            variant="secondary"
            onClick={() => cancelProjectDelete()}
          >
            {t("Cancel")}
          </Button>
          <Button
            size="sm"
            variant="danger"
            onClick={() => void confirmProjectDelete()}
          >
            {t("Delete project")}
          </Button>
        </div>
      </Dialog>
      {pluginCommandDialog ? (
        <Dialog
          open
          onOpenChange={(next) => {
            if (!next) {
              setPluginCommandDialog(null);
            }
          }}
          title={pluginCommandDialog.dialog.title}
          description={pluginCommandDialog.dialog.description ?? undefined}
          className={pluginDialogWidthClass(pluginCommandDialog.dialog.size)}
        >
          <PluginComponentsRenderer
            nodes={pluginCommandDialog.dialog.nodes}
            onAction={(actionId, payload) => {
              const current = pluginCommandDialog;
              if (!current) {
                return;
              }
              return runPluginCommand(
                current.pluginKey,
                current.commandId,
                current.context,
                {
                  ...(payload ?? {}),
                  action_id: actionId,
                },
              );
            }}
          />
        </Dialog>
      ) : null}
      <Suspense fallback={null}>
        <CommandPalette
          open={paletteOpen}
          items={paletteItems}
          onOpenChange={setPaletteOpen}
        />
      </Suspense>
      <ThreadSearchDialog
        open={searchOpen}
        onOpenChange={setSearchOpen}
        http={client.http}
        loadedThreads={knownThreadRows}
        projectIds={filterProjectIds.length > 0 ? filterProjectIds : undefined}
        projects={knownProjects}
        noProjectLabel={noProjectProject?.name ?? t("No Project")}
        hostSources={multiHostMode ? searchHostSources : undefined}
        onSelect={openSearchResult}
      />
      {settingsOpen ? (
        <Suspense fallback={null}>
          <HostSettingsDialog
            // Device rows belong to one host at a time; the requested settings
            // category syncs through initialCategory without remounting, so the
            // layered remote-host dialog stays inside one modal tree.
            key={client.hostId}
            open
            hostId={client.hostId}
            initialCategory={settingsCategory}
            initialSettingsContext={{
              projectId:
                settingsContext.projectId ??
                (selectedThread && selectedThread.project_id !== NO_PROJECT_ID
                  ? selectedThread.project_id
                  : selectedProjectId && selectedProjectId !== NO_PROJECT_ID
                    ? selectedProjectId
                    : null),
              threadId:
                settingsContext.threadId ?? selectedThread?.thread_id ?? null,
              scope: settingsContext.scope ?? "global",
              tab: settingsContext.tab ?? null,
            }}
            plugins={pluginsState.items}
            pluginSettingsClient={pluginSettingsClient}
            agentTeamSettingsClient={agentTeamSettingsClient}
            agentTeamPolicy={agentTeamPolicyGlobal}
            pluginPanelClient={pluginPanelClient}
            pluginRevision={pluginsState.revision}
            onPluginNavigation={handlePluginNavigation}
            descriptor={descriptor ?? null}
            composerDefaults={preferences.composerDefaults}
            onComposerDefaultsChange={updateComposerDefaults}
            analysisRunner={preferences.analysisRunner}
            onAnalysisRunnerChange={updateAnalysisRunner}
            favoriteModels={preferences.favoriteModels}
            onToggleFavoriteModel={toggleFavoriteModel}
            hosts={desktopHosts ? managedHosts : undefined}
            activeHostId={desktopHosts?.activeHostId?.() ?? client.hostId}
            onAddHost={
              desktopHosts ? () => setHostDialog({ mode: "create" }) : undefined
            }
            onEditHost={
              desktopHosts
                ? (hostId: string) => setHostDialog({ mode: "edit", hostId })
                : undefined
            }
            onToggleHost={desktopHosts ? toggleHost : undefined}
            onRemoveHost={
              desktopHosts
                ? (hostId: string) => setHostDialog({ mode: "remove", hostId })
                : undefined
            }
            checks={updateCenter.checks}
            availableProviders={descriptor?.available_providers}
            providerChecking={updateCenter.checking}
            providerCheckError={updateCenter.checkError}
            providerJob={updateCenter.providerJob}
            providerStartError={updateCenter.startError}
            providerError={updateCenter.providerError}
            providerRunningId={updateCenter.runningProviderId}
            onStartProviderUpdate={updateCenter.startProviderUpdate}
            onCheckProviders={updateCenter.checkProviders}
            onOpenFirstRunGuide={(providerId) => {
              setSettingsOpen(false);
              setFocusedProjectId(null);
              setHostDialog(null);
              setAgentSetupOpen({ open: true, providerId });
            }}
            agentSetupEnabled={descriptor?.kind === "local_embedded"}
            updateChecks={updateChecks}
            onUpdateChecksChange={(next) =>
              client.store.setPreferences({ updateChecks: next })
            }
            desktopUpdate={desktopUpdate}
            loadTokens={deviceSettings.loadTokens}
            onRevoke={deviceSettings.revokeToken}
            downloadDiagnostics={deviceSettings.downloadDiagnostics}
            projects={knownProjects}
            projectsLoading={projectsQuery.isPending}
            projectsError={projectsQuery.isError}
            focusedProjectId={focusedProjectId}
            onToggleAutoWorktree={toggleAutoWorktree}
            onLoadWorktreeConfig={client.http.getWorktreeConfig}
            onSaveWorktreeConfig={client.http.updateWorktreeConfig}
            onLoadCliControl={client.http.getCliControl}
            onSetCliControl={client.http.updateCliControl}
            onInstallBraidSkill={client.http.installBraidSkill}
            onLoadNetworkProxy={client.http.getNetworkProxy}
            onUpdateNetworkProxy={client.http.updateNetworkProxy}
            onLoadHooks={client.http.getHooks}
            onSaveHooks={client.http.updateHooks}
            onReloadHooks={client.http.reloadHooks}
            themePreference={theme.preference}
            onThemePreferenceChange={theme.setPreference}
            languagePreference={languagePreference}
            onLanguagePreferenceChange={onLanguagePreferenceChange}
            newThreadShortcut={
              preferences.shortcuts?.newThread ?? DEFAULT_NEW_THREAD_SHORTCUT
            }
            onChangeNewThreadShortcut={(shortcut) =>
              client.store.setPreferences({
                shortcuts: { newThread: shortcut },
              })
            }
            composerUndoShortcut={
              preferences.shortcuts?.composerUndo ??
              DEFAULT_COMPOSER_UNDO_SHORTCUT
            }
            onChangeComposerUndoShortcut={(shortcut) =>
              client.store.setPreferences({
                shortcuts: { composerUndo: shortcut },
              })
            }
            seasonalEffects={seasonalEffects}
            onSeasonalEffectsChange={setSeasonalEffects}
            onClose={() => {
              setSettingsOpen(false);
              setFocusedProjectId(null);
              setHostDialog(null);
            }}
          />
        </Suspense>
      ) : null}
      {hostDialog ? (
        <RemoteHostDialog
          key={`${hostDialog.mode}:${hostDialog.hostId ?? "new"}`}
          open
          mode={hostDialog.mode}
          host={dialogHost ?? null}
          onClose={() => setHostDialog(null)}
          onCreate={manager?.addHost}
          onUpdate={manager?.editHost}
          onRemove={manager?.removeHost}
        />
      ) : null}
      <NewProjectDialog
        open={newProjectOpen}
        onOpenChange={setNewProjectOpen}
        onCreate={createProjectFromDialog}
        onLoadDefaults={loadProjectDefaults}
        onInitProject={initProjectFromDialog}
        pickDirectory={
          localDesktopHost
            ? async () => (await getPlatform()).pickDirectory()
            : undefined
        }
        capabilities={descriptor?.capabilities}
        remoteFs={remoteFs}
      />
      <ProjectPickerDialog
        open={projectPickerOpen}
        onOpenChange={setProjectPickerOpen}
        projects={knownProjects}
        selectedProjectId={newThreadProjectTarget}
        onSelectProject={(projectId) => {
          openNewThreadDraft(projectId);
          setProjectPickerOpen(false);
        }}
        onSelectNoProject={() => {
          goToHome();
          setProjectPickerOpen(false);
        }}
        onCreateProject={() => {
          // Creating a project is the one path with nothing to return to, so
          // the workspace waits on the welcome draft for the new target.
          setToolPage(null);
          setAtHome(true);
          setProjectPickerOpen(false);
          openNewProject();
        }}
      />
      <PairDialog open={pairingPending} onPair={pair} />
      {showAgentSetup ? (
        <AgentSetupPage
          key={client.hostId}
          providers={descriptor?.available_providers}
          initialProviderId={agentSetupOpen.providerId}
          onComplete={completeAgentSetup}
          onRefreshProviders={refreshProviders}
          onScanAgentSessions={scanAgentHistorySessions}
          onAdoptAgentSession={adoptAgentHistorySession}
          onOpenImportedThread={openImportedHistoryThread}
          onOpenHistoryThread={openHistoryThread}
          onCancel={
            agentSetupOpen.open
              ? () => setAgentSetupOpen({ open: false })
              : undefined
          }
        />
      ) : null}
    </div>
  );

  return (
    <SessionLinkProvider value={canOpenBrowser ? openSessionLink : null}>
      {appRoot}
    </SessionLinkProvider>
  );
}
