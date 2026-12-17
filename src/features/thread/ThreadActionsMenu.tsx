import {
  Archive,
  ArchiveRestore,
  Copy,
  Folder,
  FolderTree,
  Hash,
  MessageSquareText,
  MoreHorizontal,
  Pencil,
  Pin,
  PinOff,
  Trash2,
} from "lucide-react";
import {
  Menu,
  MenuItem,
  MenuSeparator,
  MenuSubmenu,
} from "@/components/ui/menu";
import { useT } from "@/lib/i18n";

/** Clipboard values the row's Copy submenu offers. */
export type ThreadCopyTarget =
  | "thread_name"
  | "thread_id"
  | "project_name"
  | "project_path";

export type ThreadActionsMenuProps = {
  /** Whether the row already carries an archive marker. */
  archived: boolean;
  /** Whether the row is currently pinned. */
  pinned?: boolean;
  onPin?: () => void;
  onUnpin?: () => void;
  onRename: () => void;
  onCopy: (target: ThreadCopyTarget) => void;
  onArchive: () => void;
  onUnarchive: () => void;
  onDelete: () => void;
  onOpenChange?: (open: boolean) => void;
};

/**
 * Overflow actions of one conversation card: pin/unpin, rename, copy its
 * identifying values, archive or unarchive it, and delete it behind a
 * confirmation.
 */
export function ThreadActionsMenu({
  archived,
  pinned = false,
  onPin,
  onUnpin,
  onRename,
  onCopy,
  onArchive,
  onUnarchive,
  onDelete,
  onOpenChange,
}: ThreadActionsMenuProps) {
  const t = useT();
  return (
    <Menu
      triggerLabel={t("Thread actions")}
      trigger={<MoreHorizontal aria-hidden="true" className="size-3.5" />}
      onOpenChange={onOpenChange}
    >
      {archived ? null : (
        <MenuItem
          icon={
            pinned ? (
              <PinOff className="size-3.5" />
            ) : (
              <Pin className="size-3.5" />
            )
          }
          onClick={pinned ? onUnpin : onPin}
        >
          {pinned ? t("Unpin") : t("Pin")}
        </MenuItem>
      )}
      <MenuItem icon={<Pencil className="size-3.5" />} onClick={onRename}>
        {t("Rename")}
      </MenuItem>
      <MenuSubmenu label={t("Copy")} icon={<Copy className="size-3.5" />}>
        <MenuItem
          icon={<MessageSquareText className="size-3.5" />}
          onClick={() => onCopy("thread_name")}
        >
          {t("Thread name")}
        </MenuItem>
        <MenuItem
          icon={<Hash className="size-3.5" />}
          onClick={() => onCopy("thread_id")}
        >
          {t("Thread ID")}
        </MenuItem>
        <MenuItem
          icon={<Folder className="size-3.5" />}
          onClick={() => onCopy("project_name")}
        >
          {t("Project name")}
        </MenuItem>
        <MenuItem
          icon={<FolderTree className="size-3.5" />}
          onClick={() => onCopy("project_path")}
        >
          {t("Project path")}
        </MenuItem>
      </MenuSubmenu>
      <MenuItem
        icon={
          archived ? (
            <ArchiveRestore className="size-3.5" />
          ) : (
            <Archive className="size-3.5" />
          )
        }
        onClick={archived ? onUnarchive : onArchive}
      >
        {archived ? t("Unarchive") : t("Archive")}
      </MenuItem>
      <MenuSeparator />
      <MenuItem icon={<Trash2 className="size-3.5" />} onClick={onDelete}>
        {t("Delete")}
      </MenuItem>
    </Menu>
  );
}
