/** MIME type carrying a thread id array while rows are dragged. */
export const THREAD_DRAG_MIME = "application/x-braid-threads";

/** Writes one drag payload for the set of dragged thread ids. */
export function setThreadDragData(
  dataTransfer: DataTransfer,
  threadIds: string[],
): void {
  dataTransfer.setData(THREAD_DRAG_MIME, JSON.stringify(threadIds));
  dataTransfer.setData("text/plain", threadIds.join("\n"));
  dataTransfer.effectAllowed = "move";
}

/** Reads the dragged thread ids, tolerating an unparseable payload. */
export function readThreadDragIds(dataTransfer: DataTransfer | null): string[] {
  if (!dataTransfer) {
    return [];
  }
  const raw = dataTransfer.getData(THREAD_DRAG_MIME);
  if (!raw) {
    return [];
  }
  try {
    const parsed: unknown = JSON.parse(raw);
    return Array.isArray(parsed)
      ? parsed.filter((value): value is string => typeof value === "string")
      : [];
  } catch {
    return [];
  }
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
