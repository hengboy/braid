import { NO_PROJECT_ID } from "@braid/client-runtime";
import type { Project, Thread, ThreadSearchResult } from "@braid/protocol-ts";
import { ChevronDown, ChevronRight, Folder, SquarePen } from "lucide-react";
import {
  type DragEvent,
  type MouseEvent,
  useEffect,
  useMemo,
  useState,
} from "react";
import { Button } from "@/components/ui/button";
import { cn } from "@/lib/utils";
import { ProjectActionsMenu } from "./ProjectActionsMenu";
import { SnoozeDialog } from "./SnoozeDialog";
import { ThreadContextMenu } from "./ThreadContextMenu";
import { ThreadRow } from "./ThreadRow";
import { ThreadSearchResults } from "./ThreadSearchResults";
import {
  hasThreadDrag,
  readThreadDragIds,
  setThreadDragData,
} from "./thread-drag";
import {
  ARCHIVED_INITIAL_COUNT,
  buildProjectGroups,
  highestPriorityDot,
  nextArchivedCount,
  type StatusDot,
  statusDot,
} from "./thread-sections";

export { formatRelativeActivity } from "./ThreadRow";

const MINUTE_MS = 60_000;

/** How a new thread selects its checkout. */
export type NewThreadWorkspaceMode = "auto" | "worktree" | "main";

/** A settled search that replaces the regular grouped list. */
export type ThreadListSearch = {
  results: ThreadSearchResult[];
  highlightedIndex: number;
  onSelect: (result: ThreadSearchResult) => void;
  onHighlight?: (index: number) => void;
};

export type ThreadListColumnProps = {
  /** Projects in display order; each one expands independently. */
  projects?: Project[];
  /** Threads of every project, keyed by project id. */
  threadsByProject?: Record<string, Thread[]>;
  /** Optional flat thread list, grouped by project when no map is supplied. */
  threads?: Thread[];
  selectedProjectId: string | null;
  selectedThreadId?: string | null;
  onSelectProject?: (projectId: string) => void;
  onSelectThread?: (threadId: string, projectId: string) => void;
  onNewThread?: (mode: NewThreadWorkspaceMode) => void;
  /** Opens a thread in the named project instead of the selected one. */
  onCreateThread?: (projectId: string) => void;
  /** A settled search whose rows replace the regular grouped list. */
  search?: ThreadListSearch | null;
  /** Opens the settings dialog focused on the named project. */
  onOpenProjectSettings?: (projectId: string) => void;
  /** Deletes the named project; a rejection keeps the row in place. */
  onDeleteProject?: (projectId: string) => Promise<void> | void;
  /** Reveals the named project's checkout in the file manager. */
  onRevealProject?: (project: Project) => void;
  /** Whether the active host can reveal a project in the file manager. */
  showRevealInFinder?: boolean;
  /** Collapsed project ids; an absent id renders expanded. */
  collapsedProjectIds?: Record<string, boolean>;
  /** Persists one project's collapsed state. */
  onToggleProjectCollapsed?: (projectId: string, collapsed: boolean) => void;
  /** Hides the section heading when a parent header already names the list. */
  hideHeading?: boolean;
  /** Hides the project list while keeping Snoozed, Archived and search. */
  projectsCollapsed?: boolean;
  /** Threads of the hidden "No Project" space, shown as their own group. */
  noProjectThreads?: Thread[];
  /** The hidden scratch project, supplying copy values for its rows. */
  noProjectProject?: Project | null;
  /** Archived threads across every project and the hidden scratch space. */
  archivedThreads?: Thread[];
  /** Locally committed archived rows when the host has no archive route. */
  storedArchivedThreads?: Thread[];
  onPinThread?: (threadId: string) => void;
  onUnpinThread?: (threadId: string) => void;
  onSnoozeThreads?: (threadIds: string[], snoozedUntil: number) => void;
  onArchiveThread?: (threadId: string) => void;
  onUnarchiveThread?: (threadId: string) => void;
  onRenameThread?: (threadId: string, title: string) => void;
  onDeleteThread?: (threadId: string) => void;
};

/** Groups a flat thread list by project id. */
function groupByProject(
  threads: Thread[] | undefined,
): Record<string, Thread[]> {
  const grouped: Record<string, Thread[]> = {};
  for (const thread of threads ?? []) {
    const rows = grouped[thread.project_id] ?? [];
    rows.push(thread);
    grouped[thread.project_id] = rows;
  }
  return grouped;
}

