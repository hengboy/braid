import { NO_PROJECT_ID } from "@braid/client-runtime";
import type {
  Activity,
  AgentTeamWorkerSummary,
  Project,
  ProviderSummary,
  Thread,
  Turn,
  Workspace,
} from "@braid/protocol-ts";
import {
  ChevronDown,
  ChevronRight,
  Folder,
  Laptop,
  Server,
  SquarePen,
  Trash2,
} from "lucide-react";
import {
  createContext,
  type DragEvent,
  type MouseEvent,
  type ReactNode,
  useContext,
  useEffect,
  useMemo,
  useState,
} from "react";
import { StatusIcon } from "@/components/agentic/status-icon";
import { Button } from "@/components/ui/button";
import { type Translate, useI18n } from "@/lib/i18n";
import { cn } from "@/lib/utils";
import type { ActivePluginCommand } from "../plugins";
import {
  ArchivedCleanupDialog,
  type ArchivedCleanupHttp,
  ArchivedThreadCleanupDialog,
} from "./ArchivedCleanupDialog";
import { ProjectActionsMenu } from "./ProjectActionsMenu";
import { ThreadContextMenu } from "./ThreadContextMenu";
import type { ThreadErrorHint } from "./ThreadErrorPeek";
import { ThreadRow } from "./ThreadRow";
import {
  extractHandoffFromProvider,
  formatThreadModelName,
  formatThreadReasoningEffort,
  providerDisplayName,
  ScratchProjectIcon,
} from "./thread-card-meta";
import {
  hasThreadDrag,
  readThreadDragPayload,
  setThreadDragData,
  type ThreadDragPayload,
} from "./thread-drag";
import {
  ARCHIVED_INITIAL_COUNT,
  buildProjectGroups,
  disambiguateProjectPaths,
  groupThreadsByProject,
  highestPriorityDot,
  hostScopedKey,
  newestFirst,
  nextArchivedCount,
  type ProjectGroups,
  runningAgentTeamThreadIds,
  type SidebarHostGroup,
  type SidebarHostStatus,
  type StatusDot,
  statusDot,
  threadDisplayTitle,
} from "./thread-sections";

export { formatRelativeActivity } from "./ThreadRow";

const ThreadErrorHintsContext = createContext<
  Readonly<Record<string, ThreadErrorHint>>
>({});

/**
 * Supplies per-thread failure hints derived from the active host's turns to
 * every row rendered under the sidebar, including through wrapper surfaces
 * that forward their own prop list.
 */
export function ThreadErrorHintsProvider({
  hints,
  children,
}: {
  hints: Readonly<Record<string, ThreadErrorHint>>;
  children: ReactNode;
}) {
  return (
    <ThreadErrorHintsContext.Provider value={hints}>
      {children}
    </ThreadErrorHintsContext.Provider>
  );
}

const MINUTE_MS = 60_000;

const LIST_SCROLL_CLASS =
  "flex min-h-0 flex-1 flex-col gap-1 overflow-y-auto overscroll-y-none pr-0.5";

/** How a new thread selects its checkout. */
export type NewThreadWorkspaceMode = "auto" | "worktree" | "main";

type HostCallback1<T> = ((value: T, hostId?: string) => unknown) | undefined;
type HostCallback2<A, B> =
  | ((a: A, b: B, hostId?: string) => unknown)
  | undefined;

/**
 * Calls a single-argument callback with the trailing host id only in grouped
 * mode, so the legacy single-host call shape stays unchanged.
 */
function invokeHost1<T>(
  hostId: string | null,
  fn: HostCallback1<T>,
  value: T,
): void {
  if (!fn) {
    return;
  }
  if (hostId === null) {
    (fn as (value: T) => unknown)(value);
    return;
  }
  fn(value, hostId);
}

/** Two-argument variant of `invokeHost1`. */
function invokeHost2<A, B>(
  hostId: string | null,
  fn: HostCallback2<A, B>,
  a: A,
  b: B,
): void {
  if (!fn) {
    return;
  }
  if (hostId === null) {
    (fn as (a: A, b: B) => unknown)(a, b);
    return;
  }
  fn(a, b, hostId);
}

