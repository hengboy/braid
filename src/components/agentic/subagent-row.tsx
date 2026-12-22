import type { SubagentSummary } from "@braid/protocol-ts";
import { type Translate, translate, useT } from "@/lib/i18n";
import type { BadgeTone } from "../ui/badge";
import { StatusIcon, type StatusIconKind } from "./status-icon";

const STATUS_TONE: Record<
  SubagentSummary["status"],
  { label: string; tone: BadgeTone; kind: StatusIconKind }
> = {
  running: {
    label: "Running",
    tone: "info",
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

function statusOf(run: SubagentSummary) {
  return STATUS_TONE[run.status] ?? STATUS_TONE.unknown;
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

/** One status marker shared by the child view and the session context card. */
export function SubagentStatusDot({ run }: { run: SubagentSummary }) {
  const t = useT();
  const status = statusOf(run);
  return (
    <span
      data-subagent-status
      role="img"
      aria-label={t(status.label)}
      title={t(status.label)}
      className="inline-flex shrink-0 items-center"
    >
      <StatusIcon
        kind={status.kind}
        data-running-marker={run.status === "running" ? "" : undefined}
      />
    </span>
  );
}
