import type { Thread } from "@braid/protocol-ts";
import { Archive, ArchiveRestore, Clock, Pin } from "lucide-react";
import {
  type DragEvent,
  type FormEvent,
  type MouseEvent,
  useEffect,
  useRef,
  useState,
} from "react";
import { Button } from "@/components/ui/button";
import { Dialog } from "@/components/ui/dialog";
import { cn } from "@/lib/utils";
import { ThreadActionsMenu, type ThreadCopyTarget } from "./ThreadActionsMenu";
import type { StatusDot } from "./thread-sections";

const MONTHS = [
  "Jan",
  "Feb",
  "Mar",
  "Apr",
  "May",
  "Jun",
  "Jul",
  "Aug",
  "Sep",
  "Oct",
  "Nov",
  "Dec",
] as const;

const MINUTE_MS = 60_000;
const HOUR_MS = 3_600_000;
const DAY_MS = 86_400_000;

/** Persisted activity timestamps before this are fixture sentinels, not dates. */
const MIN_ACTIVITY_MS = 946_684_800_000;

const DOT_CLASS: Record<Exclude<StatusDot, "none">, string> = {
  danger: "bg-danger",
  warning: "bg-warning",
  accent: "bg-accent",
};

/**
 * Formats a thread's last activity as a compact age. A missing timestamp
 * renders nothing, a future or sub-minute one renders `now`, and anything older
 * than a week renders its local calendar date.
 */
export function formatRelativeActivity(
  updatedAt: number,
  nowMs: number,
): string {
  if (!Number.isFinite(updatedAt) || updatedAt <= 0) {
    return "";
  }
  const diff = nowMs - updatedAt;
  if (diff < MINUTE_MS) {
    return "now";
  }
  if (diff < HOUR_MS) {
    return `${Math.floor(diff / MINUTE_MS)}m`;
  }
  if (diff < DAY_MS) {
    return `${Math.floor(diff / HOUR_MS)}h`;
  }
  if (diff < 7 * DAY_MS) {
    return `${Math.floor(diff / DAY_MS)}d`;
  }
  const updated = new Date(updatedAt);
  const now = new Date(nowMs);
  const label = `${MONTHS[updated.getMonth()]} ${updated.getDate()}`;
  return updated.getFullYear() === now.getFullYear()
    ? label
    : `${label}, ${updated.getFullYear()}`;
}

export type ThreadRowProps = {
  thread: Thread;
  /** Project the row is grouped under; also supplies its copy values. */
  projectId: string;
  projectName: string;
  projectPath: string;
  /** Names the project inline for rows outside a project header. */
  showProjectName?: boolean;
  /** Visible label when the title itself must stay unrendered. */
  displayTitle?: string;
  /** Whether the workspace currently shows this thread. */
  selected: boolean;
  /** Whether the row belongs to the sidebar's multi-selection. */
  multiSelected?: boolean;
  nowMs: number;
  /** Whether the sidebar classifies the row as snoozed right now. */
  snoozed?: boolean;
  statusDot?: StatusDot;
  /** A changing number asks the row to open its inline title editor. */
  renameRequest?: number;
  onSelect?: (threadId: string, projectId: string) => void;
  onRowClick?: (
    thread: Thread,
    event: { metaKey: boolean; ctrlKey: boolean; shiftKey: boolean },
  ) => void;
  onContextMenu?: (thread: Thread, event: MouseEvent) => void;
  onDragStart?: (thread: Thread, event: DragEvent) => void;
  onPin?: (threadId: string) => void;
  onUnpin?: (threadId: string) => void;
  onSnooze?: (threadId: string) => void;
  onArchive?: (threadId: string) => void;
  onUnarchive?: (threadId: string) => void;
  onRename?: (threadId: string, title: string) => void;
  onDelete?: (threadId: string) => void;
};

/**
 * One sidebar conversation row. The title button selects the thread; hovering
 * or focusing the row reveals its sibling arrangement and actions controls,
 * and the title swaps for an inline editor while renaming. Project name, status
 * dot and snooze/archive markers are the only metadata the row carries.
 */
