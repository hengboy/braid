import type { PullRequestRecord, Thread, Workspace } from "@braid/protocol-ts";
import { useState } from "react";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { cn } from "@/lib/utils";
import { PullRequestBadges, ThreadStatusBadge } from "./ThreadWorkspace";

/** How a new thread selects its checkout. */
export type NewThreadWorkspaceMode = "auto" | "worktree" | "main";

export type ThreadListColumnProps = {
  threads: Thread[];
  selectedThreadId: string | null;
  selectedProjectId: string | null;
  onSelectThread: (threadId: string) => void;
  onNewThread: (mode: NewThreadWorkspaceMode) => void;
  /** Queued turn count per thread id. */
  queuedCounts?: Record<string, number>;
  /** Workspaces of the selected project, used for branch badges. */
  workspaces?: Workspace[];
  /** Known pull request stacks per thread id; absent or empty stays silent. */
  pullRequestsByThread?: Record<string, PullRequestRecord[]>;
  /** Requests a manual PR re-sync for the given thread. */
  onRefreshPullRequests?: (threadId: string) => void;
};

const MODES: { value: NewThreadWorkspaceMode; label: string }[] = [
  { value: "auto", label: "Auto (project policy)" },
  { value: "worktree", label: "Isolated worktree" },
  { value: "main", label: "Main checkout" },
];

/**
 * Middle workbench pane: the threads of the selected project with their live
 * status, queue depth and worktree branch, plus the workspace mode used by the
 * next new thread.
 */
export function ThreadListColumn({
  threads,
  selectedThreadId,
  selectedProjectId,
  onSelectThread,
  onNewThread,
  queuedCounts,
  workspaces = [],
  pullRequestsByThread,
  onRefreshPullRequests,
}: ThreadListColumnProps) {
  const [mode, setMode] = useState<NewThreadWorkspaceMode>("auto");
  const byWorkspace = new Map(
    workspaces.map((workspace) => [workspace.workspace_id, workspace] as const),
  );

  return (
    <aside
      aria-label="Threads"
      className="flex h-full min-h-0 w-full flex-col gap-2 border-r border-border bg-surface/40 p-3"
    >
      <div className="flex items-center justify-between gap-2">
        <h2 className="text-xs font-semibold tracking-wide text-muted-foreground uppercase">
          Threads
        </h2>
        {selectedProjectId ? (
          <Button size="sm" onClick={() => onNewThread(mode)}>
            New Thread
          </Button>
        ) : null}
      </div>

      {selectedProjectId ? (
        <label className="flex flex-col gap-1 text-xs text-muted-foreground">
          <span>Workspace mode</span>
          <select
            aria-label="Workspace mode"
            className={cn(
              "h-8 rounded-md border border-border bg-surface px-2 text-xs text-foreground",
              "focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-accent",
            )}
            value={mode}
            onChange={(event) =>
              setMode(event.target.value as NewThreadWorkspaceMode)
            }
          >
            {MODES.map((option) => (
              <option key={option.value} value={option.value}>
                {option.label}
              </option>
            ))}
          </select>
        </label>
      ) : null}

      {threads.length === 0 ? (
        <p className="text-xs text-muted-foreground">No threads yet.</p>
      ) : (
        <ul className="flex min-h-0 flex-col gap-1 overflow-y-auto">
          {threads.map((thread) => {
            const workspace = byWorkspace.get(thread.workspace_id);
            const queued = queuedCounts?.[thread.thread_id] ?? 0;
            return (
              <li key={thread.thread_id} className="flex flex-col gap-1">
                <button
                  type="button"
                  onClick={() => onSelectThread(thread.thread_id)}
                  aria-current={
                    thread.thread_id === selectedThreadId ? "true" : undefined
                  }
                  className={cn(
                    "w-full truncate rounded-md px-2 py-1 text-left text-sm",
                    "focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-accent",
                    thread.thread_id === selectedThreadId
                      ? "bg-accent/10 font-medium text-foreground"
                      : "text-foreground hover:bg-surface-muted",
                  )}
                >
                  {thread.title.trim() || "New thread"}
                </button>
                <div className="flex flex-wrap items-center gap-1 px-2">
                  <ThreadStatusBadge status={thread.status} />
                  {thread.queue_held ? (
                    <Badge tone="warning">Queue held</Badge>
                  ) : null}
                  {queued > 0 ? (
                    <Badge tone="info">{queued} queued</Badge>
                  ) : null}
                  {workspace?.branch_name ? (
                    <Badge tone="success">{workspace.branch_name}</Badge>
                  ) : null}
                  {workspace?.status === "cleaned" ? (
                    <Badge tone="neutral">cleaned</Badge>
                  ) : null}
                </div>
                <div className="px-2">
                  <PullRequestBadges
                    pullRequests={pullRequestsByThread?.[thread.thread_id]}
                    onRefresh={
                      onRefreshPullRequests
                        ? () => onRefreshPullRequests(thread.thread_id)
                        : undefined
                    }
                  />
                </div>
              </li>
            );
          })}
        </ul>
      )}
    </aside>
  );
}
