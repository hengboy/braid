import { ChevronLeft, ChevronRight, PanelLeft, Search } from "lucide-react";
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
  /** Opens the conversation search dialog. */
  onSearch?: () => void;
};

/** Compact icon control used by the history and collapse actions. */
const iconControlClass =
  "inline-flex size-6 shrink-0 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-surface-muted hover:text-foreground focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus disabled:pointer-events-none disabled:opacity-40";

/**
 * Sidebar brand and history row. The oversized Braid mark is the home action,
 * the collapse control sits beside it, and the bounded history controls follow;
 * host status and switching live in the composer. The right edge opens the
 * conversation search dialog instead of carrying a persistent search field.
 */
export function HostHeader({
  macTitlebar = false,
  canGoBack = false,
  canGoForward = false,
  onBack,
  onForward,
  onHome,
  onCollapse,
  onSearch,
}: HostHeaderProps) {
  return (
    <header
      className={cn(
        "flex flex-wrap items-center gap-1.5 px-2 py-1.5",
        macTitlebar && "h-16 flex-nowrap gap-0 py-0 pr-2 select-none",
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
        className={cn(iconControlClass, "size-12")}
      >
        <img
          src="/favicon.svg"
          alt=""
          aria-hidden="true"
          className="size-12 shrink-0 invert opacity-90"
        />
      </button>
      <button
        type="button"
        aria-label="Collapse sidebar"
        title="Collapse sidebar"
        onClick={onCollapse}
        className={cn(iconControlClass, "ml-0.5")}
      >
        <PanelLeft aria-hidden="true" className="size-4" />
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
        aria-label="Search threads"
        title="Search threads"
        onClick={onSearch}
        className={cn(iconControlClass, "ml-auto")}
      >
        <Search aria-hidden="true" className="size-4" />
      </button>
    </header>
  );
}
