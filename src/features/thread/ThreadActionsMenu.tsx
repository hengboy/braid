import {
  Archive,
  ArchiveRestore,
  Copy,
  Folder,
  FolderTree,
  GitBranch,
  GitFork,
  GitMerge,
  Hash,
  Link2,
  MessageSquareText,
  MoreHorizontal,
  Pencil,
  Pin,
  PinOff,
  Trash2,
  Users,
} from "lucide-react";
import {
  Menu,
  MenuItem,
  MenuSeparator,
  MenuSubmenu,
} from "@/components/ui/menu";
import { useT } from "@/lib/i18n";
import { type ActivePluginCommand, getPluginSectionIcon } from "../plugins";
import { threadReference } from "./thread-drag";

/** Clipboard values the row's Copy submenu offers. */
export type ThreadCopyTarget =
  | "thread_name"
  | "thread_id"
  | "thread_reference"
  | "branch_name"
  | "project_name"
  | "project_path";

/** Values a thread's Copy submenu turns into one clipboard string. */
export type ThreadCopyValues = {
  target: ThreadCopyTarget;
  title: string;
  threadId: string;
  branchName?: string | null;
  projectName: string;
  projectPath: string;
};

/** Resolves the clipboard text for one Copy submenu target. */
export function threadCopyValue({
  target,
  title,
  threadId,
  branchName,
  projectName,
  projectPath,
}: ThreadCopyValues): string {
  switch (target) {
    case "thread_name":
      return title;
    case "thread_id":
      return threadId;
    case "thread_reference":
      return threadReference(threadId);
    case "branch_name":
      return branchName?.trim() ?? "";
    case "project_name":
      return projectName;
    case "project_path":
      return projectPath;
  }
}

export type ThreadActionsMenuProps = {
  /** Whether the row already carries an archive marker. */
  archived: boolean;
  /** Whether the row is currently pinned. */
  pinned?: boolean;
  /** Checkout branch shown in the preview; copied when present. */
  branchName?: string | null;
  /** Whether the row's workspace records a merge conflict. */
  mergeConflict?: boolean;
  onPin?: () => void;
  onUnpin?: () => void;
  onRename: () => void;
  onFork?: () => void;
  onOpenCollaborationRoles?: () => void;
  /** Plugin commands contributed to the thread actions surface. */
  pluginCommands?: readonly ActivePluginCommand[];
  /** Invoked with the selected plugin command entry. */
  onPluginCommand?: (command: ActivePluginCommand) => void;
  onDismissMergeConflict?: () => void;
  onCopy: (target: ThreadCopyTarget) => void;
  onArchive: () => void;
  onUnarchive: () => void;
  onCleanupArchived?: () => void;
  onDelete: () => void;
  onOpenChange?: (open: boolean) => void;
};

/**
 * Overflow actions of one conversation card: pin/unpin, rename, fork the
 * conversation, copy its identifying values, archive or unarchive it, clear a
 * recorded merge conflict and delete it behind a confirmation.
 */
export function ThreadActionsMenu({
  archived,
  pinned = false,
  branchName,
  mergeConflict = false,
  onPin,
  onUnpin,
  onRename,
  onFork,
  onOpenCollaborationRoles,
  pluginCommands,
  onPluginCommand,
  onDismissMergeConflict,
  onCopy,
  onArchive,
  onUnarchive,
  onCleanupArchived,
  onDelete,
  onOpenChange,
}: ThreadActionsMenuProps) {
  const t = useT();
  const copyableBranch = branchName?.trim();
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
      {onFork ? (
        <MenuItem icon={<GitFork className="size-3.5" />} onClick={onFork}>
          {t("Fork conversation")}
        </MenuItem>
      ) : null}
      {onOpenCollaborationRoles ? (
        <MenuItem
          icon={<Users className="size-3.5" />}
          onClick={onOpenCollaborationRoles}
        >
          {t("Collaboration roles…")}
        </MenuItem>
      ) : null}
      {pluginCommands?.map((entry) => {
        const Icon = entry.command.icon
          ? getPluginSectionIcon(entry.command.icon)
          : null;
        return (
          <MenuItem
            key={`${entry.plugin.qualified_key}:${entry.command.id}`}
            icon={Icon ? <Icon className="size-3.5" /> : undefined}
            onClick={() => onPluginCommand?.(entry)}
          >
            {entry.command.title}
          </MenuItem>
        );
      })}
      {mergeConflict && onDismissMergeConflict ? (
        <MenuItem
          icon={<GitMerge className="size-3.5" />}
          onClick={onDismissMergeConflict}
        >
          {t("Ignore merge conflict")}
        </MenuItem>
      ) : null}
      <MenuSeparator />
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
          icon={<Link2 className="size-3.5" />}
          onClick={() => onCopy("thread_reference")}
        >
          {t("Thread reference")}
        </MenuItem>
        {copyableBranch ? (
          <MenuItem
            icon={<GitBranch className="size-3.5" />}
            onClick={() => onCopy("branch_name")}
          >
            {t("Branch")}
          </MenuItem>
        ) : null}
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
      <MenuSeparator />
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
      {archived && onCleanupArchived ? (
        <MenuItem
          icon={<Trash2 className="size-3.5" />}
          onClick={onCleanupArchived}
        >
          {t("Clean up now")}
        </MenuItem>
      ) : null}
      <MenuSeparator />
      <MenuItem icon={<Trash2 className="size-3.5" />} onClick={onDelete}>
        {t("Delete")}
      </MenuItem>
    </Menu>
  );
}
