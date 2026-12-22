import type { BackgroundTaskSummary } from "@braid/protocol-ts";
import {
  StatusIcon,
  type StatusIconKind,
  type StatusIconSize,
} from "./status-icon";

const STATUS_KIND: Record<BackgroundTaskSummary["status"], StatusIconKind> = {
  running: "running",
  completed: "done",
  failed: "failed",
  cancelled: "interrupted",
  unknown: "unknown",
};

/**
 * Status marker shared by background task rows, tab pills and the task pane,
 * delegating to the unified status glyph.
 */
export function BackgroundTaskStatusIcon({
  status,
  size = "sm",
  className,
}: {
  status: BackgroundTaskSummary["status"];
  size?: StatusIconSize;
  className?: string;
}) {
  return (
    <StatusIcon
      kind={STATUS_KIND[status] ?? "unknown"}
      size={size}
      className={className}
    />
  );
}
