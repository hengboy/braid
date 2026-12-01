import type {
  Project,
  PullRequestRecord,
  Thread,
  Workspace,
} from "@braid/protocol-ts";
import { Folder } from "lucide-react";
import { Badge } from "@/components/ui/badge";
import { Checkbox } from "@/components/ui/checkbox";
import { cn } from "@/lib/utils";
import { PullRequestBadges, ThreadStatusBadge } from "./ThreadWorkspace";

/** How a new thread selects its checkout. */
export type NewThreadWorkspaceMode = "auto" | "worktree" | "main";

export type ThreadListColumnProps = {
  /** Projects in display order; the selected one expands its threads. */
  projects?: Project[];
  /** Threads of every project, keyed by project id. */
  threadsByProject?: Record<string, Thread[]>;
  /** Optional flat thread list, grouped by project when no map is supplied. */
  threads?: Thread[];
  selectedProjectId: string | null;
  selectedThreadId?: string | null;
  onSelectProject?: (projectId: string) => void;
  onSelectThread?: (threadId: string) => void;
  onNewThread?: (mode: NewThreadWorkspaceMode) => void;
  /** Persists the selected project's isolated-worktree default. */
  onToggleAutoWorktree?: (projectId: string, enabled: boolean) => void;
  /** Queued turn count per thread id. */
  queuedCounts?: Record<string, number>;
  /** Workspaces of the selected project, used for branch badges. */
  workspaces?: Workspace[];
  /** Known pull request stacks per thread id; absent or empty stays silent. */
  pullRequestsByThread?: Record<string, PullRequestRecord[]>;
  /** Requests a manual PR re-sync for the given thread. */
  onRefreshPullRequests?: (threadId: string) => void;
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
 * count and expands in place when selected, revealing the auto-worktree policy
 * and one card per thread carrying its status, branch and pull-request tags.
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
  queuedCounts,
  workspaces = [],
  pullRequestsByThread,
  onRefreshPullRequests,
}: ThreadListColumnProps) {
  const grouped = threadsByProject ?? groupByProject(threads);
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
  const byWorkspace = new Map(
    workspaces.map((workspace) => [workspace.workspace_id, workspace] as const),
  );
  return (
    <section aria-label="Threads" className="flex w-full flex-col gap-1.5">
      <h2 className="px-2 text-[0.65rem] font-semibold tracking-widest text-muted-foreground uppercase">
        Projects
      </h2>
      {displayProjects.length === 0 ? (
        <p className="px-2 text-xs text-muted-foreground">No projects yet.</p>
      ) : (
        <ul className="flex flex-col gap-0.5">
          {displayProjects.map((project) => {
            const selected = project.project_id === selectedProjectId;
            const projectThreads = grouped[project.project_id] ?? [];
            return (
              <li key={project.project_id} className="flex flex-col">
                <button
                  type="button"
                  data-project-id={project.project_id}
                  aria-label={project.name}
                  aria-current={selected ? "true" : undefined}
                  onClick={() => onSelectProject?.(project.project_id)}
                  className={cn(
                    "flex w-full items-center gap-2 rounded-md px-2 py-1.5 text-left text-sm transition-colors",
                    "focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus",
                    selected
                      ? "bg-surface-muted font-medium text-foreground"
                      : "text-muted-foreground hover:bg-surface-muted/60 hover:text-foreground",
                  )}
                >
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
                {selected ? (
                  <div className="mt-1 mb-1 ml-4 flex flex-col gap-1 border-l border-border pl-2">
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
                    {projectThreads.length === 0 ? (
                      <p className="px-1 text-xs text-muted-foreground">
                        No conversations yet.
                      </p>
                    ) : (
                      projectThreads.map((thread) => {
                        const workspace = byWorkspace.get(thread.workspace_id);
                        const queued = queuedCounts?.[thread.thread_id] ?? 0;
                        const threadSelected =
                          thread.thread_id === selectedThreadId;
                        const title = thread.title.trim() || "New thread";
                        return (
                          <article
                            key={thread.thread_id}
                            data-thread-card
                            aria-label={title}
                            aria-current={threadSelected ? "true" : undefined}
                            className={cn(
                              "rounded-md px-2 py-1.5 transition-colors",
                              threadSelected
                                ? "bg-surface-muted"
                                : "hover:bg-surface-muted/50",
                            )}
                          >
                            <div className="flex min-w-0 flex-wrap items-center gap-x-1.5 gap-y-1">
                              <button
                                type="button"
                                onClick={() =>
                                  onSelectThread?.(thread.thread_id)
                                }
                                className={cn(
                                  "min-w-24 flex-1 truncate text-left text-sm",
                                  "focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus",
                                  threadSelected
                                    ? "font-medium text-foreground"
                                    : "text-muted-foreground",
                                )}
                              >
                                {title}
                              </button>
                              <span className="flex shrink-0 flex-wrap items-center justify-end gap-1">
                                <ThreadStatusBadge status={thread.status} />
                                {thread.queue_held ? (
                                  <Badge tone="warning">Queue held</Badge>
                                ) : null}
                                {queued > 0 ? (
                                  <Badge tone="info">{queued} queued</Badge>
                                ) : null}
                                {workspace?.branch_name ? (
                                  <Badge tone="success">
                                    {workspace.branch_name}
                                  </Badge>
                                ) : null}
                                {workspace?.status === "cleaned" ? (
                                  <Badge tone="neutral">cleaned</Badge>
                                ) : null}
                              </span>
                            </div>
                            {pullRequestsByThread?.[thread.thread_id]
                              ?.length ? (
                              <div className="mt-1">
                                <PullRequestBadges
                                  pullRequests={
                                    pullRequestsByThread[thread.thread_id]
                                  }
                                  onRefresh={
                                    onRefreshPullRequests
                                      ? () =>
                                          onRefreshPullRequests(
                                            thread.thread_id,
                                          )
                                      : undefined
                                  }
                                />
                              </div>
                            ) : null}
                          </article>
                        );
                      })
                    )}
                  </div>
                ) : null}
              </li>
            );
          })}
        </ul>
      )}
    </section>
  );
}
