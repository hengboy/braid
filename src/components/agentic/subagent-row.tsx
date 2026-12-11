import type { SubagentSummary } from "@braid/protocol-ts";
import { cn } from "@/lib/utils";
import { Badge, type BadgeTone } from "../ui/badge";
import { Button } from "../ui/button";
import { Tooltip } from "../ui/tooltip";
import { AgentLogo } from "./agent-logo";
import { RunningActivity } from "./running-activity";

const STATUS_TONE: Record<
  SubagentSummary["status"],
  { label: string; tone: BadgeTone; dot: string }
> = {
  running: {
    label: "Running",
    tone: "info",
    dot: "bg-accent",
  },
  completed: {
    label: "Completed",
    tone: "success",
    dot: "bg-success",
  },
  failed: {
    label: "Failed",
    tone: "danger",
    dot: "bg-danger",
  },
  cancelled: {
    label: "Stopped",
    tone: "warning",
    dot: "bg-warning",
  },
  unknown: {
    label: "Unknown",
    tone: "neutral",
    dot: "bg-muted-foreground",
  },
};

function statusOf(run: SubagentSummary) {
  return STATUS_TONE[run.status] ?? STATUS_TONE.unknown;
}

/** Label a completed run's activity row carries. */
export function completionLabel(run: SubagentSummary): string {
  if (run.status === "completed") {
    return "Finished";
  }
  if (run.status === "failed") {
    return "Failed";
  }
  if (run.status === "cancelled") {
    return "Stopped";
  }
  return statusOf(run).label;
}

/** Compact wall-clock duration used by rows, groups and the child view. */
export function formatElapsed(
  startedAt: number,
  finishedAt?: number | null,
  now = Date.now(),
): string {
  const start = Number.isFinite(startedAt) ? startedAt : now;
  const end = Number.isFinite(finishedAt ?? Number.NaN)
    ? (finishedAt as number)
    : now;
  const seconds = Math.max(0, Math.round((end - start) / 1000));
  if (seconds < 60) {
    return `${seconds}s`;
  }
  const minutes = Math.floor(seconds / 60);
  const remainder = seconds % 60;
  if (minutes < 60) {
    return `${minutes}m ${remainder}s`;
  }
  const hours = Math.floor(minutes / 60);
  return `${hours}h ${minutes % 60}m`;
}

/** One status marker shared by a single row, a group summary and the child view. */
export function SubagentStatusDot({ run }: { run: SubagentSummary }) {
  const status = statusOf(run);
  if (run.status === "running") {
    return (
      <span
        data-subagent-status
        role="img"
        aria-label={status.label}
        title={status.label}
        className="inline-flex shrink-0 items-center"
      >
        <RunningActivity />
      </span>
    );
  }
  return (
    <span
      data-subagent-status
      role="img"
      aria-label={status.label}
      title={status.label}
      className={cn("inline-block size-2 shrink-0 rounded-full", status.dot)}
    />
  );
}

function progressText(run: SubagentSummary): string {
  const text = run.progress ?? run.result_preview ?? run.title;
  return text?.trim() ? text : "No progress reported yet";
}

/** One child run rendered as a compact card with an open action. */
export function SubagentRow({
  run,
  onOpen,
}: {
  run: SubagentSummary;
  onOpen: () => void;
}) {
  const status = statusOf(run);
  const text = progressText(run);
  return (
    <div
      data-subagent-id={run.subagent_id}
      className="flex min-w-0 items-start gap-2 rounded-md border border-border bg-surface-muted px-2 py-1.5"
    >
      <AgentLogo
        providerId={run.provider}
        className="mt-0.5 size-3.5 shrink-0 text-muted-foreground"
      />
      <div className="flex min-w-0 flex-1 flex-col gap-0.5">
        <div className="flex min-w-0 items-center gap-1.5">
          <SubagentStatusDot run={run} />
          <span className="min-w-0 truncate text-xs font-medium text-foreground">
            {run.title.trim() || "Subagent"}
          </span>
          <span
            data-subagent-elapsed
            className="ml-auto shrink-0 text-[0.7rem] text-muted-foreground"
          >
            {formatElapsed(run.started_at, run.finished_at)}
          </span>
          <Button
            size="sm"
            variant="ghost"
            className="h-6 shrink-0 px-1.5 text-[0.7rem]"
            aria-label={`Open ${run.title.trim() || run.subagent_id}`}
            onClick={onOpen}
          >
            Open
          </Button>
        </div>
        <Tooltip label={text}>
          <p className="truncate text-xs text-muted-foreground">{text}</p>
        </Tooltip>
      </div>
      <Badge tone={status.tone} className="hidden sm:inline-flex">
        {status.label}
      </Badge>
    </div>
  );
}

