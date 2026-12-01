import { MoreHorizontal } from "lucide-react";
import {
  Menu,
  MenuItem,
  MenuSeparator,
  MenuSubmenu,
} from "@/components/ui/menu";

/** Clipboard values the row's Copy submenu offers. */
export type ThreadCopyTarget =
  | "thread_name"
  | "thread_id"
  | "project_name"
  | "project_path";

export type ThreadActionsMenuProps = {
  /** Whether the row already carries an archive marker. */
  archived: boolean;
  onRename: () => void;
  onCopy: (target: ThreadCopyTarget) => void;
  onArchive: () => void;
  onUnarchive: () => void;
  onDelete: () => void;
};

/**
 * Overflow actions of one conversation row: rename, copy its identifying
 * values, archive or unarchive it, and delete it behind a confirmation.
 */
export function ThreadActionsMenu({
  archived,
  onRename,
  onCopy,
  onArchive,
  onUnarchive,
  onDelete,
}: ThreadActionsMenuProps) {
  return (
    <Menu
      triggerLabel="Thread actions"
      trigger={<MoreHorizontal aria-hidden="true" className="size-3.5" />}
    >
      <MenuItem onClick={onRename}>Rename</MenuItem>
      <MenuSubmenu label="Copy">
        <MenuItem onClick={() => onCopy("thread_name")}>Thread name</MenuItem>
        <MenuItem onClick={() => onCopy("thread_id")}>Thread ID</MenuItem>
        <MenuItem onClick={() => onCopy("project_name")}>Project name</MenuItem>
        <MenuItem onClick={() => onCopy("project_path")}>Project path</MenuItem>
      </MenuSubmenu>
      <MenuItem onClick={archived ? onUnarchive : onArchive}>
        {archived ? "Unarchive" : "Archive"}
      </MenuItem>
      <MenuSeparator />
      <MenuItem onClick={onDelete}>Delete</MenuItem>
    </Menu>
  );
}
