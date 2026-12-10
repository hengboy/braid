/**
 * In-memory navigation history for the thread workspace. The chain is a plain
 * `{ entries, index }` value so it can live in component state, and every
 * transition is pure: callers replace the stored value with the returned one.
 *
 * A thread entry keeps the host and project beside the thread id, so restoring
 * an entry can name the workspace it belongs to instead of guessing from the
 * current selection. The home entry stands for the empty thread workspace that
 * the New Thread action opens.
 */

/** Entries kept before the oldest selection drops off the front. */
export const NAVIGATION_HISTORY_LIMIT = 50;

export type ThreadHistoryEntry = {
  kind: "thread";
  threadId: string;
  hostId: string;
  projectId: string;
};

export type HomeHistoryEntry = {
  kind: "home";
};

export type HistoryEntry = ThreadHistoryEntry | HomeHistoryEntry;

export type NavigationHistory = {
  entries: HistoryEntry[];
  index: number;
};

/** A thread a caller wants recorded, always with its host and project. */
export type ThreadSelection = {
  threadId: string;
  hostId: string;
  projectId: string;
};

/** Whether a stored entry still names a target the caller can open. */
export type HistoryEntryExists = (entry: HistoryEntry) => boolean;

export type NavigationAvailability = {
  canBack: boolean;
  canForward: boolean;
  current: HistoryEntry | null;
};

/**
 * Stored entries always carry a host and project so a restored selection is
 * complete. A caller that omits either identity is rejected rather than
 * recorded against a guessed workspace.
 */
function threadEntry(selection: ThreadSelection): ThreadHistoryEntry {
  const { threadId, hostId, projectId } = selection;
  if (
    typeof hostId !== "string" ||
    hostId.length === 0 ||
    typeof projectId !== "string" ||
    projectId.length === 0
  ) {
    throw new TypeError(
      "A thread selection requires a host id and a project id.",
    );
  }
  return { kind: "thread", threadId, hostId, projectId };
}

/** Appends one entry after the current index, dropping the discarded branch. */
function append(
  state: NavigationHistory,
  entry: HistoryEntry,
): NavigationHistory {
  const kept = [...state.entries.slice(0, state.index + 1), entry];
  const entries =
    kept.length > NAVIGATION_HISTORY_LIMIT
      ? kept.slice(kept.length - NAVIGATION_HISTORY_LIMIT)
      : kept;
  return { entries, index: entries.length - 1 };
}

export function emptyNavigationHistory(): NavigationHistory {
  return { entries: [], index: -1 };
}

/**
 * Records a thread selection. Re-selecting the entry already at the cursor
 * keeps the chain and truncates anything ahead of it, so a later reselect after
 * going back discards the same forward branch a new selection would.
 */
export function recordSelection(
  state: NavigationHistory,
  selection: ThreadSelection,
): NavigationHistory {
  const current = state.entries[state.index];
  if (current?.kind === "thread" && current.threadId === selection.threadId) {
    const entries = state.entries.slice(0, state.index + 1);
    return entries.length === state.entries.length
      ? state
      : { entries, index: state.index };
  }
  return append(state, threadEntry(selection));
}

/** Appends the home entry unless the cursor already sits on it. */
export function goHome(state: NavigationHistory): NavigationHistory {
  const current = state.entries[state.index];
  if (current?.kind === "home") {
    return state;
  }
  return append(state, { kind: "home" });
}

/**
 * Moves the cursor to the nearest earlier entry the caller still recognizes.
 * A chain whose every earlier entry is gone keeps its cursor and stays intact.
 */
export function goBack(
  state: NavigationHistory,
  exists: HistoryEntryExists = () => true,
): NavigationHistory {
  for (let index = state.index - 1; index >= 0; index -= 1) {
    const entry = state.entries[index];
    if (entry && exists(entry)) {
      return { entries: state.entries, index };
    }
  }
  return state;
}

/** Moves the cursor forward to the nearest still-valid entry, or stays put. */
export function goForward(
  state: NavigationHistory,
  exists: HistoryEntryExists = () => true,
): NavigationHistory {
  for (let index = state.index + 1; index < state.entries.length; index += 1) {
    const entry = state.entries[index];
    if (entry && exists(entry)) {
      return { entries: state.entries, index };
    }
  }
  return state;
}

/**
 * Reports the cursor entry and whether a valid target exists in either
 * direction. Deleted targets are counted through `exists`, so a button never
 * enables navigation that would land on nothing.
 */
export function navigationAvailability(
  state: NavigationHistory,
  exists: HistoryEntryExists = () => true,
): NavigationAvailability {
  return {
    canBack: state.entries
      .slice(0, Math.max(state.index, 0))
      .some((entry) => exists(entry)),
    canForward: state.entries
      .slice(state.index + 1)
      .some((entry) => exists(entry)),
    current: state.entries[state.index] ?? null,
  };
}
