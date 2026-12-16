import { ArrowDownToLine, ArrowUpToLine } from "lucide-react";
import { type RefObject, useEffect, useState } from "react";
import { cn } from "@/lib/utils";

export type TimelineScrollButtonsProps = {
  /** Scroll element the buttons observe; the virtualizer remains scroll authority. */
  scrollRef: RefObject<HTMLElement | null>;
  /** Jumps to the first row through the virtualizer. */
  onScrollToTop: () => void;
  /** Jumps to the last row through the virtualizer. */
  onScrollToBottom: () => void;
};

type ScrollEdgeState = {
  scrollable: boolean;
  atTop: boolean;
  atBottom: boolean;
};

/** Distance from an edge still counted as being at that edge. */
const EDGE_THRESHOLD = 16;
/** Minimum scrollable distance before the controls appear. */
const MIN_SCROLLABLE_DISTANCE = 24;

const INITIAL_STATE: ScrollEdgeState = {
  scrollable: false,
  atTop: true,
  atBottom: true,
};

function readScrollEdgeState(element: HTMLElement | null): ScrollEdgeState {
  if (!element) {
    return INITIAL_STATE;
  }
  const maxScroll = element.scrollHeight - element.clientHeight;
  if (maxScroll <= MIN_SCROLLABLE_DISTANCE) {
    return INITIAL_STATE;
  }
  return {
    scrollable: true,
    atTop: element.scrollTop <= EDGE_THRESHOLD,
    atBottom: maxScroll - element.scrollTop <= EDGE_THRESHOLD,
  };
}

function sameEdgeState(left: ScrollEdgeState, right: ScrollEdgeState) {
  return (
    left.scrollable === right.scrollable &&
    left.atTop === right.atTop &&
    left.atBottom === right.atBottom
  );
}

/**
 * Top-center and bottom-center scroll controls shared by the main timeline
 * and the subagent pane. The controls observe the scroll element on their own
 * (coalescing scroll and resize bursts into one rAF read) so scrolling never
 * re-renders the conversation, and clicks delegate to the virtualizer instead
 * of writing `scrollTop` directly.
 */
export function TimelineScrollButtons({
  scrollRef,
  onScrollToTop,
  onScrollToBottom,
}: TimelineScrollButtonsProps) {
  const [edges, setEdges] = useState<ScrollEdgeState>(INITIAL_STATE);

  useEffect(() => {
    const element = scrollRef.current;
    if (!element) {
      return;
    }
    let frame: number | null = null;
    const read = () => {
      const next = readScrollEdgeState(element);
      setEdges((current) => (sameEdgeState(current, next) ? current : next));
    };
    const schedule = () => {
      if (frame !== null) {
        return;
      }
      frame =
        typeof window.requestAnimationFrame === "function"
          ? window.requestAnimationFrame(() => {
              frame = null;
              read();
            })
          : window.setTimeout(() => {
              frame = null;
              read();
            }, 0);
    };
    read();
    element.addEventListener("scroll", schedule, { passive: true });
    const observer =
      typeof ResizeObserver === "undefined"
        ? null
        : new ResizeObserver(schedule);
    observer?.observe(element);
    const content = element.firstElementChild;
    if (content) {
      observer?.observe(content);
    }
    return () => {
      element.removeEventListener("scroll", schedule);
      if (frame !== null) {
        if (typeof window.cancelAnimationFrame === "function") {
          window.cancelAnimationFrame(frame);
        } else {
          window.clearTimeout(frame);
        }
      }
      observer?.disconnect();
    };
  }, [scrollRef]);

  const topHidden = !edges.scrollable || edges.atTop;
  const bottomHidden = !edges.scrollable || edges.atBottom;
  const buttonClassName =
    "timeline-scroll-btn group absolute z-20 inline-flex size-[30px] -translate-x-1/2 items-center justify-center rounded-full border border-border-strong/70 bg-surface-raised/85 text-muted-foreground shadow-[0_10px_30px_-6px_oklch(0_0_0/0.55),0_2px_8px_-2px_oklch(0_0_0/0.35)] backdrop-blur-md transition-[opacity,translate,scale,background-color,border-color,color] duration-200 ease-out hover:border-border-strong hover:bg-surface-raised hover:text-foreground focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus active:scale-[0.93] motion-reduce:transition-none";
  const iconClassName =
    "size-[15px] transition-transform duration-200 ease-out motion-reduce:transition-none";

  return (
    <>
      <button
        type="button"
        aria-label="Scroll to top"
        title="Scroll to top"
        data-scroll-edge="top"
        data-hidden={topHidden ? "true" : "false"}
        aria-hidden={topHidden ? true : undefined}
        tabIndex={topHidden ? -1 : undefined}
        onClick={onScrollToTop}
        className={cn(
          buttonClassName,
          "top-2.5 left-1/2",
          topHidden &&
            "pointer-events-none -translate-y-2 scale-[0.92] opacity-0",
        )}
      >
        <ArrowUpToLine
          aria-hidden="true"
          className={cn(
            iconClassName,
            "group-hover:translate-y-[-1.5px] motion-reduce:group-hover:translate-y-0",
          )}
        />
      </button>
      <button
        type="button"
        aria-label="Scroll to bottom"
        title="Scroll to bottom"
        data-scroll-edge="bottom"
        data-hidden={bottomHidden ? "true" : "false"}
        aria-hidden={bottomHidden ? true : undefined}
        tabIndex={bottomHidden ? -1 : undefined}
        onClick={onScrollToBottom}
        className={cn(
          buttonClassName,
          "bottom-2.5 left-1/2",
          bottomHidden &&
            "pointer-events-none translate-y-2 scale-[0.92] opacity-0",
        )}
      >
        <ArrowDownToLine
          aria-hidden="true"
          className={cn(
            iconClassName,
            "group-hover:translate-y-[1.5px] motion-reduce:group-hover:translate-y-0",
          )}
        />
      </button>
    </>
  );
}
