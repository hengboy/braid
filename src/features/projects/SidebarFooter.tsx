import type { HostCapabilities } from "@braid/protocol-ts";
import {
  ChartNoAxesColumn,
  CircleDot,
  GitPullRequest,
  HardDrive,
  Settings,
} from "lucide-react";
import type { ReactNode } from "react";
import { useT } from "@/lib/i18n";

/** Host-wide tool pages the footer can open in the workspace pane. */
export type SidebarTool = "usage" | "pull-requests" | "issues" | "worktrees";

/** Transient arrangement notice shown above the footer controls. */
export type SidebarUndoNotice = {
  summary: string;
};

export type SidebarFooterProps = {
  /** Active host capabilities; they gate the forge page entries. */
  capabilities?: HostCapabilities;
  /** Tool page currently replacing the workspace, if any. */
  activeTool?: SidebarTool | null;
  onOpenTool?: (tool: SidebarTool) => void;
  /** An accepted arrangement that can still be reversed. */
  undoNotice?: SidebarUndoNotice | null;
  onUndo?: () => void;
  /** Fixed notification center control mounted before the updates slot. */
  notificationsControl?: ReactNode;
  /** Fixed control mounted in the right system group before Settings. */
  updateControl?: ReactNode;
  onOpenSettings: () => void;
};

/**
 * Fixed footer of the sidebar navigation. The left group holds the work tool
 * pages (Worktrees, Pull requests, Issues, Usage); the right group holds system
 * entries: the fixed updates slot supplied by the caller and Settings. A
 * transient undo notice sits above the row.
 */
export function SidebarFooter({
  capabilities,
  activeTool = null,
  onOpenTool,
  undoNotice = null,
  onUndo,
  notificationsControl,
  updateControl,
  onOpenSettings,
}: SidebarFooterProps) {
  const t = useT();
  const controlClass =
    "relative inline-flex size-6 shrink-0 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-surface-muted hover:text-foreground focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus aria-pressed:bg-surface-muted aria-pressed:text-foreground disabled:pointer-events-none disabled:opacity-40";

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
            {t("Undo")}
          </button>
        </div>
      ) : null}
      <fieldset
        aria-label={t("Sidebar actions")}
        className="m-0 flex min-w-0 items-center justify-between gap-0.5 border-0 p-0"
      >
        <div className="flex min-w-0 items-center gap-0.5">
          {capabilities?.supports_worktree_resources === true ? (
            <button
              type="button"
              aria-label={t("Worktrees")}
              title={t("Worktrees")}
              aria-pressed={activeTool === "worktrees"}
              onClick={() => onOpenTool?.("worktrees")}
              className={controlClass}
            >
              <HardDrive aria-hidden="true" className="size-4" />
            </button>
          ) : null}
          {capabilities?.supports_pr_sync === true ? (
            <button
              type="button"
              aria-label={t("Pull requests")}
              title={t("Pull requests")}
              aria-pressed={activeTool === "pull-requests"}
              onClick={() => onOpenTool?.("pull-requests")}
              className={controlClass}
            >
              <GitPullRequest aria-hidden="true" className="size-4" />
            </button>
          ) : null}
          {capabilities?.supports_issue_sync === true ? (
            <button
              type="button"
              aria-label={t("Issues")}
              title={t("Issues")}
              aria-pressed={activeTool === "issues"}
              onClick={() => onOpenTool?.("issues")}
              className={controlClass}
            >
              <CircleDot aria-hidden="true" className="size-4" />
            </button>
          ) : null}
          <button
            type="button"
            aria-label={t("Usage")}
            title={t("Usage")}
            aria-pressed={activeTool === "usage"}
            onClick={() => onOpenTool?.("usage")}
            className={controlClass}
          >
            <ChartNoAxesColumn aria-hidden="true" className="size-4" />
          </button>
        </div>
        <div className="flex shrink-0 items-center gap-0.5">
          {notificationsControl}
          {updateControl}
          <button
            type="button"
            aria-label={t("Settings")}
            title={t("Settings")}
            onClick={onOpenSettings}
            className={controlClass}
          >
            <Settings aria-hidden="true" className="size-4" />
          </button>
        </div>
      </fieldset>
    </div>
  );
}
