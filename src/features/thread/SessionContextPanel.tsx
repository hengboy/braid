import type { SubagentSummary, Workspace } from "@braid/protocol-ts";
import {
  ChevronDown,
  ChevronRight,
  FileDiff,
  GitBranch,
  GitFork,
  Laptop,
} from "lucide-react";
import { useState } from "react";
import { CopyButton } from "@/components/agentic/copy-button";
import {
  formatElapsed,
  SubagentStatusDot,
} from "@/components/agentic/subagent-row";
import { Badge } from "@/components/ui/badge";
import { cn } from "@/lib/utils";
import type { HostConnectionStatus } from "../hosts";
import { formatRelativeActivity } from "./ThreadRow";
import type { SessionPushPreview } from "./usePushPreview";
import type { SessionChangeTotals } from "./useSessionChanges";

export type SessionContextPanelProps = {
  /** Display name of the host this conversation runs on. */
  hostName: string;
  /** Connection state of that host; absent keeps the neutral tone. */
  hostStatus?: HostConnectionStatus;
  /** Checkout the selected thread bound; absent hides the Workspace section. */
  workspace?: Workspace | null;
  /**
   * Live uncommitted totals of that checkout; absent or `null` renders zero
   * totals. The row itself stays visible for any reported Git checkout so the
   * card's layout does not jump when a session has no changes.
   */
  changes?: SessionChangeTotals | null;
  /** Opens or focuses the checkout's diff tab in the right-hand workbench. */
  onOpenChanges?: () => void;
  /** Origin remote URL of the project; absent hides the Push Repository row. */
  remoteUrl?: string | null;
  /**
   * Commits the checkout would push to its origin; absent hides the Push
   * Repository row.
   */
  push?: SessionPushPreview | null;
  /** Child runs the selected thread launched. */
  subagents: SubagentSummary[];
  /** Opens or focuses one child run in the right-hand workbench panel. */
  onOpenSubagent: (subagentId: string, title?: string) => void;
};

/** Tone of the read-only host status dot. */
const HOST_STATUS_TONE: Record<HostConnectionStatus, string> = {
  connected: "bg-success",
  connecting: "bg-warning",
  reconnecting: "bg-warning",
  incompatible: "bg-danger",
  offline: "bg-muted-foreground",
};

const HOST_STATUS_LABEL: Record<HostConnectionStatus, string> = {
  connected: "Connected",
  connecting: "Connecting",
  reconnecting: "Reconnecting",
  incompatible: "Incompatible",
  offline: "Offline",
};

/** Badge copy and tone of the checkout the conversation is bound to. */
function workspaceBadge(workspace: Workspace): {
  label: string;
  tone: "neutral" | "info" | "warning";
} {
  if (workspace.status === "cleaned") {
    return { label: "Cleaned", tone: "warning" };
  }
  if (workspace.status === "archived") {
    return { label: "Archived", tone: "warning" };
  }
  if (workspace.kind === "worktree") {
    return { label: "Isolated", tone: "info" };
  }
  if (workspace.kind === "main") {
    return { label: "Main", tone: "neutral" };
  }
  return { label: "Workspace", tone: "neutral" };
}

/** Optional trimmed progress note of a running child. */
function runningProgress(run: SubagentSummary): string | null {
  const progress = run.progress?.trim();
  return progress ? progress : null;
}

function historyTime(run: SubagentSummary): number {
  return run.finished_at ?? run.started_at;
}

/**
 * Read-only session context card pinned above the conversation. Every row is
 * one line: it names the host and its status, shows the checkout's live
 * uncommitted `Changes` label and totals for every reported Git checkout, with
 * one status badge that reads `Uncommitted` while the worktree has changes,
 * `Committed` once they are in but still ahead of the origin, and `Pushed`
 * when nothing is left to push, folds the project's origin URL and the commits
 * the checkout would push behind a `Push Repository` disclosure, names the
 * bound checkout by its branch (or by the branch an isolated worktree grew
 * from), and surfaces the child runs: running ones stay listed while every
 * finished run folds into a collapsed `History (N)` disclosure. The card never
 * scrolls the conversation and never owns `data-primary-scroll`; only its
 * expanded history and commit list are bounded.
 */
