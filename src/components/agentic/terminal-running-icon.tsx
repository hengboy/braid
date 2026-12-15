import { cn } from "@/lib/utils";

type TerminalRunningIconProps = {
  /** Extra classes merged onto the SVG box; color follows `currentColor`. */
  className?: string;
};

/**
 * Animated terminal marker for a running background task: a rounded terminal
 * frame with a subtle pulse, a `>` prompt and a blinking `_` cursor. The icon
 * inherits the surrounding text color so the caller picks the accent or tone.
 */
export function TerminalRunningIcon({ className }: TerminalRunningIconProps) {
  return (
    <svg
      viewBox="0 0 16 16"
      fill="none"
      aria-hidden="true"
      focusable="false"
      data-terminal-running-icon
      className={cn("shrink-0", className)}
    >
      <rect
        className="braid-term-frame-pulse"
        x="1.5"
        y="2.5"
        width="13"
        height="11"
        rx="2.5"
        stroke="currentColor"
        strokeWidth="1.25"
      />
      <path
        d="M4.5 5.75 7 8l-2.5 2.25"
        stroke="currentColor"
        strokeWidth="1.25"
        strokeLinecap="round"
        strokeLinejoin="round"
      />
      <path
        className="braid-term-cursor-blink"
        d="M8.75 10.25h2.75"
        stroke="currentColor"
        strokeWidth="1.25"
        strokeLinecap="round"
      />
    </svg>
  );
}
