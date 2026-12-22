/** MIME type carrying the dragged thread ids while rows are dragged. */
export const THREAD_DRAG_MIME = "application/x-braid-threads";

/** Drag payload shape: a legacy bare id array or a host-tagged object. */
export type ThreadDragPayload = {
  hostId?: string;
  threadIds: string[];
};

/** Writes one drag payload for the set of dragged thread ids. */
export function setThreadDragData(
  dataTransfer: DataTransfer,
  threadIds: string[],
  hostId?: string,
): void {
  const payload = hostId === undefined ? threadIds : { hostId, threadIds };
  dataTransfer.setData(THREAD_DRAG_MIME, JSON.stringify(payload));
  dataTransfer.setData("text/plain", threadIds.join("\n"));
  dataTransfer.effectAllowed = "move";
}

/**
 * Reads the dragged payload, tolerating an unparseable payload. An array is
 * the legacy single-host shape; an object carries the source host id beside
 * the ids so grouped drops can reject cross-host drags.
 */
export function readThreadDragPayload(
  dataTransfer: DataTransfer | null,
): ThreadDragPayload {
  if (!dataTransfer) {
    return { threadIds: [] };
  }
  const raw = dataTransfer.getData(THREAD_DRAG_MIME);
  if (!raw) {
    return { threadIds: [] };
  }
  try {
    const parsed: unknown = JSON.parse(raw);
    if (Array.isArray(parsed)) {
      return {
        threadIds: parsed.filter(
          (value): value is string => typeof value === "string",
        ),
      };
    }
    if (typeof parsed === "object" && parsed !== null) {
      const record = parsed as { hostId?: unknown; threadIds?: unknown };
      return {
        hostId: typeof record.hostId === "string" ? record.hostId : undefined,
        threadIds: Array.isArray(record.threadIds)
          ? record.threadIds.filter(
              (value): value is string => typeof value === "string",
            )
          : [],
      };
    }
    return { threadIds: [] };
  } catch {
    return { threadIds: [] };
  }
}

/** Reads the dragged thread ids, tolerating an unparseable payload. */
export function readThreadDragIds(dataTransfer: DataTransfer | null): string[] {
  return readThreadDragPayload(dataTransfer).threadIds;
}

/** Whether a drag carries the thread payload at all. */
export function hasThreadDrag(dataTransfer: DataTransfer | null): boolean {
  if (!dataTransfer) {
    return false;
  }
  return (
    dataTransfer.types.includes(THREAD_DRAG_MIME) ||
    dataTransfer.getData(THREAD_DRAG_MIME).length > 0
  );
}

/** One composer reference for a dropped thread. */
export function threadReference(threadId: string): string {
  return `braid-ctx://v1/thread/${threadId}`;
}