function newestFirst(threads: Thread[]): Thread[] {
  return [...threads].sort((left, right) => right.updated_at - left.updated_at);
}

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

type SectionHeaderProps = {
  title: string;
  count: number;
  dot?: StatusDot;
};

/** A section's quiet caption line with its row count and trailing status dot. */
function SectionHeader({ title, count, dot }: SectionHeaderProps) {
  return (
    <div className="flex items-center gap-1.5 px-2 pt-1 text-[0.65rem] font-semibold tracking-widest text-muted-foreground uppercase">
      <span data-section-title className="min-w-0 flex-1 truncate">
        {title} <span className="tabular-nums">{count}</span>
      </span>
      {dot === undefined || dot === "none" ? null : (
        <span
          aria-hidden="true"
          data-status-signal={dot}
          className={cn("size-1.5 shrink-0 rounded-full", dotClass(dot))}
        />
      )}
    </div>
  );
}

type ProjectHeaderProps = {
  projectId: string;
  name: string;
  dot: StatusDot;
  collapsed: boolean;
  controlsId: string;
  onToggle: (projectId: string) => void;
  onSelectProject?: (projectId: string) => void;
};

/**
 * A project's name is the only toggle. A decorative folder aligns with the
 * compact title height, and the status dot stays visible while the list opens.
 */
function ProjectHeader({
  projectId,
  name,
  dot,
  collapsed,
  controlsId,
  onToggle,
  onSelectProject,
}: ProjectHeaderProps) {
  return (
    <button
      type="button"
      data-folder-header
      data-status-dot={dot}
      data-project-id={projectId}
      aria-label={name}
      aria-expanded={!collapsed}
      aria-controls={controlsId}
      onClick={() => {
        if (collapsed) {
          onSelectProject?.(projectId);
        }
        onToggle(projectId);
      }}
      className={cn(
        "flex w-full items-center gap-2 rounded-md px-2 py-1.5 pr-12 text-left text-xs transition-colors",
        "focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus",
        "text-muted-foreground hover:bg-surface-muted/60 hover:text-foreground",
      )}
    >
      <Folder
        aria-hidden="true"
        data-project-folder-icon
        className="size-3.5 shrink-0"
      />
      <span className="min-w-0 flex-1 truncate">{name}</span>
      {dot === "none" ? null : (
        <span
          aria-hidden="true"
          className={cn("size-1.5 shrink-0 rounded-full", dotClass(dot))}
        />
      )}
    </button>
  );
}

/**
 * Sidebar thread list. Every non-archived, non-snoozed conversation renders
 * under its project's folder-headed disclosure in display order with No Project
 * last; an active search replaces the conversation rows while the project
 * headers stay reachable. Snoozed is one global section inside the scroll area,
 * and Archived is a fixed section above the footer whose rows grow upward
 * inside a bounded scroller.
 */
