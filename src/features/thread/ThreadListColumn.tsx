import { NO_PROJECT_ID } from "@braid/client-runtime";
import type { Project, Thread, ThreadSearchResult } from "@braid/protocol-ts";
import { ChevronDown, ChevronRight, Folder } from "lucide-react";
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
  buildInboxSections,
  classifyThread,
  highestPriorityDot,
  type InboxViewMode,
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
        "flex w-full items-center gap-2 rounded-md px-2 py-1.5 pr-7 text-left text-sm transition-colors",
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
 * Sidebar thread list. The inbox renders one flat newest-first Active list
 * beside Pinned, the Working shelf, Snoozed and Archived, and every row names
 * its project; folder mode replaces Active with project folders that list all
 * of a project's arranged threads and places No Project last. Rows carry the
 * selection, arrangement, context-menu and drag behaviour of the sidebar.
 */
export function ThreadListColumn({
  projects = [],
  threadsByProject,
  threads,
  selectedThreadId,
  onSelectProject,
  onSelectThread,
  search,
  collapsedProjectIds,
  onToggleProjectCollapsed,
  onOpenProjectSettings,
  onDeleteProject,
  onRevealProject,
  showRevealInFinder = false,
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
  const activeThreads = newestFirst(inbox.bySection.active);
  const workingThreads = newestFirst(inbox.bySection.working);
  const pinnedThreads = newestFirst(inbox.bySection.pinned);
  const snoozedThreads = newestFirst(inbox.bySection.snoozed);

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

  // Archived rows are the one host-wide projection; without it the inventory
  // cannot know they exist. `undefined` means the archive route is absent.
  const archivedFromFallback = archivedThreads === undefined;
  const archivedList =
    archivedThreads !== undefined
      ? newestFirst(archivedThreads)
      : newestFirst(storedArchivedThreads ?? inbox.bySection.archived);

  const visibleArchived = archivedList.slice(0, archivedShown);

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
    // The hidden space has a folder only while it has a thread that is neither
    // archived nor snoozed, so archiving its last row removes the folder.
    const noProjectFolder = known.get(NO_PROJECT_ID);
    if (noProjectFolder) {
      rows.push({
        projectId: NO_PROJECT_ID,
        name: noProjectFolder.name,
        threads: noProjectFolder.threads,
        count: noProjectFolder.count,
        statusDot: noProjectFolder.statusDot,
        project: noProjectPlaceholder,
      });
    }
    return rows;
  }, [inbox.folders, displayProjects, noProjectPlaceholder]);

  // The rendered order drives Shift ranges; it follows the DOM order the
  // inbox and folder view paint, including archived rows.
  const order = useMemo(() => {
    if (mode === "folders") {
      return folderRows.flatMap((folder) =>
        collapsedMap[folder.projectId] === true ? [] : folder.threads,
      );
    }
    return [
      ...pinnedThreads,
      ...activeThreads,
      ...workingThreads,
      ...snoozedThreads,
    ];
  }, [
    mode,
    folderRows,
    collapsedMap,
    pinnedThreads,
    activeThreads,
    workingThreads,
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
                <ul className="flex flex-col gap-1">
                  {folderRows.map((folder) => {
                    const collapsed = collapsedMap[folder.projectId] === true;
                    const isNoProject = folder.projectId === NO_PROJECT_ID;
                    return (
                      <li key={folder.projectId} className="flex flex-col">
                        <div className="group relative flex flex-col">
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
                          {isNoProject ? null : (
                            <div
                              className={cn(
                                "pointer-events-none absolute top-1 right-1 opacity-0 transition-opacity",
                                "group-hover:pointer-events-auto group-hover:opacity-100",
                                "group-focus-within:pointer-events-auto group-focus-within:opacity-100",
                              )}
                            >
                              <ProjectActionsMenu
                                showRevealInFinder={showRevealInFinder}
                                onCopyName={() => {
                                  void copyProjectName(folder.name);
                                }}
                                onOpenSettings={() =>
                                  onOpenProjectSettings?.(folder.projectId)
                                }
                                onRevealInFinder={() =>
                                  onRevealProject?.(folder.project)
                                }
                                onDelete={() => {
                                  void removeProject(folder.projectId);
                                }}
                              />
                            </div>
                          )}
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
                      </li>
                    );
                  })}
                </ul>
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
                <SectionHeader title="Active" count={activeThreads.length} />
                {displayProjects.length === 0 &&
                noProjectThreads === undefined &&
                activeThreads.length === 0 ? (
                  <p className="px-2 text-xs text-muted-foreground">
                    No projects yet.
                  </p>
                ) : (
                  activeThreads.map((thread) =>
                    renderThreadRow(thread, projectForThread(thread), true),
                  )
                )}
              </section>
              {workingShelf && workingThreads.length > 0 ? (
                <section
                  aria-label="Working"
                  data-inbox-section="working"
                  className="flex flex-col gap-0.5"
                >
                  <SectionHeader
                    title="Working"
                    count={workingThreads.length}
                  />
                  {workingThreads.map((thread) =>
                    renderThreadRow(thread, projectForThread(thread), true),
                  )}
                </section>
              ) : null}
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
              aria-label="Archived"
              data-inbox-section="archived"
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
                  Archived <span aria-hidden="true">{archivedList.length}</span>
                </span>
              </button>
              {archivedCollapsed ? null : archivedList.length === 0 ? (
                <p className="px-2 text-xs text-muted-foreground">
                  No archived threads.
                </p>
              ) : (
                <>
                  {visibleArchived.map((thread) =>
                    renderThreadRow(
                      thread,
                      projectForThread(thread),
                      true,
                      archivedFromFallback ? "Archived thread" : undefined,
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
            </section>
          }
        </>
      )}
      {projectActionError ? (
        <p role="alert" className="px-2 text-[11px] text-danger">
          {projectActionError}
        </p>
      ) : null}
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
