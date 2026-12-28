import {
  DEFAULT_COMPOSER_UNDO_SHORTCUT,
  DEFAULT_NEW_THREAD_SHORTCUT,
  serializeShortcut,
} from "@braid/client-runtime";
import { describe, expect, it } from "vitest";
import {
  chordFromEvent,
  eventMatchesShortcut,
  formatShortcut,
  reservedShortcutReason,
  resolvedComposerUndoShortcut,
  resolvedNewThreadShortcut,
} from "../app/keyboard-shortcuts";

describe("keyboard shortcut matching", () => {
  it("matches a stored chord on key, Mod, Alt and Shift only", () => {
    const event = {
      key: "n",
      code: "KeyN",
      metaKey: true,
      ctrlKey: false,
      altKey: false,
      shiftKey: false,
    };
    expect(eventMatchesShortcut(event, "Mod+N")).toBe(true);
    expect(eventMatchesShortcut({ ...event, ctrlKey: true }, "Mod+N")).toBe(
      true,
    );
    expect(eventMatchesShortcut({ ...event, shiftKey: true }, "Mod+N")).toBe(
      false,
    );
    expect(eventMatchesShortcut({ ...event, altKey: true }, "Mod+N")).toBe(
      false,
    );
    expect(
      eventMatchesShortcut({ ...event, key: "m", code: "KeyM" }, "Mod+N"),
    ).toBe(false);
    // An uppercase key from a shifted chord is the same physical chord.
    expect(eventMatchesShortcut({ ...event, key: "N" }, "Mod+N")).toBe(true);
  });

  it("requires a modifier and a single printable key", () => {
    expect(
      chordFromEvent({
        key: "n",
        code: "KeyN",
        metaKey: false,
        ctrlKey: false,
        altKey: false,
        shiftKey: false,
      }),
    ).toBeNull();
    expect(
      chordFromEvent({
        key: "Enter",
        code: "Enter",
        metaKey: true,
        ctrlKey: false,
        altKey: false,
        shiftKey: false,
      }),
    ).toBeNull();
    expect(
      chordFromEvent({
        key: "k",
        code: "KeyK",
        metaKey: true,
        ctrlKey: false,
        altKey: true,
        shiftKey: true,
      }),
    ).toEqual({ mod: true, alt: true, shift: true, key: "k" });
    expect(
      eventMatchesShortcut(
        {
          key: "n",
          code: "KeyN",
          metaKey: false,
          ctrlKey: false,
          altKey: false,
          shiftKey: false,
        },
        "Mod+N",
      ),
    ).toBe(false);
  });

  it("reads the physical key code so macOS Option chords stay matchable", () => {
    // macOS turns Option+N into a dead key and Option+P into `π`; the physical
    // code still names the letter, which is what the stored chord records.
    expect(
      chordFromEvent({
        key: "Dead",
        code: "KeyN",
        metaKey: false,
        ctrlKey: false,
        altKey: true,
        shiftKey: false,
      }),
    ).toEqual({ mod: false, alt: true, shift: false, key: "n" });
    expect(
      chordFromEvent({
        key: "π",
        code: "KeyP",
        metaKey: false,
        ctrlKey: false,
        altKey: true,
        shiftKey: false,
      }),
    ).toEqual({ mod: false, alt: true, shift: false, key: "p" });
    expect(
      eventMatchesShortcut(
        {
          key: "Dead",
          code: "KeyN",
          metaKey: false,
          ctrlKey: false,
          altKey: true,
          shiftKey: false,
        },
        "Alt+N",
      ),
    ).toBe(true);
    // A key the grammar cannot store back is refused rather than recorded.
    expect(
      chordFromEvent({
        key: "π",
        code: "",
        metaKey: false,
        ctrlKey: false,
        altKey: true,
        shiftKey: false,
      }),
    ).toBeNull();
  });

  it("round-trips a Shifted digit through its physical code", () => {
    // Shift+1 reports `key: "!"` but `code: "Digit1"`, which is what the
    // recorder stores and what the matcher compares.
    const event = {
      key: "!",
      code: "Digit1",
      metaKey: true,
      ctrlKey: false,
      altKey: false,
      shiftKey: true,
    };
    const chord = chordFromEvent(event);
    expect(chord).toEqual({ mod: true, alt: false, shift: true, key: "1" });
    const stored = serializeShortcut(chord!);
    expect(stored).toBe("Mod+Shift+1");
    expect(eventMatchesShortcut(event, stored)).toBe(true);
  });

  it("falls back to the documented default for an unparseable stored value", () => {
    expect(resolvedNewThreadShortcut(undefined)).toBe(
      DEFAULT_NEW_THREAD_SHORTCUT,
    );
    expect(resolvedNewThreadShortcut("Mod+Space")).toBe(
      DEFAULT_NEW_THREAD_SHORTCUT,
    );
    expect(resolvedNewThreadShortcut("Alt+K")).toBe("Alt+K");
    expect(resolvedComposerUndoShortcut(undefined)).toBe(
      DEFAULT_COMPOSER_UNDO_SHORTCUT,
    );
    expect(resolvedComposerUndoShortcut("Mod+Space")).toBe(
      DEFAULT_COMPOSER_UNDO_SHORTCUT,
    );
    expect(resolvedComposerUndoShortcut("Mod+U")).toBe("Mod+U");
  });

  it("names the surface that already owns a reserved chord", () => {
    expect(reservedShortcutReason("Mod+K")).toBe("Command palette");
    expect(reservedShortcutReason("Mod+B")).toBe("Collapse sidebar");
    expect(reservedShortcutReason("Mod+Z")).toBe("Undo input");
    expect(
      reservedShortcutReason("Mod+Z", undefined, { allowUndo: true }),
    ).toBeNull();
    expect(
      reservedShortcutReason("Mod+U", undefined, {
        taken: [{ shortcut: "Mod+U", name: "New thread" }],
      }),
    ).toBe("New thread");
    expect(reservedShortcutReason("Mod+Shift+K")).toBeNull();
    expect(reservedShortcutReason("Mod+U")).toBeNull();
  });

  it("renders macOS glyphs and other-platform words", () => {
    expect(formatShortcut("Mod+Shift+N", true)).toBe("⌘⇧N");
    expect(formatShortcut("Mod+Alt+K", true)).toBe("⌘⌥K");
    expect(formatShortcut("Mod+Shift+N", false)).toBe("Ctrl+Shift+N");
    expect(formatShortcut("Mod+Alt+K", false)).toBe("Ctrl+Alt+K");
  });
});