export function ThreadListColumn({
  projects = [],
  threadsByProject,
  threads,
  selectedThreadId,
  onSelectProject,
  onSelectThread,
  onCreateThread,
  search,
  collapsedProjectIds,
  onToggleProjectCollapsed,
  onOpenProjectSettings,
  onDeleteProject,
  onRevealProject,
  showRevealInFinder = false,
  hideHeading = false,
  projectsCollapsed = false,
  noProjectThreads,
  noProjectProject,
  archivedThreads,
  storedArchivedThreads,
  onPinThread,
  onUnpinThread,
  onSnoozeThreads,
  onArchiveThread,
  onUnarchiveThread,
  onRenameThread,
  onDeleteThread,
}: ThreadListColumnProps) {
  const grouped = threadsByProject ?? groupByProject(threads);
  const [nowMs, setNowMs] = useState(() => Date.now());
  // Until the first minute tick, only the stored arrangement decides whether a
  // snooze is live; the tick then compares the wake times against the clock.
  const [snoozeNowMs, setSnoozeNowMs] = useState(0);
  // Re-registering the shared clock after every commit keeps it the latest
  // workbench timer, so a reloaded sidebar and any freshly mounted row list
  // share the same minute reference.
  useEffect(() => {
    const timer = setInterval(() => {
      const now = Date.now();
      setNowMs(now);
      setSnoozeNowMs(now);
    }, MINUTE_MS);
    return () => clearInterval(timer);
  });
  const [localCollapsed, setLocalCollapsed] = useState<Record<string, boolean>>(
    {},
  );
  const [archivedCollapsed, setArchivedCollapsed] = useState(false);
  const [archivedShown, setArchivedShown] = useState(ARCHIVED_INITIAL_COUNT);
  const [selection, setSelection] = useState<Set<string>>(new Set());
  const [anchorId, setAnchorId] = useState<string | null>(null);
  const [context, setContext] = useState<{
    x: number;
    y: number;
    threadIds: string[];
  } | null>(null);
  const [snoozeIds, setSnoozeIds] = useState<string[] | null>(null);
  const [renameRequest, setRenameRequest] = useState<{
    threadId: string;
    nonce: number;
  } | null>(null);
  const [projectActionError, setProjectActionError] = useState<string | null>(
    null,
  );

  const copyProjectName = async (name: string) => {
    try {
      await navigator.clipboard.writeText(name);
      setProjectActionError(null);
    } catch {
      setProjectActionError(
        "Could not copy the project name to the clipboard.",
      );
    }
  };

  const removeProject = async (projectId: string) => {
    setProjectActionError(null);
    try {
      await onDeleteProject?.(projectId);
    } catch {
      setProjectActionError("Could not delete the project.");
    }
  };

  const collapsedMap = collapsedProjectIds ?? localCollapsed;
  const setCollapsed = (projectId: string, collapsed: boolean) => {
    if (onToggleProjectCollapsed) {
      onToggleProjectCollapsed(projectId, collapsed);
      return;
    }
    setLocalCollapsed((current) => ({
      ...current,
      [projectId]: collapsed,
    }));
  };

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
    () => noProjectProject ?? syntheticProject(NO_PROJECT_ID, "No Project"),
    [noProjectProject],
  );

  const projectForThread = (thread: Thread): Project =>
    projects.find((project) => project.project_id === thread.project_id) ??
    (thread.project_id === NO_PROJECT_ID
      ? noProjectPlaceholder
      : syntheticProject(thread.project_id, thread.project_id));

  const projectNameForId = (projectId: string): string =>
    projectId === NO_PROJECT_ID
      ? noProjectPlaceholder.name
      : (displayProjects.find((project) => project.project_id === projectId)
          ?.name ?? projectId);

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

  const projectGroups = useMemo(
    () =>
      buildProjectGroups(displayProjects, flatThreads, { nowMs: snoozeNowMs }),
    [displayProjects, flatThreads, snoozeNowMs],
  );
  const projectRows = useMemo(() => {
    const rows = projectGroups.groups.map((group) => ({
      group,
      project:
        group.projectId === NO_PROJECT_ID
          ? noProjectPlaceholder
          : (displayProjects.find(
              (project) => project.project_id === group.projectId,
            ) ?? syntheticProject(group.projectId, group.name)),
    }));
    // The hidden space keeps its header as soon as the host exposes it, so the
    // group stays reachable while its first row read is still settling.
    if (
      noProjectProject !== null &&
      noProjectProject !== undefined &&
      noProjectThreads !== undefined &&
      !rows.some((row) => row.group.projectId === NO_PROJECT_ID)
    ) {
      rows.push({
        group: {
          projectId: NO_PROJECT_ID,
          name: noProjectPlaceholder.name,
          threads: [],
          count: 0,
          statusDot: "none",
        },
        project: noProjectPlaceholder,
      });
    }
    return rows;
  }, [
    projectGroups.groups,
    displayProjects,
    noProjectPlaceholder,
    noProjectProject,
    noProjectThreads,
  ]);
  const snoozedThreads = projectGroups.snoozed;

  // The archive route is the live host-wide projection; without it the locally
  // committed rows (and finally the grouped classification) stay usable.
  const archivedList = newestFirst(
    archivedThreads ?? storedArchivedThreads ?? projectGroups.archived,
  );
  const visibleArchived = archivedList.slice(0, archivedShown);

  // The rendered paint order across project groups: this flat array is what
  // Shift-selection ranges read, so a per-group order change must keep it in
  // sync.
  const visibleOrder = useMemo(
    () =>
      projectRows.flatMap((row) =>
        collapsedMap[row.group.projectId] === true ? [] : row.group.threads,
      ),
    [projectRows, collapsedMap],
  );

  const allRows = useMemo(() => {
    const byId = new Map<string, Thread>();
    for (const thread of [...flatThreads, ...snoozedThreads, ...archivedList]) {
      if (!byId.has(thread.thread_id)) {
        byId.set(thread.thread_id, thread);
      }
    }
    return [...byId.values()];
  }, [flatThreads, snoozedThreads, archivedList]);

  const renderThreadRow = (
    thread: Thread,
    project: Project,
    rows: Thread[],
  ) => (
    <ThreadRow
      key={thread.thread_id}
      thread={thread}
      projectId={project.project_id}
      projectName={project.name}
      projectPath={project.root_path}
      selected={thread.thread_id === selectedThreadId}
      multiSelected={selection.has(thread.thread_id)}
      nowMs={nowMs}
      snoozed={
        thread.snoozed_until !== null &&
        thread.snoozed_until !== undefined &&
        thread.snoozed_until > snoozeNowMs
      }
      statusDot={statusDot(thread)}
      renameRequest={
        renameRequest?.threadId === thread.thread_id
          ? renameRequest.nonce
          : undefined
      }
      onSelect={onSelectThread}
      onRowClick={(row, event) => handleSelection(row, event, rows)}
      onContextMenu={(row, event) => openContextMenu(row, event, rows)}
      onDragStart={(row, event) => startDrag(row, event, rows)}
      onPin={onPinThread}
      onUnpin={onUnpinThread}
      onSnooze={(threadId) => setSnoozeIds([threadId])}
      onArchive={onArchiveThread}
      onUnarchive={onUnarchiveThread}
      onRename={onRenameThread}
      onDelete={onDeleteThread}
    />
  );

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
      }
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
  // project list excludes archived rows.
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
      aria-label="Threads"
      className="flex min-h-0 w-full flex-1 flex-col gap-1.5"
    >
      <div
        data-testid="thread-list-scroll"
        data-scroll="true"
        className="flex min-h-0 flex-1 flex-col gap-1.5 overflow-y-auto pr-0.5"
      >
        {search ? (
          <ThreadSearchResults
            results={search.results}
            projects={displayProjects}
            noProjectLabel={noProjectPlaceholder.name}
            highlightedIndex={search.highlightedIndex}
            onSelect={search.onSelect}
            onHighlight={search.onHighlight}
          />
        ) : null}
        {hideHeading ? null : (
          <h2 className="px-2 text-[0.65rem] font-semibold tracking-widest text-muted-foreground uppercase">
            Projects
          </h2>
        )}
        {projectsCollapsed ? null : (
          <div id="sidebar-projects-list" className="flex flex-col gap-1">
            {projectRows.length === 0 ? (
              <p className="px-2 text-xs text-muted-foreground">
                No projects yet.
              </p>
            ) : (
              <ul className="flex flex-col gap-1">
                {projectRows.map(({ group, project }) => {
                  const collapsed = collapsedMap[group.projectId] === true;
                  const isNoProject = group.projectId === NO_PROJECT_ID;
                  const controlsId = `project-threads-${group.projectId}`;
                  return (
                    <li key={group.projectId} className="flex flex-col">
                      <div className="group relative flex flex-col">
                        <ProjectHeader
                          projectId={group.projectId}
                          name={projectNameForId(group.projectId)}
                          dot={group.statusDot}
                          collapsed={collapsed}
                          controlsId={controlsId}
                          onToggle={(projectId) =>
                            setCollapsed(
                              projectId,
                              collapsedMap[projectId] !== true,
                            )
                          }
                          onSelectProject={onSelectProject}
                        />
                        {!isNoProject || onCreateThread ? (
                          <div
                            className={cn(
                              "pointer-events-none absolute top-1 right-1 flex items-center gap-0.5 opacity-0 transition-opacity",
                              "group-hover:pointer-events-auto group-hover:opacity-100",
                              "group-focus-within:pointer-events-auto group-focus-within:opacity-100",
                            )}
                          >
                            {onCreateThread ? (
                              <button
                                type="button"
                                aria-label={`New thread in ${projectNameForId(group.projectId)}`}
                                title="New Thread"
                                onClick={(event) => {
                                  event.stopPropagation();
                                  onCreateThread(
                                    isNoProject
                                      ? NO_PROJECT_ID
                                      : group.projectId,
                                  );
                                }}
                                className="inline-flex size-5 items-center justify-center rounded-sm text-muted-foreground transition-colors hover:bg-surface-raised hover:text-foreground focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus"
                              >
                                <SquarePen
                                  aria-hidden="true"
                                  className="size-3.5"
                                />
                              </button>
                            ) : null}
                            {isNoProject ? null : (
                              <ProjectActionsMenu
                                showRevealInFinder={showRevealInFinder}
                                onCopyName={() => {
                                  void copyProjectName(project.name);
                                }}
                                onOpenSettings={() =>
                                  onOpenProjectSettings?.(group.projectId)
                                }
                                onRevealInFinder={() =>
                                  onRevealProject?.(project)
                                }
                                onDelete={() => {
                                  void removeProject(group.projectId);
                                }}
                              />
                            )}
                          </div>
                        ) : null}
                        {collapsed ? null : (
                          <div
                            id={controlsId}
                            className={
                              search
                                ? "hidden"
                                : "mt-1 mb-1 ml-4 flex flex-col gap-1 border-l border-border pl-2"
                            }
                          >
                            {search ? null : group.threads.length === 0 ? (
                              <p className="px-1 text-xs text-muted-foreground">
                                No conversations yet.
                              </p>
                            ) : (
                              group.threads.map((thread) =>
                                renderThreadRow(thread, project, visibleOrder),
                              )
                            )}
                          </div>
                        )}
                      </div>
                    </li>
                  );
                })}
              </ul>
            )}
          </div>
        )}
        {search || snoozedThreads.length === 0 ? null : (
          <section
            aria-label="Snoozed"
            data-inbox-section="snoozed"
            className="flex flex-col gap-0.5"
          >
            <SectionHeader
              title="Snoozed"
              count={snoozedThreads.length}
              dot={highestPriorityDot(snoozedThreads)}
            />
            {snoozedThreads.map((thread) =>
              renderThreadRow(thread, projectForThread(thread), snoozedThreads),
            )}
          </section>
        )}
        {projectActionError ? (
          <p role="alert" className="px-2 text-[11px] text-danger">
            {projectActionError}
          </p>
        ) : null}
      </div>
      <section
        aria-label="Archived"
        data-inbox-section="archived"
        onDragOver={(event) => {
          if (hasThreadDrag(event.dataTransfer)) {
            event.preventDefault();
          }
        }}
        onDrop={archiveDropHandler}
        className="flex shrink-0 flex-col gap-0.5 border-t border-border pt-1"
      >
        {archivedCollapsed ? null : (
          <div className="flex max-h-[45vh] flex-col gap-0.5 overflow-y-auto pr-0.5">
            {archivedList.length === 0 ? (
              <p className="px-2 text-xs text-muted-foreground">
                No archived threads.
              </p>
            ) : (
              <>
                {visibleArchived.map((thread) =>
                  renderThreadRow(
                    thread,
                    projectForThread(thread),
                    visibleArchived,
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
                    Show more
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
            "flex w-full items-center gap-2 rounded-md px-2 py-1.5 text-left text-sm transition-colors",
            "focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus",
            "text-muted-foreground hover:bg-surface-muted/60 hover:text-foreground",
          )}
        >
          <span className="min-w-0 flex-1 truncate text-[0.65rem] font-semibold tracking-widest uppercase">
            Archived
          </span>
          <span
            aria-hidden="true"
            className="shrink-0 text-xs tabular-nums text-muted-foreground"
          >
            {archivedList.length}
          </span>
          {archivedCollapsed ? (
            <ChevronRight
              aria-hidden="true"
              className="size-3.5 shrink-0 text-muted-foreground"
            />
          ) : (
            <ChevronDown
              aria-hidden="true"
              className="size-3.5 shrink-0 text-muted-foreground"
            />
          )}
        </button>
      </section>
      <ThreadContextMenu
        open={context !== null}
        x={context?.x ?? 0}
        y={context?.y ?? 0}
        threads={contextThreads}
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
        onSnooze={(ids) => setSnoozeIds(ids)}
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
      {snoozeIds === null ? null : (
        <SnoozeDialog
          open
          threadIds={snoozeIds}
          onClose={() => setSnoozeIds(null)}
          onSnooze={(ids, until) => onSnoozeThreads?.(ids, until)}
        />
      )}
    </section>
  );
}
