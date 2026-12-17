import { type Translate, translate } from "../lib/i18n";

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
  | "thread_archive"
  | "thread_unarchive"
  | "thread_delete";

export type ArrangementOperation = {
  method: ArrangementMethod;
  /** Threads the host accepted, in the order they were dispatched. */
  threadIds: string[];
};

export type UndoCommand = {
  method: Exclude<ArrangementMethod, "thread_delete">;
  thread_id: string;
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
  thread_archive: { method: "thread_unarchive", summary: "Archived" },
  thread_unarchive: { method: "thread_archive", summary: "Unarchived" },
};

/** English fallback for callers that do not supply a translator. */
const english: Translate = (source, vars) => translate("en", source, vars);

function inverseCommand(
  operation: ArrangementOperation,
  threadId: string,
): UndoCommand {
  const inverse = INVERSES[operation.method as keyof typeof INVERSES];
  return {
    method: inverse.method,
    thread_id: threadId,
  };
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
  t: Translate = english,
): UndoNotice | null {
  if (
    operation.method === "thread_delete" ||
    operation.threadIds.length === 0
  ) {
    return null;
  }
  const inverse = INVERSES[operation.method];
  const count = operation.threadIds.length;
  const summary = t(inverse.summary);
  return {
    summary:
      count === 1
        ? t("{summary} {count} thread", { summary, count })
        : t("{summary} {count} threads", { summary, count }),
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
