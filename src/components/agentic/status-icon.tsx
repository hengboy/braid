import { Check, GitMerge, Pause, X } from "lucide-react";
import {
  type CSSProperties,
  type HTMLAttributes,
  useLayoutEffect,
  useState,
} from "react";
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

const SPIN_DURATION_MS = 900;

/** One wall-clock period for every animated status ring. */
function syncedSpinStyle(): CSSProperties {
  const now =
    typeof performance !== "undefined" ? performance.now() : Date.now();
  return {
    animationDuration: `${SPIN_DURATION_MS}ms`,
    animationDelay: `-${now % SPIN_DURATION_MS}ms`,
  };
}

/**
 * Keeps every spinning status ring on the same rotation phase. The negative
 * delay offsets each newly mounted ring to the shared clock, so rings that
 * appear at different times still point in the same direction. Timing is
 * computed once per mount and the rotation stays a compositor-only CSS
 * transform, so many in-flight conversations add no JavaScript work per frame.
 */
function useSyncedSpinStyle(spinning: boolean): CSSProperties | undefined {
  const [style, setStyle] = useState<CSSProperties | undefined>(() =>
    spinning ? syncedSpinStyle() : undefined,
  );
  useLayoutEffect(() => {
    if (!spinning) {
      setStyle(undefined);
      return;
    }
    setStyle((current) => current ?? syncedSpinStyle());
  }, [spinning]);
  return style;
}

const KIND_CLASS: Record<StatusIconKind, string> = {
  running:
    "border-[1.6px] border-warning/25 border-t-warning animate-spin will-change-transform motion-reduce:animate-none motion-reduce:will-change-auto",
  waiting: "border-[1.6px] border-warning",
  queued:
    "border-[1.6px] border-foreground/20 border-t-muted-foreground animate-spin will-change-transform motion-reduce:animate-none motion-reduce:will-change-auto",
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
export function StatusIcon({
  kind,
  className,
  style,
  ...props
}: StatusIconProps) {
  const spinStyle = useSyncedSpinStyle(kind === "running" || kind === "queued");
  return (
    <span
      {...props}
      aria-hidden="true"
      data-status-ring={kind}
      style={spinStyle ? { ...spinStyle, ...style } : style}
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
