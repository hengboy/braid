import { cn } from "@/lib/utils";

type RunningPulseProps = {
  /** Extra classes merged onto the marker box. */
  className?: string;
};

/**
 * In-flight marker for a running conversation: a steady accent core with a ring
 * that expands and fades. The ring animates only `opacity` and `transform`, so
 * the compositor owns each frame instead of layout or paint, and a sidebar full
 * of running cards stays smooth. A reduced-motion preference drops the ring and
 * keeps the core, which still names the accent status.
 */
export function RunningPulse({ className }: RunningPulseProps) {
  return (
    <svg
      aria-hidden="true"
      data-status-signal="accent"
      data-running-pulse
      viewBox="0 0 20 20"
      className={cn(
        "braid-running-pulse size-3 shrink-0 text-accent",
        className,
      )}
    >
      <circle
        className="braid-running-pulse-ring"
        cx="10"
        cy="10"
        r="3.6"
        fill="none"
        stroke="currentColor"
        strokeWidth="1.6"
      />
      <circle cx="10" cy="10" r="4.4" fill="currentColor" />
    </svg>
  );
}
