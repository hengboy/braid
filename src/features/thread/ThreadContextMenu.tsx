import type { Thread } from "@braid/protocol-ts";
import { ContextMenu, ContextMenuItem } from "@/components/ui/context-menu";
import { useT } from "@/lib/i18n";

export type ThreadContextMenuProps = {
  open: boolean;
  x: number;
  y: number;
  /** Threads the menu acts on; one row means a single-thread menu. */
  threads: Thread[];
  /** Thread ids whose workspace records a merge conflict. */
  conflictThreadIds?: ReadonlySet<string>;
  onClose: () => void;
  onRename: (threadId: string) => void;
  onDismissMergeConflict?: (threadId: string) => void;
  onPin: (threadIds: string[]) => void;
  onUnpin: (threadIds: string[]) => void;
  onArchive: (threadIds: string[]) => void;
  onUnarchive: (threadIds: string[]) => void;
};

function archived(thread: Thread): boolean {
  return thread.archived_at !== null && thread.archived_at !== undefined;
}

/**
 * Right-click menu of one row or of the whole multi-selection. A multi-row
 * menu offers only batch arrangement actions; a single row keeps rename and the
 * archive toggle alongside them.
 */
export function ThreadContextMenu({
  open,
  x,
  y,
  threads,
  conflictThreadIds,
  onClose,
  onRename,
  onDismissMergeConflict,
  onPin,
  onUnpin,
  onArchive,
  onUnarchive,
}: ThreadContextMenuProps) {
  const t = useT();
  const ids = threads.map((thread) => thread.thread_id);
  const single = threads.length === 1 ? threads[0] : null;
  const allArchived = threads.every(archived);
  const allPinned = threads.every(
    (thread) => thread.pinned_at !== null && thread.pinned_at !== undefined,
  );

  return (
    <ContextMenu
      open={open}
      x={x}
      y={y}
      label={
        threads.length > 1
          ? t("{count} threads selected", { count: threads.length })
          : t("Thread actions")
      }
      onClose={onClose}
    >
      {single ? (
        <>
          <ContextMenuItem
            onClick={() => {
              onClose();
              onRename(single.thread_id);
            }}
          >
            {t("Rename")}
          </ContextMenuItem>
          {conflictThreadIds?.has(single.thread_id) ? (
            <ContextMenuItem
              onClick={() => {
                onClose();
                onDismissMergeConflict?.(single.thread_id);
              }}
            >
              {t("Ignore merge conflict")}
            </ContextMenuItem>
          ) : null}
          <hr className="my-1 h-px border-0 bg-border" />
        </>
      ) : null}
      <ContextMenuItem
        disabled={allArchived}
        onClick={() => {
          onClose();
          if (allPinned) {
            onUnpin(ids);
          } else {
            onPin(ids);
          }
        }}
      >
        {allPinned ? t("Unpin") : t("Pin")}
      </ContextMenuItem>
      <ContextMenuItem
        onClick={() => {
          onClose();
          if (allArchived) {
            onUnarchive(ids);
          } else {
            onArchive(ids);
          }
        }}
      >
        {allArchived ? t("Unarchive") : t("Archive")}
      </ContextMenuItem>
    </ContextMenu>
  );
}
