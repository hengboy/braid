/** @vitest-environment jsdom */

import { beforeEach, describe, expect, it, vi } from "vitest";
import { createBraidStore, normalizeLanguagePreference } from "../src/store";

const PREFERENCES_KEY = "braid.preferences";

function storedPreferences(): Record<string, unknown> {
  const raw = window.localStorage.getItem(PREFERENCES_KEY) ?? "{}";
  return JSON.parse(raw) as Record<string, unknown>;
}

function seedPreferences(value: Record<string, unknown>): void {
  window.localStorage.setItem(PREFERENCES_KEY, JSON.stringify(value));
}

beforeEach(() => {
  window.localStorage.clear();
});

describe("persisted language preference", () => {
  it("normalizes_an_absent_value_to_en", () => {
    const store = createBraidStore();
    expect(store.getState().preferences.language).toBeUndefined();
    expect(
      normalizeLanguagePreference(store.getState().preferences.language),
    ).toBe("en");
  });

  it("reads_a_stored_language_in_either_state", () => {
    seedPreferences({ language: "en" });
    expect(createBraidStore().getState().preferences.language).toBe("en");

    window.localStorage.clear();
    seedPreferences({ language: "zh" });
    expect(createBraidStore().getState().preferences.language).toBe("zh");
  });

  it("drops_an_invalid_or_unknown_language", () => {
    seedPreferences({ language: "fr" });
    expect(createBraidStore().getState().preferences.language).toBeUndefined();

    window.localStorage.clear();
    seedPreferences({ language: 42 });
    expect(createBraidStore().getState().preferences.language).toBeUndefined();
  });

  it("writes_top_level_language_and_keeps_sibling_groups", () => {
    seedPreferences({
      drawer: { open: true, tab: "diff" },
      appearance: { seasonalEffects: false },
    });
    const store = createBraidStore();
    store.setPreferences({ language: "zh" });

    expect(store.getState().preferences.language).toBe("zh");
    const stored = storedPreferences();
    expect(stored.language).toBe("zh");
    expect(stored.drawer).toEqual({ open: true, tab: "diff" });
    expect(stored.appearance).toEqual({ seasonalEffects: false });
    expect(stored.appearance).not.toHaveProperty("language");
  });

  it("merges_successive_preferences_without_touching_other_groups", () => {
    const store = createBraidStore();
    store.setPreferences({ language: "zh" });
    store.setPreferences({ diff: { wrap: true } });

    expect(store.getState().preferences.language).toBe("zh");
    const stored = storedPreferences();
    expect(stored.language).toBe("zh");
    expect((stored.diff as Record<string, unknown>).wrap).toBe(true);
  });

  it("persists_zh_through_set_preferences", () => {
    const store = createBraidStore();
    store.setPreferences({ language: "zh" });

    expect(store.getState().preferences.language).toBe("zh");
    expect(storedPreferences().language).toBe("zh");
    expect(createBraidStore().getState().preferences.language).toBe("zh");
  });

  it("normalizes_an_invalid_patch_to_en", () => {
    const store = createBraidStore();
    store.setPreferences({ language: "zh" });
    store.setPreferences({
      language: "de" as unknown as "en",
    });

    expect(store.getState().preferences.language).toBe("en");
    expect(storedPreferences().language).toBe("en");
  });

  it("keeps_the_choice_session_only_when_storage_is_blocked", () => {
    vi.spyOn(Storage.prototype, "setItem").mockImplementation(() => {
      throw new Error("storage blocked");
    });
    const store = createBraidStore();
    expect(() => store.setPreferences({ language: "zh" })).not.toThrow();
    expect(store.getState().preferences.language).toBe("zh");
    vi.restoreAllMocks();
  });
});
