import type { HostDescriptor } from "@braid/protocol-ts";
import {
  ChevronDown,
  ChevronLeft,
  ChevronRight,
  Monitor,
  PanelLeft,
} from "lucide-react";
import { Badge } from "@/components/ui/badge";
import { cn } from "@/lib/utils";

export type HostHeaderProps = {
  descriptor?: HostDescriptor;
  /**
   * Reserves the macOS overlay title bar row: the traffic-light inset padding
   * and the taller drag region the window chrome needs.
   */
  macTitlebar?: boolean;
  /** Turns the capsule into the host-switch trigger in desktop multi-host mode. */
  interactive?: boolean;
  /** Whether the switcher panel is open, mirrored into `aria-expanded`. */
  open?: boolean;
  /** Pending approvals across every connected host. */
  pendingApprovals?: number;
  onToggleHosts?: () => void;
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

/** Compact icon control used by the history, brand and collapse actions. */
const iconControlClass =
  "inline-flex size-6 shrink-0 items-center justify-center rounded-sm text-muted-foreground transition-colors hover:bg-surface-muted hover:text-foreground focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus disabled:pointer-events-none disabled:opacity-40";

/**
 * Sidebar brand and host identity row. The Braid mark is the home action and
 * sits beside the bounded history controls; provider names stay out of the
 * sidebar, so the host capsule is the only thing that reports readiness. In
 * desktop multi-host mode the capsule is the trigger for the host switcher.
 */
export function HostHeader({
  descriptor,
  macTitlebar = false,
  interactive = false,
  open = false,
  pendingApprovals = 0,
  onToggleHosts,
  canGoBack = false,
  canGoForward = false,
  onBack,
  onForward,
  onHome,
  onCollapse,
}: HostHeaderProps) {
  const allReady = (descriptor?.available_providers ?? []).every(
    (provider) => provider.health.status === "ready",
  );
  const hostKind = descriptor?.kind === "local_embedded" ? "Local" : "Remote";
  const displayName = descriptor ? descriptor.display_name : "Connecting…";

  const capsule = (
    <>
      <Monitor
        aria-hidden="true"
        className="size-3.5 shrink-0 text-muted-foreground"
      />
      <span className="min-w-0 max-w-28 truncate text-xs text-foreground">
        {displayName}
      </span>
      {descriptor ? (
        <>
          <span className="sr-only">{hostKind}</span>
          <span
            aria-hidden="true"
            data-testid="host-readiness-dot"
            className={cn(
              "size-1.5 shrink-0 rounded-full",
              allReady ? "bg-success" : "bg-warning",
            )}
          />
          <span
            className={cn(
              "text-[0.65rem] font-medium",
              allReady ? "text-success" : "text-warning",
            )}
          >
            {allReady ? "Ready" : "Degraded"}
          </span>
        </>
      ) : (
        <span className="text-[0.65rem] font-medium text-muted-foreground">
          Offline
        </span>
      )}
      {interactive ? (
        <>
          {pendingApprovals > 0 ? (
            <Badge
              tone="warning"
              aria-hidden="true"
              className="px-1.5 py-0 text-[0.6rem]"
            >
              {pendingApprovals}
            </Badge>
          ) : null}
          <ChevronDown
            aria-hidden="true"
            className={cn(
              "size-3 shrink-0 text-muted-foreground transition-transform",
              open && "rotate-180",
            )}
          />
        </>
      ) : null}
    </>
  );

  const capsuleClass =
    "flex min-w-0 items-center gap-1.5 rounded-full border border-border bg-surface-muted/60 px-2 py-1";

  return (
    <header
      className={cn(
        "flex flex-wrap items-center gap-1.5 px-2 py-2",
        macTitlebar && "h-[52px] flex-nowrap py-0 pr-2 select-none",
      )}
      data-tauri-drag-region={macTitlebar ? "" : undefined}
      data-traffic-light-inset={macTitlebar ? "" : undefined}
      style={macTitlebar ? { paddingLeft: "88px" } : undefined}
    >
      <button
        type="button"
        aria-label="Braid home"
        title="Braid home"
        onClick={onHome}
        className={iconControlClass}
      >
        <img
          src="/favicon.svg"
          alt=""
          aria-hidden="true"
          className="size-[18px] shrink-0 invert opacity-80"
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
      <div className="flex min-w-0 flex-1 items-center justify-end gap-1.5">
        {interactive ? (
          <button
            type="button"
            aria-label={`Switch host: ${displayName}`}
            aria-haspopup="dialog"
            aria-expanded={open}
            onClick={onToggleHosts}
            className={cn(
              capsuleClass,
              "transition-colors hover:border-border-strong focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus",
            )}
          >
            {capsule}
          </button>
        ) : (
          <div className={capsuleClass}>{capsule}</div>
        )}
        <button
          type="button"
          aria-label="Collapse sidebar"
          title="Collapse sidebar"
          onClick={onCollapse}
          className={iconControlClass}
        >
          <PanelLeft aria-hidden="true" className="size-3.5" />
        </button>
      </div>
    </header>
  );
}
