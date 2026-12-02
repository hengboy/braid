import { ShieldCheck, SlidersHorizontal } from "lucide-react";
import { Badge } from "@/components/ui/badge";

export type SidebarFooterProps = {
  /** Pending approvals across every connected host, shown as a badge. */
  pendingApprovals?: number;
  onOpenSettings: () => void;
  /** Opens the global approval inbox without changing the selected thread. */
  onOpenApprovals: () => void;
};

/**
 * Fixed footer of the sidebar navigation. Settings and the global approval
 * inbox stay reachable from every sidebar state, and the approval badge mirrors
 * the aggregated pending count without renaming the control.
 */
export function SidebarFooter({
  pendingApprovals = 0,
  onOpenSettings,
  onOpenApprovals,
}: SidebarFooterProps) {
  const controlClass =
    "flex w-full items-center justify-start gap-1.5 rounded-md px-2 py-1 text-xs text-muted-foreground transition-colors hover:bg-surface-muted hover:text-foreground focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus";

  return (
    <div className="flex shrink-0 flex-col gap-0.5 border-t border-border px-2 py-2">
      <button
        type="button"
        aria-label="Settings"
        onClick={onOpenSettings}
        className={controlClass}
      >
        <SlidersHorizontal aria-hidden="true" className="size-3.5" />
        <span>Settings</span>
      </button>
      <button
        type="button"
        aria-label="Approvals"
        onClick={onOpenApprovals}
        className={controlClass}
      >
        <ShieldCheck aria-hidden="true" className="size-3.5" />
        <span>Approvals</span>
        {pendingApprovals > 0 ? (
          <Badge
            tone="warning"
            aria-hidden="true"
            className="ml-auto px-1.5 py-0 text-[0.6rem]"
          >
            {pendingApprovals}
          </Badge>
        ) : null}
      </button>
    </div>
  );
}
