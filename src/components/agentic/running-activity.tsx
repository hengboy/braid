import { cn } from "@/lib/utils";

/** Bar heights and staggered delays that read as a slow three-beat wave. */
const BARS = [
  { height: "4px", delay: "0ms" },
  { height: "9px", delay: "140ms" },
  { height: "6px", delay: "280ms" },
] as const;

type RunningActivityProps = {
  /** Extra classes merged onto the marker box. */
  className?: string;
};

/**
 * In-flight marker for a running conversation: three slim bars that breathe in
 * sequence. The bars stay inside a seven-pixel box so the marker can sit in a
 * card's left padding without taking space from the title, and they animate
 * only `transform` and `opacity`, so the compositor owns each frame. A
 * reduced-motion preference freezes the bars at rest.
 */
export function RunningActivity({ className }: RunningActivityProps) {
  return (
    <span
      aria-hidden="true"
      data-status-signal="accent"
      data-running-marker
      className={cn(
        "inline-flex h-3 w-2 shrink-0 items-center justify-center gap-px text-accent",
        className,
      )}
    >
      {BARS.map((bar) => (
        <span
          key={bar.height}
          className="braid-running-bar w-[2px] rounded-full bg-current"
          style={{ height: bar.height, animationDelay: bar.delay }}
        />
      ))}
    </span>
  );
}
