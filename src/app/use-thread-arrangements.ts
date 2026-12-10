import { asRecord, type BraidStoreApi } from "@braid/client-runtime";
import type { Thread } from "@braid/protocol-ts";
import { useEffect, useRef, useState } from "react";
import {
  type ArrangementMethod,
  reduceUndoNotice,
  type UndoNotice,
  undoCommands,
} from "./undo";

type ArrangementClient = {
  hostId: string;
  store: BraidStoreApi;
};

/** `runCommand` returns this marker when the host rejected the command. */
function commandRejected(result: unknown): boolean {
  return asRecord(result)?.ok === false;
}

export type ThreadArrangements = {
  undoNotice: UndoNotice | null;
  undoArrangement: () => void;
  pinThread: (threadId: string) => void;
  unpinThread: (threadId: string) => void;
  snoozeThreads: (
    threadIds: string[],
    snoozedUntil: number,
  ) => Promise<unknown[]>;
  archiveThread: (threadId: string) => void;
  unarchiveThread: (threadId: string) => void;
};

/** Owns the reversible side of thread arrangement: accepted rows queue one
 * undo notice, and the notice exposes the exact inverse commands. */
export function useThreadArrangements(input: {
  client: ArrangementClient;
  runCommand: (command: Record<string, unknown>) => Promise<unknown>;
}): ThreadArrangements {
  const { client, runCommand } = input;
  const [undoNotice, setUndoNotice] = useState<UndoNotice | null>(null);

  // A notice belongs to the host that accepted the arrangement, so a host
  // switch drops it instead of offering an inverse against another host.
  const previousHostId = useRef(client.hostId);
  useEffect(() => {
    if (previousHostId.current === client.hostId) {
      return;
    }
    previousHostId.current = client.hostId;
    setUndoNotice(null);
  }, [client.hostId]);

  /**
   * Arrangement callbacks arrive one thread at a time (a batch drop loops over
   * its ids), so accepted ids queue into one notice per operation and flush on
   * the next task. That keeps the inverse set equal to the accepted thread set
   * instead of letting a later sibling replace an earlier single-thread notice.
   */
  type QueuedArrangement = {
    method: ArrangementMethod;
    entries: Array<{
      threadId: string;
      previousSnoozedUntil?: number | null;
    }>;
  };
  const arrangementQueue = useRef<QueuedArrangement | null>(null);
  const arrangementFlush = useRef<ReturnType<typeof setTimeout> | null>(null);

  const flushArrangementNotice = () => {
    const queue = arrangementQueue.current;
    arrangementQueue.current = null;
    if (arrangementFlush.current !== null) {
      clearTimeout(arrangementFlush.current);
      arrangementFlush.current = null;
    }
    if (!queue || queue.entries.length === 0) {
      return;
    }
    const threadIds = queue.entries.map((entry) => entry.threadId);
    const notice = reduceUndoNotice(
      null,
      {
        method: queue.method,
        threadIds,
        previousSnoozedUntil: queue.entries.find(
          (entry) => typeof entry.previousSnoozedUntil === "number",
        )?.previousSnoozedUntil,
      },
      Date.now(),
    );
    if (notice && queue.method === "thread_wake") {
      // Every woken thread restores the wake time it carried at dispatch time,
      // which a batch may report differently per thread.
      const previous = new Map(
        queue.entries.map(
          (entry) => [entry.threadId, entry.previousSnoozedUntil] as const,
        ),
      );
      notice.commands = notice.commands.map((command) => {
        const prior = previous.get(command.thread_id);
        return typeof prior === "number"
          ? { ...command, snoozed_until: prior }
          : command;
      });
    }
    setUndoNotice(notice);
  };

  const queueArrangement = (
    method: ArrangementMethod,
    threadId: string,
    previousSnoozedUntil?: number | null,
  ) => {
    const queue = arrangementQueue.current;
    if (queue && queue.method !== method) {
      flushArrangementNotice();
    }
    if (arrangementQueue.current) {
      arrangementQueue.current.entries.push({ threadId, previousSnoozedUntil });
    } else {
      arrangementQueue.current = {
        method,
        entries: [{ threadId, previousSnoozedUntil }],
      };
    }
    if (arrangementFlush.current === null) {
      arrangementFlush.current = setTimeout(() => {
        arrangementFlush.current = null;
        flushArrangementNotice();
      }, 0);
    }
  };

  /**
   * Shows an accepted arrangement immediately on this host, including an
   * archived row that leaves the visible lists. The committed `thread_updated`
   * event remains authoritative and replaces this projection when it arrives.
   */
  const applyArrangement = (
    method: Exclude<ArrangementMethod, "thread_delete">,
    threadId: string,
    snoozedUntil?: number,
  ) => {
    const hostState = client.store.getState().hosts[client.hostId];
    const row = [
      ...(hostState?.threads ?? []),
      ...Object.values(hostState?.archivedThreads ?? {}),
    ].find((thread) => thread.thread_id === threadId);
    if (!row) {
      return;
    }
    // A committed event may already carry the accepted result; only fill the
    // gap for a host that has not published one yet.
    const reflected =
      method === "thread_pin"
        ? row.pinned_at !== null && row.pinned_at !== undefined
        : method === "thread_unpin"
          ? row.pinned_at === null || row.pinned_at === undefined
          : method === "thread_snooze"
            ? row.snoozed_until === snoozedUntil
            : method === "thread_wake"
              ? row.snoozed_until === null || row.snoozed_until === undefined
              : method === "thread_archive"
                ? row.archived_at !== null && row.archived_at !== undefined
                : row.archived_at === null || row.archived_at === undefined;
    if (reflected) {
      return;
    }
    const now = Date.now();
    const thread: Thread = {
      ...row,
      pinned_at:
        method === "thread_pin"
          ? now
          : method === "thread_unpin"
            ? null
            : (row.pinned_at ?? null),
      snoozed_until:
        method === "thread_snooze"
          ? (snoozedUntil ?? null)
          : method === "thread_wake"
            ? null
            : (row.snoozed_until ?? null),
      archived_at:
        method === "thread_archive"
          ? now
          : method === "thread_unarchive"
            ? null
            : (row.archived_at ?? null),
    };
    client.store.applyEvent(client.hostId, {
      seq: 0,
      stream_id: `thread:${threadId}`,
      event: { type: "thread_updated", thread },
    });
  };

  /** Hides the notice and issues its still-valid inverse commands on this host. */
  const undoArrangement = () => {
    const notice = undoNotice;
    if (!notice) {
      return;
    }
    const commands = undoCommands(notice, Date.now());
    setUndoNotice(null);
    for (const command of commands) {
      void runCommand({ ...command }).then((result) => {
        if (!commandRejected(result)) {
          applyArrangement(
            command.method,
            command.thread_id,
            command.snoozed_until,
          );
        }
      });
    }
  };

  // The notice owns its lifetime: whenever one appears, a timer clears it at
  // its expiry so an untouched footer returns to the plain controls.
  useEffect(() => {
    if (!undoNotice) {
      return;
    }
    const remaining = undoNotice.expiresAt - Date.now();
    if (remaining <= 0) {
      setUndoNotice(null);
      return;
    }
    const timer = setTimeout(() => setUndoNotice(null), remaining);
    return () => clearTimeout(timer);
  }, [undoNotice]);

  // A flushed notice must not leave a pending timer behind on unmount.
  useEffect(
    () => () => {
      if (arrangementFlush.current !== null) {
        clearTimeout(arrangementFlush.current);
      }
    },
    [],
  );

  const latestUndo = useRef(undoArrangement);
  useEffect(() => {
    latestUndo.current = undoArrangement;
  });

  // Mod+Z reverses the latest arrangement while its notice is still active.
  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if (
        (event.metaKey || event.ctrlKey) &&
        !event.altKey &&
        !event.shiftKey &&
        event.key.toLowerCase() === "z"
      ) {
        event.preventDefault();
        latestUndo.current();
      }
    };
    document.addEventListener("keydown", onKeyDown);
    return () => document.removeEventListener("keydown", onKeyDown);
  }, []);

  const pinThread = (threadId: string) => {
    void runCommand({ method: "thread_pin", thread_id: threadId }).then(
      (result) => {
        if (!commandRejected(result)) {
          applyArrangement("thread_pin", threadId);
          queueArrangement("thread_pin", threadId);
        }
      },
    );
  };

  const unpinThread = (threadId: string) => {
    void runCommand({ method: "thread_unpin", thread_id: threadId }).then(
      (result) => {
        if (!commandRejected(result)) {
          applyArrangement("thread_unpin", threadId);
          queueArrangement("thread_unpin", threadId);
        }
      },
    );
  };

  const snoozeThreads = (threadIds: string[], snoozedUntil: number) =>
    Promise.all(
      threadIds.map(async (threadId) => {
        const result = await runCommand({
          method: "thread_snooze",
          thread_id: threadId,
          snoozed_until: snoozedUntil,
        });
        if (!commandRejected(result)) {
          applyArrangement("thread_snooze", threadId, snoozedUntil);
          queueArrangement("thread_snooze", threadId);
        }
        return result;
      }),
    );

  const archiveThread = (threadId: string) => {
    void runCommand({ method: "thread_archive", thread_id: threadId }).then(
      (result) => {
        if (!commandRejected(result)) {
          applyArrangement("thread_archive", threadId);
          queueArrangement("thread_archive", threadId);
        }
      },
    );
  };

  const unarchiveThread = (threadId: string) => {
    void runCommand({ method: "thread_unarchive", thread_id: threadId }).then(
      (result) => {
        if (!commandRejected(result)) {
          applyArrangement("thread_unarchive", threadId);
          queueArrangement("thread_unarchive", threadId);
        }
      },
    );
  };
  return {
    undoNotice,
    undoArrangement,
    pinThread,
    unpinThread,
    snoozeThreads,
    archiveThread,
    unarchiveThread,
  };
}
