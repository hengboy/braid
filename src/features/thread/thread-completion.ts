import type { Thread } from "@braid/protocol-ts";
import {
  useCallback,
  useEffect,
  useMemo,
  useReducer,
  useRef,
  useState,
} from "react";
import { isRestartInterrupted, isRunInFlight } from "./thread-sections";

/** Thread ids with a completed-but-unopened run, keyed to completion time. */
export type CompletionMarks = Record<string, number>;

/** Completion marks of every host the client has watched. */
export type CompletionMarksByHost = Record<string, CompletionMarks>;

type CompletionHosts = Record<string, { threads: Thread[] }>;

/**
 * Browser-local completion marks. They are display state only: the host stays
 * the authority for a thread's lifecycle, so a cleared or missing marker never
 * changes what a run does. Host-authored `Thread.completed_at` timestamps are
 * merged with these marks on read, while the observed transition fallback under
 * this key keeps older peers and legacy marks working.
 */
const STORAGE_KEY = "braid.thread-run-completions";

/**
 * Host completion timestamps the operator has already opened, keyed per host
 * and thread with the exact host `completed_at` value. Opening a thread writes
 * its host timestamp here instead of clearing the host's own marker, so an
 * offline or reloaded completion stays cleared until a newer run finishes.
 * Entries are validated positive finite timestamps without a timestamp cap and
 * pruned only when a loaded host row's `completed_at` no longer equals the
 * stored value; entries for rows not currently loaded stay so they do not
 * resurrect when the row returns.
 */
const SEEN_STORAGE_KEY = "braid.thread-run-completions-seen";

/** Upper bound on persisted local marks per host, keeping the newest completions. */
const MAX_MARKS_PER_HOST = 500;

function storage(): Storage | null {
  if (typeof window === "undefined") {
    return null;
  }
  try {
    return window.localStorage ?? null;
  } catch {
    return null;
  }
}

function isCompletionTime(value: unknown): value is number {
  return typeof value === "number" && Number.isFinite(value) && value > 0;
}

/** Keeps valid timestamps only and drops the oldest local marks past the cap. */
function normalizeMarks(marks: CompletionMarks): CompletionMarks {
  return Object.fromEntries(
    Object.entries(marks)
      .filter(([, completedAt]) => isCompletionTime(completedAt))
      .sort((left, right) => right[1] - left[1])
      .slice(0, MAX_MARKS_PER_HOST),
  );
}

/** Keeps valid positive finite timestamps only; seen entries are never capped. */
function normalizeSeenMarks(marks: CompletionMarks): CompletionMarks {
  return Object.fromEntries(
    Object.entries(marks).filter(([, completedAt]) =>
      isCompletionTime(completedAt),
    ),
  );
}

/**
 * Drops seen timestamps that the current host rows invalidated: a loaded row
 * whose `completed_at` is missing or no longer equals the stored seen value has
 * started another run, failed or otherwise cleared its completion, so the old
 * timestamp can never match it again. Entries for threads absent from the
 * loaded rows (archived, offline or not yet loaded) are preserved.
 */
function pruneSeenMarks(
  hosts: CompletionHosts,
  seen: CompletionMarksByHost,
): CompletionMarksByHost {
  let next: CompletionMarksByHost | null = null;
  for (const [hostId, host] of Object.entries(hosts)) {
    const hostSeen = seen[hostId];
    if (!hostSeen) {
      continue;
    }
    const completedAtByThread = new Map(
      host.threads.map((thread) => [thread.thread_id, thread.completed_at]),
    );
    let pruned: CompletionMarks | null = null;
    for (const [threadId, seenAt] of Object.entries(hostSeen)) {
      if (!completedAtByThread.has(threadId)) {
        continue;
      }
      const completedAt = completedAtByThread.get(threadId);
      if (isCompletionTime(completedAt) && completedAt === seenAt) {
        continue;
      }
      pruned ??= { ...hostSeen };
      delete pruned[threadId];
    }
    if (pruned) {
      next ??= { ...seen };
      if (Object.keys(pruned).length === 0) {
        delete next[hostId];
      } else {
        next[hostId] = pruned;
      }
    }
  }
  return next ?? seen;
}

