import type { BraidStoreApi } from "@braid/client-runtime";
import type { Thread } from "@braid/protocol-ts";
import { useEffect, useRef, useState } from "react";
import { isRejectedCommandResult } from "@/lib/errors";
import { useT } from "../lib/i18n";
import {
  ARCHIVE_CONFIRM_MS,
  type ArchiveNotice,
  type ArchiveNoticeItem,
  type ArrangementMethod,
  reduceUndoNotice,
  UNDO_NOTICE_MS,
  type UndoNotice,
  undoCommands,
} from "./undo";

type ArrangementClient = {
  hostId: string;
  store: BraidStoreApi;
};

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
  }>;
};

/**
 * Legacy footer state hidden while an archive flow is loading. It is restored
 * only when the whole archive flow ends with no accepted rows, and is
 * discarded on an accepted archive, a host switch or a newer non-archive
 * arrangement.
 */
type LegacyArrangementSnapshot = {
  notice: UndoNotice | null;
  queue: QueuedArrangement | null;
};

export type ThreadArrangements = {
  undoNotice: UndoNotice | null;
  undoArrangement: () => void;
  archiveNotice: ArchiveNotice | null;
  undoArchiveAll: () => void;
  undoArchiveItem: (threadId: string) => void;
  toggleArchiveNoticeExpanded: () => void;
  collapseArchiveNotice: () => void;
  pinThread: (threadId: string) => void;
  unpinThread: (threadId: string) => void;
  archiveThread: (threadId: string) => void;
  unarchiveThread: (threadId: string) => void;
};

/** Whether the archive notice can still issue inverse commands at `nowMs`. */
function isArchiveUndoable(
  notice: ArchiveNotice | null,
  nowMs: number,
): boolean {
  return Boolean(
    notice &&
      notice.items.length > 0 &&
      notice.pending.length === 0 &&
      notice.confirmation === null &&
      notice.undoing === null &&
      notice.expiresAt !== null &&
      nowMs < notice.expiresAt,
  );
}

/** Owns the reversible side of thread arrangement: accepted rows queue one
 * undo notice, and the notice exposes the exact inverse commands. */
