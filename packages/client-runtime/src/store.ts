import type {
  Activity,
  Approval,
  EventEnvelope,
  HostDescriptor,
  Project,
  Thread,
  ThreadSubscribeResult,
  Turn,
  TurnHotSnapshot,
} from "@braid/protocol-ts";
import { createStore, type StoreApi } from "zustand/vanilla";

/** Stable identifier of one connected host. */
export type HostId = string;

/** How a message submitted during an active turn is dispatched by default. */
export type FollowUpBehavior = "steer" | "queue";

/** Most recent checkpoint the host reported for a thread's active turn. */
export type ThreadCheckpoint = {
  turn_id: string;
  checkpoint_id: string;
  progress_summary: string | null;
};

/**
 * All persisted and streamed state of one host. Slices are keyed by their
 * domain identifier so a host with many threads never mixes with another host.
 */
export type HostState = {
  descriptor?: HostDescriptor;
  projects: Project[];
  threads: Thread[];
  turnsByThread: Record<string, Turn[]>;
  queuedTurns: Record<string, Turn[]>;
  activeTurns: Record<string, Turn[]>;
  approvalsByThread: Record<string, Approval[]>;
  /** Timeline activities, appended in committed sequence order per thread. */
  activitiesByThread: Record<string, Activity[]>;
  checkpointByThread: Record<string, ThreadCheckpoint>;
  hotByThread: Record<string, TurnHotSnapshot>;
  /** Highest committed `seq` observed per bare thread id. */
  lastSeqByThread: Record<string, number>;
};

/** Root client state: per-host namespaces plus device-local preferences. */
export type BraidState = {
  hosts: Record<HostId, HostState>;
  followUpBehavior: FollowUpBehavior;
};

/** Listener invoked when a host asks the client to re-subscribe a thread. */
export type ResyncHandler = (hostId: HostId, threadId: string) => void;

export type BraidStoreApi = StoreApi<BraidState> & {
  setHostDescriptor(hostId: HostId, descriptor: HostDescriptor): void;
  setProjects(hostId: HostId, projects: Project[]): void;
  /**
   * Merges an HTTP thread list without regressing newer live state: shared ids
   * keep the row with the higher `last_event_seq` (then `updated_at`), and
   * store-only rows survive only when a live `thread_created` event created them
   * in this session or they already carry a committed sequence watermark.
   */
  setThreads(hostId: HostId, projectId: string, threads: Thread[]): void;
  applyEvent(hostId: HostId, envelope: EventEnvelope): void;
  applySnapshot(
    hostId: HostId,
    threadId: string,
    snapshot: ThreadSubscribeResult,
  ): void;
  setFollowUpBehavior(behavior: FollowUpBehavior): void;
  onResync(handler: ResyncHandler): () => void;
};

/**
 * Keys persisted preferences. Only non-sensitive display behavior is stored;
 * authentication tokens never reach `localStorage`.
 */
const PREFERENCES_KEY = "braid.preferences";

const ACTIVE_TURN_STATUSES: ReadonlySet<Turn["status"]> = new Set([
  "preparing",
  "running",
  "waiting_approval",
]);

/** Turn statuses that end a turn and therefore invalidate its hot buffer. */
const TERMINAL_TURN_STATUSES: ReadonlySet<Turn["status"]> = new Set([
  "completed",
  "interrupted",
  "failed",
  "cancelled",
]);

/** Host streams name threads as `thread:<id>`; state keys use the bare id. */
const THREAD_STREAM_PREFIX = "thread:";

function normalizeThreadKey(threadId: string): string {
  return threadId.startsWith(THREAD_STREAM_PREFIX)
    ? threadId.slice(THREAD_STREAM_PREFIX.length)
    : threadId;
}

type StoredPreferences = { followUpBehavior?: FollowUpBehavior };

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function isFollowUpBehavior(value: unknown): value is FollowUpBehavior {
  return value === "steer" || value === "queue";
}

function getPreferencesStorage(): Storage | null {
  if (typeof window === "undefined") {
    return null;
  }
  try {
    return window.localStorage ?? null;
  } catch {
    return null;
  }
}

function readPreferences(): StoredPreferences {
  const storage = getPreferencesStorage();
  if (!storage) {
    return {};
  }
  const raw = storage.getItem(PREFERENCES_KEY);
  if (!raw) {
    return {};
  }
  try {
    const parsed: unknown = JSON.parse(raw);
    if (isRecord(parsed) && isFollowUpBehavior(parsed.followUpBehavior)) {
      return { followUpBehavior: parsed.followUpBehavior };
    }
  } catch {
    return {};
  }
  return {};
}

function writePreferences(behavior: FollowUpBehavior): void {
  const storage = getPreferencesStorage();
  if (!storage) {
    return;
  }
  storage.setItem(
    PREFERENCES_KEY,
    JSON.stringify({ followUpBehavior: behavior }),
  );
}

