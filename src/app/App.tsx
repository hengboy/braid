import type { DiffQueryParams } from "@braid/client-runtime";
import {
  type BraidStoreApi,
  type ComposerDefaultPreferences,
  checkpointKeys,
  diffKeys,
  type FollowUpBehavior,
  type HostState,
  HttpError,
  NO_PROJECT_ID,
  projectKeys,
  pullRequestKeys,
  threadKeys,
  workspaceKeys,
} from "@braid/client-runtime";
import type {
  ActionApprovalOutcome,
  Activity,
  AgentExtensionList,
  ApprovalDecision,
  AttachmentInfo,
  AuthTokenInfo,
  CheckpointRecord,
  CommitMessageRequest,
  CommitMessageResponse,
  CreateProjectRequest,
  CreateRemoteHostRequest,
  EventEnvelope,
  FileSearchResponse,
  FsListResponse,
  HealthResponse,
  HostDescriptor,
  InitProjectRequest,
  PaginatedDiffResponse,
  PairRequest,
  PairResponse,
  Project,
  ProjectDefaultsResponse,
  ProjectIssues,
  ProjectPullRequests,
  ProjectRepositoryResponse,
  ProviderSummary,
  PtySessionInfo,
  PullRequestRecord,
  QuickActionsResponse,
  SubagentHistoryResult,
  SubagentItem,
  SubagentSummary,
  Thread,
  ThreadSearchResponse,
  ThreadSearchResult,
  ThreadSubscribeResult,
  Turn,
  TurnHotSnapshot,
  UpdateProjectRequest,
  UpdateRemoteHostRequest,
  UsageSummary,
  Workspace,
} from "@braid/protocol-ts";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { FolderPlus, PanelLeft, Search, SquarePen, X } from "lucide-react";
import {
  useCallback,
  useEffect,
  useMemo,
  useReducer,
  useRef,
  useState,
  useSyncExternalStore,
} from "react";
import { Group, Panel, Separator, usePanelRef } from "react-resizable-panels";
import { Button } from "../components/ui/button";
import { Dialog } from "../components/ui/dialog";
import { useEscapeDismiss } from "../components/ui/escape-layer";
import { Input } from "../components/ui/input";
import { buildPaletteItems, CommandPalette } from "../features/command-palette";
import { HostHeader } from "../features/host-status/HostHeader";
import { SidebarProviderUpdatePill } from "../features/host-status/SidebarProviderUpdatePill";
import { SidebarUpdatePill } from "../features/host-status/SidebarUpdatePill";
import { UpdateEverythingDialog } from "../features/host-status/UpdateEverythingDialog";
import { useUpdateCenter } from "../features/host-status/useUpdateCenter";
import {
  GlobalApprovalInbox,
  type HostActionApprovalItem,
  type HostApprovalItem,
  type HostAuthRequirementItem,
  HostSettingsDialog,
  HostSwitcher,
  type HostSwitcherHost,
  type InboxJumpTarget,
  RemoteHostDialog,
  type RemoteHostDialogMode,
} from "../features/hosts";
import { PairDialog } from "../features/pairing/PairDialog";
import { NewProjectDialog } from "../features/projects/NewProjectDialog";
import { ProjectSidebar } from "../features/projects/ProjectSidebar";

const ATTENTION_STATUSES = new Set(["waiting_approval"]);

import { asRecord } from "@braid/client-runtime";
import {
  SidebarFooter,
  type SidebarTool,
} from "../features/projects/SidebarFooter";
import { SidebarProjectFilter } from "../features/projects/SidebarProjectFilter";
import { WorkbenchPanel } from "../features/review";
import type { ComposerDraft } from "../features/thread/Composer";
import { resolveComposerDefaults } from "../features/thread/composerDefaults";
import { ThreadWorkspace } from "../features/thread/ThreadWorkspace";
import { groupThreadsByProject } from "../features/thread/thread-sections";
import { useThreadSearch } from "../features/thread/useThreadSearch";
import { IssuesPanel, PullRequestsPanel, UsagePanel } from "../features/tools";
import { describeError, failureOf } from "../lib/errors";
import type {
  DesktopEnvironment,
  TrayAction,
  TrayHostEntry,
  TrayMenuModel,
  TrayThreadEntry,
} from "../platform";
import { getPlatform, platformMode } from "../platform";
import {
  emptyNavigationHistory,
  goBack,
  goForward,
  goHome,
  type HistoryEntry,
  type HistoryEntryExists,
  type NavigationHistory,
  navigationAvailability,
  recordSelection,
} from "./navigation-history";
import {
  buildTrayMenuModel,
  MAX_TRAY_THREADS,
  planTrayAction,
  trayMenuSignature,
} from "./tray-menu";
import {
  type ArrangementMethod,
  reduceUndoNotice,
  type UndoNotice,
  undoCommands,
} from "./undo";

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
  /** Live open pull requests of one project, or its unavailable state. */
  getProjectPullRequests?: (projectId: string) => Promise<ProjectPullRequests>;
  /** Live open issues of one project, or its unavailable state. */
  getProjectIssues?: (projectId: string) => Promise<ProjectIssues>;
  listTurns: (threadId: string) => Promise<Turn[]>;
  getBlob: (sha256: string) => Promise<Blob>;
  /** Reads one workspace file as raw bytes for the preview surfaces. */
  getWorkspaceFile?: (workspaceId: string, path: string) => Promise<Blob>;
  /** Reads one registered project file as raw bytes, confined to its root. */
  getProjectFile?: (projectId: string, path: string) => Promise<Blob>;
  pair: (request: PairRequest) => Promise<PairResponse>;
  listWorkspaces?: (projectId: string) => Promise<Workspace[]>;
  /** Whether a project's root is a Git repository the host can isolate. */
  getProjectRepository?: (
    projectId: string,
  ) => Promise<ProjectRepositoryResponse>;
  getDiff?: (
    projectId: string,
    params?: DiffQueryParams,
  ) => Promise<PaginatedDiffResponse>;
  listQuickActions?: (
    projectId: string,
    workspaceId?: string,
  ) => Promise<QuickActionsResponse>;
  createPtySession?: (workspaceId: string) => Promise<PtySessionInfo>;
  listAttachments?: (threadId: string) => Promise<AttachmentInfo[]>;
  uploadAttachment?: (threadId: string, file: File) => Promise<AttachmentInfo>;
  getAttachment?: (attachmentId: string) => Promise<Blob>;
  listCheckpoints?: (threadId: string) => Promise<CheckpointRecord[]>;
  /** Pull request stack the host discovered for one thread. */
  listThreadPullRequests?: (threadId: string) => Promise<PullRequestRecord[]>;
  /** Enqueues a host-side PR re-read; the answer is only an acknowledgment. */
  syncThreadPullRequests?: (threadId: string) => Promise<void>;
  /** Generates a commit message from the project's current diff. */
  generateCommitMessage?: (
    projectId: string,
    request: CommitMessageRequest,
  ) => Promise<CommitMessageResponse>;
  listPtySessions?: (workspaceId: string) => Promise<PtySessionInfo[]>;
  closePtySession?: (sessionId: string) => Promise<void>;
  /** Paired device tokens the host reports for device settings. */
  listTokens?: () => Promise<AuthTokenInfo[]>;
  revokeToken?: (tokenId: string) => Promise<void>;
  /** Redacted diagnostics export served as a downloadable artifact. */
  downloadDiagnostics?: () => Promise<{ blob: Blob; filename: string }>;
  /** Sandboxed directory listing under the host's allowed project roots. */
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
};

/** Structural client contract the workbench drives. */
export type BraidClient = {
  hostId: string;
  store: BraidStoreApi;
  submit: (command: Record<string, unknown>) => Promise<unknown>;
  subscribeThread: (threadId: string) => Promise<unknown>;
  /** Reads one child run's history without replacing the parent subscription. */
  subagentHistory?: (
    threadId: string,
    subagentId: string,
    afterSequence?: number,
  ) => Promise<SubagentHistoryResult>;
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
  onUpdate: (listener: () => void) => () => void;
  activeHostId?: () => string | undefined;
  selectHost?: (hostId: string) => void;
  addHost?: (request: CreateRemoteHostRequest) => Promise<unknown>;
  editHost?: (
    hostId: string,
    request: UpdateRemoteHostRequest,
  ) => Promise<unknown>;
  toggleHost?: (hostId: string, enabled: boolean) => Promise<unknown>;
  removeHost?: (hostId: string) => Promise<unknown>;
  /** Pending approvals across every pooled host, with their origin host. */
  pendingApprovals?: () => HostApprovalItem[];
  /** Pending Quick Action approvals across every pooled host. */
  pendingActionApprovals?: () => HostActionApprovalItem[];
  /** Threads of every pooled host that are waiting for authentication. */
  authRequiredThreads?: () => HostAuthRequirementItem[];
  /** Routes one approval decision back to the host that reported it. */
  respondApproval?: (
    hostId: string,
    threadId: string,
    approvalId: string,
    decision: "approve" | "reject" | ApprovalDecision,
  ) => unknown;
  /** Routes one Quick Action decision back to the host that asked for it. */
  respondActionApproval?: (
    hostId: string,
    approvalId: string,
    outcome: ActionApprovalOutcome,
  ) => unknown;
};

/** Blockers the multi-host manager currently reports. */
type HostBlockerSnapshot = {
  hosts: HostSwitcherHost[];
  total: number;
  pending: HostApprovalItem[];
  pendingActions: HostActionApprovalItem[];
  authRequired: HostAuthRequirementItem[];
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
      pending: [],
      pendingActions: [],
      authRequired: [],
    };
  }
  return {
    hosts: manager.hosts(),
    total: manager.totalPendingApprovals(),
    pending: manager.pendingApprovals?.() ?? [],
    pendingActions: manager.pendingActionApprovals?.() ?? [],
    authRequired: manager.authRequiredThreads?.() ?? [],
  };
}

/**
 * Names the child run that raised an approval in the shared inbox row. The
 * decision still routes by the approval id and thread, so this is display text
 * only.
 */
function withSubagentApprovalContext(item: HostApprovalItem): HostApprovalItem {
  const subagentId = item.approval.subagent_id;
  if (!subagentId) {
    return item;
  }
  const toolName = item.approval.request.tool_name?.trim();
  return {
    ...item,
    approval: {
      ...item.approval,
      request: {
        ...item.approval.request,
        tool_name: toolName
          ? `${toolName} · subagent ${subagentId}`
          : `subagent ${subagentId}`,
      },
    },
  };
}

/**
 * Thread a jump targets. A blocker that names its thread selects that thread; a
 * workspace-wide blocker falls back to the workspace's first thread.
 */
function jumpThread(
  target: InboxJumpTarget,
  threads: Thread[],
): Thread | undefined {
  if (target.threadId) {
    return threads.find((thread) => thread.thread_id === target.threadId);
  }
  if (target.workspaceId) {
    return threads.find((thread) => thread.workspace_id === target.workspaceId);
  }
  return undefined;
}

/** Blocker or thread the operator asked to open, kept until it hydrates. */
type PendingJump = {
  hostId: string;
  threadId: string | null;
  workspaceId: string | null;
  /** Project the thread belongs to, when the jump crosses projects. */
  projectId?: string | null;
  tab?: InboxJumpTarget["tab"];
};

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

let commandCounter = 0;

function nextCommandId(): string {
  commandCounter += 1;
  return `cmd-${Date.now()}-${commandCounter}`;
}

const ACTIVE_STATUSES = new Set<Turn["status"]>([
  "preparing",
  "running",
  "waiting_approval",
]);

const DEFAULT_SIDEBAR_PERCENT = 19;
const DEFAULT_WORKSPACE_PERCENT = 76;
const DEFAULT_DRAWER_PERCENT = 30;
const DRAWER_EXPANDED_PERCENT = 60;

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