export type ThreadListColumnProps = {
  /** Projects in display order; supply badge labels, paths and default branches. */
  projects?: Project[];
  /** Threads of every project, keyed by project id. */
  threadsByProject?: Record<string, Thread[]>;
  /** Optional flat thread list, grouped by project when no map is supplied. */
  threads?: Thread[];
  /** Host sections for grouped multi-host sidebar mode. */
  hostGroups?: readonly SidebarHostGroup[];
  selectedProjectId: string | null;
  /** Host whose row is currently selected in grouped mode. */
  selectedHostId?: string | null;
  selectedThreadId?: string | null;
  /** Display name of the active host shown in each card footer and hover preview. */
  hostName?: string;
  /** Provider summaries used to resolve friendly model and handoff names. */
  providers?: readonly ProviderSummary[];
  /** Known workspaces keyed by workspace id, used to resolve thread branches. */
  workspacesById?: Readonly<Record<string, Workspace>>;
  /** Observed thread activities keyed by thread id, used for handoff origin badges. */
  activitiesByThread?: Readonly<Record<string, readonly Activity[]>>;
  /** Loaded turns keyed by thread id, used to derive involved agents. */
  turnsByThread?: Readonly<Record<string, readonly Turn[]>>;
  /** Agent Team child runs keyed by parent thread id. */
  agentTeamWorkersByThread?: Readonly<
    Record<string, readonly AgentTeamWorkerSummary[]>
  >;
  /** Opens an Agent Team child run's dynamic trace tab. */
  onOpenAgentTeamRun?: (
    threadId: string,
    runId: string,
    title?: string,
    hostId?: string,
  ) => void;
  onSelectProject?: (projectId: string, hostId?: string) => void;
  onSelectThread?: (
    threadId: string,
    projectId: string,
    hostId?: string,
  ) => void;
  onNewThread?: (mode: NewThreadWorkspaceMode) => void;
  /** Opens a thread in the named project instead of the selected one. */
  onCreateThread?: (projectId: string, hostId?: string) => void;
  /** Opens the settings dialog focused on the named project. */
  onOpenProjectSettings?: (projectId: string, hostId?: string) => void;
  /** Deletes the named project; a rejection keeps the row in place. */
  onDeleteProject?: (
    projectId: string,
    hostId?: string,
  ) => Promise<void> | void;
  /** Reveals the named project's checkout in the file manager. */
  onRevealProject?: (project: Project, hostId?: string) => void;
  /** Whether the active host can reveal a project in the file manager. */
  showRevealInFinder?: boolean;
  /** Collapsed project ids keyed by project id or `${hostId}:${projectId}`. */
  collapsedProjectIds?: Record<string, boolean>;
  /** Persists one project's collapsed state. */
  onToggleProjectCollapsed?: (
    projectId: string,
    collapsed: boolean,
    hostId?: string,
  ) => void;
  /** Hides the section heading when a parent header already names the list. */
  hideHeading?: boolean;
  /** Hides the active thread list while keeping Archived and search. */
  projectsCollapsed?: boolean;
  /** Heading row placed between the Pinned block and the project list. */
  projectsHeading?: ReactNode;
  /** Empty state rendered inside the grouped scroll area when no host group shows. */
  groupedEmptyState?: ReactNode;
  /** Threads of the hidden "No Project" space. */
  noProjectThreads?: Thread[];
  /** The hidden scratch project, supplying copy values for its rows. */
  noProjectProject?: Project | null;
  /** Archived threads across every project and the hidden scratch space. */
  archivedThreads?: Thread[];
  /** Optional cleanup HTTP surface for the active host's archived sessions. */
  archivedCleanupHttp?: ArchivedCleanupHttp;
  /** Locally committed archived rows when the host has no archive route. */
  storedArchivedThreads?: Thread[];
  /**
   * Thread ids whose last run finished and whose card has not been opened,
   * keyed to their completion time in epoch milliseconds.
   */
  doneThreadTimes?: Readonly<Record<string, number>>;
  /** Thread ids whose turn ended but still have a running background task. */
  backgroundRunningThreadIds?: ReadonlySet<string>;
  /** Thread ids carrying browser-local unsent composer text. */
  draftThreadIds?: ReadonlySet<string>;
  /** Clears a recorded workspace merge conflict from its thread's card. */
  onDismissMergeConflict?: (threadId: string, hostId?: string) => void;
  /** Plugin commands contributed to the thread actions surface. */
  pluginThreadActionCommands?: readonly ActivePluginCommand[];
  /** Invokes one plugin command with the acted-on project and thread ids. */
  onPluginThreadAction?: (
    pluginKey: string,
    commandId: string,
    projectId: string,
    threadId: string,
  ) => void;
  onPinThread?: (threadId: string, hostId?: string) => void;
  onUnpinThread?: (threadId: string, hostId?: string) => void;
  onArchiveThread?: (threadId: string, hostId?: string) => void;
  onUnarchiveThread?: (threadId: string, hostId?: string) => void;
  onRenameThread?: (threadId: string, title: string, hostId?: string) => void;
  onForkThread?: (threadId: string, hostId?: string) => void;
  onDeleteThread?: (threadId: string, hostId?: string) => void;
};

/** A display-only project row for a thread whose project row is not loaded. */
function syntheticProject(projectId: string, name: string): Project {
  return {
    project_id: projectId,
    name,
    root_path: "",
    default_branch: "main",
    created_at: 0,
    updated_at: 0,
  };
}

/** Inputs describing one host section before derived lists are resolved. */
type SidebarHostViewInput = {
  /** Null for the legacy single-host sidebar; the host id in grouped mode. */
  hostId: string | null;
  hostName?: string;
  kind?: "local" | "remote";
  kindLabel?: string;
  status?: SidebarHostStatus;
  statusLabel?: string;
  projects: Project[];
  grouped: Record<string, Thread[]>;
  flatThreads: Thread[];
  noProjectProject: Project | null;
  workspacesById?: Readonly<Record<string, Workspace>>;
  activitiesByThread?: Readonly<Record<string, readonly Activity[]>>;
  turnsByThread?: Readonly<Record<string, readonly Turn[]>>;
  agentTeamWorkersByThread?: Readonly<
    Record<string, readonly AgentTeamWorkerSummary[]>
  >;
  doneThreadTimes?: Readonly<Record<string, number>>;
  backgroundRunningThreadIds?: ReadonlySet<string>;
  draftThreadIds?: ReadonlySet<string>;
  archivedThreads?: Thread[];
  storedArchivedThreads?: Thread[];
  selectedProjectId: string | null;
  selectedThreadId?: string | null;
  /** Whether the active host and this section's host match in grouped mode. */
  hostSelected: boolean;
  unavailableReason?: string | null;
  collapsedProjectIds?: Record<string, boolean>;
};

type ResolvedHostView = SidebarHostViewInput & {
  /** Resolved icon kind for the host header. */
  resolvedKind: "local" | "remote";
  displayProjects: Project[];
  noProjectPlaceholder: Project;
  projectById: Map<string, Project>;
  projectPathHints: Record<string, string>;
  projectGroups: ProjectGroups;
  allActiveThreads: Thread[];
  archivedList: Thread[];
  visibleArchived: Thread[];
  allOrderedRows: Thread[];
  allRows: Thread[];
  conflictedThreadIds: ReadonlySet<string>;
};

/** Resolves the derived project, archive, and ordering lists of one host. */
function resolveHostView(
  input: SidebarHostViewInput,
  t: Translate,
  archivedShown: number,
): ResolvedHostView {
  const grouped = input.grouped;
  // A host may report threads before any project row lands; the synthetic row
  // keeps those threads reachable instead of hiding them.
  const displayProjects: Project[] =
    input.projects.length > 0
      ? input.projects
      : Object.keys(grouped)
          .filter(
            (projectId) =>
              projectId !== NO_PROJECT_ID &&
              (grouped[projectId]?.length ?? 0) > 0,
          )
          .map((projectId) => syntheticProject(projectId, projectId));

  const noProjectPlaceholder: Project =
    input.noProjectProject ?? syntheticProject(NO_PROJECT_ID, t("No Project"));
  const projectById = new Map(
    displayProjects.map((project) => [project.project_id, project]),
  );
  const projectPathHints = disambiguateProjectPaths(displayProjects);
  // An idle conversation with a running background task or active Agent Team
  // Worker stays presented and ordered as running, matching the row treatment.
  const backgroundRunningThreadIds = new Set([
    ...(input.backgroundRunningThreadIds ?? []),
    ...runningAgentTeamThreadIds(input.agentTeamWorkersByThread),
  ]);
  const projectGroups = buildProjectGroups(
    displayProjects,
    input.flatThreads,
    t,
    input.doneThreadTimes,
    backgroundRunningThreadIds,
    input.turnsByThread,
  );
  const allActiveThreads = [
    ...projectGroups.pinned,
    ...projectGroups.groups.flatMap((group) => group.threads),
  ];
  // The archive route is the live host-wide projection; without it the locally
  // committed rows (and finally the grouped classification) stay usable.
  const archivedList = newestFirst(
    input.archivedThreads ??
      input.storedArchivedThreads ??
      projectGroups.archived,
  );
  const visibleArchived = archivedList.slice(0, archivedShown);
  const allOrderedRows = [
    ...new Map(
      [...allActiveThreads, ...visibleArchived].map((thread) => [
        thread.thread_id,
        thread,
      ]),
    ).values(),
  ];
  const allRows = [
    ...new Map(
      [...input.flatThreads, ...archivedList].map((thread) => [
        thread.thread_id,
        thread,
      ]),
    ).values(),
  ];
  const conflictedThreadIds = new Set<string>();
  for (const thread of input.flatThreads) {
    if (input.workspacesById?.[thread.workspace_id]?.merge_conflict) {
      conflictedThreadIds.add(thread.thread_id);
    }
  }
  const resolvedKind: "local" | "remote" =
    input.kind ??
    (input.kindLabel === t("Remote") ||
    input.kindLabel?.trim().toLowerCase() === "remote"
      ? "remote"
      : "local");

  return {
    ...input,
    resolvedKind,
    displayProjects,
    noProjectPlaceholder,
    projectById,
    projectPathHints,
    backgroundRunningThreadIds,
    projectGroups,
    allActiveThreads,
    archivedList,
    visibleArchived,
    allOrderedRows,
    allRows,
    conflictedThreadIds,
  };
}

