import { ChevronLeft, ChevronRight, PanelLeft } from "lucide-react";
import { cn } from "@/lib/utils";

export type HostHeaderProps = {
  /**
   * Reserves the macOS overlay title bar row: the traffic-light inset padding
   * and the taller drag region the window chrome needs.
   */
  macTitlebar?: boolean;
  /** Whether an earlier history entry still exists. */
  canGoBack?: boolean;
  /** Whether a later history entry still exists. */
  canGoForward?: boolean;
  onBack?: () => void;
  onForward?: () => void;
  /** Returns to the empty thread workspace from anywhere in the workbench. */
  onHome?: () => void;
  /** Collapses the desktop sidebar pane. */
  onCollapse?: () => void;
};

/** Compact icon control used by the history and collapse actions. */
const iconControlClass =
  "inline-flex size-7 shrink-0 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-surface-muted hover:text-foreground focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus disabled:pointer-events-none disabled:opacity-40";

/**
 * Sidebar brand and history row. The Braid mark is the home action and sits
 * beside the bounded history controls; host status and switching live in the
 * composer, so this bar only navigates and collapses the sidebar.
 */
export function HostHeader({
  macTitlebar = false,
  canGoBack = false,
  canGoForward = false,
  onBack,
  onForward,
  onHome,
  onCollapse,
}: HostHeaderProps) {
  return (
    <header
      className={cn(
        "flex flex-wrap items-center gap-1.5 px-2 py-1.5",
        macTitlebar && "h-[52px] flex-nowrap py-0 pr-2 select-none",
      )}
      data-tauri-drag-region={macTitlebar ? "deep" : undefined}
      data-traffic-light-inset={macTitlebar ? "" : undefined}
      style={macTitlebar ? { paddingLeft: "88px" } : undefined}
    >
      <button
        type="button"
        aria-label="Braid home"
        title="Braid home"
        onClick={onHome}
        className={cn(iconControlClass, "size-8")}
      >
        <img
          src="/favicon.svg"
          alt=""
          aria-hidden="true"
          className="size-6 shrink-0 invert opacity-90"
        />
      </button>
      <div className="flex shrink-0 items-center gap-0.5">
        <button
          type="button"
          aria-label="Back"
          title="Back"
          disabled={!canGoBack}
          onClick={onBack}
          className={iconControlClass}
        >
          <ChevronLeft aria-hidden="true" className="size-4" />
        </button>
        <button
          type="button"
          aria-label="Forward"
          title="Forward"
          disabled={!canGoForward}
          onClick={onForward}
          className={iconControlClass}
        >
          <ChevronRight aria-hidden="true" className="size-4" />
        </button>
      </div>
      <button
        type="button"
        aria-label="Collapse sidebar"
        title="Collapse sidebar"
        onClick={onCollapse}
        className={cn(iconControlClass, "ml-auto")}
      >
        <PanelLeft aria-hidden="true" className="size-4" />
      </button>
    </header>
  );
}