function emptyHostState(): HostState {
  return {
    projects: [],
    threads: [],
    turnsByThread: {},
    queuedTurns: {},
    activeTurns: {},
    approvalsByThread: {},
    activitiesByThread: {},
    checkpointByThread: {},
    hotByThread: {},
    lastSeqByThread: {},
  };
}

function emptyHotSnapshot(turnId: string): TurnHotSnapshot {
  return {
    turn_id: turnId,
    delta_seq: 0,
    base_seq: 0,
    text: "",
    reasoning: "",
    active_tools: [],
    approx_bytes: 0,
    overflow_blob_sha256: null,
    overflow_truncated: false,
  };
}

function withoutHotSnapshot(host: HostState, threadId: string): HostState {
  if (!(threadId in host.hotByThread)) {
    return host;
  }
  const hotByThread = { ...host.hotByThread };
  delete hotByThread[threadId];
  return { ...host, hotByThread };
}

function upsertById<T>(items: T[], item: T, id: (candidate: T) => string): T[] {
  const index = items.findIndex((candidate) => id(candidate) === id(item));
  if (index === -1) {
    return [...items, item];
  }
  const next = items.slice();
  next[index] = item;
  return next;
}

function withThread(host: HostState, thread: Thread): HostState {
  return {
    ...host,
    threads: upsertById(host.threads, thread, (item) => item.thread_id),
  };
}

/** Picks the surviving row for a thread id present in the store and a snapshot. */
function preferNewerThread(current: Thread, incoming: Thread): Thread {
  if (incoming.last_event_seq !== current.last_event_seq) {
    return incoming.last_event_seq > current.last_event_seq
      ? incoming
      : current;
  }
  return incoming.updated_at >= current.updated_at ? incoming : current;
}

/**
 * Applies an HTTP thread list for one project on top of live state. Rows of
 * other projects are untouched, shared ids never regress, and a store-only row
 * survives while a live `thread_created` event created it in this session or it
 * already holds a committed sequence watermark; other absent rows are stale.
 */
function mergeThreadSnapshot(
  host: HostState,
  projectId: string,
  incoming: Thread[],
  createdLive: (threadId: string) => boolean,
): HostState {
  const pending = new Map(
    incoming.map((thread) => [thread.thread_id, thread] as const),
  );
  const threads: Thread[] = [];
  for (const existing of host.threads) {
    const next = pending.get(existing.thread_id);
    if (next) {
      pending.delete(existing.thread_id);
      threads.push(preferNewerThread(existing, next));
      continue;
    }
    if (existing.project_id !== projectId) {
      threads.push(existing);
      continue;
    }
    const hasWatermark = (host.lastSeqByThread[existing.thread_id] ?? 0) > 0;
    if (hasWatermark || createdLive(existing.thread_id)) {
      threads.push(existing);
    }
  }
  threads.push(...pending.values());
  return { ...host, threads };
}

function withApproval(host: HostState, approval: Approval): HostState {
  const threadId = approval.thread_id;
  return {
    ...host,
    approvalsByThread: {
      ...host.approvalsByThread,
      [threadId]: upsertById(
        host.approvalsByThread[threadId] ?? [],
        approval,
        (item) => item.approval_id,
      ),
    },
  };
}

function syncTurnCollections(
  host: HostState,
  threadId: string,
  turn: Turn,
): HostState {
  const queued = host.queuedTurns[threadId] ?? [];
  const active = host.activeTurns[threadId] ?? [];
  return {
    ...host,
    turnsByThread: {
      ...host.turnsByThread,
      [threadId]: upsertById(
        host.turnsByThread[threadId] ?? [],
        turn,
        (item) => item.turn_id,
      ),
    },
    queuedTurns: {
      ...host.queuedTurns,
      [threadId]:
        turn.status === "queued"
          ? upsertById(queued, turn, (item) => item.turn_id)
          : queued.filter((item) => item.turn_id !== turn.turn_id),
    },
    activeTurns: {
      ...host.activeTurns,
      [threadId]: ACTIVE_TURN_STATUSES.has(turn.status)
        ? upsertById(active, turn, (item) => item.turn_id)
        : active.filter((item) => item.turn_id !== turn.turn_id),
    },
  };
}

function findTurn(
  host: HostState,
  threadId: string,
  turnId: string,
): Turn | undefined {
  return (host.turnsByThread[threadId] ?? []).find(
    (turn) => turn.turn_id === turnId,
  );
}