/** Locates one project row, falling back to the scratch placeholder. */
function projectForId(
  view: ResolvedHostView,
  projectId: string,
  fallbackName?: string,
): Project {
  return (
    view.projectById.get(projectId) ??
    view.projects.find((project) => project.project_id === projectId) ??
    (projectId === NO_PROJECT_ID
      ? view.noProjectPlaceholder
      : syntheticProject(projectId, fallbackName ?? projectId))
  );
}

/** Status dot color for a grouped host header. */
function hostStatusDotClass(status: SidebarHostStatus | undefined): string {
  switch (status) {
    case "connected":
      return "bg-success";
    case "connecting":
    case "reconnecting":
      return "bg-warning";
    case "incompatible":
      return "bg-danger";
    default:
      return "bg-muted-foreground";
  }
}

/** A section or project header's shared circular status glyph. */
function StatusSignal({ dot }: { dot: StatusDot }) {
  if (dot === "none") {
    return null;
  }
  return (
    <StatusIcon
      kind={
        dot === "accent" ? "running" : dot === "danger" ? "failed" : "waiting"
      }
      data-status-signal={dot}
      data-running-marker={dot === "accent" ? "" : undefined}
    />
  );
}

type SectionHeaderProps = {
  title: string;
  count: number;
  dot?: StatusDot;
};

/** A section's quiet caption line with its row count and trailing status dot. */
function SectionHeader({ title, count, dot }: SectionHeaderProps) {
  return (
    <div className="flex items-center gap-1.5 px-2.5 pt-2 pb-1 text-[13px] font-semibold text-muted-foreground">
      <span data-section-title className="min-w-0 truncate">
        {title}
      </span>
      <span className="rounded-full bg-foreground/5 px-1.5 py-0.5 text-[10px] font-semibold leading-none tabular-nums text-muted-foreground/80">
        {count}
      </span>
      <span className="flex-1" />
      {dot === undefined ? null : <StatusSignal dot={dot} />}
    </div>
  );
}

/**
 * Sidebar thread list. Pinned conversations of every project leave their group
 * for one fixed Pinned section outside the scroll area, above the projects
 * heading, newest pin first. Remaining active conversations are grouped under
 * collapsible project headers (with No Project
 * last only when non-empty), while projects without any unarchived
 * conversation are hidden; within each group in-flight (`preparing`,
 * `working`, `waiting_approval`) and restart-interrupted conversations come
 * first by newest creation, then the remaining conversations without a
 * completion time by newest creation, then completed conversations by newest
 * completion, so opening or refreshing a conversation never reshuffles it.
 * Unstarted draft rows stay out of the list until the first message starts a
 * run. In-flight conversations, idle rows whose background task or Agent Team
 * Worker is still running, and the conversations a host restart interrupted
 * stay inside their own project group with that same order, so an in-flight run
 * never leaves the project the reader is watching while still sitting above
 * idle rows. Grouped cards omit the
 * redundant project label while cross-project Pinned cards retain full
 * three-row cards and Archived rows collapse to a two-line compact card: the
 * title line keeps the in-flight running mark beside a capped agent stack and
 * activity time, and the second line carries project and branch. Every card's
 * hover detail card shows its project, host, branch, separate Model and
 * Reasoning effort rows, per-agent models and archived time.
 *
 * When `hostGroups` is supplied the sidebar renders one host section per group
 * inside the same scroll area, each with its own header, Pinned block, project
 * groups and collapsible Archived list. Row selection, multi-selection,
 * context menus and drags stay scoped to their own host.
 */