export function useThreadArrangements(input: {
  client: ArrangementClient;
  runCommand: (command: Record<string, unknown>) => Promise<unknown>;
}): ThreadArrangements {
  const { client, runCommand } = input;
  const t = useT();
  const [undoNotice, setUndoNotice] = useState<UndoNotice | null>(null);
  const [archiveNotice, setArchiveNotice] = useState<ArchiveNotice | null>(
    null,
  );
  // Archive responses captured before a host switch or a newer non-archive
  // arrangement belong to a notice that no longer exists.
  const archiveEpoch = useRef(0);
  const legacyArrangementSnapshot = useRef<LegacyArrangementSnapshot | null>(
    null,
  );

  // A notice belongs to the host that accepted the arrangement, so a host
  // switch drops it instead of offering an inverse against another host.
  const previousHostId = useRef(client.hostId);
  useEffect(() => {
    if (previousHostId.current === client.hostId) {
      return;
    }
    previousHostId.current = client.hostId;
    archiveEpoch.current += 1;
    legacyArrangementSnapshot.current = null;
    setUndoNotice(null);
    setArchiveNotice(null);
  }, [client.hostId]);

  /**
   * Arrangement callbacks arrive one thread at a time (a batch drop loops over
   * its ids), so accepted ids queue into one notice per operation and flush on
   * the next task. That keeps the inverse set equal to the accepted thread set
   * instead of letting a later sibling replace an earlier single-thread notice.
   */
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
      },
      Date.now(),
      t,
    );
    setUndoNotice(notice);
  };

  const queueArrangement = (method: ArrangementMethod, threadId: string) => {
    const queue = arrangementQueue.current;
    if (queue && queue.method !== method) {
      flushArrangementNotice();
    }
    if (arrangementQueue.current) {
      arrangementQueue.current.entries.push({ threadId });
    } else {
      arrangementQueue.current = {
        method,
        entries: [{ threadId }],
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
        if (!isRejectedCommandResult(result)) {
          applyArrangement(command.method, command.thread_id);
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

  // While archive commands or inverse commands are in flight the notice stays
  // so their responses can land; expiry resumes once both settle.
  useEffect(() => {
    const notice = archiveNotice;
    if (!notice) {
      return;
    }
    if (notice.pending.length > 0 || notice.undoing !== null) {
      return;
    }
    const deadline = notice.confirmation?.expiresAt ?? notice.expiresAt;
    if (deadline === null) {
      return;
    }
    const remaining = deadline - Date.now();
    if (remaining <= 0) {
      setArchiveNotice(null);
      return;
    }
    const timer = setTimeout(() => setArchiveNotice(null), remaining);
    return () => clearTimeout(timer);
  }, [archiveNotice]);

  // A legacy footer notice hidden for a pending archive returns only once the
  // entire archive flow ended without accepting any row. Clearing the snapshot
  // before restoring keeps repeated effect runs from duplicating the state.
  useEffect(() => {
    if (archiveNotice !== null) {
      return;
    }
    const snapshot = legacyArrangementSnapshot.current;
    if (!snapshot) {
      return;
    }
    legacyArrangementSnapshot.current = null;
    if (snapshot.notice && Date.now() < snapshot.notice.expiresAt) {
      setUndoNotice(snapshot.notice);
    }
    if (snapshot.queue) {
      for (const entry of snapshot.queue.entries) {
        queueArrangement(snapshot.queue.method, entry.threadId);
      }
    }
  }, [archiveNotice]);

  // A flushed notice must not leave a pending timer behind on unmount.
  useEffect(
    () => () => {
      if (arrangementFlush.current !== null) {
        clearTimeout(arrangementFlush.current);
      }
    },
    [],
  );

  const collapseArchiveNotice = () => {
    setArchiveNotice((current) => {
      if (!current?.expanded) {
        return current;
      }
      return { ...current, expanded: false };
    });
  };

  const toggleArchiveNoticeExpanded = () => {
    setArchiveNotice((current) => {
      if (!current || !isArchiveUndoable(current, Date.now())) {
        return current;
      }
      return { ...current, expanded: !current.expanded };
    });
  };

  const undoArchiveAll = () => {
    const notice = archiveNotice;
    if (!notice || !isArchiveUndoable(notice, Date.now())) {
      return;
    }
    const epoch = archiveEpoch.current;
    const targets = notice.items;
    setArchiveNotice((current) => {
      if (!current || archiveEpoch.current !== epoch) {
        return current;
      }
      return { ...current, undoing: "all" };
    });

    void Promise.all(
      targets.map((item) =>
        runCommand({
          method: "thread_unarchive",
          thread_id: item.threadId,
        }).then(
          (result) => ({
            item,
            accepted: !isRejectedCommandResult(result),
          }),
          () => ({ item, accepted: false }),
        ),
      ),
    ).then((results) => {
      for (const result of results) {
        if (result.accepted) {
          applyArrangement("thread_unarchive", result.item.threadId);
        }
      }
      if (archiveEpoch.current !== epoch) {
        return;
      }
      const accepted = results
        .filter((result) => result.accepted)
        .map((result) => result.item);
      const acceptedIds = new Set(accepted.map((item) => item.threadId));
      const now = Date.now();
      setArchiveNotice((current) => {
        if (!current || archiveEpoch.current !== epoch) {
          return current;
        }
        if (accepted.length === 0) {
          return { ...current, undoing: null };
        }
        const remainingItems = current.items.filter(
          (item) => !acceptedIds.has(item.threadId),
        );
        if (remainingItems.length === 0) {
          if (current.pending.length > 0) {
            return {
              ...current,
              items: [],
              expiresAt: null,
              undoing: null,
            };
          }
          return {
            items: [],
            pending: [],
            expiresAt: null,
            expanded: false,
            undoing: null,
            confirmation: {
              items: accepted,
              expiresAt: now + ARCHIVE_CONFIRM_MS,
            },
          };
        }
        if (current.expiresAt !== null && now >= current.expiresAt) {
          return null;
        }
        return { ...current, items: remainingItems, undoing: null };
      });
    });
  };

  const undoArchiveItem = (threadId: string) => {
    const notice = archiveNotice;
    if (!notice || !isArchiveUndoable(notice, Date.now())) {
      return;
    }
    const item = notice.items.find((entry) => entry.threadId === threadId);
    if (!item) {
      return;
    }
    const epoch = archiveEpoch.current;
    setArchiveNotice((current) => {
      if (!current || archiveEpoch.current !== epoch) {
        return current;
      }
      return { ...current, undoing: [threadId] };
    });

    const keepItem = () => {
      if (archiveEpoch.current !== epoch) {
        return;
      }
      setArchiveNotice((current) => {
        if (!current || archiveEpoch.current !== epoch) {
          return current;
        }
        return { ...current, undoing: null };
      });
    };

    void runCommand({
      method: "thread_unarchive",
      thread_id: threadId,
    }).then(
      (result) => {
        if (isRejectedCommandResult(result)) {
          keepItem();
          return;
        }
        applyArrangement("thread_unarchive", threadId);
        if (archiveEpoch.current !== epoch) {
          return;
        }
        const now = Date.now();
        setArchiveNotice((current) => {
          if (!current || archiveEpoch.current !== epoch) {
            return current;
          }
          const remaining = current.items.filter(
            (entry) => entry.threadId !== threadId,
          );
          if (remaining.length === 0 && current.pending.length === 0) {
            return {
              items: [],
              pending: [],
              expiresAt: null,
              expanded: false,
              undoing: null,
              confirmation: {
                items: [item],
                expiresAt: now + ARCHIVE_CONFIRM_MS,
              },
            };
          }
          return { ...current, items: remaining, undoing: null };
        });
      },
      () => keepItem(),
    );
  };

  const latestUndo = useRef(() => {
    // Replaced on every render with the current notice routing.
  });
  useEffect(() => {
    latestUndo.current = () => {
      if (isArchiveUndoable(archiveNotice, Date.now())) {
        undoArchiveAll();
      } else {
        undoArrangement();
      }
    };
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

  /** A newer non-archive arrangement replaces the archive notice on this host. */
  const replaceArchiveNotice = () => {
    archiveEpoch.current += 1;
    legacyArrangementSnapshot.current = null;
    setArchiveNotice(null);
  };

  const pinThread = (threadId: string) => {
    void runCommand({ method: "thread_pin", thread_id: threadId }).then(
      (result) => {
        if (!isRejectedCommandResult(result)) {
          applyArrangement("thread_pin", threadId);
          replaceArchiveNotice();
          queueArrangement("thread_pin", threadId);
        }
      },
    );
  };

  const unpinThread = (threadId: string) => {
    void runCommand({ method: "thread_unpin", thread_id: threadId }).then(
      (result) => {
        if (!isRejectedCommandResult(result)) {
          applyArrangement("thread_unpin", threadId);
          replaceArchiveNotice();
          queueArrangement("thread_unpin", threadId);
        }
      },
    );
  };

  const archiveThread = (threadId: string) => {
    // Starting an archive while an inverse is in flight would reset `undoing`
    // and race the pending Undo, so ignore archive commands until it settles.
    if (archiveNotice?.undoing) {
      return;
    }
    const hostState = client.store.getState().hosts[client.hostId];
    const row = [
      ...(hostState?.threads ?? []),
      ...Object.values(hostState?.archivedThreads ?? {}),
    ].find((thread) => thread.thread_id === threadId);
    const projectName =
      hostState?.projects?.find(
        (project) => project.project_id === row?.project_id,
      )?.name ?? "";
    const item: ArchiveNoticeItem = {
      threadId,
      title: row?.title || threadId,
      projectName,
    };
    const epoch = archiveEpoch.current;

    // While the archive loads, hide any legacy footer notice and queued legacy
    // flush so only the archive card shows. Snapshot the first legacy state of
    // this archive flow; a rejected flow restores it, while an accepted archive
    // (or host switch / newer non-archive arrangement) discards it.
    if (
      legacyArrangementSnapshot.current === null &&
      (undoNotice !== null || arrangementQueue.current !== null)
    ) {
      legacyArrangementSnapshot.current = {
        notice: undoNotice,
        queue: arrangementQueue.current
          ? {
              method: arrangementQueue.current.method,
              entries: arrangementQueue.current.entries.map((entry) => ({
                threadId: entry.threadId,
              })),
            }
          : null,
      };
    }
    arrangementQueue.current = null;
    if (arrangementFlush.current !== null) {
      clearTimeout(arrangementFlush.current);
      arrangementFlush.current = null;
    }
    setUndoNotice(null);
    setArchiveNotice((current) => {
      const now = Date.now();
      const stale =
        current !== null &&
        current.pending.length === 0 &&
        current.undoing === null &&
        current.confirmation === null &&
        current.expiresAt !== null &&
        now >= current.expiresAt;
      const base = current && !stale ? current : null;
      return {
        items: base?.items ?? [],
        pending: [
          item,
          ...(base?.pending ?? []).filter(
            (entry) => entry.threadId !== threadId,
          ),
        ],
        expiresAt: base && base.items.length > 0 ? base.expiresAt : null,
        expanded: false,
        undoing: null,
        confirmation: null,
      };
    });

    void runCommand({ method: "thread_archive", thread_id: threadId }).then(
      (result) => {
        const accepted = !isRejectedCommandResult(result);
        if (accepted) {
          applyArrangement("thread_archive", threadId);
        }
        if (archiveEpoch.current !== epoch) {
          return;
        }
        if (accepted) {
          // An accepted archive replaces the legacy footer state for good.
          legacyArrangementSnapshot.current = null;
        }
        setArchiveNotice((current) => {
          if (!current || archiveEpoch.current !== epoch) {
            return current;
          }
          const pending = current.pending.filter(
            (entry) => entry.threadId !== threadId,
          );
          if (!accepted) {
            if (
              current.items.length === 0 &&
              pending.length === 0 &&
              current.confirmation === null
            ) {
              return null;
            }
            return { ...current, pending };
          }
          return {
            ...current,
            items: [
              item,
              ...current.items.filter((entry) => entry.threadId !== threadId),
            ],
            pending,
            expiresAt: Date.now() + UNDO_NOTICE_MS,
            expanded: false,
            confirmation: null,
          };
        });
      },
      () => {
        if (archiveEpoch.current !== epoch) {
          return;
        }
        setArchiveNotice((current) => {
          if (!current || archiveEpoch.current !== epoch) {
            return current;
          }
          const pending = current.pending.filter(
            (entry) => entry.threadId !== threadId,
          );
          if (
            current.items.length === 0 &&
            pending.length === 0 &&
            current.confirmation === null
          ) {
            return null;
          }
          return { ...current, pending };
        });
      },
    );
  };

  const unarchiveThread = (threadId: string) => {
    void runCommand({ method: "thread_unarchive", thread_id: threadId }).then(
      (result) => {
        if (!isRejectedCommandResult(result)) {
          applyArrangement("thread_unarchive", threadId);
          replaceArchiveNotice();
          queueArrangement("thread_unarchive", threadId);
        }
      },
    );
  };
  return {
    undoNotice,
    undoArrangement,
    archiveNotice,
    undoArchiveAll,
    undoArchiveItem,
    toggleArchiveNoticeExpanded,
    collapseArchiveNotice,
    pinThread,
    unpinThread,
    archiveThread,
    unarchiveThread,
  };
}
