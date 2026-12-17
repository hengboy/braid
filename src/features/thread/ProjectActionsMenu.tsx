import {
  Copy,
  FolderOpen,
  MoreHorizontal,
  Settings,
  Trash2,
} from "lucide-react";
import { Menu, MenuItem, MenuSeparator } from "@/components/ui/menu";
import { useT } from "@/lib/i18n";

export type ProjectActionsMenuProps = {
  /** Whether the active host can reveal its checkout in the file manager. */
  showRevealInFinder: boolean;
  onCopyName: () => void;
  onOpenSettings: () => void;
  onRevealInFinder: () => void;
  onDelete: () => void;
};

/**
 * Overflow actions of one project row: copy its name, open its settings card,
 * reveal a local checkout, and delete it behind a confirmation. Deletion is
 * its own group because it is destructive.
 */
export function ProjectActionsMenu({
  showRevealInFinder,
  onCopyName,
  onOpenSettings,
  onRevealInFinder,
  onDelete,
}: ProjectActionsMenuProps) {
  const t = useT();
  return (
    <Menu
      triggerLabel={t("Project actions")}
      trigger={<MoreHorizontal aria-hidden="true" className="size-3.5" />}
    >
      <MenuItem icon={<Copy className="size-3.5" />} onClick={onCopyName}>
        {t("Copy Project Name")}
      </MenuItem>
      <MenuItem
        icon={<Settings className="size-3.5" />}
        onClick={onOpenSettings}
      >
        {t("Project Settings")}
      </MenuItem>
      {showRevealInFinder ? (
        <MenuItem
          icon={<FolderOpen className="size-3.5" />}
          onClick={onRevealInFinder}
        >
          {t("Reveal in Finder")}
        </MenuItem>
      ) : null}
      <MenuSeparator />
      <MenuItem icon={<Trash2 className="size-3.5" />} onClick={onDelete}>
        {t("Delete Project")}
      </MenuItem>
    </Menu>
  );
}
