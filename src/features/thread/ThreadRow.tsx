import type { Thread } from "@braid/protocol-ts";
import { Archive, ArchiveRestore } from "lucide-react";
import { type FormEvent, useEffect, useRef, useState } from "react";
import { Button } from "@/components/ui/button";
import { Dialog } from "@/components/ui/dialog";
import { cn } from "@/lib/utils";
import { ThreadActionsMenu, type ThreadCopyTarget } from "./ThreadActionsMenu";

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
  selected: boolean;
  nowMs: number;
  onSelect?: (threadId: string, projectId: string) => void;
  onArchive?: (threadId: string) => void;
  onUnarchive?: (threadId: string) => void;
  onRename?: (threadId: string, title: string) => void;
  onDelete?: (threadId: string) => void;
};

/**
 * One sidebar conversation row. The title button selects the thread; hovering
 * or focusing the row reveals its sibling archive and actions controls, and the
 * title swaps for an inline editor while renaming.
 */
export function ThreadRow({
  thread,
  projectId,
  projectName,
  projectPath,
  selected,
  nowMs,
  onSelect,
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

  useEffect(() => {
    if (editing) {
      renameInputRef.current?.focus();
    }
  }, [editing]);

  const title = thread.title.trim() || "New thread";
  const archived =
    thread.archived_at !== null && thread.archived_at !== undefined;
  const activity = formatRelativeActivity(thread.updated_at, nowMs);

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
      aria-label={title}
      aria-current={selected ? "true" : undefined}
      className={cn(
        "group relative rounded-md transition-colors",
        selected ? "bg-surface-muted" : "hover:bg-surface-muted/50",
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
          <span className="min-w-0 flex-1 truncate">{title}</span>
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
          aria-label={archived ? "Unarchive thread" : "Archive thread"}
          title={archived ? "Unarchive thread" : "Archive thread"}
          onClick={() =>
            archived
              ? onUnarchive?.(thread.thread_id)
              : onArchive?.(thread.thread_id)
          }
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