/** `runCommand` returns this marker when the host rejected the command. */
function commandRejected(result: unknown): boolean {
  return asRecord(result)?.ok === false;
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
 * Reads the thread a thread-creating command returned. The host answers with
 * the committed row either bare, directly under `data`, or nested as
 * `data.thread`.
 */
function createdThreadFromCommand(result: unknown): Thread | null {
  const direct = asRecord(result);
  const data = asRecord(direct?.data);
  for (const candidate of [direct, data, asRecord(data?.thread)]) {
    if (candidate && typeof candidate.thread_id === "string") {
      return candidate as unknown as Thread;
    }
  }
  return null;
}

/** Placeholder workspace for a thread whose workspace row is not loaded yet. */
function placeholderWorkspace(thread: Thread, projectId: string): Workspace {
  return {
    workspace_id: thread.workspace_id,
    project_id: projectId,
    kind: "unknown",
    status: "active",
    branch_name: "",
    worktree_path: "",
    created_at: 0,
    updated_at: 0,
  };
}

/**
 * Root workbench. It subscribes to the shared client store through
 * `useSyncExternalStore`, loads the REST projections through TanStack Query,
 * and wires RPC commands, thread subscriptions and committed event
 * application. Query results are invalidated only after a mutation, never for
 * streaming deltas, which arrive over the event stream instead.
 */
export function App({ client, manager }: AppProps) {
  const state = useSyncExternalStore(
    client.store.subscribe,
    client.store.getState,
    client.store.getState,
  );
  const queryClient = useQueryClient();
  const host: HostState | undefined = state.hosts[client.hostId];
  const descriptor: HostDescriptor | undefined = host?.descriptor;
  const projects = host?.projects ?? [];
  // An archived row never reaches the visible groups or the implicit selection
  // fallback, but an explicit selection may still name one: opening an archived
  // thread from the Archived group shows it read-only without unarchiving it.
  const threads = (host?.threads ?? []).filter(
    (thread) => thread.archived_at === null || thread.archived_at === undefined,
  );
  /** Chosen project ids; an empty list keeps every project in view. */
  const [filterProjectIds, setFilterProjectIds] = useState<string[]>([]);
  const archivedRows = useMemo(
    () => Object.values(host?.archivedThreads ?? {}),
    [host?.archivedThreads],
  );
  // Every known row, archived included, so an explicit selection resolves to
  // the same workspace identity the row reports.
  const knownThreadRows = useMemo(
    () => [...threads, ...archivedRows],
    [threads, archivedRows],
  );
  // A host switch names different project ids, so the previous host's filter
  // would hide every row; the filter starts clear on each host.
  useEffect(() => {
    setFilterProjectIds([]);
  }, [client.hostId]);
  const search = useThreadSearch({
    http: client.http,
    loadedThreads: knownThreadRows,
    projectIds: filterProjectIds.length > 0 ? filterProjectIds : undefined,
  });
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
  const openSearchResult = (result: ThreadSearchResult) => {
    selectThread(result.thread_id, result.project_id);
  };
  const noProjectVisible =
    filterProjectIds.length === 0 || filterProjectIds.includes(NO_PROJECT_ID);
  const searchList = search.active
    ? {
        results: search.results,
        highlightedIndex: search.highlightedIndex,
        onSelect: openSearchResult,
        onHighlight: search.setHighlightedIndex,
      }
    : null;
  const followUpBehavior: FollowUpBehavior = state.followUpBehavior;
  const preferences = state.preferences;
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
  // Each blocker row names its host by display name and id, so the manager's
  // rows supply the label the inbox shows next to the raw host id.
  const hostNames = new Map(
    managedHosts.map((row) => [row.hostId, row.displayName] as const),
  );
  const named = <T extends { hostId: string; hostName?: string }>(
    item: T,
  ): T => ({
    ...item,
    hostName: item.hostName ?? hostNames.get(item.hostId) ?? item.hostId,
  });
  const pendingApprovals = hostSnapshot.pending
    .map(named)
    .map(withSubagentApprovalContext);
  const pendingActionApprovals = hostSnapshot.pendingActions.map(named);
  const authRequiredThreads = hostSnapshot.authRequired.map(named);

  // The macOS overlay title bar lets page content extend under the traffic
  // lights, so the shell reserves that row only in the desktop shell when the
  // reported environment reads `macos`, the value Rust's
  // `std::env::consts::OS` carries on macOS. A browser tab reports no titlebar
  // state even when the host descriptor names macOS. A missing bridge method
  // or a rejected read leaves the environment absent, and the shell renders
  // with its native chrome.
  const [environment, setEnvironment] = useState<DesktopEnvironment | null>(
    null,
  );
  useEffect(() => {
    if (platformMode !== "tauri") {
      return;
    }
    let active = true;
    void getPlatform()
      .then((platform) => {
        const read = platform.getDesktopEnvironment;
        if (!active || !read) {
          return;
        }
        return read.call(platform).then((value) => {
          if (active) {
            setEnvironment(value);
          }
        });
      })
      .catch(() => {
        // An unavailable desktop bridge keeps the native window chrome.
      });
    return () => {
      active = false;
    };
  }, []);
  const macTitlebar = platformMode === "tauri" && environment?.os === "macos";

  // The tray badge mirrors the aggregated pending approval count and clears
  // when nothing waits. A browser build has no tray to update.
  useEffect(() => {
    if (!manager || platformMode !== "tauri") {
      return;
    }
    let active = true;
    void getPlatform()
      .then((platform) => {
        if (active) {
          return platform.updateTrayBadge(
            totalPendingApprovals > 0 ? totalPendingApprovals : null,
          );
        }
      })
      .catch(() => {
        // A missing desktop bridge leaves the badge untouched.
      });
    return () => {
      active = false;
    };
  }, [manager, totalPendingApprovals]);

  const [explicitThreadId, setExplicitThreadId] = useState<string | null>(null);
  const [explicitProjectId, setExplicitProjectId] = useState<string | null>(
    null,
  );
  /**
   * The Braid mark selected the No Project draft, hiding any thread. A fresh
   * launch starts here so the operator can chat without picking a history row.
   */
  const [atHome, setAtHome] = useState(true);
  /**
   * Project the New Thread action and composer target, kept independent of the
   * conversation the workspace currently shows. The initial draft targets the
   * hidden No Project space, which is ensured on first submission.
   */
  const [newThreadProjectId, setNewThreadProjectId] = useState<string | null>(
    NO_PROJECT_ID,
  );
  const [history, setHistory] = useState<NavigationHistory>(
    emptyNavigationHistory,
  );
  /** Thread a history navigation just selected, so it is not recorded again. */
  const historyAppliedThread = useRef<string | null>(null);
  /** Sidebar panel handle, so a double-click can restore the default width. */
  const sidebarPanelRef = usePanelRef();
  /** Review panel handle, so the header toggle can widen and restore it. */
  const drawerPanelRef = usePanelRef();
  /** Whether the review panel currently occupies the widened width. */
  const [drawerExpanded, setDrawerExpanded] = useState(false);
  const [paired, setPaired] = useState(false);
  const [layoutMeasured, setLayoutMeasured] = useState(false);
  const [approvalsOpen, setApprovalsOpen] = useState(false);
  const [settingsOpen, setSettingsOpen] = useState(false);
  /** Keyboard-invoked command palette visibility. */
  const [paletteOpen, setPaletteOpen] = useState(false);
  /** Project card the settings dialog focuses when opened from its row. */
  const [focusedProjectId, setFocusedProjectId] = useState<string | null>(null);
  const [hostsOpen, setHostsOpen] = useState(false);
  const [sidebarOpen, setSidebarOpen] = useState(true);
  const [narrow, setNarrow] = useState(
    () =>
      typeof window !== "undefined" &&
      typeof window.matchMedia === "function" &&
      window.matchMedia("(max-width: 900px)").matches,
  );
  const [hostDialog, setHostDialog] = useState<HostDialogState | null>(null);
  const [newProjectOpen, setNewProjectOpen] = useState(false);
  const [updateEverythingOpen, setUpdateEverythingOpen] = useState(false);
  const [pendingJump, setPendingJump] = useState<PendingJump | null>(null);
  const [collapsedProjectIds, setCollapsedProjectIds] = useState<
    Record<string, boolean>
  >({});
  /** Tool page currently replacing the thread workspace, if any. */
  const [toolPage, setToolPage] = useState<SidebarTool | null>(null);
  /** The latest accepted arrangement, still reversible until it expires. */
  const [undoNotice, setUndoNotice] = useState<UndoNotice | null>(null);
  // The header capsule and the panel beneath it; a pointer press outside one
  // of them dismisses the popover.
  const hostSwitcherRef = useRef<HTMLDivElement | null>(null);
  /** Host the shell was last rendered for, so a switch runs its landing once. */
  const previousHostId = useRef(client.hostId);
  const pendingJumpRef = useRef(pendingJump);
  pendingJumpRef.current = pendingJump;

  // A tool page, its transient notice and the draft target belong to the host
  // that opened them. A host switch without an explicit thread jump lands on
  // the No Project draft; a held jump keeps its own thread and project.
  useEffect(() => {
    if (previousHostId.current === client.hostId) {
      return;
    }
    previousHostId.current = client.hostId;
    setToolPage(null);
    setUndoNotice(null);
    if (pendingJumpRef.current?.hostId === client.hostId) {
      return;
    }
    setAtHome(true);
    setNewThreadProjectId(NO_PROJECT_ID);
    setExplicitThreadId(null);
    setExplicitProjectId(null);
  }, [client.hostId]);

  // A tool page owns the single workspace Back control, so the thread-history
  // arrows in the brand row step aside while it is open. Alt+Arrow shortcuts
  // still drive the same bounded history, and the arrows return on Back.
  useEffect(() => {
    const container = hostSwitcherRef.current;
    if (!container) {
      return;
    }
    const controls = Array.from(
      container.querySelectorAll<HTMLButtonElement>(
        'button[aria-label="Back"], button[aria-label="Forward"]',
      ),
    );
    for (const control of controls) {
      control.hidden = toolPage !== null;
    }
    return () => {
      for (const control of controls) {
        control.hidden = false;
      }
    };
  }, [toolPage]);

  /** Expands a project group so a target conversation becomes visible. */
  const revealProject = (projectId: string) => {
    setCollapsedProjectIds((current) =>
      current[projectId] ? { ...current, [projectId]: false } : current,
    );
  };

  const toggleProjectCollapsed = (projectId: string, collapsed: boolean) => {
    setCollapsedProjectIds((current) => ({
      ...current,
      [projectId]: collapsed,
    }));
  };

  /** Opens one thread row and leaves the empty home workspace. */
  const selectThread = (threadId: string, projectId: string) => {
    setAtHome(false);
    setToolPage(null);
    revealProject(projectId);
    setNewThreadProjectId(projectId);
    setExplicitProjectId(projectId);
    setExplicitThreadId(threadId);
  };

  // A history entry still names a target when it is the home workspace, a peer
  // this client cannot inspect yet, or a row the active host still lists.
  const historyEntryExists: HistoryEntryExists = (entry) =>
    entry.kind === "home" ||
    entry.hostId !== client.hostId ||
    knownThreadRows.some((thread) => thread.thread_id === entry.threadId);

  const historyAvailability = navigationAvailability(
    history,
    historyEntryExists,
  );

  /** Restores one stored entry, switching hosts when the entry names another. */
  const applyHistoryEntry = (entry: HistoryEntry) => {
    if (entry.kind === "home") {
      setAtHome(true);
      setNewThreadProjectId(null);
      return;
    }
    if (entry.hostId === client.hostId) {
      historyAppliedThread.current = entry.threadId;
      selectThread(entry.threadId, entry.projectId);
      return;
    }
    // A peer's rows hydrate after the switch, so the jump waits for them.
    setAtHome(false);
    setNewThreadProjectId(entry.projectId);
    setExplicitProjectId(entry.projectId);
    setExplicitThreadId(entry.threadId);
    manager?.selectHost?.(entry.hostId);
    setPendingJump({
      hostId: entry.hostId,
      threadId: entry.threadId,
      workspaceId: null,
      projectId: entry.projectId,
    });
  };

  const navigateBack = () => {
    const next = goBack(history, historyEntryExists);
    if (next === history) {
      return;
    }
    setHistory(next);
    const entry = next.entries[next.index];
    if (entry) {
      applyHistoryEntry(entry);
    }
  };

  const navigateForward = () => {
    const next = goForward(history, historyEntryExists);
    if (next === history) {
      return;
    }
    setHistory(next);
    const entry = next.entries[next.index];
    if (entry) {
      applyHistoryEntry(entry);
    }
  };

  /** Returns the Braid mark to the No Project draft workspace. */
  const goToHome = () => {
    setAtHome(true);
    setNewThreadProjectId(NO_PROJECT_ID);
    setExplicitThreadId(null);
    setExplicitProjectId(null);
    setHistory((current) => goHome(current));
  };

  /** Restores the default pane width from a double-click on its edge. */
  const resetSidebarWidth = () => {
    sidebarPanelRef.current?.resize(`${DEFAULT_SIDEBAR_PERCENT}%`);
    client.store.setPreferences({
      layout: { sidebarPercent: DEFAULT_SIDEBAR_PERCENT },
    });
  };

  /** Widens or restores the review panel from its header control. */
  const toggleDrawerWidth = () => {
    const next = !drawerExpanded;
    setDrawerExpanded(next);
    drawerPanelRef.current?.resize(
      `${next ? DRAWER_EXPANDED_PERCENT : DEFAULT_DRAWER_PERCENT}%`,
    );
  };

  // A narrow viewport turns the sidebar into an overlay instead of a pane. The
  // media query is observed so a resize across the breakpoint re-lays out the
  // shell without a reload; widening restores the pane, whose `Show sidebar`
  // control only exists below the breakpoint.
  useEffect(() => {
    if (typeof window === "undefined" || !window.matchMedia) {
      return;
    }
    const query = window.matchMedia("(max-width: 900px)");
    const update = () => {
      setNarrow(query.matches);
      if (!query.matches) {
        setSidebarOpen(true);
      }
    };
    update();
    query.addEventListener?.("change", update);
    return () => query.removeEventListener?.("change", update);
  }, []);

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

  // A shortcut listener outlives individual renders, so it reads the latest
  // handlers through a ref instead of re-registering on every state change.
  const keyboardHandlers = useRef({
    toggleSidebar: () => setSidebarCollapsed(sidebarVisible),
    back: navigateBack,
    forward: navigateForward,
    togglePalette: () => setPaletteOpen((current) => !current),
    paletteBlocked: false,
  });
  useEffect(() => {
    keyboardHandlers.current = {
      toggleSidebar: () => setSidebarCollapsed(sidebarVisible),
      back: navigateBack,
      forward: navigateForward,
      togglePalette: () => setPaletteOpen((current) => !current),
      // A blocking modal already owns the keyboard; Mod+K stays inert.
      paletteBlocked:
        settingsOpen ||
        approvalsOpen ||
        hostDialog !== null ||
        newProjectOpen ||
        updateEverythingOpen,
    };
  });
  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      const modifier = event.metaKey || event.ctrlKey;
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

  // Every project's threads live in the store so the grouped sidebar can show
  // accurate counts and nested lists without a per-project selection query.
  const threadsByProject = useMemo(
    () => groupThreadsByProject(threads),
    [threads],
  );

  const [commandError, setCommandError] = useState<string | null>(null);
  /** The one project awaiting delete confirmation; the command runs only after. */
  const [pendingProjectDelete, setPendingProjectDelete] = useState<{
    projectId: string;
    name: string;
  } | null>(null);

  const drawerOpen = preferences.drawer?.open ?? false;
  const drawerTab = preferences.drawer?.tab ?? "diff";
  /** Changed file a tool row asked the review drawer to reveal. */
  const [focusedDiffPath, setFocusedDiffPath] = useState<string | null>(null);
  /** Retained setup PTY a timeline row asked the Terminal tab to attach. */
  const [focusedPtySession, setFocusedPtySession] = useState<string | null>(
    null,
  );
  const sidebarPercent = preferences.layout?.sidebarPercent;

  const threadsQueryKey = [...threadKeys.all(client.hostId), "composite"];
  const projectsQuery = useQuery({
    queryKey: projectKeys.list(client.hostId).queryKey,
    queryFn: async () => {
      const rows = await client.http.listProjects();
      // Hydrate every project's conversations with the same read so the
      // grouped sidebar and the selected thread paint without a second round.
      const lists = await Promise.all(
        rows.map((project) => client.http.listThreads(project.project_id)),
      );
      const entries = rows.map(
        (project, index) => [project.project_id, lists[index]] as const,
      );
      for (const [projectId, projectRows] of entries) {
        const current = (
          client.store.getState().hosts[client.hostId]?.threads ?? []
        ).filter((thread) => thread.project_id === projectId);
        if (projectRows.length > 0 || current.length === 0) {
          client.store.setThreads(client.hostId, projectId, projectRows);
        }
      }
      queryClient.setQueryData(threadsQueryKey, entries);
      return rows;
    },
  });
  // One composite read covers every project, and its key stays under the
  // host's thread prefix so a single invalidation refreshes all projects.
  const threadsQuery = useQuery({
    queryKey: threadsQueryKey,
    queryFn: async () => {
      const rows = projectsQuery.data ?? [];
      const lists = await Promise.all(
        rows.map((project) => client.http.listThreads(project.project_id)),
      );
      return rows.map(
        (project, index) => [project.project_id, lists[index]] as const,
      );
    },
    enabled: (projectsQuery.data?.length ?? 0) > 0,
    staleTime: Number.POSITIVE_INFINITY,
  });

  // The hidden "No Project" space is loaded through its own query and kept out
  // of the visible project list; its threads merge into the store like any
  // other project so selection and grouping stay consistent.
  const noProjectKey = projectKeys.noProject(client.hostId).queryKey;
  const noProjectQuery = useQuery({
    queryKey: noProjectKey,
    queryFn: async () => client.http.getNoProject?.() ?? null,
    staleTime: Number.POSITIVE_INFINITY,
  });
  const noProjectProject = noProjectQuery.data ?? null;
  const noProjectThreadsQuery = useQuery({
    queryKey: threadKeys.list(client.hostId, NO_PROJECT_ID).queryKey,
    queryFn: async () => {
      try {
        return await client.http.listThreads(NO_PROJECT_ID);
      } catch {
        return [] as Thread[];
      }
    },
    enabled: noProjectProject !== null,
    staleTime: Number.POSITIVE_INFINITY,
  });

  // Archived threads are one host-wide projection: they include rows from every
  // project and the hidden scratch space, so they never join a project group.
  const archiveEnabled = Boolean(client.http.listArchivedThreads);
  const archivedThreadsQuery = useQuery({
    queryKey: threadKeys.archived(client.hostId).queryKey,
    queryFn: async () => {
      const rows = (await client.http.listArchivedThreads?.()) ?? [];
      // Merge the host projection through the same committed row shape so the
      // archive slice survives later project and thread refetches.
      for (const thread of rows) {
        client.store.applyEvent(client.hostId, {
          seq: 0,
          stream_id: `thread:${thread.thread_id}`,
          event: { type: "thread_updated", thread },
        });
      }
      return rows;
    },
    enabled: archiveEnabled,
    staleTime: Number.POSITIVE_INFINITY,
  });
  // A store row is already committed when it reaches the sidebar, so it paints
  // before the archive route answers; an empty answer still opens the group.
  const archivedThreads =
    archiveEnabled && (archivedRows.length > 0 || archivedThreadsQuery.data)
      ? archivedRows
      : undefined;
  // The project filter narrows only the live stored archive projection
  // (`archivedRows`, surfaced as `archivedThreads`), never a one-time route
  // snapshot. `undefined` stays reserved for an absent archive route so the
  // sidebar keeps its stored fallback and neutral label.
  const archivedFilter = useMemo(
    () => (filterProjectIds.length > 0 ? new Set(filterProjectIds) : null),
    [filterProjectIds],
  );
  const sidebarArchivedThreads = useMemo(() => {
    if (archivedThreads === undefined || archivedFilter === null) {
      return archivedThreads;
    }
    return archivedThreads.filter((row) => archivedFilter.has(row.project_id));
  }, [archivedFilter, archivedThreads]);
  const sidebarStoredArchivedThreads = useMemo(
    () =>
      archivedFilter
        ? archivedRows.filter((row) => archivedFilter.has(row.project_id))
        : archivedRows,
    [archivedFilter, archivedRows],
  );

  const knownProjects =
    projects.length > 0 ? projects : (projectsQuery.data ?? []);
  const sidebarProjects = useMemo(
    () =>
      filterProjectIds.length > 0
        ? knownProjects.filter((project) =>
            filterProjectIds.includes(project.project_id),
          )
        : knownProjects,
    [filterProjectIds, knownProjects],
  );
  const explicitThread = explicitThreadId
    ? knownThreadRows.find((thread) => thread.thread_id === explicitThreadId)
    : undefined;
  // An explicit thread may belong to a project the visible list no longer
  // carries, such as an archived row opened from search; its own project id
  // still identifies the workspace it should show.
  const selectedProjectId = (() => {
    if (explicitProjectId === NO_PROJECT_ID) {
      return NO_PROJECT_ID;
    }
    const explicitProjectExists =
      explicitProjectId !== null &&
      (knownProjects.some(
        (project) => project.project_id === explicitProjectId,
      ) ||
        explicitThread?.project_id === explicitProjectId);
    if (explicitProjectExists) {
      return explicitProjectId;
    }
    return (
      knownProjects[0]?.project_id ??
      explicitThread?.project_id ??
      threads[0]?.project_id ??
      null
    );
  })();
  // A header click sets the next New Thread and composer target without moving
  // the visible selection. A pending id that is not No Project and no longer a
  // known project falls back to the project the workspace shows. The hidden
  // space only carries the draft once the host created it; a host that has not
  // created it and already lists a project drafts in that project instead.
  const newThreadProjectTarget =
    newThreadProjectId === NO_PROJECT_ID ||
    (newThreadProjectId !== null &&
      knownProjects.some(
        (project) => project.project_id === newThreadProjectId,
      ))
      ? newThreadProjectId
      : selectedProjectId;
  const projectThreads = selectedProjectId
    ? (threadsByProject[selectedProjectId] ?? [])
    : [];
  // With no explicit selection the newest activity wins, so the pane and the
  // sidebar's newest-first order agree. At equal recency a thread waiting on a
  // person outranks an idle one.
  const newestProjectThread = projectThreads.reduce<Thread | null>(
    (newest, thread) => {
      if (newest === null || thread.updated_at > newest.updated_at) {
        return thread;
      }
      if (
        thread.updated_at === newest.updated_at &&
        ATTENTION_STATUSES.has(thread.status) &&
        !ATTENTION_STATUSES.has(newest.status)
      ) {
        return thread;
      }
      return newest;
    },
    null,
  );
  // The draft hides any conversation, so a fresh launch and every Braid home
  // return select no historical row. An explicit thread navigation still
  // selects its row, and a host switch without a jump lands back on the draft.
  const selectedThreadId = atHome
    ? null
    : explicitThread?.project_id === selectedProjectId
      ? explicitThread.thread_id
      : explicitProjectId === NO_PROJECT_ID
        ? null
        : (newestProjectThread?.thread_id ?? null);
  const selectedThread = useMemo(
    () =>
      selectedThreadId
        ? knownThreadRows.find(
            (thread) => thread.thread_id === selectedThreadId,
          )
        : undefined,
    [knownThreadRows, selectedThreadId],
  );

  // Every rendered thread selection enters the bounded history once. A
  // selection restored by Back or Forward is skipped so the forward branch it
  // came from survives.
  useEffect(() => {
    if (atHome || !selectedThreadId || !selectedProjectId) {
      return;
    }
    if (historyAppliedThread.current === selectedThreadId) {
      historyAppliedThread.current = null;
      return;
    }
    setHistory((current) => {
      const entry = current.entries[current.index];
      if (
        entry?.kind === "thread" &&
        entry.threadId === selectedThreadId &&
        entry.hostId === client.hostId &&
        entry.projectId === selectedProjectId
      ) {
        return current;
      }
      return recordSelection(current, {
        threadId: selectedThreadId,
        hostId: client.hostId,
        projectId: selectedProjectId,
      });
    });
  }, [atHome, client.hostId, selectedProjectId, selectedThreadId]);
  const turns = selectedThreadId
    ? (host?.turnsByThread[selectedThreadId] ?? [])
    : [];
  const queuedTurns = selectedThreadId
    ? (host?.queuedTurns[selectedThreadId] ?? [])
    : [];
  // Every recorded approval reaches the timeline so a resolved tool request
  // keeps its outcome visible for the turn it belongs to; the pending-only
  // surfaces filter for themselves.
  const approvals = selectedThreadId
    ? (host?.approvalsByThread[selectedThreadId] ?? [])
    : [];
  const hot: TurnHotSnapshot | undefined = selectedThreadId
    ? host?.hotByThread[selectedThreadId]
    : undefined;
  const attachments = selectedThreadId
    ? (host?.attachmentsByThread[selectedThreadId] ?? [])
    : [];
  const activities: Activity[] = selectedThreadId
    ? (host?.activitiesByThread[selectedThreadId] ?? [])
    : [];
  const subagents: SubagentSummary[] = selectedThreadId
    ? (host?.subagentRunsByThread?.[selectedThreadId] ?? [])
    : [];
  const subagentItemsByRun: Record<string, SubagentItem[]> =
    host?.subagentItemsByRun ?? {};
  const subagentCompletions: SubagentSummary[] = selectedThreadId
    ? (host?.subagentCompletionsByThread?.[selectedThreadId] ?? [])
    : [];
  const pullRequestsByThread = host?.pullRequestsByThread ?? {};
  const activeTurn =
    turns.find((turn) => ACTIVE_STATUSES.has(turn.status)) ?? undefined;
  // The tray status menu lists recent work across every project. Browser mode
  // has no tray, and a peer that predates the route reads as an empty section
  // instead of an error, so the read never surfaces a banner.
  const recentThreadsEnabled =
    platformMode === "tauri" && Boolean(client.http.listRecentThreads);
  const recentThreadsQuery = useQuery({
    queryKey: threadKeys.recent(client.hostId, MAX_TRAY_THREADS).queryKey,
    queryFn: async () => {
      try {
        return (await client.http.listRecentThreads?.(MAX_TRAY_THREADS)) ?? [];
      } catch {
        return [] as Thread[];
      }
    },
    enabled: recentThreadsEnabled,
  });

  // The tray model carries only labels, ids and counts; the shell owns the
  // native menu and never sees endpoints or credentials.
  const trayModel = useMemo<TrayMenuModel>(() => {
    const activeHostId = manager?.activeHostId?.() ?? client.hostId;
    const hosts: TrayHostEntry[] =
      managedHosts.length > 0
        ? managedHosts.map((row) => ({
            hostId: row.hostId,
            displayName: row.displayName,
            active: row.hostId === activeHostId,
            // A peer whose credential exchange failed stays listed but cannot
            // be entered from the menu.
            enabled: row.enabled && !row.credentialError,
            pendingApprovals: row.pendingApprovals,
          }))
        : [
            {
              hostId: client.hostId,
              displayName: descriptor?.display_name ?? client.hostId,
              active: true,
              enabled: true,
              pendingApprovals: totalPendingApprovals,
            },
          ];
    const projectNames = new Map(
      (projects.length > 0 ? projects : (projectsQuery.data ?? [])).map(
        (project) => [project.project_id, project.name] as const,
      ),
    );
    const recentThreads: TrayThreadEntry[] = (
      recentThreadsQuery.data ?? []
    ).map((thread) => ({
      hostId: client.hostId,
      projectId: thread.project_id,
      threadId: thread.thread_id,
      title: thread.title,
      projectName: projectNames.get(thread.project_id) ?? "",
    }));
    return buildTrayMenuModel({
      hosts,
      totalPendingApprovals,
      recentThreads,
    });
  }, [
    client.hostId,
    descriptor?.display_name,
    managedHosts,
    manager,
    projects,
    projectsQuery.data,
    recentThreadsQuery.data,
    totalPendingApprovals,
  ]);

  // Publication is driven by state alone, so it keeps flowing while the window
  // is hidden. The menu is rebuilt only when a material field changed, and a
  // missing bridge or a failed invoke leaves the current menu in place.
  const lastTraySignature = useRef<string | null>(null);
  const trayReady =
    projectsQuery.isPending === false &&
    (!recentThreadsEnabled || recentThreadsQuery.isPending === false);
  useEffect(() => {
    if (platformMode !== "tauri" || !trayReady) {
      return;
    }
    const signature = trayMenuSignature(trayModel);
    if (signature === lastTraySignature.current) {
      return;
    }
    lastTraySignature.current = signature;
    void getPlatform()
      .then((platform) => platform.updateTrayMenu(trayModel))
      .catch(() => {
        // A missing desktop bridge leaves the menu untouched.
      });
  }, [trayModel, trayReady]);

  const workspacesQuery = useQuery({
    queryKey: workspaceKeys.byProject(client.hostId, selectedProjectId ?? "")
      .queryKey,
    queryFn: () =>
      client.http.listWorkspaces
        ? client.http.listWorkspaces(selectedProjectId ?? "")
        : Promise.resolve([] as Workspace[]),
    enabled: selectedProjectId !== null,
  });

  const projectIdsKey = useMemo(
    () => projects.map((project) => project.project_id).join(","),
    [projects],
  );
  const sidebarWorkspacesQuery = useQuery({
    queryKey: [client.hostId, "workspaces", "sidebar", projectIdsKey],
    queryFn: async () => {
      if (!client.http.listWorkspaces) {
        return [] as Workspace[];
      }
      const lists = await Promise.all(
        projects.map((project) =>
          client.http
            .listWorkspaces?.(project.project_id)
            .catch(() => [] as Workspace[]),
        ),
      );
      return lists.flatMap((rows) => rows ?? []);
    },
    enabled: projects.length > 0 && Boolean(client.http.listWorkspaces),
  });

  // Committed `workspace_updated` events land in the store immediately, while
  // the HTTP projection lags until it is refetched; the store therefore wins
  // for a row both sources know so a status change is visible at once.
  const knownWorkspaces = useMemo(() => {
    const byId = new Map<string, Workspace>();
    for (const row of workspacesQuery.data ?? []) {
      byId.set(row.workspace_id, row);
    }
    for (const row of host?.workspacesByProject[selectedProjectId ?? ""] ??
      []) {
      byId.set(row.workspace_id, row);
    }
    return [...byId.values()];
  }, [host?.workspacesByProject, selectedProjectId, workspacesQuery.data]);

  const sidebarWorkspacesById = useMemo(() => {
    const byId: Record<string, Workspace> = {};
    for (const row of sidebarWorkspacesQuery.data ?? []) {
      byId[row.workspace_id] = row;
    }
    for (const row of workspacesQuery.data ?? []) {
      byId[row.workspace_id] = row;
    }
    for (const rows of Object.values(host?.workspacesByProject ?? {})) {
      for (const row of rows) {
        byId[row.workspace_id] = row;
      }
    }
    return byId;
  }, [
    host?.workspacesByProject,
    sidebarWorkspacesQuery.data,
    workspacesQuery.data,
  ]);

  const activeHostName =
    hostNames.get(client.hostId) ?? descriptor?.display_name ?? client.hostId;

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

  const workspaceFor = (thread: Thread): Workspace => {
    const projectId = thread.project_id || selectedProjectId || "";
    const known = knownWorkspaces.find(
      (candidate) => candidate.workspace_id === thread.workspace_id,
    );
    return known ?? placeholderWorkspace(thread, projectId);
  };

  const workspace = selectedThread ? workspaceFor(selectedThread) : null;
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

  const checkpointsQuery = useQuery({
    queryKey: checkpointKeys.list(client.hostId, selectedThreadId ?? "")
      .queryKey,
    queryFn: () =>
      client.http.listCheckpoints?.(selectedThreadId ?? "") ??
      Promise.resolve([] as CheckpointRecord[]),
    enabled: Boolean(selectedThreadId && client.http.listCheckpoints),
  });

  // The PR stack is read for the selected thread so the badges survive a
  // reload; live `pull_requests_updated` frames keep it current afterwards.
  const pullRequestsQuery = useQuery({
    queryKey: pullRequestKeys.list(client.hostId, selectedThreadId ?? "")
      .queryKey,
    queryFn: () =>
      client.http.listThreadPullRequests?.(selectedThreadId ?? "") ??
      Promise.resolve([] as PullRequestRecord[]),
    enabled: Boolean(
      selectedThreadId &&
        client.http.listThreadPullRequests &&
        descriptor?.capabilities.supports_pr_sync !== false,
    ),
  });

  // `Add context` offers the changed files of the active Git checkout even
  // while the review drawer is closed, so the composer does not depend on it.
  const diffContextQuery = useQuery({
    queryKey: diffKeys.list(
      client.hostId,
      selectedProjectId ?? "",
      workspace?.workspace_id,
      { limit: 100 },
    ).queryKey,
    queryFn: () =>
      client.http.getDiff?.(selectedProjectId ?? "", {
        workspace_id: workspace?.workspace_id,
        limit: 100,
      }) ??
      Promise.resolve({
        files: [],
        patches: [],
        next_cursor: null,
        has_more: false,
      }),
    enabled: Boolean(
      selectedProjectId &&
        workspace &&
        workspace.status === "active" &&
        (workspace.kind === "worktree" || workspace.kind === "main") &&
        descriptor?.capabilities.supports_paginated_diff !== false &&
        client.http.getDiff,
    ),
  });

  useEffect(() => {
    if (projectsQuery.data) {
      client.store.setProjects(client.hostId, projectsQuery.data);
    }
  }, [client, projectsQuery.data]);

  useEffect(() => {
    const rows = threadsQuery.data;
    if (!rows) {
      return;
    }
    for (const [projectId, projectRows] of rows) {
      const current = (
        client.store.getState().hosts[client.hostId]?.threads ?? []
      ).filter((thread) => thread.project_id === projectId);
      if (projectRows.length > 0 || current.length === 0) {
        client.store.setThreads(client.hostId, projectId, projectRows);
      }
    }
  }, [client, threadsQuery.data]);

  useEffect(() => {
    const rows = noProjectThreadsQuery.data;
    if (!rows) {
      return;
    }
    const current = (
      client.store.getState().hosts[client.hostId]?.threads ?? []
    ).filter((thread) => thread.project_id === NO_PROJECT_ID);
    if (rows.length > 0 || current.length === 0) {
      client.store.setThreads(client.hostId, NO_PROJECT_ID, rows);
    }
  }, [client, noProjectThreadsQuery.data]);

  useEffect(() => {
    if (selectedThreadId && pullRequestsQuery.data) {
      client.store.setPullRequests(
        client.hostId,
        selectedThreadId,
        pullRequestsQuery.data,
      );
    }
  }, [client, selectedThreadId, pullRequestsQuery.data]);

  // A jump taken before the target host finished loading waits here: the host
  // switch, the target project and thread hydration all complete first, and
  // only then is the blocked thread finalized. The request is dropped once it
  // resolves.
  useEffect(() => {
    if (!pendingJump || pendingJump.hostId !== client.hostId) {
      return;
    }
    const jumpProjectId = pendingJump.projectId ?? null;
    if (jumpProjectId && jumpProjectId !== selectedProjectId) {
      // Selecting the thread before its project would leave the current
      // project's list in charge of the visible thread, so the project switch
      // comes first and the next pass resolves the thread.
      if (explicitProjectId !== jumpProjectId) {
        setExplicitProjectId(jumpProjectId);
      }
      return;
    }
    const candidates = jumpProjectId
      ? threads.filter((thread) => thread.project_id === jumpProjectId)
      : threads;
    const target = jumpThread(pendingJump, candidates);
    if (!target) {
      return;
    }
    selectThread(target.thread_id, target.project_id);
    if (pendingJump.tab) {
      client.store.setPreferences({
        drawer: { open: true, tab: pendingJump.tab },
      });
    }
    setPendingJump(null);
  }, [client, explicitProjectId, pendingJump, selectedProjectId, threads]);

  useEffect(() => {
    const layout = preferences.layout;
    // The store always materializes a layout object, so only an absent width
    // override needs the default written; the older thread width stays readable
    // and is never produced here.
    if (
      layout?.sidebarPercent !== undefined ||
      layout?.threadPercent !== undefined
    ) {
      return;
    }
    client.store.setPreferences({
      layout: { sidebarPercent: DEFAULT_SIDEBAR_PERCENT },
    });
  }, [client, preferences.layout]);

  useEffect(() => {
    if (!selectedThreadId) {
      return;
    }
    const subscribe = client.subscribeThread?.bind(client);
    if (!subscribe) {
      return;
    }
    let active = true;
    void Promise.resolve(subscribe(selectedThreadId))
      .then((result) => {
        // A client may apply the authoritative subscription snapshot itself or
        // return it; applying it here keeps both shapes consistent.
        if (active && isThreadSubscribeResult(result)) {
          client.store.applySnapshot(client.hostId, selectedThreadId, result);
        }
      })
      .catch(() => {
        // Reconnect and resync handling belongs to the RPC client.
      });
    return () => {
      active = false;
    };
    // An explicit selection re-subscribes even when it names the thread the
    // pane already shows, so re-picking a thread refreshes its snapshot.
  }, [client, explicitThreadId, selectedThreadId]);

  useEffect(() => {
    if (!client.onEvent) {
      return;
    }
    return client.onEvent((envelope) => {
      client.store.applyEvent(client.hostId, envelope);
    });
  }, [client]);

  const measureGroup = (element: HTMLDivElement | null) => {
    if (element && element.getBoundingClientRect().width > 0) {
      setLayoutMeasured(true);
    }
  };

  const refreshWorkspaceProjection = (command: Record<string, unknown>) => {
    if (
      command.method !== "workspace_clean" &&
      command.method !== "workspace_merge"
    ) {
      return;
    }
    if (!selectedProjectId) {
      return;
    }
    void queryClient.invalidateQueries({
      queryKey: workspaceKeys.byProject(client.hostId, selectedProjectId)
        .queryKey,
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
    try {
      const result = await client.submit({
        ...command,
        command_id: nextCommandId(),
      });
      refreshWorkspaceProjection(command);
      return result;
    } catch (error) {
      // An approval decision reports its failure on the surface that owns the
      // request, so the workbench banner does not repeat the same message.
      if (command.method !== "approval_respond") {
        setCommandError(describeError(error));
      }
      return { ok: false, error };
    }
  };

  /**
   * Arrangement callbacks arrive one thread at a time (a batch drop loops over
   * its ids), so accepted ids queue into one notice per operation and flush on
   * the next task. That keeps the inverse set equal to the accepted thread set
   * instead of letting a later sibling replace an earlier single-thread notice.
   */
  type QueuedArrangement = {
    method: ArrangementMethod;
    entries: Array<{
      threadId: string;
      previousSnoozedUntil?: number | null;
    }>;
  };
  const arrangementQueue = useRef<QueuedArrangement | null>(null);
  const arrangementFlush = useRef<ReturnType<typeof setTimeout> | null>(null);

  const flushArrangementNotice = () => {
    const queue = arrangementQueue.current;
    arrangementQueue.current = null;
    if (arrangementFlush.current !== null) {
      clearTimeout(arrangementFlush.current);
      arrangementFlush.current = null;
    }
    if (!queue || queue.entries.length === 0) {
      return;
    }
    const threadIds = queue.entries.map((entry) => entry.threadId);
    const notice = reduceUndoNotice(
      null,
      {
        method: queue.method,
        threadIds,
        previousSnoozedUntil: queue.entries.find(
          (entry) => typeof entry.previousSnoozedUntil === "number",
        )?.previousSnoozedUntil,
      },
      Date.now(),
    );
    if (notice && queue.method === "thread_wake") {
      // Every woken thread restores the wake time it carried at dispatch time,
      // which a batch may report differently per thread.
      const previous = new Map(
        queue.entries.map(
          (entry) => [entry.threadId, entry.previousSnoozedUntil] as const,
        ),
      );
      notice.commands = notice.commands.map((command) => {
        const prior = previous.get(command.thread_id);
        return typeof prior === "number"
          ? { ...command, snoozed_until: prior }
          : command;
      });
    }
    setUndoNotice(notice);
  };

  const queueArrangement = (
    method: ArrangementMethod,
    threadId: string,
    previousSnoozedUntil?: number | null,
  ) => {
    const queue = arrangementQueue.current;
    if (queue && queue.method !== method) {
      flushArrangementNotice();
    }
    if (arrangementQueue.current) {
      arrangementQueue.current.entries.push({ threadId, previousSnoozedUntil });
    } else {
      arrangementQueue.current = {
        method,
        entries: [{ threadId, previousSnoozedUntil }],
      };
    }
    if (arrangementFlush.current === null) {
      arrangementFlush.current = setTimeout(() => {
        arrangementFlush.current = null;
        flushArrangementNotice();
      }, 0);
    }
  };

  /**
   * Shows an accepted arrangement immediately on this host, including an
   * archived row that leaves the visible lists. The committed `thread_updated`
   * event remains authoritative and replaces this projection when it arrives.
   */
  const applyArrangement = (
    method: Exclude<ArrangementMethod, "thread_delete">,
    threadId: string,
    snoozedUntil?: number,
  ) => {
    const hostState = client.store.getState().hosts[client.hostId];
    const row = [
      ...(hostState?.threads ?? []),
      ...Object.values(hostState?.archivedThreads ?? {}),
    ].find((thread) => thread.thread_id === threadId);
    if (!row) {
      return;
    }
    // A committed event may already carry the accepted result; only fill the
    // gap for a host that has not published one yet.
    const reflected =
      method === "thread_pin"
        ? row.pinned_at !== null && row.pinned_at !== undefined
        : method === "thread_unpin"
          ? row.pinned_at === null || row.pinned_at === undefined
          : method === "thread_snooze"
            ? row.snoozed_until === snoozedUntil
            : method === "thread_wake"
              ? row.snoozed_until === null || row.snoozed_until === undefined
              : method === "thread_archive"
                ? row.archived_at !== null && row.archived_at !== undefined
                : row.archived_at === null || row.archived_at === undefined;
    if (reflected) {
      return;
    }
    const now = Date.now();
    const thread: Thread = {
      ...row,
      pinned_at:
        method === "thread_pin"
          ? now
          : method === "thread_unpin"
            ? null
            : (row.pinned_at ?? null),
      snoozed_until:
        method === "thread_snooze"
          ? (snoozedUntil ?? null)
          : method === "thread_wake"
            ? null
            : (row.snoozed_until ?? null),
      archived_at:
        method === "thread_archive"
          ? now
          : method === "thread_unarchive"
            ? null
            : (row.archived_at ?? null),
    };
    client.store.applyEvent(client.hostId, {
      seq: 0,
      stream_id: `thread:${threadId}`,
      event: { type: "thread_updated", thread },
    });
  };

  /** Hides the notice and issues its still-valid inverse commands on this host. */
  const undoArrangement = () => {
    const notice = undoNotice;
    if (!notice) {
      return;
    }
    const commands = undoCommands(notice, Date.now());
    setUndoNotice(null);
    for (const command of commands) {
      void runCommand({ ...command }).then((result) => {
        if (!commandRejected(result)) {
          applyArrangement(
            command.method,
            command.thread_id,
            command.snoozed_until,
          );
        }
      });
    }
  };

  // The notice owns its lifetime: whenever one appears, a timer clears it at
  // its expiry so an untouched footer returns to the plain controls.
  useEffect(() => {
    if (!undoNotice) {
      return;
    }
    const remaining = undoNotice.expiresAt - Date.now();
    if (remaining <= 0) {
      setUndoNotice(null);
      return;
    }
    const timer = setTimeout(() => setUndoNotice(null), remaining);
    return () => clearTimeout(timer);
  }, [undoNotice]);

  // A flushed notice must not leave a pending timer behind on unmount.
  useEffect(
    () => () => {
      if (arrangementFlush.current !== null) {
        clearTimeout(arrangementFlush.current);
      }
    },
    [],
  );

  const latestUndo = useRef(undoArrangement);
  useEffect(() => {
    latestUndo.current = undoArrangement;
  });

  // Mod+Z reverses the latest arrangement while its notice is still active.
  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if (
        (event.metaKey || event.ctrlKey) &&
        !event.altKey &&
        !event.shiftKey &&
        event.key.toLowerCase() === "z"
      ) {
        event.preventDefault();
        latestUndo.current();
      }
    };
    document.addEventListener("keydown", onKeyDown);
    return () => document.removeEventListener("keydown", onKeyDown);
  }, []);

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

  /**
   * Adopts a project the host just registered: it joins the visible list when
   * absent, becomes the New Thread and composer target, and the composite
   * thread and workspace reads refresh for the row that did not exist before.
   */
  const adoptProject = async (created: Project) => {
    const current =
      client.store.getState().hosts[client.hostId]?.projects ?? [];
    if (!current.some((project) => project.project_id === created.project_id)) {
      client.store.setProjects(client.hostId, [...current, created]);
    }
    setExplicitProjectId(created.project_id);
    setNewThreadProjectId(created.project_id);
    await Promise.all([
      queryClient.invalidateQueries({
        queryKey: [...threadKeys.all(client.hostId), "composite"],
      }),
      queryClient.invalidateQueries({
        queryKey: workspaceKeys.byProject(client.hostId, created.project_id)
          .queryKey,
      }),
    ]);
  };

  const createProject = async (request: CreateProjectRequest) => {
    const created = await client.http.createProject(request);
    await adoptProject(created);
  };

  /**
   * Selects the hidden "No Project" scratch space, ensuring it exists on a host
   * that has not created it yet. It never joins the visible project list. It
   * resolves after the hidden space exists and answers `false` when the ensure
   * failed, so a caller that starts a thread there waits for the row.
   */
  const selectNoProject = async (): Promise<boolean> => {
    try {
      const existing = await client.http.getNoProject?.();
      const hidden = existing ?? (await client.http.ensureNoProject?.());
      if (!hidden) {
        setCommandError("This host cannot open the No Project space.");
        return false;
      }
      queryClient.setQueryData(noProjectKey, hidden);
      setAtHome(false);
      setNewThreadProjectId(NO_PROJECT_ID);
      setExplicitProjectId(NO_PROJECT_ID);
      setExplicitThreadId(null);
      return true;
    } catch (error) {
      setCommandError(describeError(error));
      return false;
    }
  };

  /**
   * Opens the unified Add Project modal on its Sources view. The native
   * directory picker belongs to the modal's Local folder source, so every
   * entry point - sidebar, filter, composer, home and command palette - takes
   * the same keyboard-first path.
   */
  const openNewProject = () => {
    setNewProjectOpen(true);
  };

  /** Registers a directory chosen in the dialog and selects the new project. */
  const createProjectFromDialog = async (request: {
    name: string;
    root_path: string;
  }) => {
    // A rejection propagates to the dialog, which keeps itself open and shows
    // the host's message inline; no store state changes before success.
    await createProject(request as CreateProjectRequest);
  };

  /** Loads the host's new-project defaults for the dialog probe. */
  const loadProjectDefaults = async (): Promise<{
    default_projects_dir: string | null;
  }> => {
    const load = client.http.getProjectDefaults;
    if (!load) {
      throw new Error("New project creation is not supported on this host.");
    }
    const defaults = await load();
    return { default_projects_dir: defaults.default_projects_dir ?? null };
  };

  /** Initializes a new local Git project and adopts the returned project. */
  const initProjectFromDialog = async (request: InitProjectRequest) => {
    const init = client.http.initProject;
    if (!init) {
      throw new Error("New project creation is not supported on this host.");
    }
    const created = await init(request);
    await adoptProject(created);
  };

  const toggleAutoWorktree = async (
    projectId: string,
    enabled: boolean,
  ): Promise<void> => {
    const update = client.http.updateProject;
    if (!update) {
      throw new Error("project updates are unavailable");
    }
    const updated = await update(projectId, { auto_worktree: enabled });
    const current =
      client.store.getState().hosts[client.hostId]?.projects ?? [];
    client.store.setProjects(
      client.hostId,
      current.map((project) =>
        project.project_id === projectId ? updated : project,
      ),
    );
  };

  /**
   * Ensures the hidden No Project space exists and caches it. Callers that
   * create a thread there wait for the row first, because the host refuses a
   * create for a project that does not exist yet.
   */
  const ensureNoProjectSpace = async (): Promise<boolean> => {
    try {
      if (queryClient.getQueryData(noProjectKey)) {
        return true;
      }
      const hidden = await client.http.ensureNoProject?.();
      if (!hidden) {
        setCommandError("This host cannot open the No Project space.");
        return false;
      }
      queryClient.setQueryData(noProjectKey, hidden);
      return true;
    } catch (error) {
      setCommandError(describeError(error));
      return false;
    }
  };

  /** Creates the thread row and opens its detail for an already-ready project. */
  const createThreadInProject = async (
    projectId: string,
    workspaceMode: "auto" | "worktree" | "main",
  ) => {
    let result: unknown;
    try {
      result = await client.submit({
        method: "thread_create",
        project_id: projectId,
        provider: resolvedComposerDefaults.providerId,
        model: resolvedComposerDefaults.modelId,
        reasoning_effort: resolvedComposerDefaults.reasoningEffort,
        permission_mode: resolvedComposerDefaults.permissionMode,
        interaction_mode: "normal",
        workspace_mode: workspaceMode,
        command_id: nextCommandId(),
      });
    } catch (error) {
      setCommandError(describeError(error));
      return;
    }
    const created = createdThreadFromCommand(result);
    if (!created) {
      // A rejected command is a receipt, not a thrown error: the host answers
      // `status: "rejected"` with the reason, so a caller that only catches
      // exceptions would drop the failure and leave the click silent.
      const failure = failureOf(result);
      if (failure || asRecord(result)?.status === "rejected") {
        setCommandError(failure ?? "The host rejected the new thread.");
      }
      return;
    }
    const current = client.store.getState().hosts[client.hostId]?.threads ?? [];
    if (!current.some((thread) => thread.thread_id === created.thread_id)) {
      client.store.setThreads(client.hostId, projectId, [...current, created]);
    }
    setExplicitProjectId(projectId);
    setExplicitThreadId(created.thread_id);
    // `thread_created` is committed to the new thread's own stream, which this
    // client subscribes to only after selecting the thread. Merging the command
    // result shows the row now, and this mutation refresh reconciles it with the
    // committed projection.
    await Promise.all([
      queryClient.invalidateQueries({
        queryKey: threadKeys.all(client.hostId),
      }),
      // An isolated worktree row is persisted together with the thread, but the
      // command result carries only the thread, so the project's workspace
      // projection must refetch for the new branch badge to appear without a
      // reload.
      queryClient.invalidateQueries({
        queryKey: workspaceKeys.byProject(client.hostId, projectId).queryKey,
      }),
    ]);
  };

  const newThreadForProject = async (
    projectId: string,
    workspaceMode: "auto" | "worktree" | "main",
  ) => {
    revealProject(projectId);
    setNewThreadProjectId(projectId);
    if (projectId === NO_PROJECT_ID && !(await ensureNoProjectSpace())) {
      return;
    }
    setAtHome(false);
    await createThreadInProject(projectId, workspaceMode);
  };

  const newThread = async (workspaceMode: "auto" | "worktree" | "main") => {
    if (!newThreadProjectTarget) {
      return;
    }
    await newThreadForProject(newThreadProjectTarget, workspaceMode);
  };

  /**
   * Starts a thread in an explicit project when one is supplied, so a caller
   * that just changed the pending target does not depend on that state update
   * having flushed before the command dispatches. An explicit hidden target is
   * already ensured by its caller; the pending-target path still ensures it.
   */
  const newThreadInProject = async (
    workspaceMode: "auto" | "worktree" | "main",
    projectId?: string,
  ) => {
    const target = projectId ?? newThreadProjectTarget;
    if (!target) {
      return;
    }
    if (projectId === undefined) {
      await newThreadForProject(target, workspaceMode);
      return;
    }
    revealProject(target);
    setNewThreadProjectId(target);
    setAtHome(false);
    await createThreadInProject(target, workspaceMode);
  };

  /** Deletes a project; its committed event drops the rows and their threads. */
  const deleteProject = async (projectId: string) => {
    await runCommand({ method: "project_delete", project_id: projectId });
  };

  /** Opens the confirmation for one project instead of deleting it at once. */
  const requestProjectDelete = (projectId: string) => {
    const project = projects.find((item) => item.project_id === projectId);
    setPendingProjectDelete({ projectId, name: project?.name ?? projectId });
  };

  const confirmProjectDelete = async () => {
    const pending = pendingProjectDelete;
    if (!pending) {
      return;
    }
    setPendingProjectDelete(null);
    await deleteProject(pending.projectId);
  };

  /** Reveals a local checkout through the desktop shell's file manager. */
  const revealProjectInFileManager = async (project: Project) => {
    try {
      const platform = await getPlatform();
      await platform.revealInFileManager(project.root_path);
    } catch (error) {
      setCommandError(describeError(error));
    }
  };

  const submitMessage = (draft: ComposerDraft): Promise<boolean> => {
    if (selectedThread) {
      void runCommand({
        method: "message_submit",
        thread_id: selectedThread.thread_id,
        message: { text: draft.text, attachments: draft.attachments },
        dispatch_mode: draft.dispatchMode,
        delivery_intent: draft.deliveryIntent,
        interaction_mode: draft.interactionMode,
        permission_mode: draft.permissionMode,
        provider: draft.provider,
        model: draft.model,
        reasoning_effort: draft.reasoningEffort,
      });
      return Promise.resolve(true);
    }
    const targetProjectId = newThreadProjectTarget;
    if (!targetProjectId) {
      return Promise.resolve(false);
    }
    return startThreadFromDraft(targetProjectId, draft);
  };

  /**
   * Creates a thread for a draft submission and sends its first message. The
   * hidden No Project space is ensured first, because the host rejects a
   * thread_create for a project row that does not exist yet. A failure leaves
   * the draft untouched and reports through the dismissible command error.
   */
  const startThreadFromDraft = async (
    projectId: string,
    draft: ComposerDraft,
  ): Promise<boolean> => {
    try {
      if (projectId === NO_PROJECT_ID && !(await ensureNoProjectSpace())) {
        return false;
      }
      const result = await runCommand({
        method: "thread_create",
        project_id: projectId,
        provider: draft.provider,
        model: draft.model,
        reasoning_effort: draft.reasoningEffort,
        permission_mode: draft.permissionMode,
        interaction_mode: draft.interactionMode,
        workspace_mode: "auto",
      });
      if (asRecord(result)?.ok === false) {
        return false;
      }
      const created = createdThreadFromCommand(result);
      if (!created) {
        const failure = failureOf(result);
        if (failure || asRecord(result)?.status === "rejected") {
          setCommandError(failure ?? "The host rejected the new thread.");
        }
        return false;
      }
      const current =
        client.store.getState().hosts[client.hostId]?.threads ?? [];
      if (!current.some((thread) => thread.thread_id === created.thread_id)) {
        client.store.setThreads(client.hostId, projectId, [
          ...current,
          created,
        ]);
      }
      const submitted = await runCommand({
        method: "message_submit",
        thread_id: created.thread_id,
        message: { text: draft.text, attachments: draft.attachments },
        dispatch_mode: draft.dispatchMode,
        delivery_intent: draft.deliveryIntent,
        interaction_mode: draft.interactionMode,
        permission_mode: draft.permissionMode,
        provider: draft.provider,
        model: draft.model,
        reasoning_effort: draft.reasoningEffort,
      });
      if (asRecord(submitted)?.ok === false) {
        setCommandError(
          describeError(
            asRecord(submitted)?.error ?? "The message could not be sent.",
          ),
        );
        return false;
      }
      // Navigation follows the accepted submit: the created row stays in the
      // store, but a rejected first message must leave the draft mounted so its
      // text and attachments survive for a retry.
      setNewThreadProjectId(projectId);
      setExplicitProjectId(projectId);
      setExplicitThreadId(created.thread_id);
      setAtHome(false);
      void queryClient.invalidateQueries({
        queryKey: threadKeys.all(client.hostId),
      });
      return true;
    } catch (error) {
      setCommandError(describeError(error));
      return false;
    }
  };

  const changeFollowUpBehavior = (behavior: FollowUpBehavior) => {
    client.store.setFollowUpBehavior(behavior);
  };

  const renameThread = (threadId: string, title: string) => {
    // Renaming acts on a row, so that row stays the visible thread even when
    // the committed row's timestamp is not the newest in its project.
    setAtHome(false);
    setExplicitThreadId(threadId);
    void runCommand({ method: "thread_rename", thread_id: threadId, title });
  };

  const pinThread = (threadId: string) => {
    void runCommand({ method: "thread_pin", thread_id: threadId }).then(
      (result) => {
        if (!commandRejected(result)) {
          applyArrangement("thread_pin", threadId);
          queueArrangement("thread_pin", threadId);
        }
      },
    );
  };

  const unpinThread = (threadId: string) => {
    void runCommand({ method: "thread_unpin", thread_id: threadId }).then(
      (result) => {
        if (!commandRejected(result)) {
          applyArrangement("thread_unpin", threadId);
          queueArrangement("thread_unpin", threadId);
        }
      },
    );
  };

  const snoozeThreads = (threadIds: string[], snoozedUntil: number) =>
    Promise.all(
      threadIds.map(async (threadId) => {
        const result = await runCommand({
          method: "thread_snooze",
          thread_id: threadId,
          snoozed_until: snoozedUntil,
        });
        if (!commandRejected(result)) {
          applyArrangement("thread_snooze", threadId, snoozedUntil);
          queueArrangement("thread_snooze", threadId);
        }
        return result;
      }),
    );

  const archiveThread = (threadId: string) => {
    void runCommand({ method: "thread_archive", thread_id: threadId }).then(
      (result) => {
        if (!commandRejected(result)) {
          applyArrangement("thread_archive", threadId);
          queueArrangement("thread_archive", threadId);
        }
      },
    );
  };

  const unarchiveThread = (threadId: string) => {
    void runCommand({ method: "thread_unarchive", thread_id: threadId }).then(
      (result) => {
        if (!commandRejected(result)) {
          applyArrangement("thread_unarchive", threadId);
          queueArrangement("thread_unarchive", threadId);
        }
      },
    );
  };

  const deleteThread = (threadId: string) => {
    void runCommand({ method: "thread_delete", thread_id: threadId });
  };

  /** Enqueues a host-side PR re-read, then refetches the cached stack. */
  const refreshPullRequests = (threadId: string) => {
    const sync = client.http.syncThreadPullRequests;
    if (!sync) {
      return;
    }
    void sync(threadId)
      .then(() =>
        queryClient.invalidateQueries({
          queryKey: pullRequestKeys.all(client.hostId, threadId),
        }),
      )
      .catch(() => {
        // A missing or unauthenticated `gh` degrades to an empty stack.
      });
  };

  /**
   * Asks the host that owns this client for a current provider catalog and
   * applies the answer to that issuing host, reading its descriptor again when
   * the answer arrives. A late answer after a host switch therefore never
   * touches the newly selected host, and a rejected or malformed answer leaves
   * the stored catalog in place.
   */
  const refreshProviders = async () => {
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
        available_providers: providers,
      });
    } catch {
      // A host that predates the refresh method keeps its stored catalog.
    }
  };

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

  const toggleDrawer = () => {
    if (drawerOpen) {
      setFocusedDiffPath(null);
      setFocusedPtySession(null);
    }
    client.store.setPreferences({
      drawer: { open: !drawerOpen, tab: drawerTab },
    });
  };

  const changeDrawerTab = (tab: string) => {
    if (tab !== "diff") {
      setFocusedDiffPath(null);
    }
    client.store.setPreferences({ drawer: { tab } });
  };

  /** Opens the drawer on the Diff tab with one changed file in focus. */
  const openDiff = (path: string) => {
    setFocusedDiffPath(path);
    client.store.setPreferences({ drawer: { open: true, tab: "diff" } });
  };

  /**
   * Opens the drawer's Terminal tab on a retained session a timeline row named,
   * so a worktree setup PTY reuses the drawer's single terminal surface.
   */
  const openTerminalSession = (sessionId: string) => {
    setFocusedPtySession(sessionId);
    client.store.setPreferences({ drawer: { open: true, tab: "terminal" } });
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

  /**
   * Forks the selected conversation into a new thread on the same shared
   * workspace. The host is the authority on eligibility, so its refusal keeps
   * the source selected and reports the canonical reason.
   */
  const forkThread = async () => {
    if (!selectedThread) {
      return;
    }
    const projectId = selectedThread.project_id;
    const result = await runCommand({
      method: "thread_fork",
      thread_id: selectedThread.thread_id,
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
      client.store.setThreads(client.hostId, created.project_id, [
        ...current,
        created,
      ]);
    }
    revealProject(created.project_id || projectId);
    setNewThreadProjectId(created.project_id || projectId);
    setExplicitProjectId(created.project_id || projectId);
    setExplicitThreadId(created.thread_id);
    // The fork commits a new thread row; a mutation refresh reconciles the
    // merged row with the committed projection.
    await Promise.all([
      queryClient.invalidateQueries({
        queryKey: threadKeys.all(client.hostId),
      }),
      queryClient.invalidateQueries({
        queryKey: workspaceKeys.byProject(
          client.hostId,
          created.project_id || projectId,
        ).queryKey,
      }),
    ]);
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

  // A retained terminal belongs to the thread that named it, so a thread switch
  // drops the previous target instead of attaching it to the new conversation.
  useEffect(() => {
    setFocusedPtySession(null);
  }, [selectedThreadId]);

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

  // Escape dismisses the transient host popover, the narrow review overlay and
  // the narrow sidebar overlay, topmost first. The desktop drawer keeps its
  // top-bar toggle and is not affected. A modal sheet or dialog handles the
  // same key first and consumes it, so these layers stay quiet behind one.
  useEscapeDismiss(hostsOpen, () => setHostsOpen(false));
  useEscapeDismiss(narrow && drawerOpen, () =>
    client.store.setPreferences({ drawer: { open: false, tab: drawerTab } }),
  );
  useEscapeDismiss(narrow && sidebarOpen, () => setSidebarOpen(false));

  const pair = async (pairingCode: string) => {
    const response = await client.http.pair({
      pairing_code: pairingCode,
      device_name: "browser",
    });
    if (!response.token_id) {
      throw new Error("pairing response did not include a token id");
    }
    // The session cookie is HttpOnly; reconnecting is what authenticates the
    // WebSocket, and the project query then hydrates the host descriptor.
    setPaired(true);
    try {
      await client.reconnect?.();
    } catch {
      // The RPC client keeps retrying on its own; pairing already succeeded.
    }
    await queryClient.invalidateQueries({
      queryKey: projectKeys.all(client.hostId),
    });
  };

  const openSettings = () => {
    setFocusedProjectId(null);
    setSettingsOpen(true);
  };

  const openProjectSettings = (projectId: string) => {
    setFocusedProjectId(projectId);
    setSettingsOpen(true);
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
    // Choosing work from the tray reveals it, so an approval sheet, registry
    // or settings dialog opened from the same menu must not keep covering it.
    setApprovalsOpen(false);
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
      case "open_inbox":
        setApprovalsOpen(true);
        break;
      case "open_host_inbox":
        manager?.selectHost?.(intent.hostId);
        setApprovalsOpen(true);
        break;
      case "select_host":
        manager?.selectHost?.(intent.hostId);
        break;
      case "open_settings":
        openSettings();
        break;
      case "add_host":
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
    if (platformMode !== "tauri") {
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

  const respondToApproval = (
    item: HostApprovalItem,
    decision: ApprovalDecision,
  ) => {
    void manager?.respondApproval?.(
      item.hostId,
      item.approval.thread_id,
      item.approval.approval_id,
      decision,
    );
  };

  const respondToActionApproval = (
    item: HostActionApprovalItem,
    outcome: ActionApprovalOutcome,
  ) => {
    void manager?.respondActionApproval?.(
      item.hostId,
      item.approval.approval_id,
      outcome,
    );
  };

  /**
   * Opens the work behind a blocker. A thread this client already knows is
   * selected at once; otherwise the target host is selected and the jump is
   * held until that host's projects and threads arrive.
   */
  const jumpTo = (target: InboxJumpTarget) => {
    if (target.hostId !== client.hostId) {
      manager?.selectHost?.(target.hostId);
    }
    const known = jumpThread(target, threads);
    if (known) {
      selectThread(known.thread_id, known.project_id);
      if (target.tab) {
        client.store.setPreferences({
          drawer: { open: true, tab: target.tab },
        });
      }
    }
    setPendingJump(
      known
        ? null
        : {
            hostId: target.hostId,
            threadId: target.threadId ?? null,
            workspaceId: target.workspaceId ?? null,
            tab: target.tab,
          },
    );
    setApprovalsOpen(false);
  };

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
        const threadId = selectedThread?.thread_id ?? "";
        const uploaded = await client.http.uploadAttachment?.(threadId, file);
        if (!uploaded) {
          throw new Error("attachment upload is unavailable");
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
        Promise.reject(new Error("attachment download is unavailable"))
    : undefined;
  const getWorkspaceFile = client.http.getWorkspaceFile
    ? (workspaceId: string, path: string) =>
        client.http.getWorkspaceFile?.(workspaceId, path) ??
        Promise.reject(new Error("workspace file read is unavailable"))
    : undefined;

  const contextChips = useMemo(() => {
    const chips: Array<{ label: string; uri: string }> = [];
    for (const file of diffContextQuery.data?.files ?? []) {
      chips.push({
        label: file.path,
        uri: `braid-ctx://v1/file/${file.path}`,
      });
    }
    if (workspace) {
      const branch = workspace.branch_name || workspace.kind;
      chips.push({
        label: `${branch} (${workspace.workspace_id})`,
        uri: `braid-ctx://v1/workspace/${workspace.workspace_id}`,
      });
    }
    for (const checkpoint of checkpointsQuery.data ?? []) {
      chips.push({
        label: `Checkpoint ${checkpoint.checkpoint_id}`,
        uri: `braid-ctx://v1/checkpoint/${checkpoint.checkpoint_id}`,
      });
    }
    return chips;
  }, [checkpointsQuery.data, diffContextQuery.data, workspace]);

  // The slash menu asks for the selected agent's catalog whenever it opens;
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

  const desktopHosts = platformMode === "tauri" && manager ? manager : null;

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
      onAdd={() => setHostDialog({ mode: "create" })}
      onEdit={(hostId) => setHostDialog({ mode: "edit", hostId })}
      onToggle={toggleHost}
      onRemove={(hostId) => setHostDialog({ mode: "remove", hostId })}
      totalPendingApprovals={totalPendingApprovals}
      onOpenApprovals={() => {
        setHostsOpen(false);
        setApprovalsOpen(true);
      }}
    />
  ) : undefined;

  // The native folder picker is reachable only from the local desktop host;
  // browser and remote hosts register through the modal's path or browser.
  const localDesktopHost =
    platformMode === "tauri" && descriptor?.kind === "local_embedded";

  const updateCenter = useUpdateCenter(client, descriptor);

  const sidebarBody = (
    <aside
      aria-label="Projects"
      className="flex h-full min-h-0 flex-col overflow-hidden bg-surface"
    >
      <div className="flex items-center justify-end border-b border-border px-3 py-1 min-[901px]:hidden">
        <Button
          size="sm"
          variant="ghost"
          className="px-1.5"
          onClick={() => setSidebarCollapsed(true)}
        >
          Hide sidebar
        </Button>
      </div>
      <div className="relative shrink-0" ref={hostSwitcherRef}>
        <HostHeader
          macTitlebar={macTitlebar}
          canGoBack={historyAvailability.canBack}
          canGoForward={historyAvailability.canForward}
          onBack={navigateBack}
          onForward={navigateForward}
          onHome={goToHome}
          onCollapse={() => setSidebarCollapsed(true)}
        />
      </div>
      <SidebarProviderUpdatePill
        providers={updateCenter.behindProviders}
        onOpen={openSettings}
      />
      <div
        data-testid="sidebar-toolbar"
        data-fixed="true"
        className="flex shrink-0 items-center gap-1 px-3 pb-2"
      >
        <div className="relative min-w-0 flex-1">
          <Search
            aria-hidden="true"
            className="pointer-events-none absolute top-1/2 left-2 size-3.5 -translate-y-1/2 text-muted-foreground"
          />
          <Input
            type="search"
            aria-label="Search threads"
            placeholder="Search threads"
            value={search.query}
            onChange={(event) => search.setQuery(event.target.value)}
            onKeyDown={(event) => {
              if (event.key === "Escape" && search.query) {
                event.preventDefault();
                search.clear();
                return;
              }
              if (!search.active) {
                return;
              }
              if (event.key === "ArrowDown") {
                event.preventDefault();
                search.moveHighlight(1);
              } else if (event.key === "ArrowUp") {
                event.preventDefault();
                search.moveHighlight(-1);
              } else if (event.key === "Enter") {
                const row = search.results[search.highlightedIndex];
                if (row) {
                  event.preventDefault();
                  openSearchResult(row);
                }
              }
            }}
            className="pr-7 pl-7"
          />
          {search.query ? (
            <button
              type="button"
              aria-label="Clear search"
              title="Clear search"
              onClick={search.clear}
              className="absolute top-1/2 right-1 inline-flex size-6 -translate-y-1/2 items-center justify-center rounded-sm text-muted-foreground hover:bg-surface-muted hover:text-foreground focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus"
            >
              <X aria-hidden="true" className="size-3.5" />
            </button>
          ) : null}
        </div>
        <SidebarProjectFilter
          projects={knownProjects}
          selectedProjectIds={filterProjectIds}
          showNoProject={threads.some(
            (thread) => thread.project_id === NO_PROJECT_ID,
          )}
          noProjectLabel={noProjectProject?.name ?? "No Project"}
          onSelectionChange={setFilterProjectIds}
          onAddProject={() => setNewProjectOpen(true)}
          onCreateThread={(projectId) =>
            void newThreadForProject(projectId, "auto")
          }
          onOpenProjectSettings={openProjectSettings}
          onRevealProject={(project) =>
            void revealProjectInFileManager(project)
          }
          onDeleteProject={requestProjectDelete}
          showRevealInFinder={
            platformMode === "tauri" && descriptor?.kind !== "remote_headless"
          }
        />
        <button
          type="button"
          aria-label="Add project"
          title="Add project"
          onClick={() => setNewProjectOpen(true)}
          className="inline-flex size-7 shrink-0 items-center justify-center rounded-sm text-muted-foreground transition-colors hover:bg-surface-muted hover:text-foreground focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus"
        >
          <FolderPlus aria-hidden="true" className="size-3.5" />
        </button>
        <button
          type="button"
          aria-label="New thread"
          title="New thread"
          onClick={() => {
            setToolPage(null);
            goToHome();
          }}
          className="inline-flex size-7 shrink-0 items-center justify-center rounded-sm text-muted-foreground transition-colors hover:bg-surface-muted hover:text-foreground focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus"
        >
          <SquarePen aria-hidden="true" className="size-3.5" />
        </button>
      </div>
      <div className="flex min-h-0 flex-1 flex-col">
        <ProjectSidebar
          // A host switch replaces the pane so drafts and any open
          // directory browser belong to the host that owns them.
          key={client.hostId}
          projects={sidebarProjects}
          selectedProjectId={selectedProjectId}
          selectedThreadId={selectedThreadId}
          threadsByProject={sidebarThreadsByProject}
          onSelectProject={(projectId) => {
            // A header click only names the next New Thread and composer
            // target; it never opens, navigates or closes a conversation.
            setNewThreadProjectId(projectId);
          }}
          onSelectThread={selectThread}
          onCreateThread={(projectId) =>
            void newThreadForProject(projectId, "auto")
          }
          onOpenProjectSettings={openProjectSettings}
          onDeleteProject={requestProjectDelete}
          onRevealProject={(project) =>
            void revealProjectInFileManager(project)
          }
          collapsedProjectIds={collapsedProjectIds}
          onToggleProjectCollapsed={toggleProjectCollapsed}
          onCreateProject={createProject}
          onAddProject={() => setNewProjectOpen(true)}
          mode={platformMode}
          hostKind={descriptor?.kind}
          hostName={activeHostName}
          providers={descriptor?.available_providers}
          workspacesById={sidebarWorkspacesById}
          activitiesByThread={host?.activitiesByThread}
          capabilities={descriptor?.capabilities}
          remoteFs={remoteFs}
          noProjectThreads={
            noProjectProject && noProjectVisible
              ? (sidebarThreadsByProject[NO_PROJECT_ID] ?? [])
              : undefined
          }
          noProjectProject={noProjectProject}
          archivedThreads={sidebarArchivedThreads}
          storedArchivedThreads={sidebarStoredArchivedThreads}
          search={searchList}
          onArchiveThread={archiveThread}
          onUnarchiveThread={unarchiveThread}
          onRenameThread={renameThread}
          onDeleteThread={deleteThread}
          onPinThread={pinThread}
          onUnpinThread={unpinThread}
          onSnoozeThreads={(threadIds, snoozedUntil) =>
            void snoozeThreads(threadIds, snoozedUntil)
          }
        />
      </div>
      <SidebarFooter
        pendingApprovals={totalPendingApprovals}
        capabilities={descriptor?.capabilities}
        activeTool={toolPage}
        onOpenTool={setToolPage}
        undoNotice={undoNotice ? { summary: undoNotice.summary } : null}
        onUndo={undoArrangement}
        onOpenSettings={openSettings}
        onOpenApprovals={() => setApprovalsOpen(true)}
      />
      {platformMode === "tauri" ? (
        <SidebarUpdatePill
          center={updateCenter}
          onOpenUpdateEverything={() => {
            updateCenter.clearEverythingError();
            setUpdateEverythingOpen(true);
          }}
        />
      ) : null}
    </aside>
  );

  const toolBack = () => setToolPage(null);

  const toolBody =
    toolPage === "usage" ? (
      <UsagePanel
        key={`${client.hostId}:usage`}
        hostId={client.hostId}
        projects={knownProjects}
        http={client.http}
        onBack={toolBack}
      />
    ) : toolPage === "pull-requests" ? (
      <PullRequestsPanel
        key={`${client.hostId}:pull-requests`}
        hostId={client.hostId}
        projects={knownProjects}
        http={client.http}
        onBack={toolBack}
      />
    ) : toolPage === "issues" ? (
      <IssuesPanel
        key={`${client.hostId}:issues`}
        hostId={client.hostId}
        projects={knownProjects}
        http={client.http}
        onBack={toolBack}
      />
    ) : null;

  const workspaceBody =
    toolBody ??
    (knownProjects.length > 0 ||
    threads.length > 0 ||
    archivedRows.length > 0 ||
    // The home draft owns the project/No Project entries, so a host that has
    // finished loading with no project still gets it instead of a bare pane.
    (!projectsQuery.isPending && knownProjects.length === 0) ? (
      <ThreadWorkspace
        // A host switch replaces the pane, while the workspace itself stays
        // mounted across thread switches so a timeline link can select a fork
        // without discarding the pane element; thread-local state and the
        // composer reset from the selected-thread effects below.
        key={client.hostId}
        descriptor={descriptor}
        thread={selectedThread}
        turns={turns}
        queuedTurns={queuedTurns}
        approvals={approvals}
        hot={hot}
        activeTurn={activeTurn}
        followUpBehavior={followUpBehavior}
        onFollowUpChange={changeFollowUpBehavior}
        onComposerSubmit={submitMessage}
        onCommand={runCommand}
        onGetBlob={(sha256) => client.http.getBlob(sha256)}
        onGetWorkspaceFile={getWorkspaceFile}
        workspace={workspace}
        draftBranch={draftBranch}
        repositoryAvailable={repositoryAvailable}
        attachments={attachments}
        activities={activities}
        workspaceExclusive={workspaceExclusive}
        contextChips={contextChips}
        onLoadAgentExtensions={loadAgentExtensions}
        subagents={subagents}
        subagentItemsByRun={subagentItemsByRun}
        subagentCompletions={subagentCompletions}
        onLoadSubagentHistory={loadSubagentHistory}
        onUploadAttachment={uploadAttachment}
        onGetAttachment={getAttachment}
        pullRequestsByThread={pullRequestsByThread}
        onRefreshPullRequests={refreshPullRequests}
        onRenameThread={renameThread}
        onOpenDiff={openDiff}
        onOpenTerminal={openTerminalSession}
        onCloseTerminal={closeTerminalSession}
        onWatchSetupTail={watchSetupTail}
        onOpenFork={openForkThread}
        onForkThread={() => void forkThread()}
        reviewOpen={drawerOpen}
        onToggleReview={toggleDrawer}
        projectName={
          knownProjects.find(
            (project) =>
              project.project_id ===
              (selectedThread?.project_id ?? selectedProjectId),
          )?.name
        }
        hosts={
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
              : []
        }
        activeHostId={desktopHosts?.activeHostId?.() ?? client.hostId}
        onSelectHost={desktopHosts?.selectHost}
        macTitlebar={macTitlebar}
        hostSwitcher={hostSwitcherNode}
        hostsOpen={hostsOpen}
        onToggleHosts={
          desktopHosts ? () => setHostsOpen((open) => !open) : undefined
        }
        onCloseHosts={() => setHostsOpen(false)}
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
        onStartThread={(mode, projectId) =>
          void newThreadInProject(mode, projectId)
        }
        favoriteModels={preferences.favoriteModels}
        onToggleFavoriteModel={toggleFavoriteModel}
        onRefreshProviders={() => void refreshProviders()}
        composerDefaults={preferences.composerDefaults}
        onComposerDefaultsChange={updateComposerDefaults}
      />
    ) : (
      <section
        aria-label="Workspace"
        className="flex h-full min-h-0 min-w-0 flex-1 flex-col"
      />
    ));

  // The panel follows the selected thread when there is one and otherwise the
  // selected project, so a draft can browse the project root before a thread
  // exists. The hidden No Project space and a tool page keep it closed.
  const drawerProjectId =
    selectedThread?.project_id ?? selectedProjectId ?? null;
  const drawerTargetVisible =
    toolPage === null &&
    drawerOpen &&
    drawerProjectId !== null &&
    drawerProjectId !== NO_PROJECT_ID;
  const drawerFilesRoot =
    workspace?.worktree_path ||
    knownProjects.find((project) => project.project_id === drawerProjectId)
      ?.root_path ||
    "";
  const listFs = client.http.listFs;
  const projectFileRead = client.http.getProjectFile;
  const workspaceFileRead = client.http.getWorkspaceFile;
  const workspaceSearch = client.http.searchWorkspaceFiles;
  const projectSearch = client.http.searchProjectFiles;
  const drawerWorkspaceId =
    workspace?.workspace_id && workspace.worktree_path
      ? workspace.workspace_id
      : "";
  const drawerFiles = useMemo(() => {
    if (!drawerTargetVisible || !drawerFilesRoot || !listFs) {
      return undefined;
    }
    const root = drawerFilesRoot.replace(/\/+$/, "") || drawerFilesRoot;
    const relativePath = (path: string) => {
      if (path === root) {
        return "";
      }
      return path.startsWith(`${root}/`) ? path.slice(root.length + 1) : path;
    };
    return {
      root: drawerFilesRoot,
      list: (path?: string) => listFs(path),
      read: (path: string) => {
        const target = relativePath(path);
        if (drawerWorkspaceId && workspaceFileRead) {
          return workspaceFileRead(drawerWorkspaceId, target);
        }
        if (projectFileRead && drawerProjectId) {
          return projectFileRead(drawerProjectId, target);
        }
        return Promise.reject(new Error("file read is unavailable"));
      },
      search:
        drawerWorkspaceId && workspaceSearch
          ? (query: string) => workspaceSearch(drawerWorkspaceId, query)
          : projectSearch && drawerProjectId
            ? (query: string) => projectSearch(drawerProjectId, query)
            : undefined,
    };
  }, [
    drawerFilesRoot,
    drawerProjectId,
    drawerTargetVisible,
    drawerWorkspaceId,
    listFs,
    projectFileRead,
    projectSearch,
    workspaceFileRead,
    workspaceSearch,
  ]);

  const drawerBody = drawerTargetVisible ? (
    <WorkbenchPanel
      open
      client={client}
      projectId={drawerProjectId ?? undefined}
      threadId={selectedThread?.thread_id}
      workspace={workspace ?? undefined}
      tab={drawerTab}
      focusPath={focusedDiffPath}
      terminalSessionId={focusedPtySession}
      onTerminalSessionApplied={() => setFocusedPtySession(null)}
      workspaceExclusive={workspaceExclusive}
      checkpoints={checkpointsQuery.data ?? []}
      capabilities={descriptor?.capabilities}
      onGenerateCommitMessage={generateCommitMessage}
      onTabChange={changeDrawerTab}
      onClose={toggleDrawer}
      expanded={drawerExpanded}
      onToggleExpand={toggleDrawerWidth}
      onCommand={runCommand}
      files={drawerFiles}
    />
  ) : null;

  /** Opens one workbench surface through the stored drawer preference. */
  const openSurface = (tab: string) => {
    changeDrawerTab(tab);
    client.store.setPreferences({ drawer: { open: true } });
  };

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
    handlers: {
      new_thread: () => void newThread("auto"),
      add_project: () => void openNewProject(),
      open_settings: openSettings,
      open_approvals: () => setApprovalsOpen(true),
      usage: () => setToolPage("usage"),
      pull_requests: () => setToolPage("pull-requests"),
      issues: () => setToolPage("issues"),
      open_files: () => openSurface("files"),
      open_diff: () => openSurface("diff"),
      open_terminal: () => openSurface("terminal"),
      open_quick_actions: () => openSurface("quick-actions"),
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

  return (
    <div
      className="relative flex h-screen flex-col bg-background text-foreground"
      data-titlebar={macTitlebar ? "macos" : undefined}
    >
      {!sidebarVisible ? (
        <div
          className="fixed top-1/2 left-0 z-20 flex -translate-y-1/2 flex-col items-center gap-1 rounded-r-md border border-l-0 border-border bg-surface-raised/95 px-1 py-2 text-muted-foreground shadow-lg"
          data-testid="collapsed-sidebar-strip"
          data-tauri-drag-region={macTitlebar ? "deep" : undefined}
        >
          <button
            type="button"
            aria-label="Show sidebar"
            onClick={() => setSidebarCollapsed(false)}
            className="flex size-6 items-center justify-center rounded-sm transition-colors hover:bg-surface-muted hover:text-foreground focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus"
          >
            <PanelLeft aria-hidden="true" className="size-4" />
          </button>
        </div>
      ) : null}
      {commandError ? (
        <div
          role="alert"
          className="flex items-center justify-between gap-2 border-b border-danger/60 bg-danger-surface px-4 py-1 text-xs text-danger"
        >
          <span className="min-w-0 truncate">{commandError}</span>
          <Button
            size="sm"
            variant="ghost"
            onClick={() => setCommandError(null)}
          >
            Dismiss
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
              <div
                className="absolute inset-0 z-20 bg-black/60 backdrop-blur-sm"
                onClick={toggleDrawer}
                aria-hidden="true"
              />
              <div className="absolute inset-y-0 right-0 z-30 flex w-[85vw] max-w-[420px] flex-col border-l border-border bg-surface shadow-2xl">
                {drawerBody}
              </div>
            </>
          ) : null}
          {sidebarVisible ? (
            <>
              <div
                className="absolute inset-0 z-30 bg-black/60 backdrop-blur-sm"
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
          onLayoutChanged={(layout) => {
            const sidebar = layout.sidebar;
            if (typeof sidebar !== "number") {
              return;
            }
            const nextSidebarPercent = Math.round(sidebar * 100) / 100;
            const stored = client.store.getState().preferences.layout;
            if (stored?.sidebarPercent === nextSidebarPercent) {
              return;
            }
            client.store.setPreferences({
              layout: { sidebarPercent: nextSidebarPercent },
            });
          }}
        >
          {sidebarVisible ? (
            <>
              <Panel
                id="sidebar"
                panelRef={sidebarPanelRef}
                minSize="18%"
                maxSize="40%"
                defaultSize={`${sidebarPercent ?? DEFAULT_SIDEBAR_PERCENT}%`}
              >
                {sidebarBody}
              </Panel>
              <Separator
                aria-label="Resize sidebar"
                data-sidebar-resize="true"
                disableDoubleClick
                onDoubleClick={resetSidebarWidth}
                className="w-px bg-border"
              />
            </>
          ) : null}
          <Panel
            id="workspace"
            minSize="30%"
            defaultSize={`${DEFAULT_WORKSPACE_PERCENT}%`}
          >
            {workspaceBody}
          </Panel>
          {drawerBody ? (
            <>
              <Separator className="w-px bg-border" />
              <Panel
                id="review"
                panelRef={drawerPanelRef}
                minSize="15%"
                maxSize={`${DRAWER_EXPANDED_PERCENT}%`}
                defaultSize={`${DEFAULT_DRAWER_PERCENT}%`}
              >
                {drawerBody}
              </Panel>
            </>
          ) : null}
        </Group>
      )}
      <Dialog
        open={approvalsOpen}
        onOpenChange={(next) => {
          if (!next) {
            setApprovalsOpen(false);
          }
        }}
        title="Approval inbox"
        description="Tool approvals, Quick Action requests and sign-in blockers across every connected host."
        className="top-0 right-0 left-auto h-full w-[420px] max-w-[92vw] translate-x-0 translate-y-0 rounded-none border-l border-border p-5 overflow-hidden"
      >
        <div className="flex h-full flex-col gap-3">
          <Button
            size="sm"
            variant="ghost"
            aria-label="Close approvals"
            className="absolute top-4 right-4 z-10"
            onClick={() => setApprovalsOpen(false)}
          >
            Close
          </Button>
          <div className="max-h-[calc(100vh-8rem)] overflow-y-auto pr-1">
            <GlobalApprovalInbox
              approvals={pendingApprovals}
              actionApprovals={pendingActionApprovals}
              authRequiredThreads={authRequiredThreads}
              onApprove={(item) =>
                respondToApproval(item, {
                  outcome: "approved",
                  modified_input: null,
                  answer: null,
                })
              }
              onReject={(item) =>
                respondToApproval(item, {
                  outcome: "denied",
                  modified_input: null,
                  answer: null,
                })
              }
              onAnswer={respondToApproval}
              onActionApproval={respondToActionApproval}
              onJump={jumpTo}
            />
          </div>
        </div>
      </Dialog>
      <Dialog
        open={pendingProjectDelete !== null}
        onOpenChange={(next) => {
          if (!next) {
            setPendingProjectDelete(null);
          }
        }}
        title="Delete project"
        description={
          pendingProjectDelete
            ? `Remove ${pendingProjectDelete.name} from Braid? Its threads and checkpoints are deleted; files on disk stay.`
            : undefined
        }
      >
        <div className="flex justify-end gap-2">
          <Button
            size="sm"
            variant="secondary"
            onClick={() => setPendingProjectDelete(null)}
          >
            Cancel
          </Button>
          <Button
            size="sm"
            variant="danger"
            onClick={() => void confirmProjectDelete()}
          >
            Delete project
          </Button>
        </div>
      </Dialog>
      <CommandPalette
        open={paletteOpen}
        items={paletteItems}
        onOpenChange={setPaletteOpen}
      />
      <HostSettingsDialog
        // Device rows and their pending request belong to one host at a time.
        key={client.hostId}
        open={settingsOpen}
        hostId={client.hostId}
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
        loadTokens={deviceSettings.loadTokens}
        onRevoke={deviceSettings.revokeToken}
        downloadDiagnostics={deviceSettings.downloadDiagnostics}
        projects={knownProjects}
        focusedProjectId={focusedProjectId}
        onToggleAutoWorktree={toggleAutoWorktree}
        onClose={() => {
          setSettingsOpen(false);
          setFocusedProjectId(null);
        }}
      />
      <UpdateEverythingDialog
        open={updateEverythingOpen}
        onClose={() => setUpdateEverythingOpen(false)}
        providers={updateCenter.behindProviders}
        appUpdate={updateCenter.appUpdate}
        running={updateCenter.everythingRunning}
        error={updateCenter.everythingError}
        onRun={() =>
          updateCenter.runUpdateEverything(updateCenter.behindProviders)
        }
      />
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
      <PairDialog
        open={platformMode === "web" && !descriptor && !paired}
        onPair={pair}
      />
    </div>
  );
}
