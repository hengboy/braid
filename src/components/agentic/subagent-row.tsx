import type { SubagentSummary } from "@braid/protocol-ts";
import { cn } from "@/lib/utils";
import type { BadgeTone } from "../ui/badge";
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

/** Compact wall-clock duration used by the child view and the session card. */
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

/** One status marker shared by the child view and the session context card. */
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