export function ThreadRow({
  thread,
  projectId,
  projectName,
  projectPath,
  showProjectName = false,
  displayTitle,
  selected,
  multiSelected = false,
  nowMs,
  snoozed: snoozedOverride,
  statusDot = "none",
  renameRequest,
  onSelect,
  onRowClick,
  onContextMenu,
  onDragStart,
  onPin,
  onUnpin,
  onSnooze,
  onArchive,
  onUnarchive,
  onRename,
  onDelete,
}: ThreadRowProps) {
  const [editing, setEditing] = useState(false);
  const [draft, setDraft] = useState("");
  const [copyError, setCopyError] = useState<string | null>(null);
  const [confirmingDelete, setConfirmingDelete] = useState(false);
  const renameInputRef = useRef<HTMLInputElement>(null);
  const seenRenameRequest = useRef(renameRequest);

  useEffect(() => {
    if (editing) {
      renameInputRef.current?.focus();
    }
  }, [editing]);

  useEffect(() => {
    if (
      renameRequest === undefined ||
      renameRequest === seenRenameRequest.current
    ) {
      return;
    }
    seenRenameRequest.current = renameRequest;
    setDraft(thread.title.trim() || "New thread");
    setEditing(true);
  }, [renameRequest, thread.title]);

  const title = thread.title.trim() || "New thread";
  const visibleTitle = displayTitle ?? title;
  const archived =
    thread.archived_at !== null && thread.archived_at !== undefined;
  const snoozed =
    snoozedOverride ??
    (thread.snoozed_until !== null &&
      thread.snoozed_until !== undefined &&
      thread.snoozed_until > nowMs);
  const pinned = thread.pinned_at !== null && thread.pinned_at !== undefined;
  const activity =
    thread.updated_at < MIN_ACTIVITY_MS
      ? ""
      : formatRelativeActivity(thread.updated_at, nowMs);

  const beginRename = () => {
    setDraft(title);
    setEditing(true);
  };

  const submitRename = (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    const next = draft.trim();
    setEditing(false);
    if (!next) {
      return;
    }
    onRename?.(thread.thread_id, next);
  };

  const copyValue = async (target: ThreadCopyTarget) => {
    const value =
      target === "thread_name"
        ? title
        : target === "thread_id"
          ? thread.thread_id
          : target === "project_name"
            ? projectName
            : projectPath;
    try {
      await navigator.clipboard.writeText(value);
      setCopyError(null);
    } catch {
      setCopyError("Could not copy the thread details to the clipboard.");
    }
  };

  return (
    <article
      data-thread-card
      data-thread-id={thread.thread_id}
      data-status-dot={statusDot}
      data-archived={archived ? "true" : undefined}
      data-snoozed={snoozed ? "true" : undefined}
      data-selected={multiSelected ? "true" : undefined}
      aria-label={title}
      aria-current={selected ? "true" : undefined}
      draggable
      onDragStart={(event) => onDragStart?.(thread, event)}
      onClick={(event) => {
        if (event.metaKey || event.ctrlKey || event.shiftKey) {
          onRowClick?.(thread, event);
        }
      }}
      onKeyDown={(event) => {
        if (event.key !== "Enter" && event.key !== " ") {
          return;
        }
        if (event.metaKey || event.ctrlKey || event.shiftKey) {
          event.preventDefault();
          onRowClick?.(thread, event);
        }
      }}
      onContextMenu={(event) => onContextMenu?.(thread, event)}
      className={cn(
        "group relative rounded-md transition-colors",
        multiSelected
          ? "bg-accent/15 ring-1 ring-accent/40"
          : selected
            ? "bg-surface-muted"
            : "hover:bg-surface-muted/50",
      )}
    >
      {editing ? (
        <form onSubmit={submitRename} className="px-2 py-1">
          <input
            ref={renameInputRef}
            aria-label="Thread title"
            value={draft}
            onChange={(event) => setDraft(event.target.value)}
            onKeyDown={(event) => {
              if (event.key === "Escape") {
                event.preventDefault();
                setEditing(false);
              }
            }}
            className={cn(
              "w-full rounded-sm border border-border bg-surface-raised px-1.5 py-0.5 text-sm text-foreground",
              "focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus",
            )}
          />
        </form>
      ) : (
        <button
          type="button"
          aria-label={archived ? "Select thread" : title}
          onClick={() => onSelect?.(thread.thread_id, projectId)}
          className={cn(
            "flex w-full items-center gap-2 px-2 py-1.5 pr-12 text-left text-sm",
            "focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus",
            selected ? "font-medium text-foreground" : "text-muted-foreground",
          )}
        >
          {statusDot === "none" ? (
            <span aria-hidden="true" className="size-1.5 shrink-0" />
          ) : (
            <span
              aria-hidden="true"
              data-status-signal={statusDot}
              className={cn(
                "size-1.5 shrink-0 rounded-full",
                DOT_CLASS[statusDot],
              )}
            />
          )}
          <span className="min-w-0 flex-1 truncate">{visibleTitle}</span>
          {showProjectName ? (
            <span className="max-w-24 shrink-0 truncate text-[11px] text-muted-foreground">
              {projectName}
            </span>
          ) : null}
          {archived ? (
            <span
              data-thread-marker="archived"
              className="shrink-0 rounded-sm bg-surface-raised px-1 text-[10px] text-muted-foreground"
            >
              Archived
            </span>
          ) : null}
          {snoozed ? (
            <span
              data-thread-marker="snoozed"
              className="shrink-0 rounded-sm bg-surface-raised px-1 text-[10px] text-muted-foreground"
            >
              Snoozed
            </span>
          ) : null}
          {activity ? (
            <span
              className="shrink-0 text-[11px] tabular-nums text-muted-foreground"
              title={new Date(thread.updated_at).toLocaleString()}
            >
              {activity}
            </span>
          ) : null}
        </button>
      )}
      <div
        className={cn(
          "pointer-events-none absolute inset-y-0 right-1 flex items-center gap-0.5 opacity-0 transition-opacity",
          "group-hover:pointer-events-auto group-hover:opacity-100",
          "group-focus-within:pointer-events-auto group-focus-within:opacity-100",
        )}
      >
        <button
          type="button"
          aria-label={pinned ? "Unpin thread" : "Pin thread"}
          title={pinned ? "Unpin thread" : "Pin thread"}
          onClick={(event) => {
            event.stopPropagation();
            if (pinned) {
              onUnpin?.(thread.thread_id);
            } else {
              onPin?.(thread.thread_id);
            }
          }}
          className={cn(
            "inline-flex size-5 items-center justify-center rounded-sm bg-surface-raised text-muted-foreground transition-colors",
            "hover:bg-surface-muted hover:text-foreground",
            "focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus",
          )}
        >
          <Pin aria-hidden="true" className="size-3.5" />
        </button>
        <button
          type="button"
          aria-label="Snooze thread"
          title="Snooze thread"
          onClick={(event) => {
            event.stopPropagation();
            onSnooze?.(thread.thread_id);
          }}
          className={cn(
            "inline-flex size-5 items-center justify-center rounded-sm bg-surface-raised text-muted-foreground transition-colors",
            "hover:bg-surface-muted hover:text-foreground",
            "focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus",
          )}
        >
          <Clock aria-hidden="true" className="size-3.5" />
        </button>
        <button
          type="button"
          aria-label={archived ? "Unarchive thread" : "Archive thread"}
          title={archived ? "Unarchive thread" : "Archive thread"}
          onClick={(event) => {
            event.stopPropagation();
            if (archived) {
              onUnarchive?.(thread.thread_id);
            } else {
              onArchive?.(thread.thread_id);
            }
          }}
          className={cn(
            "inline-flex size-5 items-center justify-center rounded-sm bg-surface-raised text-muted-foreground transition-colors",
            "hover:bg-surface-muted hover:text-foreground",
            "focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus",
          )}
        >
          {archived ? (
            <ArchiveRestore aria-hidden="true" className="size-3.5" />
          ) : (
            <Archive aria-hidden="true" className="size-3.5" />
          )}
        </button>
        <ThreadActionsMenu
          archived={archived}
          onRename={beginRename}
          onCopy={(target) => void copyValue(target)}
          onArchive={() => onArchive?.(thread.thread_id)}
          onUnarchive={() => onUnarchive?.(thread.thread_id)}
          onDelete={() => setConfirmingDelete(true)}
        />
      </div>
      {copyError ? (
        <p role="alert" className="px-2 pb-1 text-[11px] text-danger">
          {copyError}
        </p>
      ) : null}
      <Dialog
        open={confirmingDelete}
        onOpenChange={(open) => {
          if (!open) {
            setConfirmingDelete(false);
          }
        }}
        title="Delete thread"
        description={`Delete "${title}" and its turns? This cannot be undone.`}
      >
        <div className="flex justify-end gap-2">
          <Button
            variant="outline"
            size="sm"
            onClick={() => setConfirmingDelete(false)}
          >
            Cancel
          </Button>
          <Button
            variant="danger"
            size="sm"
            onClick={() => {
              setConfirmingDelete(false);
              onDelete?.(thread.thread_id);
            }}
          >
            Delete thread
          </Button>
        </div>
      </Dialog>
    </article>
  );
}