function withQueueState(
  host: HostState,
  threadId: string,
  queueHeld: boolean,
  queuedTurnIds: string[],
): HostState {
  const known = new Map<string, Turn>();
  for (const turn of host.queuedTurns[threadId] ?? []) {
    known.set(turn.turn_id, turn);
  }
  for (const turn of host.turnsByThread[threadId] ?? []) {
    known.set(turn.turn_id, turn);
  }
  const queued: Turn[] = [];
  for (const turnId of queuedTurnIds) {
    const turn = known.get(turnId);
    if (turn) {
      queued.push(turn);
    }
  }
  return {
    ...host,
    threads: host.threads.map((thread) =>
      thread.thread_id === threadId
        ? { ...thread, queue_held: queueHeld }
        : thread,
    ),
    queuedTurns: { ...host.queuedTurns, [threadId]: queued },
  };
}

function applyHotDelta(
  host: HostState,
  threadId: string,
  turnId: string,
  deltaSeq: number,
  text: string,
  kind: "text" | "reasoning",
): HostState | null {
  const existing = host.hotByThread[threadId];
  const base: TurnHotSnapshot =
    existing && existing.turn_id === turnId
      ? existing
      : emptyHotSnapshot(turnId);
  if (deltaSeq <= base.delta_seq) {
    return null;
  }
  const next: TurnHotSnapshot =
    kind === "text"
      ? {
          ...base,
          delta_seq: deltaSeq,
          text: base.text + text,
          approx_bytes: base.approx_bytes + text.length,
        }
      : {
          ...base,
          delta_seq: deltaSeq,
          reasoning: base.reasoning + text,
          approx_bytes: base.approx_bytes + text.length,
        };
  return { ...host, hotByThread: { ...host.hotByThread, [threadId]: next } };
}

function reduceEvent(
  host: HostState,
  envelope: EventEnvelope,
): HostState | null {
  const { event, seq, stream_id: streamId } = envelope;

  if (event.type === "text_delta") {
    return applyHotDelta(
      host,
      event.thread_id,
      event.turn_id,
      event.delta_seq,
      event.text,
      "text",
    );
  }
  if (event.type === "reasoning_delta") {
    return applyHotDelta(
      host,
      event.thread_id,
      event.turn_id,
      event.delta_seq,
      event.text,
      "reasoning",
    );
  }

  const streamThreadId = normalizeThreadKey(streamId);
  const lastSeq = host.lastSeqByThread[streamThreadId] ?? 0;
  if (seq > 0 && seq <= lastSeq) {
    return null;
  }
  const applied: HostState =
    seq > 0
      ? {
          ...host,
          lastSeqByThread: { ...host.lastSeqByThread, [streamThreadId]: seq },
        }
      : host;

  switch (event.type) {
    case "thread_created":
    case "thread_updated":
      return withThread(applied, event.thread);
    case "turn_queued":
    case "turn_started":
      return syncTurnCollections(applied, event.turn.thread_id, event.turn);
    case "turn_updated":
    case "turn_completed": {
      const threadId = normalizeThreadKey(event.turn.thread_id);
      const next = syncTurnCollections(applied, threadId, event.turn);
      return TERMINAL_TURN_STATUSES.has(event.turn.status)
        ? withoutHotSnapshot(next, threadId)
        : next;
    }
    case "turn_interrupted": {
      const threadId = normalizeThreadKey(event.thread_id);
      const turn = findTurn(applied, threadId, event.turn_id);
      const next = turn
        ? syncTurnCollections(applied, threadId, {
            ...turn,
            status: "interrupted",
          })
        : applied;
      return withoutHotSnapshot(next, threadId);
    }
    case "turn_hot_snapshot":
      return {
        ...applied,
        hotByThread: {
          ...applied.hotByThread,
          [normalizeThreadKey(event.thread_id)]: event.snapshot,
        },
      };
    case "tool_progress": {
      const threadId = normalizeThreadKey(event.thread_id);
      const existing = applied.hotByThread[threadId];
      const base =
        existing && existing.turn_id === event.turn_id
          ? existing
          : emptyHotSnapshot(event.turn_id);
      return {
        ...applied,
        hotByThread: {
          ...applied.hotByThread,
          [threadId]: {
            ...base,
            active_tools: upsertById(
              base.active_tools,
              event.progress,
              (item) => item.tool_call_id,
            ),
          },
        },
      };
    }
    case "activity": {
      const threadId = normalizeThreadKey(event.activity.thread_id);
      return {
        ...applied,
        activitiesByThread: {
          ...applied.activitiesByThread,
          [threadId]: upsertById(
            applied.activitiesByThread[threadId] ?? [],
            event.activity,
            (item) => item.activity_id,
          ),
        },
      };
    }
    case "checkpoint": {
      const threadId = normalizeThreadKey(event.thread_id);
      return {
        ...applied,
        checkpointByThread: {
          ...applied.checkpointByThread,
          [threadId]: {
            turn_id: event.turn_id,
            checkpoint_id: event.checkpoint_id,
            progress_summary: event.progress_summary ?? null,
          },
        },
      };
    }
    case "approval_requested":
    case "approval_resolved":
      return withApproval(applied, event.approval);
    case "queue_changed":
      return withQueueState(
        applied,
        event.thread_id,
        event.queue_held,
        event.queued_turn_ids,
      );
    case "auth_required": {
      const thread = applied.threads.find(
        (item) => item.thread_id === event.thread_id,
      );
      return thread
        ? withThread(applied, { ...thread, status: "auth_required" })
        : applied;
    }
    default:
      return applied;
  }
}

