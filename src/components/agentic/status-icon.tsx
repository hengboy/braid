import { Check, GitMerge, Lock, Pause, X } from "lucide-react";
import {
  type CSSProperties,
  type HTMLAttributes,
  useLayoutEffect,
  useState,
} from "react";
import { cn } from "@/lib/utils";

export type StatusIconKind =
  | "running"
  | "loading"
  | "waiting"
  | "queued"
  | "draft"
  | "done"
  | "idle"
  | "failed"
  | "conflict"
  | "interrupted"
  | "blocked"
  | "unknown";

export type StatusIconSize = "xs" | "sm" | "md" | "lg";

export type StatusIconProps = Omit<
  HTMLAttributes<HTMLSpanElement>,
  "children"
> & {
  kind: StatusIconKind;
  size?: StatusIconSize;
  /** Turns the glyph into `role="img"` with this accessible label. */
  label?: string;
};

const SIZE_GEOMETRY: Record<StatusIconSize, { px: number; ringWidth: number }> =
  {
    xs: { px: 10, ringWidth: 2.2 },
    sm: { px: 12, ringWidth: 2.4 },
    md: { px: 14, ringWidth: 2.6 },
    lg: { px: 20, ringWidth: 3.0 },
  };

const KIND_COLOR: Record<StatusIconKind, string> = {
  running: "text-warning",
  loading: "text-accent",
  waiting: "text-warning",
  queued: "text-muted-foreground",
  draft: "text-muted-foreground",
  done: "text-success",
  idle: "text-success",
  failed: "text-danger",
  conflict: "text-danger",
  interrupted: "text-warning",
  blocked: "text-warning",
  unknown: "text-muted-foreground",
};

const SPINNING_KINDS: ReadonlySet<StatusIconKind> = new Set([
  "running",
  "loading",
  "queued",
]);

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
 * computed once per mount or spin transition and the rotation stays a
 * compositor-only CSS transform, so many in-flight conversations add no
 * JavaScript work per frame.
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

function renderStatusGlyph(kind: StatusIconKind) {
  if (kind === "done" || kind === "idle") {
    return <Check aria-hidden="true" />;
  }
  if (kind === "failed") {
    return <X aria-hidden="true" />;
  }
  if (kind === "conflict") {
    return <GitMerge aria-hidden="true" />;
  }
  if (kind === "interrupted") {
    return <Pause aria-hidden="true" />;
  }
  if (kind === "blocked") {
    return <Lock aria-hidden="true" />;
  }
  return null;
}

/**
 * Unified status glyph shared by conversation cards, subagent rows and
 * loading indicators. The SVG ring carries the tone and the gap/closed
 * design, while the optional center symbol sits on a separate non-rotating
 * layer so it stays upright. The spin animation lives on an HTML wrapper
 * span rather than the SVG itself, because WebKit can only composite a
 * transform animation on an HTML element; animating the SVG repaints on the
 * main thread and stalls every loading ring while the timeline scrolls.
 *
 * Only running, loading and queued may show an open 245° arc; every other
 * kind is a closed ring (draft uses a closed dashed ring).
 */
export function StatusIcon({
  kind,
  size = "sm",
  label,
  className,
  style,
  ...props
}: StatusIconProps) {
  const { px, ringWidth } = SIZE_GEOMETRY[size];
  const spinning = SPINNING_KINDS.has(kind);
  const spinStyle = useSyncedSpinStyle(spinning);
  const center = px / 2;
  const radius = (px - ringWidth) / 2;
  const dashArray = spinning
    ? "245 115"
    : kind === "draft"
      ? "12 12"
      : undefined;
  const glyph = renderStatusGlyph(kind);
  const a11yProps = label
    ? { role: "img" as const, "aria-label": label }
    : { "aria-hidden": "true" as const };

  return (
    <span
      {...props}
      {...a11yProps}
      data-status-ring={kind}
      style={{ width: px, height: px, ...style }}
      className={cn(
        "relative inline-flex shrink-0 items-center justify-center leading-none",
        KIND_COLOR[kind],
        className,
      )}
    >
      <span
        aria-hidden="true"
        className={cn(
          "pointer-events-none absolute inset-0",
          spinning && "braid-status-spin",
        )}
        style={spinStyle}
      >
        <svg
          aria-hidden="true"
          className="braid-status-ring absolute inset-0"
          width={px}
          height={px}
          viewBox={`0 0 ${px} ${px}`}
        >
          <circle
            cx={center}
            cy={center}
            r={radius}
            fill="none"
            stroke="currentColor"
            strokeWidth={ringWidth}
            strokeLinecap="butt"
            pathLength={360}
            strokeDasharray={dashArray}
            transform={spinning ? `rotate(-90 ${center} ${center})` : undefined}
          />
        </svg>
      </span>
      {glyph ? (
        <span className="braid-status-glyph-core pointer-events-none absolute inset-0 grid place-items-center">
          {glyph}
        </span>
      ) : null}
    </span>
  );
}
