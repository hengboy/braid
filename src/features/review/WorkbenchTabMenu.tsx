import { FileDiff, FolderTree, Globe, Plus } from "lucide-react";
import { Menu, MenuItem } from "@/components/ui/menu";
import { useT } from "@/lib/i18n";
import { cn } from "@/lib/utils";

export type WorkbenchTabMenuProps = {
  /** Whether this scope can open the project-isolated browser tab. */
  canOpenBrowser?: boolean;
  /** Whether this scope can open the Files tab. */
  canOpenFiles?: boolean;
  /** Whether this scope can open the Review (Diff) tab. */
  canOpenDiff?: boolean;
  onOpenBrowser?: () => void;
  onOpenFiles?: () => void;
  onOpenDiff?: () => void;
  /** Renders a compact labelled trigger for a closed-panel workspace header. */
  showLabel?: boolean;
  className?: string;
};

/**
 * Generic workbench tab menu: one shared `+` trigger in the closed-panel
 * headers and the open panel's tab bar. Entries appear only when the scope
 * offers that capability and a callback.
 */
export function WorkbenchTabMenu({
  canOpenBrowser,
  canOpenFiles,
  canOpenDiff,
  onOpenBrowser,
  onOpenFiles,
  onOpenDiff,
  showLabel = false,
  className,
}: WorkbenchTabMenuProps) {
  const t = useT();
  const hasBrowser = Boolean(canOpenBrowser && onOpenBrowser);
  const hasFiles = Boolean(canOpenFiles && onOpenFiles);
  const hasDiff = Boolean(canOpenDiff && onOpenDiff);
  if (!hasBrowser && !hasFiles && !hasDiff) {
    return null;
  }
  return (
    <Menu
      triggerLabel={t("New workbench tab")}
      align="end"
      className={cn(showLabel && "h-7 w-auto gap-1 px-2 text-xs", className)}
      trigger={
        showLabel ? (
          <>
            <Plus aria-hidden="true" className="size-3.5 shrink-0" />
            <span>{t("Workbench")}</span>
          </>
        ) : (
          <Plus aria-hidden="true" className="size-4" />
        )
      }
    >
      {hasBrowser ? (
        <MenuItem
          icon={<Globe aria-hidden="true" className="size-3.5" />}
          onClick={onOpenBrowser}
        >
          {t("Browser")}
        </MenuItem>
      ) : null}
      {hasFiles ? (
        <MenuItem
          icon={<FolderTree aria-hidden="true" className="size-3.5" />}
          onClick={onOpenFiles}
        >
          {t("Files")}
        </MenuItem>
      ) : null}
      {hasDiff ? (
        <MenuItem
          icon={<FileDiff aria-hidden="true" className="size-3.5" />}
          onClick={onOpenDiff}
        >
          {t("Review")}
        </MenuItem>
      ) : null}
    </Menu>
  );
}