export function SessionContextPanel({
  hostName,
  hostStatus,
  workspace,
  changes,
  onOpenChanges,
  remoteUrl,
  push,
  subagents,
  onOpenSubagent,
}: SessionContextPanelProps) {
  const [historyOpen, setHistoryOpen] = useState(false);
  const [pushOpen, setPushOpen] = useState(false);
  const remote = remoteUrl?.trim() ?? "";
  const running = subagents.filter((run) => run.status === "running");
  const history = subagents
    .filter((run) => run.status !== "running")
    .sort((a, b) => historyTime(b) - historyTime(a));
  const statusLabel = hostStatus ? HOST_STATUS_LABEL[hostStatus] : "Unknown";
  const statusTone = hostStatus
    ? HOST_STATUS_TONE[hostStatus]
    : "bg-muted-foreground";
  // A cleanup or archive removed the checkout, so the row falls back to the
  // branch it carried. An active worktree is named by the branch it grew from;
  // its own branch and directory stay out of the card.
  const checkoutGone =
    workspace?.status === "cleaned" || workspace?.status === "archived";
  const branchName = workspace?.branch_name?.trim() ?? "";
  const worktreeBase =
    workspace && !checkoutGone && workspace.kind === "worktree"
      ? workspace.base_branch?.trim() || branchName
      : "";
  const badge = workspace ? workspaceBadge(workspace) : null;
  // A reported Git checkout keeps the row even with nothing uncommitted, so a
  // clean session and a just-merged one do not change the card's height.
  const showsChanges =
    workspace?.kind === "worktree" || workspace?.kind === "main";
  const changeTotals = changes ?? { files: 0, additions: 0, deletions: 0 };
  // One badge tracks where the checkout's work sits: still in the worktree,
  // committed but ahead of the origin, or already pushed.
  const changeBadge: {
    label: string;
    tone: "info" | "success" | "warning";
  } =
    changeTotals.files > 0
      ? { label: "Uncommitted", tone: "warning" }
      : // A pending or failed diff read is not proof that the checkout is clean.
        changes != null && push?.state === "ready" && push.ahead === 0
        ? { label: "Pushed", tone: "success" }
        : { label: "Committed", tone: "info" };

  return (
    <div
      data-testid="session-context-panel"
      className="flex w-full flex-col overflow-hidden rounded-card border border-border bg-surface-raised"
    >
      <div className="flex min-w-0 items-center gap-1.5 px-2.5 py-2">
        <Laptop
          aria-hidden="true"
          className="size-3.5 shrink-0 text-muted-foreground"
        />
        <span
          title={hostName}
          className="min-w-0 flex-1 truncate text-xs font-medium text-foreground"
        >
          {hostName}
        </span>
        <span
          role="img"
          aria-label={statusLabel}
          title={statusLabel}
          data-testid="session-context-host-status"
          className={cn("size-1.5 shrink-0 rounded-full", statusTone)}
        />
      </div>

      {showsChanges ? (
        <div
          className="border-t border-border"
          data-testid="session-context-changes"
        >
          <button
            type="button"
            data-testid="session-context-changes-open"
            title="Open in Review"
            onClick={onOpenChanges}
            className="flex w-full cursor-pointer items-center gap-1 px-2.5 py-2 text-left text-xs transition-colors hover:bg-surface-muted focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus"
          >
            <FileDiff
              aria-hidden="true"
              className="size-3.5 shrink-0 text-muted-foreground"
            />
            <span className="text-muted-foreground">Changes</span>
            <Badge
              tone={changeBadge.tone}
              data-testid="session-context-changes-status"
              className="px-1 text-[0.575rem] leading-[13px]"
            >
              {changeBadge.label}
            </Badge>
            <span
              title={`${changeTotals.files} ${changeTotals.files === 1 ? "file" : "files"}`}
              className="min-w-0 truncate text-[11px] text-muted-foreground"
            >
              {changeTotals.files === 1
                ? "1 file"
                : `${changeTotals.files} files`}
            </span>
            <span className="ml-auto flex shrink-0 items-center gap-1.5 tabular-nums">
              <span
                data-testid="session-context-changes-additions"
                className="text-success"
              >
                +{changeTotals.additions}
              </span>
              <span
                data-testid="session-context-changes-deletions"
                className="text-danger"
              >
                -{changeTotals.deletions}
              </span>
            </span>
          </button>
        </div>
      ) : null}

      {remote && push ? (
        <div
          className="border-t border-border"
          data-testid="session-context-push"
        >
          <button
            type="button"
            aria-expanded={pushOpen}
            data-testid="session-context-push-toggle"
            onClick={() => setPushOpen((open) => !open)}
            className="flex w-full cursor-pointer items-center gap-1.5 px-2.5 py-2 text-left text-xs transition-colors hover:bg-surface-muted focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus"
          >
            <GitFork
              aria-hidden="true"
              className="size-3.5 shrink-0 text-muted-foreground"
            />
            <span className="min-w-0 truncate text-xs text-foreground">
              Push Repository
            </span>
            <ChevronRight
              aria-hidden="true"
              className={cn(
                "ml-auto size-3 shrink-0 text-muted-foreground transition-transform",
                pushOpen && "rotate-90",
              )}
            />
          </button>
          {pushOpen ? (
            <div
              data-testid="session-context-push-panel"
              className="mx-2 mb-2 mt-0.5 overflow-hidden rounded-[9px] border border-border bg-surface"
            >
              <div className="flex min-w-0 items-center gap-1.5 px-2.5 pt-2 pb-1.5">
                <span
                  data-testid="session-context-push-url"
                  title={remote}
                  className="min-w-0 truncate font-mono text-[0.7rem] text-foreground"
                >
                  {remote}
                </span>
                <CopyButton
                  text={remote}
                  label="Copy remote URL"
                  iconOnly
                  className="ml-auto shrink-0"
                />
              </div>
              {push.state === "loading" ? (
                <p className="px-2.5 pb-2 text-[0.7rem] text-muted-foreground">
                  Reading commits…
                </p>
              ) : push.state === "error" ? (
                <p className="px-2.5 pb-2 text-[0.7rem] text-muted-foreground">
                  Could not read the push preview.
                </p>
              ) : push.ahead === 0 ? (
                <p className="px-2.5 pb-2 text-[0.7rem] text-muted-foreground">
                  Everything up to date.
                </p>
              ) : (
                <>
                  <p className="px-2.5 pb-1 text-[0.625rem] tracking-wide text-muted-foreground uppercase">
                    {`To push · ${push.ahead} commits`}
                  </p>
                  <ul
                    aria-label="Commits to push"
                    data-testid="session-context-push-commits"
                    className="max-h-[148px] overflow-y-auto overscroll-y-none pb-1.5"
                  >
                    {push.commits.map((commit) => (
                      <li
                        key={commit.sha}
                        className="flex min-w-0 items-center gap-1.5 px-2.5 py-1"
                      >
                        <span className="shrink-0 font-mono text-[0.65rem] text-muted-foreground">
                          {commit.sha}
                        </span>
                        <span
                          title={commit.subject}
                          className="min-w-0 flex-1 truncate text-[0.7rem] text-foreground"
                        >
                          {commit.subject}
                        </span>
                        <span className="shrink-0 text-[0.65rem] text-muted-foreground tabular-nums">
                          {formatRelativeActivity(
                            commit.committed_at,
                            Date.now(),
                          )}
                        </span>
                      </li>
                    ))}
                  </ul>
                  {push.has_more && push.ahead > push.commits.length ? (
                    <p className="px-2.5 pb-1.5 text-[0.65rem] text-muted-foreground">
                      {`+${push.ahead - push.commits.length} more`}
                    </p>
                  ) : null}
                </>
              )}
            </div>
          ) : null}
        </div>
      ) : null}

      {workspace && badge && workspace.kind !== "unknown" ? (
        <div
          className="border-t border-border"
          data-testid="session-context-workspace"
        >
          <div className="flex min-w-0 items-center gap-1.5 px-2.5 py-2 text-xs">
            <GitBranch
              aria-hidden="true"
              className="size-3.5 shrink-0 text-muted-foreground"
            />
            {worktreeBase ? (
              <span
                data-testid="session-context-worktree"
                title={`${branchName || "No branch"} · ${workspace.worktree_path}`}
                className="min-w-0 truncate font-mono text-[0.7rem] text-foreground"
              >
                {`From ${worktreeBase}`}
                <span className="text-muted-foreground"> (worktree)</span>
              </span>
            ) : (
              <span
                data-testid="session-context-branch"
                title={branchName || undefined}
                className="min-w-0 truncate font-mono text-[0.7rem] text-foreground"
              >
                {branchName || "No branch"}
              </span>
            )}
            <Badge
              tone={badge.tone}
              data-testid="session-context-workspace-kind"
              className="ml-auto shrink-0 px-1.5 py-0 text-[0.6rem]"
            >
              {badge.label}
            </Badge>
          </div>
        </div>
      ) : null}

      <div className="border-t border-border">
        <div className="flex items-center gap-1.5 px-2.5 py-2">
          <span className="text-xs font-semibold text-foreground">
            Subagents
          </span>
          {running.length > 0 ? (
            <span className="text-2xs text-muted-foreground">
              {running.length} running
            </span>
          ) : null}
        </div>
        {subagents.length === 0 ? (
          <p className="px-2.5 pb-2 text-xs text-muted-foreground">
            No subagents
          </p>
        ) : (
          <>
            {running.length > 0 ? (
              <ul aria-label="Running subagents" className="flex flex-col">
                {running.map((run) => {
                  const progress = runningProgress(run);
                  return (
                    <li key={run.subagent_id}>
                      <button
                        type="button"
                        data-session-context-running-run={run.subagent_id}
                        title={run.title.trim() || run.subagent_id}
                        onClick={() =>
                          onOpenSubagent(run.subagent_id, run.title)
                        }
                        className={cn(
                          "flex w-full cursor-pointer gap-1.5 rounded-sm px-2.5 py-1.5 text-left transition-colors hover:bg-surface-muted focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus",
                          progress ? "items-start" : "items-center",
                        )}
                      >
                        <span className={progress ? "mt-1 flex" : "flex"}>
                          <SubagentStatusDot run={run} />
                        </span>
                        <span className="flex min-w-0 flex-1 flex-col">
                          <span className="min-w-0 truncate text-xs font-medium text-foreground">
                            {run.title.trim() || run.subagent_id}
                          </span>
                          {progress ? (
                            <span className="min-w-0 truncate text-[0.7rem] text-muted-foreground">
                              {progress}
                            </span>
                          ) : null}
                        </span>
                        <span className="shrink-0 text-[0.7rem] text-muted-foreground tabular-nums">
                          {formatElapsed(run.started_at, run.finished_at)}
                        </span>
                      </button>
                    </li>
                  );
                })}
              </ul>
            ) : null}
            {history.length > 0 ? (
              <div className="border-t border-border">
                <button
                  type="button"
                  aria-expanded={historyOpen}
                  data-session-context-history-toggle
                  onClick={() => setHistoryOpen((open) => !open)}
                  className="flex w-full cursor-pointer items-center gap-1.5 px-2.5 py-1.5 text-left text-xs text-muted-foreground transition-colors hover:bg-surface-muted hover:text-foreground focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus"
                >
                  {historyOpen ? (
                    <ChevronDown
                      aria-hidden="true"
                      className="size-3 shrink-0"
                    />
                  ) : (
                    <ChevronRight
                      aria-hidden="true"
                      className="size-3 shrink-0"
                    />
                  )}
                  History ({history.length})
                </button>
                {historyOpen ? (
                  <ul
                    aria-label="Subagent history"
                    data-session-context-history
                    className="max-h-60 overflow-y-auto overscroll-y-none border-t border-border"
                  >
                    {history.map((run) => (
                      <li key={run.subagent_id}>
                        <button
                          type="button"
                          data-session-context-history-run={run.subagent_id}
                          title={run.title.trim() || run.subagent_id}
                          onClick={() =>
                            onOpenSubagent(run.subagent_id, run.title)
                          }
                          className="flex w-full cursor-pointer items-center gap-1.5 rounded-sm px-2.5 py-1.5 text-left transition-colors hover:bg-surface-muted focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus"
                        >
                          <SubagentStatusDot run={run} />
                          <span className="min-w-0 flex-1 truncate text-xs text-foreground">
                            {run.title.trim() || run.subagent_id}
                          </span>
                          <span className="shrink-0 text-[0.7rem] text-muted-foreground tabular-nums">
                            {formatElapsed(run.started_at, run.finished_at)}
                          </span>
                        </button>
                      </li>
                    ))}
                  </ul>
                ) : null}
              </div>
            ) : null}
          </>
        )}
      </div>
    </div>
  );
}
