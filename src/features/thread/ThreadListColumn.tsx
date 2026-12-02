import { NO_PROJECT_ID } from "@braid/client-runtime";
import type { Project, Thread, ThreadSearchResult } from "@braid/protocol-ts";
import { ChevronDown, ChevronRight, Folder, Plus } from "lucide-react";
import { type ReactNode, useEffect, useRef, useState } from "react";
import { Button } from "@/components/ui/button";
import { Dialog } from "@/components/ui/dialog";
import { cn } from "@/lib/utils";
import { ProjectActionsMenu } from "./ProjectActionsMenu";
import { ThreadRow } from "./ThreadRow";
import { ThreadSearchResults } from "./ThreadSearchResults";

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

type ProjectRowProps = {
  project: Project;
  projectThreads: Thread[];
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
};

/**
 * One project row: the select/toggle button plus its sibling conversation
 * list. Hovering or focusing any part of the row reveals a New Thread control
 * and the project actions menu beside the select button.
 */
function ProjectRow({
  project,
  projectThreads,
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
          // Pressing the row itself dismisses its transient hover controls;
          // the pointer remains inside, so only a fresh entry reveals them.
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
            {projectThreads.length}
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
            {projectThreads.length === 0 ? (
              <p className="px-1 text-xs text-muted-foreground">
                No conversations yet.
              </p>
            ) : (
              projectThreads.map((thread) => renderThreadRow(thread, project))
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

/**
 * Grouped projects region of the sidebar. Each project row reports its thread
 * count and toggles independently, revealing one compact conversation row per
 * thread with its title and last-activity age.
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
  onArchiveThread,
  onUnarchiveThread,
  onRenameThread,
  onDeleteThread,
}: ThreadListColumnProps) {
  const grouped = threadsByProject ?? groupByProject(threads);
  const [nowMs, setNowMs] = useState(() => Date.now());
  const [localCollapsed, setLocalCollapsed] = useState<Record<string, boolean>>(
    {},
  );
  const [archivedCollapsed, setArchivedCollapsed] = useState(false);

  // The relative ages advance without a reload, so one shared minute tick is
  // enough for every visible row.
  useEffect(() => {
    const timer = setInterval(() => setNowMs(Date.now()), MINUTE_MS);
    return () => clearInterval(timer);
  }, []);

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

  const renderThreadRow = (thread: Thread, project: Project) => (
    <ThreadRow
      key={thread.thread_id}
      thread={thread}
      projectId={project.project_id}
      projectName={project.name}
      projectPath={project.root_path}
      selected={thread.thread_id === selectedThreadId}
      nowMs={nowMs}
      onSelect={onSelectThread}
      onArchive={onArchiveThread}
      onUnarchive={onUnarchiveThread}
      onRename={onRenameThread}
      onDelete={onDeleteThread}
    />
  );

  // An archived row keeps its project grouping for the copy actions and the
  // rows it returns to; a project the sidebar does not list still resolves to a
  // stable named placeholder instead of disappearing.
  const projectForThread = (thread: Thread): Project =>
    projects.find((project) => project.project_id === thread.project_id) ??
    (thread.project_id === NO_PROJECT_ID && noProjectProject
      ? noProjectProject
      : {
          project_id: thread.project_id,
          name:
            thread.project_id === NO_PROJECT_ID
              ? "No Project"
              : thread.project_id,
          root_path: "",
          default_branch: "main",
          created_at: 0,
          updated_at: 0,
        });

  const archivedRows = [...(archivedThreads ?? [])].sort(
    (left, right) => right.updated_at - left.updated_at,
  );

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
          {displayProjects.length === 0 ? (
            <p className="px-2 text-xs text-muted-foreground">
              No projects yet.
            </p>
          ) : (
            <ul className="flex flex-col gap-0.5">
              {displayProjects.map((project) => {
                const selected = project.project_id === selectedProjectId;
                const collapsed = collapsedMap[project.project_id] === true;
                // Newest activity first; a stable sort keeps equal ages in the
                // order the host reported them.
                const projectThreads = [
                  ...(grouped[project.project_id] ?? []),
                ].sort((left, right) => right.updated_at - left.updated_at);
                return (
                  <ProjectRow
                    key={project.project_id}
                    project={project}
                    projectThreads={projectThreads}
                    selected={selected}
                    collapsed={collapsed}
                    showRevealInFinder={showRevealInFinder}
                    onSelectProject={onSelectProject}
                    onToggleCollapsed={setCollapsed}
                    onCreateThread={onCreateThread}
                    onOpenSettings={onOpenProjectSettings}
                    onDeleteProject={onDeleteProject}
                    onRevealProject={onRevealProject}
                    renderThreadRow={renderThreadRow}
                  />
                );
              })}
            </ul>
          )}
          {noProjectThreads !== undefined ? (
            <section
              aria-label="No Project"
              className="mt-2 flex flex-col gap-1 border-t border-border pt-2"
            >
              <h2 className="px-2 text-[0.65rem] font-semibold tracking-widest text-muted-foreground uppercase">
                No Project
              </h2>
              {[...noProjectThreads]
                .sort((left, right) => right.updated_at - left.updated_at)
                .map((thread) =>
                  renderThreadRow(
                    thread,
                    noProjectProject ?? {
                      project_id: NO_PROJECT_ID,
                      name: "No Project",
                      root_path: "",
                      default_branch: "main",
                      created_at: 0,
                      updated_at: 0,
                    },
                  ),
                )}
            </section>
          ) : null}
          {archivedThreads === undefined ? null : (
            <section
              aria-label="Archived"
              className="mt-2 flex flex-col gap-1 border-t border-border pt-2"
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
                <span className="min-w-0 flex-1 truncate">Archived</span>
                <span
                  aria-hidden="true"
                  className="shrink-0 text-xs text-muted-foreground"
                >
                  {archivedRows.length}
                </span>
              </button>
              {archivedCollapsed ? null : archivedRows.length === 0 ? (
                <p className="px-2 text-xs text-muted-foreground">
                  No archived threads.
                </p>
              ) : (
                archivedRows.map((thread) =>
                  renderThreadRow(thread, projectForThread(thread)),
                )
              )}
            </section>
          )}
        </>
      )}
    </section>
  );
}
