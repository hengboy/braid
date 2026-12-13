import type { SubagentSummary, Turn, Workspace } from "@braid/protocol-ts";
import {
  ChevronDown,
  ChevronRight,
  Coins,
  FileDiff,
  GitBranch,
  Laptop,
  type LucideIcon,
} from "lucide-react";
import { useState } from "react";
import {
  formatElapsed,
  SubagentStatusDot,
} from "@/components/agentic/subagent-row";
import { Badge } from "@/components/ui/badge";
import { formatTokenNumber } from "@/lib/usage";
import { cn } from "@/lib/utils";
import type { HostConnectionStatus } from "../hosts";
import type { SessionChangeTotals } from "./useSessionChanges";

export type SessionContextPanelProps = {
  /** Display name of the host this conversation runs on. */
  hostName: string;
  /** Connection state of that host; absent keeps the neutral tone. */
  hostStatus?: HostConnectionStatus;
  /** Checkout the selected thread bound; absent hides the Workspace section. */
  workspace?: Workspace | null;
  /**
   * Live uncommitted totals of that checkout; absent, `null` or a zero-file
   * diff hides the `Changes` section.
   */
  changes?: SessionChangeTotals | null;
  /** Opens or focuses the checkout's diff tab in the right-hand workbench. */
  onOpenChanges?: () => void;
  /** Turns of the selected conversation whose usage rolls into the total. */
  turns: Turn[];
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

type TokenTotals = {
  input: number;
  output: number;
  total: number;
};

function tokenTotals(turns: Turn[]): TokenTotals {
  return turns.reduce<TokenTotals>(
    (sum, turn) => {
      const usage = turn.usage;
      if (!usage) {
        return sum;
      }
      return {
        input: sum.input + (usage.input_tokens ?? 0),
        output: sum.output + (usage.output_tokens ?? 0),
        total: sum.total + (usage.total_tokens ?? 0),
      };
    },
    { input: 0, output: 0, total: 0 },
  );
}

/** One icon-led row of the card; the value sits at the numeric right edge. */
function ContextRow({
  icon: Icon,
  label,
  value,
  title,
  testId,
}: {
  icon: LucideIcon;
  label: string;
  value: string;
  title?: string;
  testId?: string;
}) {
  return (
    <div className="flex min-w-0 items-center gap-1.5 px-2.5 py-2 text-xs">
      <Icon
        aria-hidden="true"
        className="size-3.5 shrink-0 text-muted-foreground"
      />
      <span className="text-muted-foreground">{label}</span>
      <span
        data-testid={testId}
        title={title}
        className="ml-auto min-w-0 truncate text-foreground tabular-nums"
      >
        {value}
      </span>
    </div>
  );
}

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
 * Read-only session context card pinned above the conversation. It names the
 * host and its status, names the bound checkout by its branch (or by the
 * branch an isolated worktree grew from), totals the conversation's token
 * usage, shows the checkout's live uncommitted `Changes` totals whenever that
 * diff has any file, and surfaces the child runs: running ones stay listed
 * while every finished run folds into a collapsed `History (N)` disclosure. The card never
 * scrolls the conversation and never owns `data-primary-scroll`; only its
 * expanded history is bounded.
 */
export function SessionContextPanel({
  hostName,
  hostStatus,
  workspace,
  changes,
  onOpenChanges,
  turns,
  subagents,
  onOpenSubagent,
}: SessionContextPanelProps) {
  const [historyOpen, setHistoryOpen] = useState(false);
  const totals = tokenTotals(turns);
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

      <div className="border-t border-border">
        <ContextRow
          icon={Coins}
          label="Tokens"
          value={formatTokenNumber(totals.total)}
          title={`Input ${formatTokenNumber(totals.input)} · Output ${formatTokenNumber(totals.output)} · Total ${formatTokenNumber(totals.total)}`}
          testId="session-context-tokens"
        />
      </div>

      {changes && changes.files > 0 ? (
        <div
          className="border-t border-border"
          data-testid="session-context-changes"
        >
          <button
            type="button"
            data-testid="session-context-changes-open"
            title="Open in Review"
            onClick={onOpenChanges}
            className="flex w-full cursor-pointer flex-col text-left transition-colors hover:bg-surface-muted focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus"
          >
            <div className="flex min-w-0 items-center gap-1.5 px-2.5 py-2">
              <span className="text-xs font-semibold text-foreground">
                Changes
              </span>
              <Badge
                tone="warning"
                data-testid="session-context-changes-status"
                className="ml-auto px-1.5 py-0 text-[0.6rem]"
              >
                Uncommitted
              </Badge>
            </div>
            <div className="flex min-w-0 items-center gap-1.5 px-2.5 pb-2 text-xs">
              <FileDiff
                aria-hidden="true"
                className="size-3.5 shrink-0 text-muted-foreground"
              />
              <span className="text-muted-foreground">
                {changes.files === 1 ? "1 file" : `${changes.files} files`}
              </span>
              <span className="ml-auto flex shrink-0 items-center gap-1.5 tabular-nums">
                <span
                  data-testid="session-context-changes-additions"
                  className="text-success"
                >
                  +{changes.additions}
                </span>
                <span
                  data-testid="session-context-changes-deletions"
                  className="text-danger"
                >
                  -{changes.deletions}
                </span>
              </span>
            </div>
          </button>
        </div>
      ) : null}

      {workspace && badge && workspace.kind !== "unknown" ? (
        <div
          className="border-t border-border"
          data-testid="session-context-workspace"
        >
          <div className="flex min-w-0 items-center gap-1.5 px-2.5 py-2">
            <span className="text-xs font-semibold text-foreground">
              Workspace
            </span>
            <Badge
              tone={badge.tone}
              data-testid="session-context-workspace-kind"
              className="ml-auto px-1.5 py-0 text-[0.6rem]"
            >
              {badge.label}
            </Badge>
          </div>
          {worktreeBase ? (
            <div className="flex min-w-0 items-center gap-1.5 px-2.5 pb-2 text-xs">
              <GitBranch
                aria-hidden="true"
                className="size-3.5 shrink-0 text-muted-foreground"
              />
              <span
                data-testid="session-context-worktree"
                title={`${branchName || "No branch"} · ${workspace.worktree_path}`}
                className="min-w-0 truncate font-mono text-[0.7rem] text-foreground"
              >
                {`From ${worktreeBase}`}
                <span className="text-muted-foreground"> (worktree)</span>
              </span>
            </div>
          ) : (
            <div className="flex min-w-0 items-center gap-1.5 px-2.5 pb-2 text-xs">
              <GitBranch
                aria-hidden="true"
                className="size-3.5 shrink-0 text-muted-foreground"
              />
              <span
                data-testid="session-context-branch"
                title={branchName || undefined}
                className="min-w-0 truncate font-mono text-[0.7rem] text-foreground"
              >
                {branchName || "No branch"}
              </span>
            </div>
          )}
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
