import { Check, GitMerge, Pause, X } from "lucide-react";
import type { HTMLAttributes } from "react";
import { cn } from "@/lib/utils";

export type StatusIconKind =
  | "running"
  | "waiting"
  | "queued"
  | "draft"
  | "done"
  | "idle"
  | "failed"
  | "conflict"
  | "interrupted"
  | "unknown";

const KIND_CLASS: Record<StatusIconKind, string> = {
  running:
    "border-[1.6px] border-warning/25 border-t-warning animate-spin [animation-duration:0.9s] motion-reduce:animate-none",
  waiting: "border-[1.6px] border-warning",
  queued:
    "border-[1.6px] border-foreground/20 border-t-muted-foreground animate-spin [animation-duration:1.2s] motion-reduce:animate-none",
  draft: "border-[1.5px] border-dashed border-muted-foreground",
  done: "border-[1.3px] border-success/55 text-success",
  idle: "border-[1.3px] border-success/55 text-success",
  failed: "border-[1.3px] border-danger/60 text-danger",
  conflict: "border-[1.3px] border-danger/60 text-danger",
  interrupted: "border-[1.3px] border-warning/75 text-warning",
  unknown: "border-[1.3px] border-muted-foreground/50 text-muted-foreground",
};

type StatusIconProps = Omit<HTMLAttributes<HTMLSpanElement>, "children"> & {
  kind: StatusIconKind;
};

/**
 * Compact circular status marker shared by conversation cards and subagent
 * rows. It follows the approved Orca-style status glyphs: a spinning amber ring
 * for running, a solid amber ring for waiting, a neutral spinner for queued, a
 * dashed circle for drafts, a green check ring for completed/idle work, and
 * ringed alert glyphs for failures, conflicts and interruptions.
 */
export function StatusIcon({ kind, className, ...props }: StatusIconProps) {
  return (
    <span
      {...props}
      aria-hidden="true"
      data-status-ring={kind}
      className={cn(
        "inline-flex size-3.5 shrink-0 items-center justify-center rounded-full leading-none",
        KIND_CLASS[kind],
        className,
      )}
    >
      {kind === "done" || kind === "idle" ? (
        <Check
          className="size-[9px] shrink-0"
          strokeWidth={2.8}
          aria-hidden="true"
        />
      ) : kind === "failed" ? (
        <X
          className="size-[9px] shrink-0"
          strokeWidth={2.8}
          aria-hidden="true"
        />
      ) : kind === "conflict" ? (
        <GitMerge
          className="size-[9px] shrink-0"
          strokeWidth={2.6}
          aria-hidden="true"
        />
      ) : kind === "interrupted" ? (
        <Pause
          className="size-[8px] shrink-0"
          strokeWidth={2.8}
          aria-hidden="true"
        />
      ) : null}
    </span>
  );
}
