import type { Thread } from "@braid/protocol-ts";
import { ContextMenu, ContextMenuItem } from "@/components/ui/context-menu";

export type ThreadContextMenuProps = {
  open: boolean;
  x: number;
  y: number;
  /** Threads the menu acts on; one row means a single-thread menu. */
  threads: Thread[];
  onClose: () => void;
  onRename: (threadId: string) => void;
  onPin: (threadIds: string[]) => void;
  onUnpin: (threadIds: string[]) => void;
  onSnooze: (threadIds: string[]) => void;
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
  onClose,
  onRename,
  onPin,
  onUnpin,
  onSnooze,
  onArchive,
  onUnarchive,
}: ThreadContextMenuProps) {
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
          ? `${threads.length} threads selected`
          : "Thread actions"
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
            Rename
          </ContextMenuItem>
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
        {allPinned ? "Unpin" : "Pin"}
      </ContextMenuItem>
      <ContextMenuItem
        disabled={allArchived}
        onClick={() => {
          onClose();
          onSnooze(ids);
        }}
      >
        Snooze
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
        {allArchived ? "Unarchive" : "Archive"}
      </ContextMenuItem>
    </ContextMenu>
  );
}
