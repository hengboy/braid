import type { Thread } from "@braid/protocol-ts";
import { useCallback, useEffect, useReducer, useRef, useState } from "react";
import { isRestartInterrupted, isRunInFlight } from "./thread-sections";

/** Thread ids with a completed-but-unopened run, keyed to completion time. */
export type CompletionMarks = Record<string, number>;

/** Completion marks of every host the client has watched. */
export type CompletionMarksByHost = Record<string, CompletionMarks>;

type CompletionHosts = Record<string, { threads: Thread[] }>;

/**
 * Browser-local completion marks. They are display state only: the host stays
 * the authority for a thread's lifecycle, so a cleared or missing marker never
 * changes what a run does.
 */
const STORAGE_KEY = "braid.thread-run-completions";

/** Upper bound on persisted marks per host, keeping the newest completions. */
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

/** Keeps valid timestamps only and drops the oldest rows past the cap. */
function normalizeMarks(marks: CompletionMarks): CompletionMarks {
  return Object.fromEntries(
    Object.entries(marks)
      .filter(([, completedAt]) => isCompletionTime(completedAt))
      .sort((left, right) => right[1] - left[1])
      .slice(0, MAX_MARKS_PER_HOST),
  );
}

/** Reads every persisted host map, discarding malformed entries. */
function readCompletionMarks(): CompletionMarksByHost {
  const store = storage();
  if (!store) {
    return {};
  }
  let parsed: unknown;
  try {
    const raw = store.getItem(STORAGE_KEY);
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
    const hostMarks = normalizeMarks(value as CompletionMarks);
    if (Object.keys(hostMarks).length > 0) {
      marks[hostId] = hostMarks;
    }
  }
  return marks;
}

function writeCompletionMarks(marks: CompletionMarksByHost): void {
  const store = storage();
  if (!store) {
    return;
  }
  try {
    store.setItem(STORAGE_KEY, JSON.stringify(marks));
  } catch {
    // A full or blocked storage simply drops the display marker.
  }
}

/**
 * Watches every host's thread rows and keeps one mark per thread that finished a
 * run since its last open. A mark is recorded only on the in-flight to `idle`
 * transition, removed when the thread starts another run or is restart-interrupted,
 * and cleared by the caller through `markSeen` when the conversation is opened.
 * Persisting the map keeps a reload from resurrecting work the reader already saw.
 */
export function useThreadCompletion(hosts: CompletionHosts): {
  marksByHost: CompletionMarksByHost;
  markSeen: (hostId: string, threadId: string) => void;
} {
  const [initialMarks] = useState(readCompletionMarks);
  const marksRef = useRef<CompletionMarksByHost>(initialMarks);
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
          isRestartInterrupted(thread.status)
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
      writeCompletionMarks(marks);
      bump();
    }
  }, [hosts]);

  const markSeen = useCallback((hostId: string, threadId: string) => {
    const marks = marksRef.current;
    const hostMarks = marks[hostId];
    if (!hostMarks || !(threadId in hostMarks)) {
      return;
    }
    const next = { ...hostMarks };
    delete next[threadId];
    marks[hostId] = next;
    writeCompletionMarks(marks);
    bump();
  }, []);

  return { marksByHost: marksRef.current, markSeen };
}