/** Reads every persisted host map, discarding malformed entries. */
function readStoredMarks(
  key: string,
  normalize: (marks: CompletionMarks) => CompletionMarks,
): CompletionMarksByHost {
  const store = storage();
  if (!store) {
    return {};
  }
  let parsed: unknown;
  try {
    const raw = store.getItem(key);
    if (!raw) {
      return {};
    }
    parsed = JSON.parse(raw);
  } catch {
    return {};
  }
  if (parsed === null || typeof parsed !== "object" || Array.isArray(parsed)) {
    return {};
  }
  const marks: CompletionMarksByHost = {};
  for (const [hostId, value] of Object.entries(parsed)) {
    if (value === null || typeof value !== "object" || Array.isArray(value)) {
      continue;
    }
    const hostMarks = normalize(value as CompletionMarks);
    if (Object.keys(hostMarks).length > 0) {
      marks[hostId] = hostMarks;
    }
  }
  return marks;
}

function writeStoredMarks(key: string, marks: CompletionMarksByHost): void {
  const store = storage();
  if (!store) {
    return;
  }
  try {
    store.setItem(key, JSON.stringify(marks));
  } catch {
    // A full or blocked storage simply drops the display marker.
  }
}

/**
 * Overlays host-authored completion timestamps on the browser-local marks.
 * A host timestamp newer than that thread's recorded seen timestamp makes the
 * row Done and wins over the local clock for ordering; an idle row without one
 * keeps only its legacy or observed local mark.
 */
function mergeHostCompletions(
  hosts: CompletionHosts,
  marks: CompletionMarksByHost,
  seen: CompletionMarksByHost,
): CompletionMarksByHost {
  let merged: CompletionMarksByHost | null = null;
  for (const [hostId, host] of Object.entries(hosts)) {
    for (const thread of host.threads) {
      if (thread.status !== "idle") {
        continue;
      }
      const completedAt = thread.completed_at;
      if (!isCompletionTime(completedAt)) {
        continue;
      }
      const seenAt = seen[hostId]?.[thread.thread_id] ?? 0;
      if (completedAt <= seenAt) {
        continue;
      }
      const currentHostMarks = merged?.[hostId] ?? marks[hostId] ?? {};
      if (currentHostMarks[thread.thread_id] === completedAt) {
        continue;
      }
      merged ??= { ...marks };
      merged[hostId] = {
        ...currentHostMarks,
        [thread.thread_id]: completedAt,
      };
    }
  }
  return merged ?? marks;
}

/**
 * Watches every host's thread rows and keeps one mark per thread that finished a
 * run since its last open. Host-authored `Thread.completed_at` values merged
 * with the persisted marks produce a Done row even when a run finished while no
 * client was connected, while the observed in-flight to `idle` transition
 * remains the fallback for older peers that omit the field. A mark is removed
 * when the thread starts another run, is restart-interrupted, fails into
 * `error` or requires `auth_required`, and `markSeen` clears the local mark and
 * records the host completion timestamp as seen when the conversation is
 * opened (the sidebar still orders the row by its host `completed_at` after the
 * Done mark clears). Seen timestamps have no size cap: stale entries are pruned
 * from the current host rows instead. Persisting both maps keeps a reload from
 * resurrecting work the reader already saw.
 */
