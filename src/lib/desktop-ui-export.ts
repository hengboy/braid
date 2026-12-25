/**
 * Exports the Tauri workbench's `braid.*` localStorage state to the desktop
 * shell as it changes, so the first Electron build can import it.
 *
 * The snapshot is bounded to string values under the `braid.` namespace and
 * unknown keys are preserved. A failed export never blocks the UI: the next
 * change or exit flush retries with the latest snapshot.
 */

export type DesktopUiStateSnapshot = {
  schemaVersion: 1;
  exportedAt: number;
  entries: Record<string, string>;
};

export type ExportableStorage = Pick<Storage, "length" | "key" | "getItem">;

export type DesktopUiExportTarget = {
  exportDesktopUiState?: (snapshot: DesktopUiStateSnapshot) => Promise<void>;
};

const UI_STATE_PREFIX = "braid.";
const DEFAULT_POLL_MS = 1_000;

/** Collect every string-valued `braid.*` key, sorted for a stable signature. */
export function collectExportableEntries(
  storage: ExportableStorage,
): Record<string, string> {
  const entries: Record<string, string> = {};
  const keys: string[] = [];
  for (let index = 0; index < storage.length; index += 1) {
    const key = storage.key(index);
    if (key !== null && key.startsWith(UI_STATE_PREFIX)) {
      keys.push(key);
    }
  }
  for (const key of keys.sort()) {
    const value = storage.getItem(key);
    if (typeof value === "string") {
      entries[key] = value;
    }
  }
  return entries;
}

/** Build the wire snapshot the shell writes to `desktop-ui-state.json`. */
export function buildDesktopUiState(
  entries: Record<string, string>,
  now: number = Date.now(),
): DesktopUiStateSnapshot {
  const sorted: Record<string, string> = {};
  for (const key of Object.keys(entries).sort()) {
    sorted[key] = entries[key];
  }
  return { schemaVersion: 1, exportedAt: now, entries: sorted };
}

export type DesktopUiExporter = {
  /** Export now when the snapshot changed, or unconditionally with `force`. */
  flush: (force?: boolean) => Promise<void>;
  /** Re-read storage and flush if its exportable entries changed. */
  poll: () => Promise<void>;
  /** Stop timers and listeners. */
  dispose: () => void;
};

export type DesktopUiExporterOptions = {
  storage: ExportableStorage;
  target: DesktopUiExportTarget;
  /** Polling interval used when the shell has no change event; 0 disables it. */
  pollMs?: number;
  /** Override the clock for deterministic tests. */
  now?: () => number;
  /** Override the timer functions for tests. */
  setInterval?: typeof setInterval;
  clearInterval?: typeof clearInterval;
  addListener?: (type: string, listener: () => void) => void;
  removeListener?: (type: string, listener: () => void) => void;
};

/**
 * Mount the exporter: poll storage for changes, flush on hide/exit events, and
 * return a handle that flushes once more and releases every listener.
 */
export function installDesktopUiExporter(
  options: DesktopUiExporterOptions,
): DesktopUiExporter {
  const {
    storage,
    target,
    pollMs = DEFAULT_POLL_MS,
    now = () => Date.now(),
    setInterval: setIntervalFn = setInterval,
    clearInterval: clearIntervalFn = clearInterval,
    addListener = () => undefined,
    removeListener = () => undefined,
  } = options;

  let lastSignature: string | null = null;
  let pending: Promise<void> = Promise.resolve();
  let disposed = false;

  const flush = (force = false): Promise<void> => {
    if (!target.exportDesktopUiState) {
      return Promise.resolve();
    }
    const snapshot = buildDesktopUiState(
      collectExportableEntries(storage),
      now(),
    );
    const signature = JSON.stringify(snapshot.entries);
    if (!force && signature === lastSignature) {
      return pending;
    }
    lastSignature = signature;
    const exportState = target.exportDesktopUiState;
    pending = pending
      .then(() => exportState.call(target, snapshot))
      .then(
        () => undefined,
        () => {
          // A failed write must not block the UI; the next change retries.
          lastSignature = null;
        },
      );
    return pending;
  };

  const flushOnExit = () => {
    void flush(false);
  };
  const events = ["beforeunload", "pagehide", "visibilitychange"];
  for (const event of events) {
    addListener(event, flushOnExit);
  }
  let timer: ReturnType<typeof setInterval> | null = null;
  if (pollMs > 0) {
    timer = setIntervalFn(() => {
      if (!disposed) {
        void flush(false);
      }
    }, pollMs);
  }

  void flush(false);

  return {
    flush,
    poll: () => flush(false),
    dispose: () => {
      disposed = true;
      if (timer !== null) {
        clearIntervalFn(timer);
      }
      for (const event of events) {
        removeListener(event, flushOnExit);
      }
    },
  };
}

/** Install the exporter for the running desktop adapter, if it supports it. */
export function mountDesktopUiExporter(
  target: DesktopUiExportTarget,
): DesktopUiExporter | null {
  if (typeof target.exportDesktopUiState !== "function") {
    return null;
  }
  if (typeof window === "undefined" || typeof localStorage === "undefined") {
    return null;
  }
  return installDesktopUiExporter({
    storage: localStorage,
    target,
    addListener: (type, listener) => window.addEventListener(type, listener),
    removeListener: (type, listener) =>
      window.removeEventListener(type, listener),
  });
}
