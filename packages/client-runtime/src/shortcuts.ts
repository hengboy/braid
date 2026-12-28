/**
 * Canonical keyboard-chord grammar shared by the workbench shortcut listener
 * and the Settings recorder.
 *
 * A chord is one printable character plus at least one of `Mod` (Command on
 * macOS, Control elsewhere) or `Alt`. `Shift` may join them. The grammar is
 * deliberately narrow: a stored string that does not rebuild the exact same
 * event can never fire, so refusing an unrepresentable key is better than
 * persisting a dead binding.
 */

/** One parsed keyboard chord. `key` is a single lower-cased printable character. */
export type ShortcutChord = {
  mod: boolean;
  alt: boolean;
  shift: boolean;
  key: string;
};

/** Default New Thread binding, the value used when nothing else is stored. */
export const DEFAULT_NEW_THREAD_SHORTCUT = "Mod+N";

/** Default composer-undo binding, the value used when nothing else is stored. */
export const DEFAULT_COMPOSER_UNDO_SHORTCUT = "Mod+Z";

const MODIFIER_TOKENS: Readonly<Record<string, "mod" | "alt" | "shift">> = {
  mod: "mod",
  cmd: "mod",
  command: "mod",
  meta: "mod",
  super: "mod",
  ctrl: "mod",
  control: "mod",
  alt: "alt",
  option: "alt",
  opt: "alt",
  shift: "shift",
};

/** A single printable ASCII character that is not a space or modifier name. */
const KEY_PATTERN = /^[\x21-\x7e]$/;

/**
 * Parses `Mod+Shift+N`-shaped text. Returns `null` for anything that is not a
 * chord this grammar can match: a missing key, a named or multi-character key,
 * a duplicated modifier, or no `Mod`/`Alt` beside it.
 */
export function parseShortcut(value: unknown): ShortcutChord | null {
  if (typeof value !== "string") {
    return null;
  }
  const tokens = value
    .split("+")
    .map((token) => token.trim())
    .filter((token) => token.length > 0);
  if (tokens.length < 2) {
    return null;
  }
  const chord: ShortcutChord = {
    mod: false,
    alt: false,
    shift: false,
    key: "",
  };
  for (const token of tokens) {
    const modifier = MODIFIER_TOKENS[token.toLowerCase()];
    if (modifier) {
      if (chord[modifier]) {
        return null;
      }
      chord[modifier] = true;
      continue;
    }
    // Only the final token may be the key, and only once.
    if (chord.key !== "" || token !== tokens[tokens.length - 1]) {
      return null;
    }
    if (!KEY_PATTERN.test(token)) {
      return null;
    }
    chord.key = token.toLowerCase();
  }
  if (chord.key === "" || (!chord.mod && !chord.alt)) {
    return null;
  }
  return chord;
}

/**
 * Serializes a chord in canonical order `Mod`, `Alt`, `Shift`, key. The key is
 * upper-cased so the stored value reads like the shortcut it names.
 */
export function serializeShortcut(chord: ShortcutChord): string {
  const parts: string[] = [];
  if (chord.mod) {
    parts.push("Mod");
  }
  if (chord.alt) {
    parts.push("Alt");
  }
  if (chord.shift) {
    parts.push("Shift");
  }
  parts.push(chord.key.toUpperCase());
  return parts.join("+");
}