export function useThreadCompletion(hosts: CompletionHosts): {
  marksByHost: CompletionMarksByHost;
  markSeen: (hostId: string, threadId: string) => void;
} {
  const [initialMarks] = useState(() =>
    readStoredMarks(STORAGE_KEY, normalizeMarks),
  );
  const [initialSeen] = useState(() =>
    readStoredMarks(SEEN_STORAGE_KEY, normalizeSeenMarks),
  );
  const marksRef = useRef<CompletionMarksByHost>(initialMarks);
  const seenRef = useRef<CompletionMarksByHost>(initialSeen);
  const hostsRef = useRef<CompletionHosts>(hosts);
  hostsRef.current = hosts;
  const previousStatuses = useRef<
    Record<string, Record<string, Thread["status"]>>
  >({});
  const [, bump] = useReducer((revision: number) => revision + 1, 0);

  useEffect(() => {
    const marks = marksRef.current;
    const previous = previousStatuses.current;
    const nextPrevious: Record<string, Record<string, Thread["status"]>> = {};
    let changed = false;
    for (const [hostId, host] of Object.entries(hosts)) {
      const before = previous[hostId] ?? {};
      const current: Record<string, Thread["status"]> = {};
      let hostMarks = marks[hostId];
      let hostChanged = false;
      for (const thread of host.threads) {
        current[thread.thread_id] = thread.status;
        const was = before[thread.thread_id];
        if (
          isRunInFlight(thread.status) ||
          isRestartInterrupted(thread.status) ||
          thread.status === "error" ||
          thread.status === "auth_required"
        ) {
          if (hostMarks && thread.thread_id in hostMarks) {
            hostMarks = { ...hostMarks };
            delete hostMarks[thread.thread_id];
            hostChanged = true;
          }
          continue;
        }
        if (
          thread.status === "idle" &&
          was !== undefined &&
          isRunInFlight(was)
        ) {
          hostMarks = { ...(hostMarks ?? {}), [thread.thread_id]: Date.now() };
          hostChanged = true;
        }
      }
      if (hostChanged && hostMarks) {
        marks[hostId] = normalizeMarks(hostMarks);
        changed = true;
      }
      nextPrevious[hostId] = current;
    }
    previousStatuses.current = nextPrevious;
    if (changed) {
      marksRef.current = { ...marks };
      writeStoredMarks(STORAGE_KEY, marksRef.current);
    }
    const prunedSeen = pruneSeenMarks(hosts, seenRef.current);
    if (prunedSeen !== seenRef.current) {
      seenRef.current = prunedSeen;
      writeStoredMarks(SEEN_STORAGE_KEY, prunedSeen);
      changed = true;
    }
    if (changed) {
      bump();
    }
  }, [hosts]);

  const markSeen = useCallback((hostId: string, threadId: string) => {
    let changed = false;
    const marks = marksRef.current;
    const hostMarks = marks[hostId];
    if (hostMarks && threadId in hostMarks) {
      const nextHostMarks = { ...hostMarks };
      delete nextHostMarks[threadId];
      const nextMarks = { ...marks, [hostId]: nextHostMarks };
      marksRef.current = nextMarks;
      writeStoredMarks(STORAGE_KEY, nextMarks);
      changed = true;
    }
    const thread = hostsRef.current[hostId]?.threads.find(
      (row) => row.thread_id === threadId,
    );
    const completedAt = thread?.completed_at;
    const seen = seenRef.current;
    let nextSeen = seen;
    if (isCompletionTime(completedAt)) {
      const hostSeen = nextSeen[hostId] ?? {};
      if (completedAt > (hostSeen[threadId] ?? 0)) {
        nextSeen = {
          ...nextSeen,
          [hostId]: normalizeSeenMarks({
            ...hostSeen,
            [threadId]: completedAt,
          }),
        };
      }
    }
    nextSeen = pruneSeenMarks(hostsRef.current, nextSeen);
    if (nextSeen !== seen) {
      seenRef.current = nextSeen;
      writeStoredMarks(SEEN_STORAGE_KEY, nextSeen);
      changed = true;
    }
    if (changed) {
      bump();
    }
  }, []);

  const marksByHost = useMemo(
    () => mergeHostCompletions(hosts, marksRef.current, seenRef.current),
    [hosts, marksRef.current, seenRef.current],
  );

  return { marksByHost, markSeen };
}
