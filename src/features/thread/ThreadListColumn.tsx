import type { Project, Thread } from "@braid/protocol-ts";
import { ChevronDown, ChevronRight, Folder } from "lucide-react";
import { useEffect, useState } from "react";
import { Checkbox } from "@/components/ui/checkbox";
import { cn } from "@/lib/utils";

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
  /** Persists the project's isolated-worktree default. */
  onToggleAutoWorktree?: (projectId: string, enabled: boolean) => void;
  /** Collapsed project ids; an absent id renders expanded. */
  collapsedProjectIds?: Record<string, boolean>;
  /** Persists one project's collapsed state. */
  onToggleProjectCollapsed?: (projectId: string, collapsed: boolean) => void;
  /** Hides the section heading when a parent header already names the list. */
  hideHeading?: boolean;
};

const MONTHS = [
  "Jan",
  "Feb",
  "Mar",
  "Apr",
  "May",
  "Jun",
  "Jul",
  "Aug",
  "Sep",
  "Oct",
  "Nov",
  "Dec",
] as const;

const MINUTE_MS = 60_000;
const HOUR_MS = 3_600_000;
const DAY_MS = 86_400_000;

/**
 * Formats a thread's last activity as a compact age. A missing timestamp
 * renders nothing, a future or sub-minute one renders `now`, and anything older
 * than a week renders its local calendar date.
 */
export function formatRelativeActivity(
  updatedAt: number,
  nowMs: number,
): string {
  if (!Number.isFinite(updatedAt) || updatedAt <= 0) {
    return "";
  }
  const diff = nowMs - updatedAt;
  if (diff < MINUTE_MS) {
    return "now";
  }
  if (diff < HOUR_MS) {
    return `${Math.floor(diff / MINUTE_MS)}m`;
  }
  if (diff < DAY_MS) {
    return `${Math.floor(diff / HOUR_MS)}h`;
  }
  if (diff < 7 * DAY_MS) {
    return `${Math.floor(diff / DAY_MS)}d`;
  }
  const updated = new Date(updatedAt);
  const now = new Date(nowMs);
  const label = `${MONTHS[updated.getMonth()]} ${updated.getDate()}`;
  return updated.getFullYear() === now.getFullYear()
    ? label
    : `${label}, ${updated.getFullYear()}`;
}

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
 * count and toggles independently, revealing one compact card per conversation
 * that carries only its title and last-activity age.
 */
export function ThreadListColumn({
  projects = [],
  threadsByProject,
  threads,
  selectedProjectId,
  selectedThreadId,
  onSelectProject,
  onSelectThread,
  onToggleAutoWorktree,
  collapsedProjectIds,
  onToggleProjectCollapsed,
  hideHeading = false,
}: ThreadListColumnProps) {
  const grouped = threadsByProject ?? groupByProject(threads);
  const [nowMs, setNowMs] = useState(() => Date.now());
  const [localCollapsed, setLocalCollapsed] = useState<Record<string, boolean>>(
    {},
  );

  // The relative ages advance without a reload, so one shared minute tick is
  // enough for every visible card.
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
                    {selected ? (
                      <label
                        className="flex items-center gap-1.5 px-1 py-0.5 text-xs text-muted-foreground"
                        htmlFor={`auto-worktree-${project.project_id}`}
                      >
                        <Checkbox
                          id={`auto-worktree-${project.project_id}`}
                          aria-label={`Auto worktree for ${project.name}`}
                          checked={project.auto_worktree === true}
                          onCheckedChange={(checked) =>
                            onToggleAutoWorktree?.(project.project_id, checked)
                          }
                        />
                        <span className="truncate">Auto worktree</span>
                      </label>
                    ) : null}
                    {projectThreads.length === 0 ? (
                      <p className="px-1 text-xs text-muted-foreground">
                        No conversations yet.
                      </p>
                    ) : (
                      projectThreads.map((thread) => {
                        const threadSelected =
                          thread.thread_id === selectedThreadId;
                        const title = thread.title.trim() || "New thread";
                        const activity = formatRelativeActivity(
                          thread.updated_at,
                          nowMs,
                        );
                        return (
                          <article
                            key={thread.thread_id}
                            data-thread-card
                            aria-label={title}
                            aria-current={threadSelected ? "true" : undefined}
                            className={cn(
                              "rounded-md transition-colors",
                              threadSelected
                                ? "bg-surface-muted"
                                : "hover:bg-surface-muted/50",
                            )}
                          >
                            <button
                              type="button"
                              aria-label={title}
                              onClick={() =>
                                onSelectThread?.(
                                  thread.thread_id,
                                  project.project_id,
                                )
                              }
                              className={cn(
                                "flex w-full items-center gap-2 px-2 py-1.5 text-left text-sm",
                                "focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus",
                                threadSelected
                                  ? "font-medium text-foreground"
                                  : "text-muted-foreground",
                              )}
                            >
                              <span className="min-w-0 flex-1 truncate">
                                {title}
                              </span>
                              {activity ? (
                                <span
                                  className="shrink-0 text-[11px] tabular-nums text-muted-foreground"
                                  title={new Date(
                                    thread.updated_at,
                                  ).toLocaleString()}
                                >
                                  {activity}
                                </span>
                              ) : null}
                            </button>
                          </article>
                        );
                      })
                    )}
                  </div>
                )}
              </li>
            );
          })}
        </ul>
      )}
    </section>
  );
}
