import { NO_PROJECT_ID } from "@braid/client-runtime";
import type {
  Activity,
  Project,
  ProviderSummary,
  Thread,
  Turn,
  Workspace,
} from "@braid/protocol-ts";
import { ChevronDown, ChevronRight, Folder, SquarePen } from "lucide-react";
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
import { RunningActivity } from "@/components/agentic/running-activity";
import { Button } from "@/components/ui/button";
import { useI18n } from "@/lib/i18n";
import { cn } from "@/lib/utils";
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
  readThreadDragIds,
  setThreadDragData,
} from "./thread-drag";
import {
  ARCHIVED_INITIAL_COUNT,
  buildProjectGroups,
  disambiguateProjectPaths,
  groupThreadsByProject,
  highestPriorityDot,
  newestFirst,
  nextArchivedCount,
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

/** How a new thread selects its checkout. */
export type NewThreadWorkspaceMode = "auto" | "worktree" | "main";

export type ThreadListColumnProps = {
  /** Projects in display order; supply badge labels, paths and default branches. */
  projects?: Project[];
  /** Threads of every project, keyed by project id. */
  threadsByProject?: Record<string, Thread[]>;
  /** Optional flat thread list, grouped by project when no map is supplied. */
  threads?: Thread[];
  selectedProjectId: string | null;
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
  onSelectProject?: (projectId: string) => void;
  onSelectThread?: (threadId: string, projectId: string) => void;
  onNewThread?: (mode: NewThreadWorkspaceMode) => void;
  /** Opens a thread in the named project instead of the selected one. */
  onCreateThread?: (projectId: string) => void;
  /** Opens the settings dialog focused on the named project. */
  onOpenProjectSettings?: (projectId: string) => void;
  /** Deletes the named project; a rejection keeps the row in place. */
  onDeleteProject?: (projectId: string) => Promise<void> | void;
  /** Reveals the named project's checkout in the file manager. */
  onRevealProject?: (project: Project) => void;
  /** Whether the active host can reveal a project in the file manager. */
  showRevealInFinder?: boolean;
  /** Collapsed project ids keyed by project id. */
  collapsedProjectIds?: Record<string, boolean>;
  /** Persists one project's collapsed state. */
  onToggleProjectCollapsed?: (projectId: string, collapsed: boolean) => void;
  /** Hides the section heading when a parent header already names the list. */
  hideHeading?: boolean;
  /** Hides the active thread list while keeping Archived and search. */
  projectsCollapsed?: boolean;
  /** Heading row placed between the Pinned block and the project list. */
  projectsHeading?: ReactNode;
  /** Threads of the hidden "No Project" space. */
  noProjectThreads?: Thread[];
  /** The hidden scratch project, supplying copy values for its rows. */
  noProjectProject?: Project | null;
  /** Archived threads across every project and the hidden scratch space. */
  archivedThreads?: Thread[];
  /** Locally committed archived rows when the host has no archive route. */
  storedArchivedThreads?: Thread[];
  /** Thread ids whose last run finished and whose card has not been opened. */
  doneThreadIds?: ReadonlySet<string>;
  /** Thread ids whose turn ended but still have a running background task. */
  backgroundRunningThreadIds?: ReadonlySet<string>;
  /** Thread ids carrying browser-local unsent composer text. */
  draftThreadIds?: ReadonlySet<string>;
  /** Clears a recorded workspace merge conflict from its thread's card. */
  onDismissMergeConflict?: (threadId: string) => void;
  onPinThread?: (threadId: string) => void;
  onUnpinThread?: (threadId: string) => void;
  onArchiveThread?: (threadId: string) => void;
  onUnarchiveThread?: (threadId: string) => void;
  onRenameThread?: (threadId: string, title: string) => void;
  onForkThread?: (threadId: string) => void;
  onDeleteThread?: (threadId: string) => void;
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

function dotClass(dot: StatusDot): string {
  return dot === "none"
    ? ""
    : dot === "danger"
      ? "bg-danger"
      : dot === "warning"
        ? "bg-warning"
        : "bg-accent";
}

/** A section or project header's status mark; the accent value animates. */
function StatusSignal({ dot }: { dot: StatusDot }) {
  if (dot === "none") {
    return null;
  }
  if (dot === "accent") {
    return <RunningActivity />;
  }
  return (
    <span
      aria-hidden="true"
      data-status-signal={dot}
      className={cn("size-1.5 shrink-0 rounded-full", dotClass(dot))}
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
 * last only when non-empty) and ordered newest-first within each group.
 * In-flight conversations and the conversations a host restart interrupted
 * leave their project for one Working section below the groups, newest first
 * when a row enters and keeping that arrangement while it stays, so opening a
 * detail subscription cannot reshuffle the rows the reader is watching. Work
 * interrupted by a restart stays in the list the reader was watching.
 * Grouped cards omit the redundant project label while cross-project Pinned and
 * Working cards retain full three-row cards and Archived rows collapse to one
 * compact title row that still carries the in-flight running mark beside the
 * agent marks; every card's hover detail card shows its project, host, branch
 * and separate Model and Reasoning effort rows.
 */
export function ThreadListColumn({
  projects = [],
  threadsByProject,
  threads,
  selectedProjectId,
  selectedThreadId,
  hostName,
  providers,
  workspacesById,
  activitiesByThread,
  turnsByThread,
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
  noProjectThreads,
  noProjectProject,
  archivedThreads,
  storedArchivedThreads,
  doneThreadIds,
  backgroundRunningThreadIds,
  draftThreadIds,
  onDismissMergeConflict,
  onPinThread,
  onUnpinThread,
  onArchiveThread,
  onUnarchiveThread,
  onRenameThread,
  onForkThread,
  onDeleteThread,
}: ThreadListColumnProps) {
  const { language, t } = useI18n();
  const grouped = threadsByProject ?? groupThreadsByProject(threads ?? []);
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
  const [selection, setSelection] = useState<Set<string>>(new Set());
  const [anchorId, setAnchorId] = useState<string | null>(null);
  const [context, setContext] = useState<{
    x: number;
    y: number;
    threadIds: string[];
  } | null>(null);
  const [renameRequest, setRenameRequest] = useState<{
    threadId: string;
    nonce: number;
  } | null>(null);
  const [projectCopyError, setProjectCopyError] = useState<string | null>(null);

  // A host may report threads before any project row lands; the synthetic row
  // keeps those threads reachable instead of hiding them.
  const displayProjects: Project[] = useMemo(() => {
    if (projects.length > 0) {
      return projects;
    }
    return Object.keys(grouped)
      .filter(
        (projectId) =>
          projectId !== NO_PROJECT_ID && (grouped[projectId]?.length ?? 0) > 0,
      )
      .map((projectId) => syntheticProject(projectId, projectId));
  }, [projects, grouped]);

  const noProjectPlaceholder: Project = useMemo(
    () => noProjectProject ?? syntheticProject(NO_PROJECT_ID, t("No Project")),
    [noProjectProject, t, language],
  );

  const projectById = useMemo(
    () =>
      new Map(displayProjects.map((project) => [project.project_id, project])),
    [displayProjects],
  );

  const projectPathHints = useMemo(
    () => disambiguateProjectPaths(displayProjects),
    [displayProjects],
  );

  const projectForId = (projectId: string, fallbackName?: string): Project =>
    projectById.get(projectId) ??
    projects.find((project) => project.project_id === projectId) ??
    (projectId === NO_PROJECT_ID
      ? noProjectPlaceholder
      : syntheticProject(projectId, fallbackName ?? projectId));

  const projectForThread = (thread: Thread): Project =>
    projectForId(thread.project_id);

  const flatThreads = useMemo(() => {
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

  const conflictedThreadIds = useMemo(() => {
    const ids = new Set<string>();
    for (const thread of flatThreads) {
      if (workspacesById?.[thread.workspace_id]?.merge_conflict) {
        ids.add(thread.thread_id);
      }
    }
    return ids;
  }, [flatThreads, workspacesById]);

  const projectGroups = useMemo(
    () => buildProjectGroups(displayProjects, flatThreads, t),
    [displayProjects, flatThreads, t, language],
  );

  const workingThreads = projectGroups.working;

  const allActiveThreads = useMemo(
    () => [
      ...projectGroups.pinned,
      ...projectGroups.groups.flatMap((group) => group.threads),
      ...workingThreads,
    ],
    [projectGroups.pinned, projectGroups.groups, workingThreads],
  );

  // The archive route is the live host-wide projection; without it the locally
  // committed rows (and finally the grouped classification) stay usable.
  const archivedList = newestFirst(
    archivedThreads ?? storedArchivedThreads ?? projectGroups.archived,
  );
  const visibleArchived = archivedList.slice(0, archivedShown);

  const allOrderedRows = useMemo(() => {
    const byId = new Map<string, Thread>();
    for (const thread of [...allActiveThreads, ...visibleArchived]) {
      if (!byId.has(thread.thread_id)) {
        byId.set(thread.thread_id, thread);
      }
    }
    return [...byId.values()];
  }, [allActiveThreads, visibleArchived]);

  const allRows = useMemo(() => {
    const byId = new Map<string, Thread>();
    for (const thread of [...flatThreads, ...archivedList]) {
      if (!byId.has(thread.thread_id)) {
        byId.set(thread.thread_id, thread);
      }
    }
    return [...byId.values()];
  }, [flatThreads, archivedList]);

  const titlesById = useMemo(
    () =>
      new Map(
        allRows.map((row) => [row.thread_id, threadDisplayTitle(row.title, t)]),
      ),
    [allRows, t, language],
  );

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
    thread: Thread,
    project: Project,
    groupRows: Thread[],
    options?: { hideProjectBadge?: boolean; compact?: boolean },
  ) => {
    const workspace = workspacesById?.[thread.workspace_id];
    const branchName =
      workspace?.branch_name?.trim() || project.default_branch?.trim() || null;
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
      activitiesByThread?.[thread.thread_id],
    );
    const handedOffFromLabel = handedOffFromProvider
      ? providerDisplayName(handedOffFromProvider, providers)
      : null;
    const forkSourceTitle = thread.forked_from_thread_id
      ? (titlesById.get(thread.forked_from_thread_id) ?? null)
      : null;
    const threadTurns = turnsByThread?.[thread.thread_id] ?? [];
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

    return (
      <ThreadRow
        key={thread.thread_id}
        thread={thread}
        projectId={project.project_id}
        projectName={project.name}
        projectPath={project.root_path}
        hostName={hostName}
        branchName={branchName}
        modelLabel={modelLabel}
        reasoningEffortLabel={reasoningEffortLabel}
        hideProjectBadge={options?.hideProjectBadge ?? false}
        compact={options?.compact ?? false}
        handedOffFromProvider={handedOffFromProvider}
        handedOffFromLabel={handedOffFromLabel}
        involvedAgents={involvedAgents}
        forkSourceTitle={forkSourceTitle}
        previewDisabled={context !== null}
        selected={thread.thread_id === selectedThreadId}
        multiSelected={selection.has(thread.thread_id)}
        nowMs={nowMs}
        statusDot={statusDot(thread)}
        errorHint={errorHints[thread.thread_id] ?? null}
        done={doneThreadIds?.has(thread.thread_id) ?? false}
        backgroundRunning={
          backgroundRunningThreadIds?.has(thread.thread_id) ?? false
        }
        hasDraft={draftThreadIds?.has(thread.thread_id) ?? false}
        mergeConflict={workspace?.merge_conflict ?? null}
        renameRequest={
          renameRequest?.threadId === thread.thread_id
            ? renameRequest.nonce
            : undefined
        }
        onSelect={(threadId, projectId) => {
          if (selection.size > 0) {
            setSelection(new Set());
          }
          onSelectThread?.(threadId, projectId);
        }}
        onRowClick={(row, event) => handleSelection(row, event, groupRows)}
        onContextMenu={(row, event) =>
          openContextMenu(row, event, allOrderedRows)
        }
        onDragStart={(row, event) => startDrag(row, event, allOrderedRows)}
        onPin={onPinThread}
        onUnpin={onUnpinThread}
        onArchive={onArchiveThread}
        onUnarchive={onUnarchiveThread}
        onRename={onRenameThread}
        onFork={onForkThread}
        onDismissMergeConflict={onDismissMergeConflict}
        onDelete={onDeleteThread}
      />
    );
  };

  function handleSelection(
    thread: Thread,
    event: { metaKey: boolean; ctrlKey: boolean; shiftKey: boolean },
    rows: Thread[],
  ): void {
    const id = thread.thread_id;
    if (event.shiftKey && anchorId !== null) {
      const ids = rows.map((row) => row.thread_id);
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
    thread: Thread,
    event: MouseEvent,
    rows: Thread[],
  ): void {
    event.preventDefault();
    const insideSelection = selection.has(thread.thread_id);
    const ids =
      insideSelection && selection.size > 1
        ? rows.map((row) => row.thread_id).filter((id) => selection.has(id))
        : [thread.thread_id];
    if (!insideSelection || selection.size <= 1) {
      setSelection(new Set([thread.thread_id]));
      setAnchorId(thread.thread_id);
    }
    setContext({
      x: event.clientX,
      y: event.clientY,
      threadIds: ids,
    });
  }

  function startDrag(thread: Thread, event: DragEvent, rows: Thread[]): void {
    const id = thread.thread_id;
    const ids =
      selection.has(id) && selection.size > 1
        ? rows
            .map((row) => row.thread_id)
            .filter((selectedId) => selection.has(selectedId))
        : [id];
    setThreadDragData(event.dataTransfer, ids);
  }

  // Deduplicating the visible and archived projections means a right-clicked
  // archived row resolves to its own committed thread even when the visible
  // list excludes archived rows.
  const contextThreads = context
    ? allRows.filter((thread) => context.threadIds.includes(thread.thread_id))
    : [];

  // Archived is the only drop target, so one handler archives the dragged set
  // and an inert drag from elsewhere is ignored without preventing its default.
  const archiveDropHandler = (event: DragEvent) => {
    if (!hasThreadDrag(event.dataTransfer)) {
      return;
    }
    event.preventDefault();
    for (const id of readThreadDragIds(event.dataTransfer)) {
      onArchiveThread?.(id);
    }
  };

  return (
    <section
      aria-label={t("Threads")}
      className="flex min-h-0 w-full flex-1 flex-col gap-1.5"
    >
      {projectGroups.pinned.length === 0 ? null : (
        <section
          aria-label={t("Pinned")}
          data-inbox-section="pinned"
          className="flex shrink-0 flex-col gap-1.5"
        >
          <SectionHeader
            title={t("Pinned")}
            count={projectGroups.pinned.length}
            dot={highestPriorityDot(projectGroups.pinned)}
          />
          <div className="flex max-h-[45vh] flex-col gap-1.5 overflow-y-auto overscroll-y-none pr-0.5">
            {projectGroups.pinned.map((thread) =>
              renderThreadRow(
                thread,
                projectForThread(thread),
                projectGroups.pinned,
              ),
            )}
          </div>
        </section>
      )}
      {projectsCollapsed ? null : projectsHeading}
      <div
        data-testid="thread-list-scroll"
        data-scroll="true"
        className="flex min-h-0 flex-1 flex-col gap-1 overflow-y-auto overscroll-y-none pr-0.5"
      >
        {projectsCollapsed ? null : (
          <div id="sidebar-threads-list" className="flex flex-col gap-1">
            {projectGroups.groups.length === 0 ? (
              <p className="px-2.5 py-1 text-xs text-muted-foreground">
                {t("No projects yet.")}
              </p>
            ) : (
              <ul className="flex flex-col gap-2">
                {projectGroups.groups.map((group) => {
                  const project = projectForId(group.projectId, group.name);
                  const collapsed = Boolean(
                    collapsedProjectIds?.[group.projectId],
                  );
                  const disambiguator = projectPathHints[group.projectId];
                  const isScratch = group.projectId === NO_PROJECT_ID;
                  const showProjectMenu =
                    !isScratch &&
                    Boolean(
                      onOpenProjectSettings ||
                        onDeleteProject ||
                        onRevealProject,
                    );
                  const hasHeaderActions =
                    Boolean(onCreateThread) || showProjectMenu;
                  const controlsId = `project-threads-${group.projectId}`;
                  const countId = `project-count-${group.projectId}`;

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
                              onSelectProject?.(group.projectId);
                              onToggleProjectCollapsed?.(
                                group.projectId,
                                false,
                              );
                            } else {
                              onToggleProjectCollapsed?.(group.projectId, true);
                            }
                          }}
                          className={cn(
                            "flex h-[33px] w-full items-center gap-1.5 rounded-lg px-2 text-left transition-colors",
                            "hover:bg-foreground/[0.045]",
                            "focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus",
                            group.projectId === selectedProjectId && !collapsed
                              ? "text-foreground"
                              : "text-foreground/90",
                          )}
                        >
                          <span
                            aria-hidden="true"
                            className={cn(
                              "inline-flex size-4 shrink-0 items-center justify-center",
                              isScratch
                                ? "text-muted-foreground"
                                : "text-warning",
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
                            <StatusSignal dot={group.statusDot} />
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
                                  onCreateThread(group.projectId);
                                }}
                                className={cn(
                                  "inline-flex size-5 items-center justify-center rounded-sm text-muted-foreground transition-colors",
                                  "hover:bg-surface-muted hover:text-foreground",
                                  "focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus",
                                )}
                              >
                                <SquarePen
                                  aria-hidden="true"
                                  className="size-3.5"
                                />
                              </button>
                            ) : null}
                            {showProjectMenu ? (
                              <ProjectActionsMenu
                                showRevealInFinder={showRevealInFinder}
                                onCopyName={() => void copyProjectName(project)}
                                onOpenSettings={() =>
                                  onOpenProjectSettings?.(project.project_id)
                                }
                                onRevealInFinder={() =>
                                  onRevealProject?.(project)
                                }
                                onDelete={() => {
                                  void onDeleteProject?.(project.project_id);
                                }}
                              />
                            ) : null}
                          </div>
                        ) : null}
                      </div>
                      {collapsed ? null : (
                        <div
                          id={controlsId}
                          className="mt-0.5 flex flex-col gap-0.5"
                        >
                          {group.threads.length === 0 ? (
                            <p className="px-2.5 py-1 text-xs text-muted-foreground">
                              {t("No conversations yet.")}
                            </p>
                          ) : (
                            group.threads.map((thread) =>
                              renderThreadRow(thread, project, group.threads, {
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
            {projectCopyError ? (
              <p role="alert" className="px-2 text-[11px] text-danger">
                {projectCopyError}
              </p>
            ) : null}
          </div>
        )}
        {workingThreads.length === 0 ? null : (
          <section
            aria-label={t("Working")}
            data-inbox-section="working"
            className="flex flex-col gap-1.5"
          >
            <SectionHeader
              title={t("Working")}
              count={workingThreads.length}
              dot={highestPriorityDot(workingThreads)}
            />
            {workingThreads.map((thread) =>
              renderThreadRow(thread, projectForThread(thread), workingThreads),
            )}
          </section>
        )}
      </div>
      <section
        aria-label={t("Archived")}
        data-inbox-section="archived"
        onDragOver={(event) => {
          if (hasThreadDrag(event.dataTransfer)) {
            event.preventDefault();
          }
        }}
        onDrop={archiveDropHandler}
        className="mt-1 flex shrink-0 flex-col gap-1"
      >
        {archivedCollapsed ? null : (
          <div className="flex max-h-[45vh] flex-col gap-1 overflow-y-auto overscroll-y-none pr-0.5 pb-1">
            {archivedList.length === 0 ? (
              <p className="px-2.5 py-1 text-xs text-muted-foreground">
                {t("No archived threads.")}
              </p>
            ) : (
              <>
                {visibleArchived.map((thread) =>
                  renderThreadRow(
                    thread,
                    projectForThread(thread),
                    visibleArchived,
                    { compact: true },
                  ),
                )}
                {archivedShown < archivedList.length ? (
                  <Button
                    size="sm"
                    variant="ghost"
                    onClick={() =>
                      setArchivedShown((shown) => nextArchivedCount(shown))
                    }
                  >
                    {t("Show more")}
                  </Button>
                ) : null}
              </>
            )}
          </div>
        )}
        <button
          type="button"
          aria-expanded={!archivedCollapsed}
          onClick={() => setArchivedCollapsed((collapsed) => !collapsed)}
          className={cn(
            "flex w-full items-center gap-1.5 rounded-md px-2.5 py-1.5 text-left text-[13px] font-semibold transition-colors",
            "focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus",
            "text-muted-foreground hover:text-foreground",
          )}
        >
          <span className="min-w-0 truncate">{t("Archived")}</span>
          <span
            aria-hidden="true"
            className="rounded-full bg-foreground/5 px-1.5 py-0.5 text-[10px] font-semibold leading-none tabular-nums text-muted-foreground/80"
          >
            {archivedList.length}
          </span>
          <span className="flex-1" />
          {archivedCollapsed ? (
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
        </button>
      </section>
      <ThreadContextMenu
        open={context !== null}
        x={context?.x ?? 0}
        y={context?.y ?? 0}
        threads={contextThreads}
        conflictThreadIds={conflictedThreadIds}
        onDismissMergeConflict={onDismissMergeConflict}
        onClose={() => setContext(null)}
        onRename={(threadId) =>
          setRenameRequest((current) => ({
            threadId,
            nonce: (current?.nonce ?? 0) + 1,
          }))
        }
        onPin={(ids) => {
          for (const id of ids) {
            onPinThread?.(id);
          }
        }}
        onUnpin={(ids) => {
          for (const id of ids) {
            onUnpinThread?.(id);
          }
        }}
        onArchive={(ids) => {
          for (const id of ids) {
            onArchiveThread?.(id);
          }
        }}
        onUnarchive={(ids) => {
          for (const id of ids) {
            onUnarchiveThread?.(id);
          }
        }}
      />
    </section>
  );
}