export function ThreadListColumn({
  projects = [],
  threadsByProject,
  threads,
  hostGroups,
  selectedProjectId,
  selectedHostId,
  selectedThreadId,
  hostName,
  providers,
  workspacesById,
  activitiesByThread,
  turnsByThread,
  agentTeamWorkersByThread,
  onOpenAgentTeamRun,
  onSelectProject,
  onSelectThread,
  onCreateThread,
  onOpenProjectSettings,
  onDeleteProject,
  onRevealProject,
  showRevealInFinder = false,
  collapsedProjectIds,
  onToggleProjectCollapsed,
  projectsCollapsed = false,
  projectsHeading,
  groupedEmptyState,
  noProjectThreads,
  noProjectProject,
  archivedThreads,
  archivedCleanupHttp,
  storedArchivedThreads,
  doneThreadTimes,
  backgroundRunningThreadIds,
  draftThreadIds,
  onDismissMergeConflict,
  pluginThreadActionCommands,
  onPluginThreadAction,
  onPinThread,
  onUnpinThread,
  onArchiveThread,
  onUnarchiveThread,
  onRenameThread,
  onForkThread,
  onDeleteThread,
}: ThreadListColumnProps) {
  const { language, t } = useI18n();
  const errorHints = useContext(ThreadErrorHintsContext);
  const [nowMs, setNowMs] = useState(() => Date.now());
  useEffect(() => {
    const timer = setInterval(() => {
      setNowMs(Date.now());
    }, MINUTE_MS);
    return () => clearInterval(timer);
  }, []);
  const [archivedCollapsed, setArchivedCollapsed] = useState(true);
  const [archivedShown, setArchivedShown] = useState(ARCHIVED_INITIAL_COUNT);
  const [archivedShownByHost, setArchivedShownByHost] = useState<
    Record<string, number>
  >({});
  const [collapsedHostIds, setCollapsedHostIds] = useState<Set<string>>(
    new Set(),
  );
  const [expandedArchivedHosts, setExpandedArchivedHosts] = useState<
    Set<string>
  >(new Set());
  const [selection, setSelection] = useState<Set<string>>(new Set());
  const [anchorId, setAnchorId] = useState<string | null>(null);
  const [context, setContext] = useState<{
    x: number;
    y: number;
    threadIds: string[];
    hostId: string | null;
  } | null>(null);
  const [renameRequest, setRenameRequest] = useState<{
    threadId: string;
    hostId: string | null;
    nonce: number;
  } | null>(null);
  const [projectCopyError, setProjectCopyError] = useState<string | null>(null);
  const [cleanupTargets, setCleanupTargets] = useState<
    readonly Thread[] | null
  >(null);
  const [cleanupThread, setCleanupThread] = useState<Thread | null>(null);

  const groupedMode = hostGroups !== undefined;
  const canCleanupArchived = (view: ResolvedHostView): boolean =>
    archivedCleanupHttp !== undefined &&
    (view.hostId === null || view.hostId === selectedHostId);

  const legacyFlatThreads = useMemo(() => {
    const rows = threadsByProject
      ? Object.values(threadsByProject).flat()
      : (threads ?? []);
    const byId = new Map(rows.map((thread) => [thread.thread_id, thread]));
    for (const thread of noProjectThreads ?? []) {
      if (!byId.has(thread.thread_id)) {
        byId.set(thread.thread_id, thread);
      }
    }
    return [...byId.values()];
  }, [threadsByProject, threads, noProjectThreads]);

  const views = useMemo<ResolvedHostView[]>(() => {
    if (hostGroups !== undefined) {
      return hostGroups.map((group) =>
        resolveHostView(
          {
            hostId: group.hostId,
            hostName: group.displayName,
            kind: group.kind,
            kindLabel: group.kindLabel,
            status: group.status,
            statusLabel: group.statusLabel,
            projects: group.projects,
            grouped: groupThreadsByProject(group.threads),
            flatThreads: group.threads,
            noProjectProject: group.noProjectProject ?? null,
            workspacesById: group.workspacesById,
            activitiesByThread: group.activitiesByThread,
            turnsByThread: group.turnsByThread,
            agentTeamWorkersByThread: group.agentTeamWorkersByThread,
            doneThreadTimes: group.doneThreadTimes,
            backgroundRunningThreadIds: group.backgroundRunningThreadIds,
            draftThreadIds: group.draftThreadIds,
            archivedThreads: group.archivedThreads,
            storedArchivedThreads: undefined,
            selectedProjectId,
            selectedThreadId,
            hostSelected: group.hostId === selectedHostId,
            unavailableReason: group.unavailableReason ?? null,
            collapsedProjectIds,
          },
          t,
          archivedShownByHost[group.hostId] ?? ARCHIVED_INITIAL_COUNT,
        ),
      );
    }
    return [
      resolveHostView(
        {
          hostId: null,
          hostName,
          projects,
          grouped: threadsByProject ?? groupThreadsByProject(threads ?? []),
          flatThreads: legacyFlatThreads,
          noProjectProject: noProjectProject ?? null,
          workspacesById,
          activitiesByThread,
          turnsByThread,
          agentTeamWorkersByThread,
          doneThreadTimes,
          backgroundRunningThreadIds,
          draftThreadIds,
          archivedThreads,
          storedArchivedThreads,
          selectedProjectId,
          selectedThreadId,
          hostSelected: true,
          unavailableReason: null,
          collapsedProjectIds,
        },
        t,
        archivedShown,
      ),
    ];
  }, [
    archivedShown,
    archivedShownByHost,
    archivedThreads,
    backgroundRunningThreadIds,
    collapsedProjectIds,
    agentTeamWorkersByThread,
    doneThreadTimes,
    draftThreadIds,
    hostGroups,
    hostName,
    language,
    legacyFlatThreads,
    noProjectProject,
    projects,
    selectedHostId,
    selectedProjectId,
    selectedThreadId,
    storedArchivedThreads,
    t,
    threads,
    threadsByProject,
    activitiesByThread,
    turnsByThread,
    workspacesById,
  ]);

  const titlesById = useMemo(
    () =>
      new Map(
        views
          .flatMap((view) => view.allRows)
          .map((row) => [row.thread_id, threadDisplayTitle(row.title, t)]),
      ),
    [views, t, language],
  );

  const selectionKey = (view: ResolvedHostView, threadId: string): string =>
    view.hostId === null ? threadId : hostScopedKey(view.hostId, threadId);

  const copyProjectName = async (project: Project) => {
    try {
      await navigator.clipboard.writeText(project.name);
      setProjectCopyError(null);
    } catch {
      setProjectCopyError(
        t("Could not copy the project name to the clipboard."),
      );
    }
  };

  const renderThreadRow = (
    view: ResolvedHostView,
    thread: Thread,
    project: Project,
    groupRows: Thread[],
    options?: { hideProjectBadge?: boolean; compact?: boolean },
  ) => {
    const workspace = view.workspacesById?.[thread.workspace_id];
    const branchName =
      workspace?.branch_name?.trim() || project.default_branch?.trim() || null;
    const sourceBranchName = workspace?.base_branch?.trim() || null;
    const modelLabel = formatThreadModelName(
      thread.provider,
      thread.model,
      providers,
      t,
    );
    const reasoningEffortLabel = formatThreadReasoningEffort(
      thread.provider,
      thread.model,
      thread.reasoning_effort,
      providers,
      t,
    );
    const handedOffFromProvider = extractHandoffFromProvider(
      view.activitiesByThread?.[thread.thread_id],
    );
    const handedOffFromLabel = handedOffFromProvider
      ? providerDisplayName(handedOffFromProvider, providers)
      : null;
    const forkSourceTitle = thread.forked_from_thread_id
      ? (titlesById.get(thread.forked_from_thread_id) ?? null)
      : null;
    const threadTurns = view.turnsByThread?.[thread.thread_id] ?? [];
    const providerOrder: string[] = [];
    const addProvider = (providerId: string | null | undefined) => {
      const trimmed = providerId?.trim();
      if (trimmed && !providerOrder.includes(trimmed)) {
        providerOrder.push(trimmed);
      }
    };
    for (const turn of threadTurns) {
      addProvider(turn.provider);
    }
    addProvider(handedOffFromProvider);
    const otherProviders = providerOrder.filter(
      (providerId) => providerId !== thread.provider,
    );
    const involvedAgents = [...otherProviders, thread.provider].map(
      (providerId) => {
        const current = providerId === thread.provider;
        const latestTurn = [...threadTurns]
          .reverse()
          .find((turn) => turn.provider === providerId);
        const displayName = providerDisplayName(providerId, providers);
        const providerModelLabel = current
          ? modelLabel
          : latestTurn?.model?.trim()
            ? formatThreadModelName(providerId, latestTurn.model, providers, t)
            : displayName;
        return {
          providerId,
          modelLabel: providerModelLabel || displayName,
          displayName,
          current,
        };
      },
    );
    const selected =
      view.hostId === null
        ? thread.thread_id === view.selectedThreadId
        : view.hostSelected && thread.thread_id === view.selectedThreadId;

    return (
      <ThreadRow
        key={thread.thread_id}
        thread={thread}
        projectId={project.project_id}
        projectName={project.name}
        projectPath={project.root_path}
        hostName={view.hostName}
        branchName={branchName}
        sourceBranchName={sourceBranchName}
        modelLabel={modelLabel}
        reasoningEffortLabel={reasoningEffortLabel}
        hideProjectBadge={options?.hideProjectBadge ?? false}
        compact={options?.compact ?? false}
        handedOffFromProvider={handedOffFromProvider}
        handedOffFromLabel={handedOffFromLabel}
        involvedAgents={involvedAgents}
        agentTeamWorkers={
          view.agentTeamWorkersByThread?.[thread.thread_id] ?? []
        }
        onOpenAgentTeamRun={(rowThreadId, runId, title) => {
          if (!onOpenAgentTeamRun) {
            return;
          }
          if (view.hostId === null) {
            onOpenAgentTeamRun(rowThreadId, runId, title);
          } else {
            onOpenAgentTeamRun(rowThreadId, runId, title, view.hostId);
          }
        }}
        forkSourceTitle={forkSourceTitle}
        previewDisabled={context !== null}
        selected={selected}
        multiSelected={selection.has(selectionKey(view, thread.thread_id))}
        nowMs={nowMs}
        statusDot={statusDot(thread)}
        errorHint={errorHints[thread.thread_id] ?? null}
        done={view.doneThreadTimes?.[thread.thread_id] !== undefined}
        backgroundRunning={
          view.backgroundRunningThreadIds?.has(thread.thread_id) ?? false
        }
        hasDraft={view.draftThreadIds?.has(thread.thread_id) ?? false}
        mergeConflict={workspace?.merge_conflict ?? null}
        renameRequest={
          renameRequest?.threadId === thread.thread_id &&
          renameRequest.hostId === view.hostId
            ? renameRequest.nonce
            : undefined
        }
        onSelect={(threadId, projectId) => {
          if (selection.size > 0) {
            setSelection(new Set());
          }
          invokeHost2(view.hostId, onSelectThread, threadId, projectId);
        }}
        onRowClick={(row, event) =>
          handleSelection(view, row, event, groupRows)
        }
        onContextMenu={(row, event) =>
          openContextMenu(view, row, event, view.allOrderedRows)
        }
        onDragStart={(row, event) =>
          startDrag(view, row, event, view.allOrderedRows)
        }
        onPin={(threadId) => invokeHost1(view.hostId, onPinThread, threadId)}
        onUnpin={(threadId) =>
          invokeHost1(view.hostId, onUnpinThread, threadId)
        }
        onArchive={(threadId) =>
          invokeHost1(view.hostId, onArchiveThread, threadId)
        }
        onUnarchive={(threadId) =>
          invokeHost1(view.hostId, onUnarchiveThread, threadId)
        }
        onCleanupArchived={
          canCleanupArchived(view) ? () => setCleanupThread(thread) : undefined
        }
        onRename={(threadId, title) =>
          invokeHost2(view.hostId, onRenameThread, threadId, title)
        }
        onFork={(threadId) => invokeHost1(view.hostId, onForkThread, threadId)}
        onDismissMergeConflict={(threadId) =>
          invokeHost1(view.hostId, onDismissMergeConflict, threadId)
        }
        onDelete={(threadId) =>
          invokeHost1(view.hostId, onDeleteThread, threadId)
        }
        pluginCommands={pluginThreadActionCommands}
        onPluginCommand={
          onPluginThreadAction
            ? (pluginKey, commandId) =>
                onPluginThreadAction(
                  pluginKey,
                  commandId,
                  project.project_id,
                  thread.thread_id,
                )
            : undefined
        }
      />
    );
  };

  function handleSelection(
    view: ResolvedHostView,
    thread: Thread,
    event: { metaKey: boolean; ctrlKey: boolean; shiftKey: boolean },
    rows: Thread[],
  ): void {
    const id = selectionKey(view, thread.thread_id);
    if (event.shiftKey && anchorId !== null) {
      const ids = rows.map((row) => selectionKey(view, row.thread_id));
      const from = ids.indexOf(anchorId);
      const to = ids.indexOf(id);
      if (from !== -1 && to !== -1) {
        const [start, end] = from <= to ? [from, to] : [to, from];
        const next = new Set(selection);
        for (const selectedId of ids.slice(start, end + 1)) {
          next.add(selectedId);
        }
        setSelection(next);
        return;
      }
      // Cross-group Shift collapses to a single-row selection in the target group.
      setAnchorId(id);
      setSelection(new Set([id]));
      return;
    }
    setAnchorId(id);
    if (event.metaKey || event.ctrlKey) {
      setSelection((current) => {
        const next = new Set(current);
        if (next.has(id)) {
          next.delete(id);
        } else {
          next.add(id);
        }
        return next;
      });
    }
  }

  function openContextMenu(
    view: ResolvedHostView,
    thread: Thread,
    event: MouseEvent,
    rows: Thread[],
  ): void {
    event.preventDefault();
    const id = selectionKey(view, thread.thread_id);
    const insideSelection = selection.has(id);
    const ids =
      insideSelection && selection.size > 1
        ? rows
            .map((row) => row.thread_id)
            .filter((selectedId) =>
              selection.has(selectionKey(view, selectedId)),
            )
        : [thread.thread_id];
    if (!insideSelection || selection.size <= 1) {
      setSelection(new Set([id]));
      setAnchorId(id);
    }
    setContext({
      x: event.clientX,
      y: event.clientY,
      threadIds: ids,
      hostId: view.hostId,
    });
  }

  function startDrag(
    view: ResolvedHostView,
    thread: Thread,
    event: DragEvent,
    rows: Thread[],
  ): void {
    const id = selectionKey(view, thread.thread_id);
    const ids =
      selection.has(id) && selection.size > 1
        ? rows
            .map((row) => row.thread_id)
            .filter((selectedId) =>
              selection.has(selectionKey(view, selectedId)),
            )
        : [thread.thread_id];
    setThreadDragData(event.dataTransfer, ids, view.hostId ?? undefined);
  }

  // Deduplicating the visible and archived projections means a right-clicked
  // archived row resolves to its own committed thread even when the visible
  // list excludes archived rows. In grouped mode only the context host's rows
  // resolve, so batch actions never mix hosts.
  const contextView = context
    ? views.find((view) => view.hostId === context.hostId)
    : undefined;
  const contextThreads =
    context && contextView
      ? contextView.allRows.filter((thread) =>
          context.threadIds.includes(thread.thread_id),
        )
      : [];

  // Archived is the only drop target. A grouped drag belongs to its source
  // host, so a drop from another host is inert; a legacy single-host payload
  // has no hostId and keeps working for callers on the old path.
  const dragMatchesHost = (
    hostId: string | null,
    payload: ThreadDragPayload,
  ): boolean => {
    if (hostId === null) {
      return payload.hostId === undefined;
    }
    return payload.hostId === hostId;
  };
  const archiveDragOverHandlerFor =
    (hostId: string | null) => (event: DragEvent) => {
      if (!hasThreadDrag(event.dataTransfer)) {
        return;
      }
      if (!dragMatchesHost(hostId, readThreadDragPayload(event.dataTransfer))) {
        return;
      }
      event.preventDefault();
    };
  const archiveDropHandlerFor =
    (hostId: string | null) => (event: DragEvent) => {
      if (!hasThreadDrag(event.dataTransfer)) {
        return;
      }
      const payload = readThreadDragPayload(event.dataTransfer);
      if (!dragMatchesHost(hostId, payload)) {
        return;
      }
      event.preventDefault();
      for (const id of payload.threadIds) {
        invokeHost1(hostId, onArchiveThread, id);
      }
    };

  const renderPinnedSection = (view: ResolvedHostView) => {
    if (view.projectGroups.pinned.length === 0) {
      return null;
    }
    const pinned = view.projectGroups.pinned;
    return (
      <section
        aria-label={t("Pinned")}
        data-inbox-section="pinned"
        className="flex shrink-0 flex-col gap-1.5"
      >
        <SectionHeader
          title={t("Pinned")}
          count={pinned.length}
          dot={highestPriorityDot(pinned)}
        />
        <div className="flex max-h-[45vh] flex-col gap-1.5 overflow-y-auto overscroll-y-none pr-0.5">
          {pinned.map((thread) =>
            renderThreadRow(
              view,
              thread,
              projectForId(view, thread.project_id),
              pinned,
            ),
          )}
        </div>
      </section>
    );
  };

  const renderProjectList = (view: ResolvedHostView) => (
    <div
      id={view.hostId === null ? "sidebar-threads-list" : undefined}
      className="flex flex-col gap-1"
    >
      {view.projectGroups.groups.length === 0 ? (
        <p className="px-2.5 py-1 text-xs text-muted-foreground">
          {view.displayProjects.length === 0
            ? t("No projects yet.")
            : t("No conversations yet.")}
        </p>
      ) : (
        <ul className="flex flex-col gap-2">
          {view.projectGroups.groups.map((group) => {
            const project = projectForId(view, group.projectId, group.name);
            const collapseKey =
              view.hostId === null
                ? group.projectId
                : hostScopedKey(view.hostId, group.projectId);
            const collapsed = Boolean(view.collapsedProjectIds?.[collapseKey]);
            const disambiguator = view.projectPathHints[group.projectId];
            const isScratch = group.projectId === NO_PROJECT_ID;
            const showProjectMenu =
              !isScratch &&
              Boolean(
                onOpenProjectSettings || onDeleteProject || onRevealProject,
              );
            const hasHeaderActions = Boolean(onCreateThread) || showProjectMenu;
            const controlsId = `project-threads-${collapseKey}`;
            const countId = `project-count-${collapseKey}`;
            const projectSelected =
              group.projectId === view.selectedProjectId &&
              (view.hostId === null || view.hostSelected) &&
              !collapsed;

            return (
              <li key={group.projectId} className="flex flex-col">
                <div className="group/project relative">
                  <button
                    type="button"
                    data-folder-header
                    data-project-id={group.projectId}
                    data-status-dot={group.statusDot}
                    aria-label={group.name}
                    aria-expanded={!collapsed}
                    aria-controls={controlsId}
                    aria-describedby={countId}
                    title={project.root_path || undefined}
                    onClick={() => {
                      if (collapsed) {
                        invokeHost1(
                          view.hostId,
                          onSelectProject,
                          group.projectId,
                        );
                        invokeHost2(
                          view.hostId,
                          onToggleProjectCollapsed,
                          group.projectId,
                          false,
                        );
                      } else {
                        invokeHost2(
                          view.hostId,
                          onToggleProjectCollapsed,
                          group.projectId,
                          true,
                        );
                      }
                    }}
                    className={cn(
                      "flex h-[33px] w-full items-center gap-1.5 rounded-lg px-2 text-left transition-colors",
                      "hover:bg-foreground/[0.045]",
                      "focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus",
                      projectSelected
                        ? "text-foreground"
                        : "text-foreground/90",
                    )}
                  >
                    <span
                      aria-hidden="true"
                      className={cn(
                        "inline-flex size-4 shrink-0 items-center justify-center",
                        isScratch ? "text-muted-foreground" : "text-warning",
                      )}
                    >
                      {isScratch ? (
                        <ScratchProjectIcon
                          data-project-badge={group.projectId}
                          className="size-4"
                        />
                      ) : (
                        <Folder
                          data-project-badge={group.projectId}
                          strokeWidth={1.7}
                          className="size-4"
                        />
                      )}
                    </span>
                    <span className="min-w-0 flex-1 truncate text-[13px] font-semibold leading-none">
                      {group.name}
                    </span>
                    <span id={countId} className="sr-only">
                      {t("{count} conversations", {
                        count: group.threads.length,
                      })}
                    </span>
                    {disambiguator ? (
                      <span
                        data-project-disambiguator={group.projectId}
                        className="min-w-0 shrink truncate text-[11px] leading-none text-muted-foreground/75"
                      >
                        · {disambiguator}
                      </span>
                    ) : null}
                    <span
                      className={cn(
                        "flex shrink-0 items-center gap-1.5 transition-opacity",
                        hasHeaderActions
                          ? "group-hover/project:opacity-0 group-focus-within/project:opacity-0"
                          : null,
                      )}
                    >
                      {group.statusDot === "accent" ? null : (
                        <StatusSignal dot={group.statusDot} />
                      )}
                      <ChevronRight
                        aria-hidden="true"
                        className={cn(
                          "size-3 text-muted-foreground/60 transition-transform",
                          collapsed ? "" : "rotate-90",
                        )}
                      />
                    </span>
                  </button>
                  {hasHeaderActions ? (
                    <div className="pointer-events-none absolute top-1/2 right-1 flex -translate-y-1/2 items-center gap-0.5 rounded-md border border-border bg-surface-raised/95 px-0.5 opacity-0 transition-opacity group-hover/project:pointer-events-auto group-hover/project:opacity-100 group-focus-within/project:pointer-events-auto group-focus-within/project:opacity-100">
                      {onCreateThread ? (
                        <button
                          type="button"
                          aria-label={t("New thread in {project}", {
                            project: group.name,
                          })}
                          title={t("New thread in {project}", {
                            project: group.name,
                          })}
                          onClick={(event) => {
                            event.stopPropagation();
                            invokeHost1(
                              view.hostId,
                              onCreateThread,
                              group.projectId,
                            );
                          }}
                          className={cn(
                            "inline-flex size-5 items-center justify-center rounded-sm text-muted-foreground transition-colors",
                            "hover:bg-surface-muted hover:text-foreground",
                            "focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus",
                          )}
                        >
                          <SquarePen aria-hidden="true" className="size-3.5" />
                        </button>
                      ) : null}
                      {showProjectMenu ? (
                        <ProjectActionsMenu
                          showRevealInFinder={showRevealInFinder}
                          onCopyName={() => void copyProjectName(project)}
                          onOpenSettings={() =>
                            invokeHost1(
                              view.hostId,
                              onOpenProjectSettings,
                              project.project_id,
                            )
                          }
                          onRevealInFinder={() =>
                            invokeHost1(view.hostId, onRevealProject, project)
                          }
                          onDelete={() => {
                            void invokeHost1(
                              view.hostId,
                              onDeleteProject,
                              project.project_id,
                            );
                          }}
                        />
                      ) : null}
                    </div>
                  ) : null}
                </div>
                {collapsed ? null : (
                  <div id={controlsId} className="mt-0.5 flex flex-col gap-0.5">
                    {group.threads.length === 0 ? (
                      <p className="px-2.5 py-1 text-xs text-muted-foreground">
                        {t("No conversations yet.")}
                      </p>
                    ) : (
                      group.threads.map((thread) =>
                        renderThreadRow(view, thread, project, group.threads, {
                          hideProjectBadge: true,
                        }),
                      )
                    )}
                  </div>
                )}
              </li>
            );
          })}
        </ul>
      )}
      {view.hostId === null && projectCopyError ? (
        <p role="alert" className="px-2 text-[11px] text-danger">
          {projectCopyError}
        </p>
      ) : null}
    </div>
  );

  const renderArchivedSection = (
    view: ResolvedHostView,
    expanded: boolean,
    onToggle: () => void,
    showMore: (() => void) | null,
    expandBelow = false,
  ) => {
    const body = expanded ? (
      <div className="flex max-h-[45vh] flex-col gap-1 overflow-y-auto overscroll-y-none pr-0.5 pb-1">
        {view.archivedList.length === 0 ? (
          <p className="px-2.5 py-1 text-xs text-muted-foreground">
            {t("No archived threads.")}
          </p>
        ) : (
          <>
            {view.visibleArchived.map((thread) =>
              renderThreadRow(
                view,
                thread,
                projectForId(view, thread.project_id),
                view.visibleArchived,
                { compact: true },
              ),
            )}
            {showMore ? (
              <Button size="sm" variant="ghost" onClick={showMore}>
                {t("Show more")}
              </Button>
            ) : null}
          </>
        )}
      </div>
    ) : null;
    const header = (
      <div className="flex w-full items-center gap-1">
        <button
          type="button"
          aria-expanded={expanded}
          data-host-archived={view.hostId ?? undefined}
          onClick={onToggle}
          className={cn(
            "flex min-w-0 flex-1 items-center gap-1.5 rounded-md px-2.5 py-1.5 text-left text-[13px] font-semibold transition-colors",
            "focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus",
            "text-muted-foreground hover:text-foreground",
          )}
        >
          <span className="min-w-0 truncate">{t("Archived")}</span>
          <span
            aria-hidden="true"
            className="rounded-full bg-foreground/5 px-1.5 py-0.5 text-[10px] font-semibold leading-none tabular-nums text-muted-foreground/80"
          >
            {view.archivedList.length}
          </span>
          <span className="flex-1" />
          {expanded ? (
            <ChevronDown
              aria-hidden="true"
              className="size-3 shrink-0 text-muted-foreground/80"
            />
          ) : (
            <ChevronRight
              aria-hidden="true"
              className="size-3 shrink-0 text-muted-foreground/80"
            />
          )}
        </button>
        {canCleanupArchived(view) ? (
          <button
            type="button"
            aria-label={t("Clean up archived sessions")}
            title={t("Clean up archived sessions")}
            onClick={(event) => {
              event.stopPropagation();
              setCleanupTargets(view.archivedList);
            }}
            className={cn(
              "inline-flex size-5 shrink-0 items-center justify-center rounded-sm text-muted-foreground transition-colors",
              "hover:bg-surface-muted hover:text-foreground",
              "focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus",
            )}
          >
            <Trash2 aria-hidden="true" className="size-3.5" />
          </button>
        ) : null}
      </div>
    );
    return (
      <section
        aria-label={t("Archived")}
        data-inbox-section="archived"
        onDragOver={archiveDragOverHandlerFor(view.hostId)}
        onDrop={archiveDropHandlerFor(view.hostId)}
        className="mt-1 flex shrink-0 flex-col gap-1"
      >
        {expandBelow ? (
          <>
            {header}
            {body}
          </>
        ) : (
          <>
            {body}
            {header}
          </>
        )}
      </section>
    );
  };

  const contextMenu = (
    <ThreadContextMenu
      open={context !== null}
      x={context?.x ?? 0}
      y={context?.y ?? 0}
      threads={contextThreads}
      conflictThreadIds={contextView?.conflictedThreadIds}
      onDismissMergeConflict={
        onDismissMergeConflict
          ? (threadId) =>
              invokeHost1(
                context?.hostId ?? null,
                onDismissMergeConflict,
                threadId,
              )
          : undefined
      }
      onClose={() => setContext(null)}
      onRename={(threadId) =>
        setRenameRequest((current) => ({
          threadId,
          hostId: context?.hostId ?? null,
          nonce: (current?.nonce ?? 0) + 1,
        }))
      }
      onPin={(ids) => {
        for (const id of ids) {
          invokeHost1(context?.hostId ?? null, onPinThread, id);
        }
      }}
      onUnpin={(ids) => {
        for (const id of ids) {
          invokeHost1(context?.hostId ?? null, onUnpinThread, id);
        }
      }}
      onArchive={(ids) => {
        for (const id of ids) {
          invokeHost1(context?.hostId ?? null, onArchiveThread, id);
        }
      }}
      onUnarchive={(ids) => {
        for (const id of ids) {
          invokeHost1(context?.hostId ?? null, onUnarchiveThread, id);
        }
      }}
    />
  );

  const cleanupDialogs = archivedCleanupHttp ? (
    <>
      <ArchivedCleanupDialog
        open={cleanupTargets !== null}
        onOpenChange={(open) => {
          if (!open) {
            setCleanupTargets(null);
          }
        }}
        http={archivedCleanupHttp}
        archivedThreads={cleanupTargets ?? []}
      />
      <ArchivedThreadCleanupDialog
        open={cleanupThread !== null}
        onOpenChange={(open) => {
          if (!open) {
            setCleanupThread(null);
          }
        }}
        http={archivedCleanupHttp}
        thread={cleanupThread}
      />
    </>
  ) : null;

  if (groupedMode) {
    const showHostHeaders = true;
    return (
      <section
        aria-label={t("Threads")}
        className="flex min-h-0 w-full flex-1 flex-col gap-1.5"
      >
        {projectsCollapsed ? null : projectsHeading}
        <div
          data-testid="thread-list-scroll"
          data-scroll="true"
          className={LIST_SCROLL_CLASS}
        >
          {views.length === 0
            ? (groupedEmptyState ?? (
                <p className="px-2.5 py-2 text-xs text-muted-foreground">
                  {t("No matches.")}
                </p>
              ))
            : null}
          {views.map((view) => {
            const hostId = view.hostId ?? "";
            const hostCollapsed =
              showHostHeaders && collapsedHostIds.has(hostId);
            const archivedExpanded = expandedArchivedHosts.has(hostId);
            const unavailable = view.unavailableReason ?? null;
            const archivedShownCount =
              archivedShownByHost[hostId] ?? ARCHIVED_INITIAL_COUNT;
            const toggleHost = () =>
              setCollapsedHostIds((current) => {
                const next = new Set(current);
                if (next.has(hostId)) {
                  next.delete(hostId);
                } else {
                  next.add(hostId);
                }
                return next;
              });
            const toggleArchived = () =>
              setExpandedArchivedHosts((current) => {
                const next = new Set(current);
                if (next.has(hostId)) {
                  next.delete(hostId);
                } else {
                  next.add(hostId);
                }
                return next;
              });
            return (
              <section
                key={hostId}
                data-host-group=""
                data-host-id={hostId}
                className="flex flex-col gap-1"
              >
                {showHostHeaders ? (
                  <button
                    type="button"
                    data-host-header=""
                    data-host-id={hostId}
                    data-host-status={view.status}
                    aria-expanded={!hostCollapsed}
                    onClick={toggleHost}
                    className={cn(
                      "flex w-full items-center gap-1.5 rounded-lg px-2 py-1.5 text-left transition-colors",
                      "hover:bg-foreground/[0.045]",
                      "focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus",
                      "text-foreground/90",
                    )}
                  >
                    {hostCollapsed ? (
                      <ChevronRight
                        aria-hidden="true"
                        className="size-3 shrink-0 text-muted-foreground/80"
                      />
                    ) : (
                      <ChevronDown
                        aria-hidden="true"
                        className="size-3 shrink-0 text-muted-foreground/80"
                      />
                    )}
                    <span
                      aria-hidden="true"
                      className="inline-flex size-4 shrink-0 items-center justify-center text-muted-foreground"
                    >
                      {view.resolvedKind === "remote" ? (
                        <Server className="size-3.5" />
                      ) : (
                        <Laptop className="size-3.5" />
                      )}
                    </span>
                    <span className="flex min-w-0 flex-1 items-center gap-1.5">
                      <span className="min-w-0 truncate text-[13px] font-semibold leading-none">
                        {view.hostName}
                      </span>
                      <span
                        data-host-status-dot=""
                        role="img"
                        aria-label={view.statusLabel}
                        title={view.statusLabel}
                        className={cn(
                          "size-1.5 shrink-0 rounded-full",
                          hostStatusDotClass(view.status),
                        )}
                      />
                    </span>
                  </button>
                ) : null}
                {hostCollapsed ? null : unavailable ? (
                  <p
                    data-host-unavailable={hostId}
                    className="px-2.5 py-1 text-xs text-danger"
                  >
                    {unavailable}
                  </p>
                ) : (
                  <>
                    {renderPinnedSection(view)}
                    {renderProjectList(view)}
                    {renderArchivedSection(
                      view,
                      archivedExpanded,
                      toggleArchived,
                      archivedShownCount < view.archivedList.length
                        ? () =>
                            setArchivedShownByHost((current) => ({
                              ...current,
                              [hostId]: nextArchivedCount(
                                current[hostId] ?? ARCHIVED_INITIAL_COUNT,
                              ),
                            }))
                        : null,
                      true,
                    )}
                  </>
                )}
              </section>
            );
          })}
          {projectCopyError ? (
            <p role="alert" className="px-2 text-[11px] text-danger">
              {projectCopyError}
            </p>
          ) : null}
        </div>
        {contextMenu}
        {cleanupDialogs}
      </section>
    );
  }

  const legacyView = views[0];
  if (!legacyView) {
    return null;
  }
  return (
    <section
      aria-label={t("Threads")}
      className="flex min-h-0 w-full flex-1 flex-col gap-1.5"
    >
      {renderPinnedSection(legacyView)}
      {projectsCollapsed ? null : projectsHeading}
      <div
        data-testid="thread-list-scroll"
        data-scroll="true"
        className={LIST_SCROLL_CLASS}
      >
        {projectsCollapsed ? null : renderProjectList(legacyView)}
      </div>
      {renderArchivedSection(
        legacyView,
        !archivedCollapsed,
        () => setArchivedCollapsed((collapsed) => !collapsed),
        archivedShown < legacyView.archivedList.length
          ? () => setArchivedShown((shown) => nextArchivedCount(shown))
          : null,
      )}
      {contextMenu}
      {cleanupDialogs}
    </section>
  );
}
