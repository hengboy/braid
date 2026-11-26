import type {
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
  hotByThread: Record<string, TurnHotSnapshot>;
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
    hotByThread: {},
    lastSeqByThread: {},
  };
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
      : {
          turn_id: turnId,
          delta_seq: 0,
          text: "",
          reasoning: "",
          active_tools: [],
          approx_bytes: 0,
          overflow_blob_sha256: null,
          overflow_truncated: false,
        };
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

  const lastSeq = host.lastSeqByThread[streamId] ?? 0;
  if (seq > 0 && seq <= lastSeq) {
    return null;
  }
  const applied: HostState =
    seq > 0
      ? {
          ...host,
          lastSeqByThread: { ...host.lastSeqByThread, [streamId]: seq },
        }
      : host;

  switch (event.type) {
    case "thread_created":
    case "thread_updated":
      return withThread(applied, event.thread);
    case "turn_queued":
    case "turn_started":
    case "turn_updated":
    case "turn_completed":
      return syncTurnCollections(applied, event.turn.thread_id, event.turn);
    case "turn_interrupted": {
      const turn = findTurn(applied, event.thread_id, event.turn_id);
      return turn
        ? syncTurnCollections(applied, event.thread_id, {
            ...turn,
            status: "interrupted",
          })
        : applied;
    }
    case "turn_hot_snapshot":
      return {
        ...applied,
        hotByThread: {
          ...applied.hotByThread,
          [event.thread_id]: event.snapshot,
        },
      };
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
  threadId: string,
  snapshot: ThreadSubscribeResult,
): HostState {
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
    applyEvent(hostId, envelope) {
      const changed = updateHost(hostId, (host) => reduceEvent(host, envelope));
      if (!changed || envelope.event.type !== "thread_resync_required") {
        return;
      }
      const { thread_id: threadId } = envelope.event;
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
