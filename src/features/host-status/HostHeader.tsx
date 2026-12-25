import { PanelLeft, Search } from "lucide-react";
import { useT } from "@/lib/i18n";
import { cn } from "@/lib/utils";
import { BrandMark } from "./BrandMark";

export type HostHeaderProps = {
  /**
   * Reserves the macOS overlay title bar row: the traffic-light inset padding
   * and the taller drag region the window chrome needs.
   */
  macTitlebar?: boolean;
  /** Collapses the desktop sidebar pane. */
  onCollapse?: () => void;
  /** Opens the conversation search dialog. */
  onSearch?: () => void;
};

/** Compact icon control used by the collapse action. */
const iconControlClass =
  "inline-flex size-6 shrink-0 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-surface-muted hover:text-foreground focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus disabled:pointer-events-none disabled:opacity-40";

/**
 * Sidebar top chrome: a static Braid logo + wordmark lockup at the leading
 * edge with the collapse control at the trailing edge, followed by the
 * full-width conversation search entry. The brand lockup is display-only (not
 * clickable, with no centered window title, host status, version or update
 * badge). Thread history navigation uses Alt+ArrowLeft / Alt+ArrowRight; the
 * sidebar footer has no history controls.
 */
export function HostHeader({
  macTitlebar = false,
  onCollapse,
  onSearch,
}: HostHeaderProps) {
  const t = useT();
  return (
    <>
      <header
        className={cn(
          "relative flex items-center justify-end gap-1.5 px-2 py-1",
          macTitlebar && "h-12 flex-nowrap gap-0 py-0 pr-2 select-none",
        )}
        data-tauri-drag-region={macTitlebar ? "deep" : undefined}
        data-traffic-light-inset={macTitlebar ? "" : undefined}
        style={macTitlebar ? { paddingLeft: "88px" } : undefined}
      >
        <span
          className="pointer-events-none mr-auto inline-flex min-w-0 shrink-0 items-center gap-[7px] select-none"
          data-brand-lockup=""
        >
          <BrandMark className="size-5 shrink-0 text-foreground/90" />
          <span className="truncate text-[13.5px] leading-none font-semibold tracking-tight text-foreground">
            Braid
          </span>
        </span>
        <button
          type="button"
          aria-label={t("Collapse sidebar")}
          title={t("Collapse sidebar")}
          onClick={onCollapse}
          className={iconControlClass}
        >
          <PanelLeft aria-hidden="true" className="size-4" />
        </button>
      </header>
      <div className="shrink-0 px-2.5 pb-1.5">
        <button
          type="button"
          aria-label={t("Search threads")}
          title={t("Search threads")}
          onClick={onSearch}
          className="flex h-9 w-full items-center gap-2 rounded-[10px] border border-transparent bg-foreground/5 px-2.5 text-left text-[12.5px] font-medium text-muted-foreground transition-colors hover:bg-foreground/10 hover:text-foreground focus-visible:border-accent focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus"
        >
          <Search aria-hidden="true" className="size-4 shrink-0" />
          <span className="min-w-0 flex-1 truncate">{t("Search threads")}</span>
        </button>
      </div>
    </>
  );
}
