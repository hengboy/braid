import type {
  SubagentSummary,
  Thread,
  Turn,
  TurnHotSnapshot,
} from "@braid/protocol-ts";
import { useEffect, useState } from "react";
import { Button } from "@/components/ui/button";
import { cn } from "@/lib/utils";

export type ThreadNowProps = {
  thread: Thread;
  /** Turn the host is currently running, when one is active. */
  activeTurn?: Turn;
  /** Streaming snapshot of the active turn. */
  hot?: TurnHotSnapshot | null;
  /** Queued turns waiting behind the active one. */
  queuedCount: number;
  /** Approvals that still need an answer. */
  pendingApprovals: number;
  /** Child runs blocked on an approval or input request from the operator. */
  waitingSubagents?: SubagentSummary[];
  /** Opens the child view of a waiting run. */
  onOpenSubagent?: (subagentId: string) => void;
  /** Cancels the active turn; `holdQueue` keeps the queue after the stop. */
  onCancel: (holdQueue: boolean) => void;
};

const STATUS_LABEL: Partial<Record<Thread["status"], string>> = {
  preparing: "Preparing",
  waiting_approval: "Waiting approval",
};

/** Whole seconds while the clock is short, then minutes and seconds. */
function formatElapsed(seconds: number): string {
  if (seconds < 60) {
    return `${seconds}s`;
  }
  const minutes = Math.floor(seconds / 60);
  return `${minutes}m ${String(seconds % 60).padStart(2, "0")}s`;
}

/**
 * Live work state shown above the composer. The elapsed clock is observed on
 * the client from the moment the active turn or state is first seen and resets
 * when that turn changes; the region also names the running tool or thinking
 * state, the queued turns, the pending approvals and the stop controls.
 *
 * The controls live inside the `status` region so a reader of the live bar gets
 * one operable unit, and the ticking clock is hidden from assistive technology
 * so a polite region does not narrate every second.
 */
export function ThreadNow({
  thread,
  activeTurn,
  hot,
  queuedCount,
  pendingApprovals,
  waitingSubagents = [],
  onOpenSubagent,
  onCancel,
}: ThreadNowProps) {
  const marker = activeTurn?.turn_id ?? thread.status;
  const [elapsed, setElapsed] = useState(0);
  const [stopping, setStopping] = useState(false);

  useEffect(() => {
    const seenAt = Date.now();
    setElapsed(0);
    setStopping(false);
    const timer = setInterval(() => {
      setElapsed(Math.max(0, Math.floor((Date.now() - seenAt) / 1000)));
    }, 1000);
    return () => clearInterval(timer);
  }, [marker]);

  const activeTools = hot?.active_tools ?? [];
  const activeTool =
    activeTools.find((tool) => tool.status === "running") ?? activeTools[0];
  const activity =
    activeTool?.name ??
    (hot?.reasoning ? "Thinking" : (STATUS_LABEL[thread.status] ?? "Working"));

  const requestStop = (holdQueue: boolean) => {
    setStopping(true);
    onCancel(holdQueue);
  };

  return (
    <div
      role="status"
      aria-live="polite"
      className="mb-2 flex flex-wrap items-center gap-x-1.5 gap-y-1 rounded-md border border-border bg-surface-muted px-2 py-1 text-xs text-muted-foreground"
    >
      <span className="font-mono text-foreground" aria-hidden="true">
        {formatElapsed(elapsed)}
      </span>
      <span aria-hidden="true">·</span>
      <span className="truncate text-foreground">{activity}</span>
      {activeTools.length > 0 ? (
        <>
          <span aria-hidden="true">·</span>
          <span>
            {activeTools.length} active{" "}
            {activeTools.length === 1 ? "tool" : "tools"}
          </span>
        </>
      ) : null}
      {queuedCount > 0 ? (
        <>
          <span aria-hidden="true">·</span>
          <span>
            {queuedCount} queued {queuedCount === 1 ? "turn" : "turns"}
          </span>
        </>
      ) : null}
      {pendingApprovals > 0 ? (
        <>
          <span aria-hidden="true">·</span>
          <span className={cn(pendingApprovals > 0 && "text-warning")}>
            {pendingApprovals}{" "}
            {pendingApprovals === 1 ? "approval" : "approvals"} pending
          </span>
        </>
      ) : null}
      {waitingSubagents.map((run) => (
        <span key={run.subagent_id} className="flex items-center gap-1.5">
          <span aria-hidden="true">·</span>
          <Button
            size="sm"
            variant="outline"
            className="h-6 max-w-56 px-2 text-[0.7rem] text-warning"
            onClick={() => onOpenSubagent?.(run.subagent_id)}
          >
            <span className="truncate">
              {run.title || "Subagent"} · waiting for approval
            </span>
          </Button>
        </span>
      ))}
      <div className="ml-auto flex shrink-0 items-center gap-1">
        {stopping ? (
          <span className="text-warning">Stopping…</span>
        ) : (
          <Button
            size="sm"
            variant="danger"
            className="h-6 px-2 text-[0.7rem]"
            onClick={() => requestStop(false)}
          >
            Stop
          </Button>
        )}
        {stopping ? (
          <Button
            size="sm"
            variant="outline"
            className="h-6 px-2 text-[0.7rem]"
            onClick={() => requestStop(true)}
          >
            Stop &amp; hold queue
          </Button>
        ) : null}
      </div>
    </div>
  );
}
