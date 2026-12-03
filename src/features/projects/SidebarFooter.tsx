import type { HostCapabilities } from "@braid/protocol-ts";
import {
  ChartNoAxesColumn,
  CircleDot,
  GitPullRequest,
  ShieldCheck,
  SlidersHorizontal,
} from "lucide-react";
import { Badge } from "@/components/ui/badge";

/** Host-wide tool pages the footer can open in the workspace pane. */
export type SidebarTool = "usage" | "pull-requests" | "issues";

/** Transient arrangement notice shown above the footer controls. */
export type SidebarUndoNotice = {
  summary: string;
};

export type SidebarFooterProps = {
  /** Pending approvals across every connected host, shown as a badge. */
  pendingApprovals?: number;
  /** Active host capabilities; they gate the forge page entries. */
  capabilities?: HostCapabilities;
  /** Tool page currently replacing the workspace, if any. */
  activeTool?: SidebarTool | null;
  onOpenTool?: (tool: SidebarTool) => void;
  /** An accepted arrangement that can still be reversed. */
  undoNotice?: SidebarUndoNotice | null;
  onUndo?: () => void;
  onOpenSettings: () => void;
  /** Opens the global approval inbox without changing the selected thread. */
  onOpenApprovals: () => void;
};

/**
 * Fixed footer of the sidebar navigation. Tool pages, Settings and the global
 * approval inbox stay reachable from every sidebar state, a transient undo
 * notice sits above them, and the approval badge mirrors the aggregated
 * pending count without renaming the control.
 */
export function SidebarFooter({
  pendingApprovals = 0,
  capabilities,
  activeTool = null,
  onOpenTool,
  undoNotice = null,
  onUndo,
  onOpenSettings,
  onOpenApprovals,
}: SidebarFooterProps) {
  const controlClass =
    "flex w-full items-center justify-start gap-1.5 rounded-md px-2 py-1 text-xs text-muted-foreground transition-colors hover:bg-surface-muted hover:text-foreground focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus aria-pressed:bg-surface-muted aria-pressed:text-foreground";

  return (
    <div className="flex shrink-0 flex-col gap-0.5 border-t border-border px-2 py-2">
      {undoNotice ? (
        <div
          role="status"
          className="mb-0.5 flex items-center justify-between gap-2 rounded-md bg-surface-muted px-2 py-1 text-xs text-foreground"
        >
          <span className="min-w-0 truncate">{undoNotice.summary}</span>
          <button
            type="button"
            onClick={onUndo}
            className="shrink-0 rounded-sm px-1 font-medium text-accent transition-colors hover:bg-surface-raised focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus"
          >
            Undo
          </button>
        </div>
      ) : null}
      <button
        type="button"
        aria-label="Usage"
        aria-pressed={activeTool === "usage"}
        onClick={() => onOpenTool?.("usage")}
        className={controlClass}
      >
        <ChartNoAxesColumn aria-hidden="true" className="size-3.5" />
        <span>Usage</span>
      </button>
      {capabilities?.supports_pr_sync === true ? (
        <button
          type="button"
          aria-label="Pull requests"
          aria-pressed={activeTool === "pull-requests"}
          onClick={() => onOpenTool?.("pull-requests")}
          className={controlClass}
        >
          <GitPullRequest aria-hidden="true" className="size-3.5" />
          <span>Pull requests</span>
        </button>
      ) : null}
      {capabilities?.supports_issue_sync === true ? (
        <button
          type="button"
          aria-label="Issues"
          aria-pressed={activeTool === "issues"}
          onClick={() => onOpenTool?.("issues")}
          className={controlClass}
        >
          <CircleDot aria-hidden="true" className="size-3.5" />
          <span>Issues</span>
        </button>
      ) : null}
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
