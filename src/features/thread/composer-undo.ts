/**
 * Batch-based undo history for the message composer.
 *
 * The history is plain mutable state kept in a ref so recording a keystroke
 * never triggers a React render or an extra DOM walk; the composer already has
 * the serialized draft and caret in hand when it notifies a change.
 */

export type ComposerUndoSnapshot = {
  text: string;
  caret: number;
};

export type ComposerUndoState = {
  /** States to restore, oldest first; the last entry is the next undo. */
  entries: ComposerUndoSnapshot[];
  /** When the current continuous typing batch last received input. */
  lastTypingAt: number | null;
  /** Draft state captured when the active IME composition began. */
  compositionStart: ComposerUndoSnapshot | null;
};

/** Pause after which continuous typing starts a new undo batch. */
export const COMPOSER_TYPING_BATCH_MS = 1000;

export function createComposerUndoState(): ComposerUndoState {
  return { entries: [], lastTypingAt: null, compositionStart: null };
}

export function clearComposerUndo(state: ComposerUndoState): void {
  state.entries.length = 0;
  state.lastTypingAt = null;
  state.compositionStart = null;
}

/**
 * Records one completed change. Consecutive typing within the pause window
 * merges into the active batch; every non-typing batch starts a new one.
 * Clearing the draft ends the history so an empty field has nothing to undo.
 */
export function recordComposerChange(
  state: ComposerUndoState,
  before: ComposerUndoSnapshot,
  afterText: string,
  kind: "typing" | "paste" | "insert" | "programmatic",
  now: number,
): void {
  if (afterText.length === 0) {
    clearComposerUndo(state);
    return;
  }
  if (before.text === afterText) {
    return;
  }
  if (
    kind === "typing" &&
    state.lastTypingAt !== null &&
    now - state.lastTypingAt <= COMPOSER_TYPING_BATCH_MS
  ) {
    state.lastTypingAt = now;
    return;
  }
  state.entries.push({ text: before.text, caret: before.caret });
  state.lastTypingAt = kind === "typing" ? now : null;
}

/** Captures the pre-composition draft so the commit is one undo batch. */
export function beginComposerComposition(
  state: ComposerUndoState,
  before: ComposerUndoSnapshot,
): void {
  state.compositionStart = { text: before.text, caret: before.caret };
  state.lastTypingAt = null;
}

/** Commits the active IME composition as one undo batch. */
export function commitComposerComposition(
  state: ComposerUndoState,
  afterText: string,
): void {
  const before = state.compositionStart;
  state.compositionStart = null;
  if (!before) {
    return;
  }
  if (afterText.length === 0) {
    clearComposerUndo(state);
    return;
  }
  if (before.text !== afterText) {
    state.entries.push(before);
  }
  state.lastTypingAt = null;
}

/** Pops the newest batch snapshot, or returns null when nothing is left. */
export function undoComposerChange(
  state: ComposerUndoState,
): ComposerUndoSnapshot | null {
  const snapshot = state.entries.pop() ?? null;
  state.lastTypingAt = null;
  state.compositionStart = null;
  return snapshot;
}
