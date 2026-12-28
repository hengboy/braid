/**
 * Workbench-side wiring for the persisted shortcut chords.
 *
 * `@braid/client-runtime` owns the stored grammar; this module turns a real
 * `KeyboardEvent` into that grammar and renders the chord for the Settings
 * recorder. Modifier state uses `Mod` for Command on macOS and Control
 * elsewhere, so a stored binding stays readable across platforms even though
 * its physical modifier differs.
 */

import {
  DEFAULT_COMPOSER_UNDO_SHORTCUT,
  DEFAULT_NEW_THREAD_SHORTCUT,
  parseShortcut,
  type ShortcutChord,
  serializeShortcut,
} from "@braid/client-runtime";
import { type Translate, translate } from "../lib/i18n";

/** English fallback for callers that do not supply a translator. */
const english: Translate = (source, vars) => translate("en", source, vars);

/** Whether the workbench runs on macOS, where `Mod` means Command. */
export function isMacPlatform(): boolean {
  if (typeof navigator === "undefined") {
    return false;
  }
  return /mac|iphone|ipad|ipod/i.test(navigator.platform ?? "");
}

/**
 * Physical key a chord names. `code` wins for letters and digits because macOS
 * remaps `event.key` while Option is held (Option+N yields `Dead`, Option+P
 * yields `π`), so a chord stored from `key` could never be matched again. Any
 * other key falls back to `key` when it is one printable ASCII character,
 * which keeps the stored grammar and the rebuilt event identical.
 */
function chordKeyOf(event: Pick<KeyboardEvent, "key" | "code">): string | null {
  const code = typeof event.code === "string" ? event.code : "";
  const letter = /^Key([A-Z])$/.exec(code);
  if (letter?.[1]) {
    return letter[1].toLowerCase();
  }
  const digit = /^Digit([0-9])$/.exec(code);
  if (digit?.[1]) {
    return digit[1];
  }
  const key = event.key;
  if (key.length !== 1 || !/^[\x21-\x7e]$/.test(key)) {
    return null;
  }
  return key.toLowerCase();
}

/**
 * Converts a keydown into a chord. A key with no `Mod` or `Alt` yields `null`,
 * because a bare letter must stay a letter for typing; `Meta` counts as `Mod`
 * on every platform so a stored chord keeps working when the same profile is
 * opened on another OS. A key the stored grammar cannot serialize back also
 * yields `null` so the recorder refuses it instead of persisting a dead chord.
 */
export function chordFromEvent(
  event: Pick<
    KeyboardEvent,
    "key" | "code" | "metaKey" | "ctrlKey" | "altKey" | "shiftKey"
  >,
): ShortcutChord | null {
  const key = chordKeyOf(event);
  if (key === null) {
    return null;
  }
  const chord: ShortcutChord = {
    mod: event.metaKey || event.ctrlKey,
    alt: event.altKey,
    shift: event.shiftKey,
    key,
  };
  if (!chord.mod && !chord.alt) {
    return null;
  }
  return chord;
}

/** Whether an event fires exactly the stored chord, modifiers included. */
export function eventMatchesShortcut(
  event: Pick<
    KeyboardEvent,
    "key" | "code" | "metaKey" | "ctrlKey" | "altKey" | "shiftKey"
  >,
  stored: string,
): boolean {
  const chord = parseShortcut(stored);
  if (!chord) {
    return false;
  }
  const eventChord = chordFromEvent(event);
  if (!eventChord) {
    return false;
  }
  return (
    eventChord.mod === chord.mod &&
    eventChord.alt === chord.alt &&
    eventChord.shift === chord.shift &&
    eventChord.key === chord.key
  );
}

/**
 * The chord the New Thread action honours: the stored value when it still
 * parses, otherwise the documented default.
 */
export function resolvedNewThreadShortcut(stored: string | undefined): string {
  return parseShortcut(stored)
    ? (stored as string)
    : DEFAULT_NEW_THREAD_SHORTCUT;
}

/**
 * The chord the composer honours for batch undo: the stored value when it
 * still parses, otherwise the documented default.
 */
export function resolvedComposerUndoShortcut(
  stored: string | undefined,
): string {
  return parseShortcut(stored)
    ? (stored as string)
    : DEFAULT_COMPOSER_UNDO_SHORTCUT;
}

const MAC_MODIFIER_LABELS: Readonly<Record<"mod" | "alt" | "shift", string>> = {
  mod: "⌘",
  alt: "⌥",
  shift: "⇧",
};

const OTHER_MODIFIER_LABELS: Readonly<Record<"mod" | "alt" | "shift", string>> =
  {
    mod: "Ctrl",
    alt: "Alt",
    shift: "Shift",
  };

/**
 * Human-readable label for a stored chord: `⌘⇧N` on macOS and `Ctrl+Shift+N`
 * elsewhere. An unparseable value renders as the raw text so the recorder can
 * still show what was rejected.
 */
export function formatShortcut(stored: string, mac = isMacPlatform()): string {
  const chord = parseShortcut(stored);
  if (!chord) {
    return stored;
  }
  const labels = mac ? MAC_MODIFIER_LABELS : OTHER_MODIFIER_LABELS;
  const parts: string[] = [];
  if (chord.mod) {
    parts.push(labels.mod);
  }
  if (chord.alt) {
    parts.push(labels.alt);
  }
  if (chord.shift) {
    parts.push(labels.shift);
  }
  parts.push(chord.key.toUpperCase());
  // macOS modifier glyphs read as one run (`⌘⇧N`), the word labels need spaces.
  return mac ? parts.join("") : parts.join("+");
}

/** Canonical text for a recorded chord, ready to persist. */
export function storedShortcutFromChord(chord: ShortcutChord): string {
  return serializeShortcut(chord);
}

/**
 * Chords the workbench or the platform already owns. Recording one would break
 * the surface that owned it first — copy/paste would stop reaching the composer,
 * or the palette would open twice — so the recorder refuses them and names the
 * surface instead of silently stealing the key.
 */
const RESERVED_NEW_THREAD_SHORTCUTS: Readonly<Record<string, string>> = {
  "Mod+A": "Select all",
  "Mod+B": "Collapse sidebar",
  "Mod+C": "Copy",
  "Mod+K": "Command palette",
  "Mod+V": "Paste",
  "Mod+X": "Cut",
  "Mod+Z": "Undo input",
};

/** Another configurable shortcut that already owns a chord. */
export type TakenShortcut = { shortcut: string; name: string };

/**
 * Why a chord may not be bound, or `null` when it is free. `options.taken`
 * names sibling configurable bindings (the recorder passes the other one), and
 * `allowUndo` lets the undo recorder keep its own default while still refusing
 * the platform editing chords around it.
 */
export function reservedShortcutReason(
  stored: string,
  t: Translate = english,
  options: { allowUndo?: boolean; taken?: readonly TakenShortcut[] } = {},
): string | null {
  for (const entry of options.taken ?? []) {
    if (entry.shortcut === stored) {
      return t(entry.name);
    }
  }
  if (options.allowUndo && stored === DEFAULT_COMPOSER_UNDO_SHORTCUT) {
    return null;
  }
  const reason = RESERVED_NEW_THREAD_SHORTCUTS[stored];
  return reason === undefined ? null : t(reason);
}