function reduceSnapshot(
  host: HostState,
  rawThreadId: string,
  snapshot: ThreadSubscribeResult,
): HostState {
  const threadId = normalizeThreadKey(rawThreadId);
  const next = withThread(host, snapshot.thread);
  const previousHot = host.hotByThread[threadId];
  const snapshotHot = snapshot.hot;
  const hot =
    snapshotHot &&
    previousHot &&
    previousHot.turn_id === snapshotHot.turn_id &&
    previousHot.delta_seq > snapshotHot.delta_seq
      ? previousHot
      : snapshotHot;
  const hotByThread = { ...next.hotByThread };
  if (hot) {
    hotByThread[threadId] = hot;
  } else {
    delete hotByThread[threadId];
  }
  return {
    ...next,
    turnsByThread: { ...next.turnsByThread, [threadId]: snapshot.turns },
    queuedTurns: { ...next.queuedTurns, [threadId]: snapshot.queued_turns },
    activeTurns: {
      ...next.activeTurns,
      [threadId]: snapshot.turns.filter((turn) =>
        ACTIVE_TURN_STATUSES.has(turn.status),
      ),
    },
    approvalsByThread: {
      ...next.approvalsByThread,
      [threadId]: snapshot.approvals,
    },
    hotByThread,
    lastSeqByThread: {
      ...next.lastSeqByThread,
      [threadId]: Math.max(
        next.lastSeqByThread[threadId] ?? 0,
        snapshot.committed_seq,
      ),
    },
  };
}

/**
 * Creates the multi-host client store. Every mutation takes an explicit
 * `hostId`, so state can never leak between hosts, and preferences are the only
 * persisted values; authentication tokens stay in memory on the clients.
 */
export function createBraidStore(): BraidStoreApi {
  const resyncHandlers = new Set<ResyncHandler>();
  /** Threads announced by a live `thread_created` frame, keyed by host. */
  const liveCreatedThreads = new Map<HostId, Set<string>>();
  const createdLive = (hostId: HostId): Set<string> => {
    let threads = liveCreatedThreads.get(hostId);
    if (!threads) {
      threads = new Set();
      liveCreatedThreads.set(hostId, threads);
    }
    return threads;
  };
  const store = createStore<BraidState>()(() => ({
    hosts: {},
    followUpBehavior: readPreferences().followUpBehavior ?? "steer",
  }));

  const updateHost = (
    hostId: HostId,
    updater: (host: HostState) => HostState | null,
  ): boolean => {
    let changed = false;
    store.setState((state) => {
      const next = updater(state.hosts[hostId] ?? emptyHostState());
      if (!next) {
        return state;
      }
      changed = true;
      return { hosts: { ...state.hosts, [hostId]: next } };
    });
    return changed;
  };

  return {
    ...store,
    setHostDescriptor(hostId, descriptor) {
      updateHost(hostId, (host) => ({ ...host, descriptor }));
    },
    setProjects(hostId, projects) {
      updateHost(hostId, (host) => ({ ...host, projects }));
    },
    setThreads(hostId, projectId, threads) {
      const created = liveCreatedThreads.get(hostId);
      updateHost(hostId, (host) =>
        mergeThreadSnapshot(
          host,
          projectId,
          threads,
          (threadId) => created?.has(threadId) ?? false,
        ),
      );
    },
    applyEvent(hostId, envelope) {
      const changed = updateHost(hostId, (host) => reduceEvent(host, envelope));
      const { event } = envelope;
      if (changed && event.type === "thread_created") {
        createdLive(hostId).add(normalizeThreadKey(event.thread.thread_id));
      }
      if (!changed || event.type !== "thread_resync_required") {
        return;
      }
      const { thread_id: threadId } = event;
      for (const handler of resyncHandlers) {
        handler(hostId, threadId);
      }
    },
    applySnapshot(hostId, threadId, snapshot) {
      updateHost(hostId, (host) => reduceSnapshot(host, threadId, snapshot));
    },
    setFollowUpBehavior(behavior) {
      store.setState({ followUpBehavior: behavior });
      writePreferences(behavior);
    },
    onResync(handler) {
      resyncHandlers.add(handler);
      return () => {
        resyncHandlers.delete(handler);
      };
    },
  };
}
