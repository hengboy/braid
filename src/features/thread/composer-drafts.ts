import { useSyncExternalStore } from "react";

/**
 * Browser-local unsent composer text per conversation. It is recovery and
 * display state only: the host never sees a draft, nothing crosses clients, and
 * a missing or malformed entry simply starts the composer empty.
 */
const STORAGE_KEY = "braid.composer-drafts";

type DraftMap = Record<string, string>;

const listeners = new Set<() => void>();

/** Last snapshot handed to React, kept so a text edit never changes identity. */
let cachedSnapshot: { raw: string | null; ids: ReadonlySet<string> } | null =
  null;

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

function readRaw(): string | null {
  const store = storage();
  if (!store) {
    return null;
  }
  try {
    return store.getItem(STORAGE_KEY);
  } catch {
    return null;
  }
}

/** Keeps string entries only, discarding malformed stored values. */
function parseDrafts(raw: string | null): DraftMap {
  if (!raw) {
    return {};
  }
  let parsed: unknown;
  try {
    parsed = JSON.parse(raw);
  } catch {
    return {};
  }
  if (parsed === null || typeof parsed !== "object" || Array.isArray(parsed)) {
    return {};
  }
  const drafts: DraftMap = {};
  for (const [threadId, value] of Object.entries(parsed)) {
    if (typeof value === "string") {
      drafts[threadId] = value;
    }
  }
  return drafts;
}

function readDrafts(): DraftMap {
  return parseDrafts(readRaw());
}

function writeDrafts(drafts: DraftMap): void {
  const store = storage();
  if (!store) {
    return;
  }
  try {
    if (Object.keys(drafts).length === 0) {
      store.removeItem(STORAGE_KEY);
    } else {
      store.setItem(STORAGE_KEY, JSON.stringify(drafts));
    }
  } catch {
    // A full or blocked storage simply drops the draft.
  }
}

function draftIds(drafts: DraftMap): ReadonlySet<string> {
  const ids = new Set<string>();
  for (const [threadId, text] of Object.entries(drafts)) {
    if (text.trim() !== "") {
      ids.add(threadId);
    }
  }
  return ids;
}

function sameIds(
  left: ReadonlySet<string>,
  right: ReadonlySet<string>,
): boolean {
  if (left.size !== right.size) {
    return false;
  }
  for (const id of left) {
    if (!right.has(id)) {
      return false;
    }
  }
  return true;
}

function notify(): void {
  for (const listener of listeners) {
    listener();
  }
}

function subscribe(listener: () => void): () => void {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

function getSnapshot(): ReadonlySet<string> {
  const raw = readRaw();
  if (cachedSnapshot && cachedSnapshot.raw === raw) {
    return cachedSnapshot.ids;
  }
  const ids = draftIds(parseDrafts(raw));
  // Text edits rewrite the same ids; keep the previous snapshot in that case so
  // subscribers re-render only when a thread gains or loses a draft.
  const stable =
    cachedSnapshot && sameIds(cachedSnapshot.ids, ids)
      ? cachedSnapshot.ids
      : ids;
  cachedSnapshot = { raw, ids: stable };
  return stable;
}

/** Reads the unsent text stored for one conversation. */
export function readThreadDraft(threadId: string): string {
  return readDrafts()[threadId] ?? "";
}

/**
 * Stores raw draft text. A blank draft removes the entry, and subscribers hear
 * about a write only when the conversation gains or loses its draft.
 */
export function writeThreadDraft(threadId: string, text: string): void {
  const drafts = readDrafts();
  const before = drafts[threadId];
  const hadDraft = before !== undefined && before.trim() !== "";
  if (text.trim() === "") {
    if (before === undefined) {
      return;
    }
    delete drafts[threadId];
    writeDrafts(drafts);
    if (hadDraft) {
      notify();
    }
    return;
  }
  drafts[threadId] = text;
  writeDrafts(drafts);
  if (!hadDraft) {
    notify();
  }
}

/** Removes one conversation's stored draft. */
export function clearThreadDraft(threadId: string): void {
  const drafts = readDrafts();
  const before = drafts[threadId];
  if (before === undefined) {
    return;
  }
  delete drafts[threadId];
  writeDrafts(drafts);
  if (before.trim() !== "") {
    notify();
  }
}

/** Thread ids whose stored draft is non-empty, stable until that set changes. */
export function useThreadDraftIds(): ReadonlySet<string> {
  return useSyncExternalStore(subscribe, getSnapshot, getSnapshot);
}
