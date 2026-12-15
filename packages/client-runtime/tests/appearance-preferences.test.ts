/** @vitest-environment jsdom */

import { beforeEach, describe, expect, it } from "vitest";
import { createBraidStore } from "../src/store";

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

describe("persisted seasonal appearance preference", () => {
  it("defaults_to_on_when_the_group_was_never_stored", () => {
    const store = createBraidStore();
    expect(store.getState().preferences.appearance).toBeUndefined();
  });

  it("reads_a_stored_switch_in_either_state", () => {
    seedPreferences({ appearance: { seasonalEffects: false } });
    expect(createBraidStore().getState().preferences.appearance).toEqual({
      seasonalEffects: false,
    });

    window.localStorage.clear();
    seedPreferences({ appearance: { seasonalEffects: true } });
    expect(createBraidStore().getState().preferences.appearance).toEqual({
      seasonalEffects: true,
    });
  });

  it("drops_a_non_boolean_switch_and_unknown_fields", () => {
    seedPreferences({
      appearance: { seasonalEffects: "yes", theme: "midnight" },
    });
    expect(
      createBraidStore().getState().preferences.appearance,
    ).toBeUndefined();
  });

  it("drops_a_non_object_group", () => {
    seedPreferences({ appearance: "seasonal" });
    expect(
      createBraidStore().getState().preferences.appearance,
    ).toBeUndefined();
  });

  it("writes_the_switch_and_keeps_sibling_groups", () => {
    seedPreferences({
      drawer: { open: true, tab: "diff" },
      favoriteModels: [{ providerId: "codex", modelId: "gpt-5" }],
    });
    const store = createBraidStore();
    store.setPreferences({ appearance: { seasonalEffects: false } });

    expect(store.getState().preferences.appearance).toEqual({
      seasonalEffects: false,
    });
    const stored = storedPreferences();
    expect(stored.appearance).toEqual({ seasonalEffects: false });
    expect(stored.drawer).toEqual({ open: true, tab: "diff" });
    expect(stored.favoriteModels).toEqual([
      { providerId: "codex", modelId: "gpt-5" },
    ]);
  });

  it("merges_successive_switches_without_touching_other_groups", () => {
    const store = createBraidStore();
    store.setPreferences({ appearance: { seasonalEffects: false } });
    store.setPreferences({ diff: { wrap: true } });
    store.setPreferences({ appearance: { seasonalEffects: true } });

    expect(store.getState().preferences.appearance).toEqual({
      seasonalEffects: true,
    });
    const stored = storedPreferences();
    expect(stored.appearance).toEqual({ seasonalEffects: true });
    expect((stored.diff as Record<string, unknown>).wrap).toBe(true);
  });

  it("keeps_an_untouched_group_when_another_group_is_written", () => {
    const store = createBraidStore();
    store.setPreferences({ appearance: { seasonalEffects: false } });
    store.setPreferences({ composerDefaults: { providerId: "codex" } });

    expect(store.getState().preferences.appearance).toEqual({
      seasonalEffects: false,
    });
    expect(storedPreferences().appearance).toEqual({ seasonalEffects: false });
  });
});
