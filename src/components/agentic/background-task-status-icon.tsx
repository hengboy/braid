import type { BackgroundTaskSummary } from "@braid/protocol-ts";
import { CheckCircle2, Circle, XCircle } from "lucide-react";
import { cn } from "@/lib/utils";
import { TerminalRunningIcon } from "./terminal-running-icon";

/**
 * Status marker shared by background task rows, tab pills and the task pane:
 * the animated terminal while running, then a green check, red cross or muted
 * circle for terminal states.
 */
export function BackgroundTaskStatusIcon({
  status,
  className,
}: {
  status: BackgroundTaskSummary["status"];
  className?: string;
}) {
  if (status === "running") {
    return <TerminalRunningIcon className={cn("text-accent", className)} />;
  }
  if (status === "completed") {
    return (
      <CheckCircle2
        aria-hidden="true"
        className={cn("text-success", className)}
      />
    );
  }
  if (status === "failed") {
    return (
      <XCircle aria-hidden="true" className={cn("text-danger", className)} />
    );
  }
  return (
    <Circle
      aria-hidden="true"
      className={cn("text-muted-foreground", className)}
    />
  );
}
