import {
  Copy,
  FolderOpen,
  MoreHorizontal,
  Settings,
  Trash2,
} from "lucide-react";
import { Menu, MenuItem, MenuSeparator } from "@/components/ui/menu";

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
  return (
    <Menu
      triggerLabel="Project actions"
      trigger={<MoreHorizontal aria-hidden="true" className="size-3.5" />}
    >
      <MenuItem icon={<Copy className="size-3.5" />} onClick={onCopyName}>
        Copy Project Name
      </MenuItem>
      <MenuItem
        icon={<Settings className="size-3.5" />}
        onClick={onOpenSettings}
      >
        Project Settings
      </MenuItem>
      {showRevealInFinder ? (
        <MenuItem
          icon={<FolderOpen className="size-3.5" />}
          onClick={onRevealInFinder}
        >
          Reveal in Finder
        </MenuItem>
      ) : null}
      <MenuSeparator />
      <MenuItem icon={<Trash2 className="size-3.5" />} onClick={onDelete}>
        Delete Project
      </MenuItem>
    </Menu>
  );
}
