import { NO_PROJECT_ID } from "@braid/client-runtime";
import type { Project, Thread, ThreadSearchResult } from "@braid/protocol-ts";
import { ChevronDown, ChevronRight, Folder, Plus } from "lucide-react";
import {
  type DragEvent,
  type MouseEvent,
  type ReactNode,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { Button } from "@/components/ui/button";
import { Dialog } from "@/components/ui/dialog";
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
  buildInboxSections,
  classifyThread,
  highestPriorityDot,
  type InboxViewMode,
  nextSettledCount,
  SETTLED_INITIAL_COUNT,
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
  /** Threads of the hidden "No Project" space, shown as their own group. */
  noProjectThreads?: Thread[];
  /** The hidden scratch project, supplying copy values for its rows. */
  noProjectProject?: Project | null;
  /** Archived threads across every project and the hidden scratch space. */
  archivedThreads?: Thread[];
  /** Locally committed archived rows when the host has no archive route. */
  storedArchivedThreads?: Thread[];
  /** Sidebar arrangement: one inbox or project folders. */
  mode?: InboxViewMode;
  /** Whether the Working shelf is enabled in inbox mode. */
  workingShelf?: boolean;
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

/** Human-readable text for a rejected project deletion. */
function deleteErrorText(error: unknown): string {
  if (error instanceof Error && error.message.length > 0) {
    return error.message;
  }
  return typeof error === "string" && error.length > 0
    ? error
    : "Could not delete the project.";
}

function newestFirst(threads: Thread[]): Thread[] {
  return [...threads].sort((left, right) => right.updated_at - left.updated_at);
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

/** A section's quiet caption line with its row count. */
function SectionHeader({ title, count, dot }: SectionHeaderProps) {
  return (
    <div className="flex items-center gap-1.5 px-2 pt-1 text-[0.65rem] font-semibold tracking-widest text-muted-foreground uppercase">
      {dot ? (
        <span
          aria-hidden="true"
          data-status-signal={dot}
          className={cn("size-1.5 rounded-full", dotClass(dot))}
        />
      ) : null}
      <span>
        {title} <span className="tabular-nums">{count}</span>
      </span>
    </div>
  );
}

type ProjectRowProps = {
  project: Project;
  projectThreads: Thread[];
  /** Active plus Working rows this project contributes. */
  threadCount: number;
  selected: boolean;
  collapsed: boolean;
  showRevealInFinder: boolean;
  onSelectProject?: (projectId: string) => void;
  onToggleCollapsed: (projectId: string, collapsed: boolean) => void;
  onCreateThread?: (projectId: string) => void;
  onOpenSettings?: (projectId: string) => void;
  onDeleteProject?: (projectId: string) => Promise<void> | void;
  onRevealProject?: (project: Project) => void;
  renderThreadRow: (thread: Thread, project: Project) => ReactNode;
  workingRegion?: ReactNode;
};

/**
 * One project row: the select/toggle button plus its sibling conversation
 * list. Hovering or focusing any part of the row reveals a New Thread control
 * and the project actions menu beside the select button.
 */
function ProjectRow({
  project,
  projectThreads,
  threadCount,
  selected,
  collapsed,
  showRevealInFinder,
  onSelectProject,
  onToggleCollapsed,
  onCreateThread,
  onOpenSettings,
  onDeleteProject,
  onRevealProject,
  renderThreadRow,
  workingRegion,
}: ProjectRowProps) {
  const [revealed, setRevealed] = useState(false);
  const [copyError, setCopyError] = useState<string | null>(null);
  const [confirmingDelete, setConfirmingDelete] = useState(false);
  const [deleteError, setDeleteError] = useState<string | null>(null);
  const [deleting, setDeleting] = useState(false);
  const controlsRef = useRef<HTMLDivElement | null>(null);

  const copyName = async () => {
    try {
      await navigator.clipboard.writeText(project.name);
      setCopyError(null);
    } catch {
      setCopyError("Could not copy the project name to the clipboard.");
    }
  };

  const confirmDelete = async () => {
    setDeleting(true);
    setDeleteError(null);
    try {
      await onDeleteProject?.(project.project_id);
      setConfirmingDelete(false);
    } catch (error) {
      // The row outlives the dialog, so a rejection closes it and reports on
      // the row that stayed in place.
      setDeleteError(deleteErrorText(error));
      setConfirmingDelete(false);
    } finally {
      setDeleting(false);
    }
  };

  const hasRows =
    projectThreads.length > 0 ||
    (workingRegion !== null && workingRegion !== undefined);

  return (
    <li
      className="flex flex-col"
      onMouseEnter={() => setRevealed(true)}
      onMouseLeave={() => setRevealed(false)}
      // Keyboard focus reveals the controls once it reaches them; focusing the
      // row's own select button does not, so pressing the row keeps the
      // transient controls out of the way of the selection it performs.
      onFocusCapture={(event) => {
        if (controlsRef.current?.contains(event.target as Node)) {
          setRevealed(true);
        }
      }}
      onBlurCapture={(event) => {
        if (!controlsRef.current?.contains(event.relatedTarget as Node)) {
          setRevealed(false);
        }
      }}
    >
      <div className="relative flex flex-col">
        <button
          type="button"
          data-project-id={project.project_id}
          aria-label={project.name}
          aria-current={selected ? "true" : undefined}
          aria-expanded={!collapsed}
          onPointerDown={() => setRevealed(false)}
          onClick={() => {
            if (collapsed) {
              onToggleCollapsed(project.project_id, false);
              onSelectProject?.(project.project_id);
              return;
            }
            onToggleCollapsed(project.project_id, true);
          }}
          className={cn(
            "flex w-full items-center gap-2 rounded-md px-2 py-1.5 pr-12 text-left text-sm transition-colors",
            "focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus",
            selected
              ? "bg-surface-muted font-medium text-foreground"
              : "text-muted-foreground hover:bg-surface-muted/60 hover:text-foreground",
          )}
        >
          {collapsed ? (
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
          <Folder
            aria-hidden="true"
            className="size-3.5 shrink-0 text-muted-foreground"
          />
          <span className="min-w-0 flex-1 truncate">{project.name}</span>
          <span
            aria-hidden="true"
            className="shrink-0 text-xs text-muted-foreground"
          >
            {threadCount}
          </span>
        </button>
        {/* Hidden from the accessibility tree until the row is hovered or
            focused, so the row controls never duplicate the sidebar's primary
            New Thread control for assistive navigation. */}
        <div
          ref={controlsRef}
          data-project-controls
          aria-hidden={!revealed}
          className={cn(
            "absolute top-0 right-1 flex h-8 items-center gap-0.5 transition-opacity",
            revealed ? "opacity-100" : "pointer-events-none opacity-0",
          )}
        >
          <button
            type="button"
            aria-label="New Thread"
            title="New Thread"
            onClick={() => onCreateThread?.(project.project_id)}
            className={cn(
              "inline-flex size-5 items-center justify-center rounded-sm bg-surface-raised text-muted-foreground transition-colors",
              "hover:bg-surface-muted hover:text-foreground",
              "focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus",
            )}
          >
            <Plus aria-hidden="true" className="size-3.5" />
          </button>
          <ProjectActionsMenu
            showRevealInFinder={showRevealInFinder}
            onCopyName={() => void copyName()}
            onOpenSettings={() => onOpenSettings?.(project.project_id)}
            onRevealInFinder={() => onRevealProject?.(project)}
            onDelete={() => setConfirmingDelete(true)}
          />
        </div>
        {copyError ? (
          <p role="alert" className="px-2 pb-1 text-[11px] text-danger">
            {copyError}
          </p>
        ) : null}
        {deleteError ? (
          <p role="alert" className="px-2 pb-1 text-[11px] text-danger">
            {deleteError}
          </p>
        ) : null}
        {collapsed ? null : (
          <div className="mt-1 mb-1 ml-4 flex flex-col gap-1 border-l border-border pl-2">
            {hasRows ? (
              <>
                {projectThreads.map((thread) =>
                  renderThreadRow(thread, project),
                )}
                {workingRegion}
              </>
            ) : (
              <p className="px-1 text-xs text-muted-foreground">
                No conversations yet.
              </p>
            )}
          </div>
        )}
      </div>
      <Dialog
        open={confirmingDelete}
        onOpenChange={(open) => {
          if (!open) {
            setConfirmingDelete(false);
            setDeleteError(null);
          }
        }}
        title="Delete project"
        description={`Delete "${project.name}" and its threads? This cannot be undone.`}
      >
        <div className="flex justify-end gap-2">
          <Button
            variant="outline"
            size="sm"
            onClick={() => {
              setConfirmingDelete(false);
              setDeleteError(null);
            }}
          >
            Cancel
          </Button>
          <Button
            variant="danger"
            size="sm"
            disabled={deleting}
            onClick={() => void confirmDelete()}
          >
            Delete project
          </Button>
        </div>
      </Dialog>
    </li>
  );
}

type FolderHeaderProps = {
  projectId: string;
  name: string;
  count: number;
  dot: StatusDot;
  collapsed: boolean;
  onToggle: (projectId: string) => void;
  onSelectProject?: (projectId: string) => void;
};

function FolderHeader({
  projectId,
  name,
  count,
  dot,
  collapsed,
  onToggle,
  onSelectProject,
}: FolderHeaderProps) {
  return (
    <button
      type="button"
      data-folder-header
      data-status-dot={dot}
      data-project-id={projectId}
      aria-label={`${name} folder`}
      aria-expanded={!collapsed}
      onClick={() => {
        if (collapsed) {
          onSelectProject?.(projectId);
        }
        onToggle(projectId);
      }}
      className={cn(
        "flex w-full items-center gap-2 rounded-md px-2 py-1.5 text-left text-sm transition-colors",
        "focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus",
        "text-muted-foreground hover:bg-surface-muted/60 hover:text-foreground",
      )}
    >
      {collapsed ? (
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
      <Folder
        aria-hidden="true"
        className="size-3.5 shrink-0 text-muted-foreground"
      />
      <span className="min-w-0 flex-1 truncate">{name}</span>
      {dot === "none" ? null : (
        <span
          aria-hidden="true"
          className={cn("size-1.5 shrink-0 rounded-full", dotClass(dot))}
        />
      )}
      <span
        aria-hidden="true"
        className="shrink-0 text-xs tabular-nums text-muted-foreground"
      >
        {count}
      </span>
    </button>
  );
}

/**
 * Sidebar thread list. The inbox renders Pinned, Active (grouped by project),
 * the Working shelf, Snoozed and Settled; folder mode replaces Active with
 * project folders and places No Project last. Rows carry the selection,
 * arrangement, context-menu and drag behaviour of the sidebar.
 */
export function ThreadListColumn({
  projects = [],
  threadsByProject,
  threads,
  selectedProjectId,
  selectedThreadId,
  onSelectProject,
  onSelectThread,
  onCreateThread,
  search,
  onOpenProjectSettings,
  onDeleteProject,
  onRevealProject,
  showRevealInFinder = false,
  collapsedProjectIds,
  onToggleProjectCollapsed,
  hideHeading = false,
  noProjectThreads,
  noProjectProject,
  archivedThreads,
  storedArchivedThreads,
  mode = "inbox",
  workingShelf = true,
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
  const [settledShown, setSettledShown] = useState(SETTLED_INITIAL_COUNT);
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
  const displayProjects: Project[] =
    projects.length > 0
      ? projects
      : Object.keys(grouped)
          .filter((projectId) => projectId !== NO_PROJECT_ID)
          .map((projectId) => ({
            project_id: projectId,
            name: projectId,
            root_path: "",
            default_branch: "main",
            created_at: 0,
            updated_at: 0,
          }));

  const noProjectPlaceholder: Project = noProjectProject ?? {
    project_id: NO_PROJECT_ID,
    name: "No Project",
    root_path: "",
    default_branch: "main",
    created_at: 0,
    updated_at: 0,
  };

  const projectForThread = (thread: Thread): Project =>
    projects.find((project) => project.project_id === thread.project_id) ??
    (thread.project_id === NO_PROJECT_ID
      ? noProjectPlaceholder
      : {
          project_id: thread.project_id,
          name: thread.project_id,
          root_path: "",
          default_branch: "main",
          created_at: 0,
          updated_at: 0,
        });

  const projectNames = useMemo(() => {
    const names: Record<string, string> = {};
    for (const project of displayProjects) {
      names[project.project_id] = project.name;
    }
    if (noProjectThreads !== undefined) {
      names[NO_PROJECT_ID] = noProjectPlaceholder.name;
    }
    return names;
  }, [displayProjects, noProjectThreads, noProjectPlaceholder.name]);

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

  const options = { mode, workingShelf, nowMs: snoozeNowMs };
  const inbox = buildInboxSections(flatThreads, {
    ...options,
    projectNames,
  });
  const activeThreads = inbox.bySection.active;
  const workingThreads = inbox.bySection.working;

  const renderThreadRow = (
    thread: Thread,
    project: Project,
    showProjectName = false,
    displayTitle?: string,
  ) => (
    <ThreadRow
      key={thread.thread_id}
      thread={thread}
      projectId={project.project_id}
      projectName={project.name}
      projectPath={project.root_path}
      showProjectName={showProjectName}
      displayTitle={displayTitle}
      selected={thread.thread_id === selectedThreadId}
      multiSelected={selection.has(thread.thread_id)}
      nowMs={nowMs}
      snoozed={classifyThread(thread, options) === "snoozed"}
      statusDot={statusDot(thread)}
      renameRequest={
        renameRequest?.threadId === thread.thread_id
          ? renameRequest.nonce
          : undefined
      }
      onSelect={onSelectThread}
      onRowClick={(row, event) => handleSelection(row, event, order)}
      onContextMenu={(row, event) => openContextMenu(row, event, order)}
      onDragStart={(row, event) => startDrag(row, event, order)}
      onPin={onPinThread}
      onUnpin={onUnpinThread}
      onSnooze={(threadId) => setSnoozeIds([threadId])}
      onArchive={onArchiveThread}
      onUnarchive={onUnarchiveThread}
      onRename={onRenameThread}
      onDelete={onDeleteThread}
    />
  );

  const workingRegionFor = (rows: Thread[], project: Project): ReactNode => {
    if (mode !== "inbox" || !workingShelf || rows.length === 0) {
      return null;
    }
    return (
      <section
        aria-label="Working"
        data-inbox-section="working"
        className="flex flex-col gap-0.5"
      >
        <SectionHeader title="Working" count={rows.length} />
        {rows.map((thread) => renderThreadRow(thread, project))}
      </section>
    );
  };

  // A project row counts its Active and Working rows, so the caption reports
  // every conversation the project would reveal when expanded.
  const projectCounts = new Map<string, number>();
  for (const thread of [...activeThreads, ...workingThreads]) {
    projectCounts.set(
      thread.project_id,
      (projectCounts.get(thread.project_id) ?? 0) + 1,
    );
  }

  const renderProjectRows = (
    projectList: Project[],
    rows: Thread[],
    render: (thread: Thread, project: Project) => ReactNode,
  ) =>
    projectList.map((project) => {
      const active = newestFirst(
        rows.filter(
          (thread) =>
            thread.project_id === project.project_id &&
            classifyThread(thread, options) === "active",
        ),
      );
      const working = newestFirst(
        rows.filter(
          (thread) =>
            thread.project_id === project.project_id &&
            classifyThread(thread, options) === "working",
        ),
      );
      return (
        <ProjectRow
          key={project.project_id}
          project={project}
          projectThreads={active}
          threadCount={projectCounts.get(project.project_id) ?? 0}
          selected={project.project_id === selectedProjectId}
          collapsed={collapsedMap[project.project_id] === true}
          showRevealInFinder={showRevealInFinder}
          onSelectProject={onSelectProject}
          onToggleCollapsed={setCollapsed}
          onCreateThread={onCreateThread}
          onOpenSettings={onOpenProjectSettings}
          onDeleteProject={onDeleteProject}
          onRevealProject={onRevealProject}
          renderThreadRow={render}
          workingRegion={workingRegionFor(working, project)}
        />
      );
    });

  const projectRows = renderProjectRows(
    displayProjects,
    [...activeThreads, ...workingThreads],
    (thread, project) => renderThreadRow(thread, project),
  );
  const pinnedThreads = newestFirst(inbox.bySection.pinned);
  const snoozedThreads = newestFirst(inbox.bySection.snoozed);

  const noProjectActive = newestFirst(
    activeThreads.filter((thread) => thread.project_id === NO_PROJECT_ID),
  );
  const noProjectWorking = newestFirst(
    workingThreads.filter((thread) => thread.project_id === NO_PROJECT_ID),
  );

  // Archived rows are the one host-wide projection; without it the inventory
  // cannot know they exist. `undefined` means the archive route is absent.
  const settledFromFallback = archivedThreads === undefined;
  const settledThreads =
    archivedThreads !== undefined
      ? newestFirst(archivedThreads)
      : newestFirst(storedArchivedThreads ?? inbox.bySection.settled);

  const visibleSettled = settledThreads.slice(0, settledShown);

  const folderRows = useMemo(() => {
    const known = new Map(
      inbox.folders.map((folder) => [folder.projectId, folder] as const),
    );
    const rows: Array<{
      projectId: string;
      name: string;
      threads: Thread[];
      count: number;
      statusDot: StatusDot;
      project: Project;
    }> = displayProjects.map((project) => {
      const folder = known.get(project.project_id);
      return {
        projectId: project.project_id,
        name: folder?.name ?? project.name,
        threads: folder?.threads ?? [],
        count: folder?.count ?? 0,
        statusDot: folder?.statusDot ?? "none",
        project,
      };
    });
    const hasNoProjectThreads = flatThreads.some(
      (thread) => thread.project_id === NO_PROJECT_ID,
    );
    if (hasNoProjectThreads) {
      const folder = known.get(NO_PROJECT_ID);
      const noProjectRows = flatThreads.filter(
        (thread) => thread.project_id === NO_PROJECT_ID,
      );
      rows.push({
        projectId: NO_PROJECT_ID,
        name: folder?.name ?? noProjectPlaceholder.name,
        threads: folder?.threads ?? [],
        count:
          folder?.count ??
          noProjectRows.filter(
            (thread) =>
              classifyThread(thread, options) !== "settled" &&
              classifyThread(thread, options) !== "snoozed",
          ).length,
        statusDot: folder?.statusDot ?? highestPriorityDot(noProjectRows),
        project: noProjectPlaceholder,
      });
    }
    return rows;
  }, [
    inbox.folders,
    displayProjects,
    flatThreads,
    noProjectPlaceholder,
    options,
  ]);

  // The rendered order drives Shift ranges; it follows the DOM order the
  // inbox and folder view paint, including archived rows.
  const order = useMemo(() => {
    if (mode === "folders") {
      return folderRows.flatMap((folder) =>
        collapsedMap[folder.projectId] === true ? [] : folder.threads,
      );
    }
    const rows: Thread[] = [...pinnedThreads];
    for (const project of displayProjects) {
      rows.push(
        ...activeThreads.filter(
          (thread) => thread.project_id === project.project_id,
        ),
        ...workingThreads.filter(
          (thread) => thread.project_id === project.project_id,
        ),
      );
    }
    rows.push(...noProjectActive, ...noProjectWorking, ...snoozedThreads);
    return rows;
  }, [
    mode,
    folderRows,
    collapsedMap,
    pinnedThreads,
    displayProjects,
    activeThreads,
    workingThreads,
    noProjectActive,
    noProjectWorking,
    snoozedThreads,
  ]);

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

  const contextThreads = context
    ? flatThreads.filter((thread) =>
        context.threadIds.includes(thread.thread_id),
      )
    : [];

  const dropHandler = (action: "pin" | "archive") => (event: DragEvent) => {
    if (!hasThreadDrag(event.dataTransfer)) {
      return;
    }
    event.preventDefault();
    const ids = readThreadDragIds(event.dataTransfer);
    for (const id of ids) {
      if (action === "pin") {
        onPinThread?.(id);
      } else {
        onArchiveThread?.(id);
      }
    }
  };

  return (
    <section aria-label="Threads" className="flex w-full flex-col gap-1.5">
      {search ? (
        <ThreadSearchResults
          results={search.results}
          projects={displayProjects}
          noProjectLabel={noProjectProject?.name ?? "No Project"}
          highlightedIndex={search.highlightedIndex}
          onSelect={search.onSelect}
          onHighlight={search.onHighlight}
        />
      ) : (
        <>
          {hideHeading ? null : (
            <h2 className="px-2 text-[0.65rem] font-semibold tracking-widest text-muted-foreground uppercase">
              Projects
            </h2>
          )}
          {mode === "folders" ? (
            <div className="flex flex-col gap-1">
              {folderRows.length === 0 ? (
                <p className="px-2 text-xs text-muted-foreground">
                  No projects yet.
                </p>
              ) : (
                folderRows.map((folder) => {
                  const collapsed = collapsedMap[folder.projectId] === true;
                  return (
                    <div key={folder.projectId} className="flex flex-col">
                      <FolderHeader
                        projectId={folder.projectId}
                        name={folder.name}
                        count={folder.count}
                        dot={folder.statusDot}
                        collapsed={collapsed}
                        onToggle={(projectId) =>
                          setCollapsed(
                            projectId,
                            collapsedMap[projectId] !== true,
                          )
                        }
                        onSelectProject={onSelectProject}
                      />
                      {collapsed ? null : (
                        <div className="mt-1 mb-1 ml-4 flex flex-col gap-1 border-l border-border pl-2">
                          {folder.threads.length === 0 ? (
                            <p className="px-1 text-xs text-muted-foreground">
                              No conversations yet.
                            </p>
                          ) : (
                            folder.threads.map((thread) =>
                              renderThreadRow(thread, folder.project),
                            )
                          )}
                        </div>
                      )}
                    </div>
                  );
                })
              )}
            </div>
          ) : (
            <>
              <section
                aria-label="Pinned"
                data-inbox-section="pinned"
                onDragOver={(event) => {
                  if (hasThreadDrag(event.dataTransfer)) {
                    event.preventDefault();
                  }
                }}
                onDrop={dropHandler("pin")}
                className="flex flex-col gap-0.5 rounded-md"
              >
                <SectionHeader
                  title="Pinned"
                  count={pinnedThreads.length}
                  dot={highestPriorityDot(pinnedThreads)}
                />
                {pinnedThreads.map((thread) =>
                  renderThreadRow(thread, projectForThread(thread), true),
                )}
              </section>
              <section
                aria-label="Active"
                data-inbox-section="active"
                className="flex flex-col gap-0.5"
              >
                <SectionHeader
                  title="Active"
                  count={activeThreads.length + workingThreads.length}
                />
                {displayProjects.length === 0 &&
                noProjectThreads === undefined ? (
                  <p className="px-2 text-xs text-muted-foreground">
                    No projects yet.
                  </p>
                ) : (
                  <ul className="flex flex-col gap-0.5">{projectRows}</ul>
                )}
                {noProjectThreads !== undefined ? (
                  <section
                    aria-label="No Project"
                    className="mt-1 flex flex-col gap-0.5 border-t border-border pt-1"
                  >
                    <h2 className="px-2 text-[0.65rem] font-semibold tracking-widest text-muted-foreground uppercase">
                      {noProjectPlaceholder.name}
                    </h2>
                    {noProjectActive.map((thread) =>
                      renderThreadRow(thread, noProjectPlaceholder),
                    )}
                    {workingRegionFor(noProjectWorking, noProjectPlaceholder)}
                  </section>
                ) : null}
              </section>
              <section
                aria-label="Snoozed"
                data-inbox-section="snoozed"
                className="flex flex-col gap-0.5"
              >
                <SectionHeader title="Snoozed" count={snoozedThreads.length} />
                {snoozedThreads.map((thread) =>
                  renderThreadRow(thread, projectForThread(thread), true),
                )}
              </section>
            </>
          )}
          {
            <section
              aria-label="Settled"
              data-inbox-section="settled"
              onDragOver={(event) => {
                if (hasThreadDrag(event.dataTransfer)) {
                  event.preventDefault();
                }
              }}
              onDrop={dropHandler("archive")}
              className="mt-1 flex flex-col gap-0.5 border-t border-border pt-1"
            >
              <button
                type="button"
                aria-label="Archived"
                aria-expanded={!archivedCollapsed}
                onClick={() => setArchivedCollapsed((collapsed) => !collapsed)}
                className={cn(
                  "flex w-full items-center gap-2 rounded-md px-2 py-1.5 text-left text-sm transition-colors",
                  "focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus",
                  "text-muted-foreground hover:bg-surface-muted/60 hover:text-foreground",
                )}
              >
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
                <span className="min-w-0 flex-1 truncate text-[0.65rem] font-semibold tracking-widest uppercase">
                  Settled{" "}
                  <span aria-hidden="true">{settledThreads.length}</span>
                </span>
              </button>
              {archivedCollapsed ? null : settledThreads.length === 0 ? (
                <p className="px-2 text-xs text-muted-foreground">
                  No archived threads.
                </p>
              ) : (
                <>
                  {visibleSettled.map((thread) =>
                    renderThreadRow(
                      thread,
                      projectForThread(thread),
                      true,
                      settledFromFallback ? "Archived thread" : undefined,
                    ),
                  )}
                  {settledShown < settledThreads.length ? (
                    <Button
                      size="sm"
                      variant="ghost"
                      onClick={() =>
                        setSettledShown((shown) => nextSettledCount(shown))
                      }
                    >
                      Show more
                    </Button>
                  ) : null}
                </>
              )}
            </section>
          }
        </>
      )}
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
