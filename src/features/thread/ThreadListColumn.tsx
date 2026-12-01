import { NO_PROJECT_ID } from "@braid/client-runtime";
import type { Project, Thread } from "@braid/protocol-ts";
import { ChevronDown, ChevronRight, Folder } from "lucide-react";
import { useEffect, useState } from "react";
import { cn } from "@/lib/utils";
import { ThreadRow } from "./ThreadRow";

export { formatRelativeActivity } from "./ThreadRow";

const MINUTE_MS = 60_000;

/** How a new thread selects its checkout. */
export type NewThreadWorkspaceMode = "auto" | "worktree" | "main";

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
  collapsedProjectIds,
  onToggleProjectCollapsed,
  hideHeading = false,
  noProjectThreads,
  noProjectProject,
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
      : Object.keys(grouped).map((projectId) => ({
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

  return (
    <section aria-label="Threads" className="flex w-full flex-col gap-1.5">
      {hideHeading ? null : (
        <h2 className="px-2 text-[0.65rem] font-semibold tracking-widest text-muted-foreground uppercase">
          Projects
        </h2>
      )}
      {displayProjects.length === 0 ? (
        <p className="px-2 text-xs text-muted-foreground">No projects yet.</p>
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
              <li key={project.project_id} className="flex flex-col">
                <button
                  type="button"
                  data-project-id={project.project_id}
                  aria-label={project.name}
                  aria-current={selected ? "true" : undefined}
                  aria-expanded={!collapsed}
                  onClick={() => {
                    if (collapsed) {
                      setCollapsed(project.project_id, false);
                      onSelectProject?.(project.project_id);
                      return;
                    }
                    setCollapsed(project.project_id, true);
                  }}
                  className={cn(
                    "flex w-full items-center gap-2 rounded-md px-2 py-1.5 text-left text-sm transition-colors",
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
                  <span className="min-w-0 flex-1 truncate">
                    {project.name}
                  </span>
                  <span
                    aria-hidden="true"
                    className="shrink-0 text-xs text-muted-foreground"
                  >
                    {projectThreads.length}
                  </span>
                </button>
                {collapsed ? null : (
                  <div className="mt-1 mb-1 ml-4 flex flex-col gap-1 border-l border-border pl-2">
                    {projectThreads.length === 0 ? (
                      <p className="px-1 text-xs text-muted-foreground">
                        No conversations yet.
                      </p>
                    ) : (
                      projectThreads.map((thread) =>
                        renderThreadRow(thread, project),
                      )
                    )}
                  </div>
                )}
              </li>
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
    </section>
  );
}
