/**
 * Transient undo for sidebar arrangement operations. An accepted operation
 * reduces to one notice whose commands reverse the same thread set on the host
 * that accepted it. The notice is not persisted: it expires after a short
 * visible period and is replaced by the next arrangement.
 */
export const UNDO_NOTICE_MS = 8_000;

export type ArrangementMethod =
  | "thread_pin"
  | "thread_unpin"
  | "thread_snooze"
  | "thread_wake"
  | "thread_archive"
  | "thread_unarchive"
  | "thread_delete";

export type ArrangementOperation = {
  method: ArrangementMethod;
  /** Threads the host accepted, in the order they were dispatched. */
  threadIds: string[];
  /** Wake time a snooze stored, kept for reference by the inverse. */
  snoozedUntil?: number | null;
  /** Wake time a wake command cleared, restored by the inverse snooze. */
  previousSnoozedUntil?: number | null;
};

export type UndoCommand = {
  method: Exclude<ArrangementMethod, "thread_delete">;
  thread_id: string;
  snoozed_until?: number;
};

export type UndoNotice = {
  summary: string;
  commands: UndoCommand[];
  expiresAt: number;
};

type Inverse = {
  method: Exclude<ArrangementMethod, "thread_delete">;
  summary: string;
};

const INVERSES: Record<Exclude<ArrangementMethod, "thread_delete">, Inverse> = {
  thread_pin: { method: "thread_unpin", summary: "Pinned" },
  thread_unpin: { method: "thread_pin", summary: "Unpinned" },
  thread_snooze: { method: "thread_wake", summary: "Snoozed" },
  thread_wake: { method: "thread_snooze", summary: "Woke" },
  thread_archive: { method: "thread_unarchive", summary: "Archived" },
  thread_unarchive: { method: "thread_archive", summary: "Unarchived" },
};

function inverseCommand(
  operation: ArrangementOperation,
  threadId: string,
): UndoCommand {
  const inverse = INVERSES[operation.method as keyof typeof INVERSES];
  const command: UndoCommand = {
    method: inverse.method,
    thread_id: threadId,
  };
  // Waking a thread restores the wake time it carried before the command, and
  // only that time can make the inverse snooze meaningful again.
  if (
    inverse.method === "thread_snooze" &&
    typeof operation.previousSnoozedUntil === "number"
  ) {
    command.snoozed_until = operation.previousSnoozedUntil;
  }
  return command;
}

/**
 * Builds the notice for one arrangement over the accepted thread set. A delete
 * is final, so it produces no notice and clears any previous one. A newer
 * arrangement always replaces the previous notice and restarts the period.
 */
export function reduceUndoNotice(
  _current: UndoNotice | null,
  operation: ArrangementOperation,
  nowMs: number,
): UndoNotice | null {
  if (
    operation.method === "thread_delete" ||
    operation.threadIds.length === 0
  ) {
    return null;
  }
  const inverse = INVERSES[operation.method];
  const count = operation.threadIds.length;
  return {
    summary: `${inverse.summary} ${count} thread${count === 1 ? "" : "s"}`,
    commands: operation.threadIds.map((threadId) =>
      inverseCommand(operation, threadId),
    ),
    expiresAt: nowMs + UNDO_NOTICE_MS,
  };
}

/** Whether a notice may still issue its inverse commands at `nowMs`. */
export function isUndoNoticeActive(
  notice: UndoNotice | null,
  nowMs: number,
): boolean {
  return notice !== null && nowMs < notice.expiresAt;
}

/** The inverse commands still valid at `nowMs`; empty once the notice expired. */
export function undoCommands(
  notice: UndoNotice | null,
  nowMs: number,
): UndoCommand[] {
  return isUndoNoticeActive(notice, nowMs) ? (notice?.commands ?? []) : [];
}
