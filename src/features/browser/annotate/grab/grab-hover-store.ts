import type { BrowserGrabHoverResponse } from "@braid/protocol-ts";

export type BrowserGrabHoverSnapshot = BrowserGrabHoverResponse | null;

export type BrowserGrabHoverStore = {
  getSnapshot(): BrowserGrabHoverSnapshot;
  subscribe(listener: () => void): () => void;
  set(next: BrowserGrabHoverSnapshot): void;
  clear(): void;
};

type GrabRectLike = {
  x: number;
  y: number;
  width: number;
  height: number;
};

function sameRect(
  a: GrabRectLike | null | undefined,
  b: GrabRectLike | null | undefined,
): boolean {
  if (!a || !b) {
    return !a && !b;
  }
  return (
    a.x === b.x && a.y === b.y && a.width === b.width && a.height === b.height
  );
}

function sameSnapshot(
  a: BrowserGrabHoverSnapshot,
  b: BrowserGrabHoverSnapshot,
): boolean {
  if (a === b) {
    return true;
  }
  if (a === null || b === null) {
    return false;
  }
  return (
    a.found === b.found &&
    sameRect(a.rect, b.rect) &&
    (a.tag_name ?? null) === (b.tag_name ?? null) &&
    (a.role ?? null) === (b.role ?? null) &&
    (a.label ?? null) === (b.label ?? null) &&
    (a.component_name ?? null) === (b.component_name ?? null) &&
    (a.source_file ?? null) === (b.source_file ?? null)
  );
}

export function createBrowserGrabHoverStore(): BrowserGrabHoverStore {
  let snapshot: BrowserGrabHoverSnapshot = null;
  const listeners = new Set<() => void>();

  const update = (next: BrowserGrabHoverSnapshot) => {
    if (sameSnapshot(snapshot, next)) {
      return;
    }
    snapshot = next;
    for (const listener of [...listeners]) {
      listener();
    }
  };

  return {
    getSnapshot: () => snapshot,
    subscribe: (listener) => {
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    },
    set: update,
    clear: () => update(null),
  };
}
