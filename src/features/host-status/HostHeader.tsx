import { ChevronLeft, ChevronRight, PanelLeft, Search } from "lucide-react";
import { useT } from "@/lib/i18n";
import { cn } from "@/lib/utils";
import { BrandMark } from "./BrandMark";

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
  /** Collapses the desktop sidebar pane. */
  onCollapse?: () => void;
  /** Opens the conversation search dialog. */
  onSearch?: () => void;
};

/** Compact icon control used by the history and collapse actions. */
const iconControlClass =
  "inline-flex size-6 shrink-0 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-surface-muted hover:text-foreground focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus disabled:pointer-events-none disabled:opacity-40";

/**
 * Sidebar navigation row. The brand mark anchors the left edge, the collapse
 * and bounded history controls group on the right, and the search control
 * stays at the trailing edge; the New Thread toolbar button owns the home
 * action.
 */
export function HostHeader({
  macTitlebar = false,
  canGoBack = false,
  canGoForward = false,
  onBack,
  onForward,
  onCollapse,
  onSearch,
}: HostHeaderProps) {
  const t = useT();
  return (
    <header
      className={cn(
        "flex flex-wrap items-center gap-1.5 px-2 py-1",
        macTitlebar && "h-12 flex-nowrap gap-0 py-0 pr-2 select-none",
      )}
      data-tauri-drag-region={macTitlebar ? "deep" : undefined}
      data-traffic-light-inset={macTitlebar ? "" : undefined}
      style={macTitlebar ? { paddingLeft: "88px" } : undefined}
    >
      <BrandMark className="pointer-events-none size-5 shrink-0 select-none text-foreground/90" />
      <button
        type="button"
        aria-label={t("Collapse sidebar")}
        title={t("Collapse sidebar")}
        onClick={onCollapse}
        className={cn(iconControlClass, "ml-auto")}
      >
        <PanelLeft aria-hidden="true" className="size-4" />
      </button>
      <div className="flex shrink-0 items-center gap-0.5">
        <button
          type="button"
          aria-label={t("Back")}
          title={t("Back")}
          disabled={!canGoBack}
          onClick={onBack}
          className={iconControlClass}
        >
          <ChevronLeft aria-hidden="true" className="size-4" />
        </button>
        <button
          type="button"
          aria-label={t("Forward")}
          title={t("Forward")}
          disabled={!canGoForward}
          onClick={onForward}
          className={iconControlClass}
        >
          <ChevronRight aria-hidden="true" className="size-4" />
        </button>
      </div>
      <button
        type="button"
        aria-label={t("Search threads")}
        title={t("Search threads")}
        onClick={onSearch}
        className={iconControlClass}
      >
        <Search aria-hidden="true" className="size-4" />
      </button>
    </header>
  );
}