function aggregateStatus(runs: SubagentSummary[]): string {
  const running = runs.filter((run) => run.status === "running").length;
  const failed = runs.filter((run) => run.status === "failed").length;
  if (running > 0) {
    return `${running} running`;
  }
  if (failed > 0) {
    return `${failed} failed`;
  }
  return `${runs.length} finished`;
}

/** Total wall-clock span a group of runs occupied. */
function groupElapsed(runs: SubagentSummary[]): string {
  if (runs.length === 0) {
    return "0s";
  }
  const startedAt = Math.min(...runs.map((run) => run.started_at));
  const finishedAt = Math.max(
    ...runs.map((run) => run.finished_at ?? Date.now()),
  );
  return formatElapsed(startedAt, finishedAt);
}

/**
 * Stacked summary of the child runs one parent turn launched. It keeps at most
 * three marks visible, reports the aggregate state and expands into the full
 * card list.
 */
export function SubagentGroup({
  runs,
  expanded,
  onToggle,
  onOpen,
}: {
  runs: SubagentSummary[];
  expanded: boolean;
  onToggle: () => void;
  onOpen: (subagentId: string) => void;
}) {
  const aggregate = aggregateStatus(runs);
  const lead = runs[0];
  return (
    <div
      data-subagent-group
      className="flex flex-col gap-1.5 rounded-md border border-border bg-surface-muted px-2 py-1.5"
    >
      <div className="flex min-w-0 flex-wrap items-center gap-1.5">
        <span className="flex shrink-0 -space-x-1">
          {runs.slice(0, 3).map((run) => (
            <AgentLogo
              key={run.subagent_id}
              providerId={run.provider}
              className="size-3.5 rounded-full bg-surface p-0.5 text-muted-foreground ring-1 ring-border"
            />
          ))}
        </span>
        {runs.length > 3 ? (
          <Badge tone="neutral">+{runs.length - 3}</Badge>
        ) : null}
        {lead ? <SubagentStatusDot run={lead} /> : null}
        <span className="text-xs font-medium text-foreground">{aggregate}</span>
        <span
          data-subagent-elapsed
          className="ml-auto shrink-0 text-[0.7rem] text-muted-foreground"
        >
          {groupElapsed(runs)}
        </span>
        <Button
          size="sm"
          variant="ghost"
          className="h-6 px-1.5 text-[0.7rem]"
          aria-expanded={expanded}
          aria-label={expanded ? "Collapse subagents" : "Expand subagents"}
          onClick={onToggle}
        >
          {expanded ? "Hide" : `Show ${runs.length} subagents`}
        </Button>
      </div>
      {expanded ? (
        <div className="flex flex-col gap-1">
          {runs.map((run) => (
            <SubagentRow
              key={run.subagent_id}
              run={run}
              onOpen={() => onOpen(run.subagent_id)}
            />
          ))}
        </div>
      ) : null}
    </div>
  );
}

/** Finished-run notification that opens the same child view as its row. */
export function SubagentCompletionRow({
  run,
  onOpen,
}: {
  run: SubagentSummary;
  onOpen: () => void;
}) {
  return (
    <div
      data-subagent-completion
      className="flex min-w-0 flex-wrap items-center gap-1.5 rounded-md border border-border bg-surface px-2 py-1 text-xs"
    >
      <AgentLogo
        providerId={run.provider}
        className="size-3.5 shrink-0 text-muted-foreground"
      />
      <span className="font-medium text-foreground">
        {completionLabel(run)}
      </span>
      <span className="min-w-0 truncate text-muted-foreground">
        {run.title.trim() || run.subagent_id}
      </span>
      <Button
        size="sm"
        variant="ghost"
        className="ml-auto h-6 px-1.5 text-[0.7rem]"
        aria-label={`Open ${run.title.trim() || run.subagent_id}`}
        onClick={onOpen}
      >
        Open
      </Button>
    </div>
  );
}
