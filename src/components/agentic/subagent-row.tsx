import type {
  BackgroundTaskSummary,
  SubagentSummary,
} from "@braid/protocol-ts";
import { type Translate, translate, useT } from "@/lib/i18n";
import type { BadgeTone } from "../ui/badge";
import { StatusIcon, type StatusIconKind } from "./status-icon";

export type SubagentStatusMeta = {
  label: string;
  tone: BadgeTone;
  kind: StatusIconKind;
};

const STATUS_TONE: Record<SubagentSummary["status"], SubagentStatusMeta> = {
  running: {
    label: "Running",
    tone: "warning",
    kind: "running",
  },
  completed: {
    label: "Completed",
    tone: "success",
    kind: "done",
  },
  failed: {
    label: "Failed",
    tone: "danger",
    kind: "failed",
  },
  cancelled: {
    label: "Stopped",
    tone: "warning",
    kind: "interrupted",
  },
  unknown: {
    label: "Unknown",
    tone: "neutral",
    kind: "unknown",
  },
};

export function subagentStatusMeta(
  status: SubagentSummary["status"],
): SubagentStatusMeta {
  return STATUS_TONE[status] ?? STATUS_TONE.unknown;
}

/** Compact wall-clock duration used by the child view and the session card. */
export function formatElapsed(
  startedAt: number,
  finishedAt?: number | null,
  now = Date.now(),
  t: Translate = (source, vars) => translate("en", source, vars),
): string {
  const start = Number.isFinite(startedAt) ? startedAt : now;
  const end = Number.isFinite(finishedAt ?? Number.NaN)
    ? (finishedAt as number)
    : now;
  const seconds = Math.max(0, Math.round((end - start) / 1000));
  if (seconds < 60) {
    return t("{seconds}s", { seconds });
  }
  const minutes = Math.floor(seconds / 60);
  const remainder = seconds % 60;
  if (minutes < 60) {
    return t("{minutes}m {seconds}s", { minutes, seconds: remainder });
  }
  const hours = Math.floor(minutes / 60);
  return t("{hours}h {minutes}m", { hours, minutes: minutes % 60 });
}

/** Wall-clock duration of a background task from its start to finish or last update. */
export function backgroundTaskDuration(
  task: BackgroundTaskSummary,
  t: Translate,
): string {
  const end =
    task.status === "running"
      ? task.finished_at
      : (task.finished_at ?? task.updated_at);
  return formatElapsed(task.started_at, end, undefined, t);
}

/** One status marker shared by the child view and the session context card. */
export function SubagentStatusDot({
  run,
  decorative = false,
}: {
  run: SubagentSummary;
  /**
   * Hides the marker from assistive tech when adjacent visible text already
   * announces the status, avoiding a duplicate status announcement.
   */
  decorative?: boolean;
}) {
  const t = useT();
  const status = subagentStatusMeta(run.status);
  const label = t(status.label);
  return (
    <span
      data-subagent-status
      {...(decorative
        ? { "aria-hidden": true as const, title: label }
        : { role: "img" as const, "aria-label": label, title: label })}
      className="inline-flex shrink-0 items-center"
    >
      <StatusIcon
        kind={status.kind}
        data-running-marker={run.status === "running" ? "" : undefined}
      />
    </span>
  );
}
