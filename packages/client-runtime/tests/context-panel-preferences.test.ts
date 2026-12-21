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

describe("persisted context panel preferences", () => {
  it("defaults_to_undefined_when_the_group_was_never_stored", () => {
    const store = createBraidStore();
    expect(store.getState().preferences.contextPanel).toBeUndefined();
  });

  it("reads_a_stored_hidden_list_normalized_to_fixed_order", () => {
    seedPreferences({ contextPanel: { hidden: ["steps", "files", "steps"] } });
    expect(createBraidStore().getState().preferences.contextPanel).toEqual({
      hidden: ["files", "steps"],
    });
  });

  it("filters_unknown_items_and_non_string_entries_on_read", () => {
    seedPreferences({
      contextPanel: {
        hidden: ["steps", "bogus", 42, null, "files", "steps"],
        extra: true,
      },
    });
    expect(createBraidStore().getState().preferences.contextPanel).toEqual({
      hidden: ["files", "steps"],
    });
  });

  it("drops_invalid_groups_and_empty_hidden_lists_on_read", () => {
    seedPreferences({ contextPanel: "files" });
    expect(
      createBraidStore().getState().preferences.contextPanel,
    ).toBeUndefined();

    window.localStorage.clear();
    seedPreferences({ contextPanel: { hidden: "files" } });
    expect(
      createBraidStore().getState().preferences.contextPanel,
    ).toBeUndefined();

    window.localStorage.clear();
    seedPreferences({ contextPanel: { hidden: ["bogus", 7] } });
    expect(
      createBraidStore().getState().preferences.contextPanel,
    ).toBeUndefined();

    window.localStorage.clear();
    seedPreferences({ contextPanel: { hidden: [] } });
    expect(
      createBraidStore().getState().preferences.contextPanel,
    ).toBeUndefined();
  });

  it("writes_the_hidden_list_and_keeps_sibling_groups", () => {
    seedPreferences({
      drawer: { open: true, tab: "diff" },
      favoriteModels: [{ providerId: "codex", modelId: "gpt-5" }],
    });
    const store = createBraidStore();
    store.setPreferences({ contextPanel: { hidden: ["steps"] } });

    expect(store.getState().preferences.contextPanel).toEqual({
      hidden: ["steps"],
    });
    const stored = storedPreferences();
    expect(stored.contextPanel).toEqual({ hidden: ["steps"] });
    expect(stored.drawer).toEqual({ open: true, tab: "diff" });
    expect(stored.favoriteModels).toEqual([
      { providerId: "codex", modelId: "gpt-5" },
    ]);
  });

  it("persists_across_restarts_and_reads_back", () => {
    const store = createBraidStore();
    store.setPreferences({ contextPanel: { hidden: ["steps", "files"] } });

    expect(createBraidStore().getState().preferences.contextPanel).toEqual({
      hidden: ["files", "steps"],
    });
  });

  it("merges_successive_updates_keeping_current_hidden_when_omitted", () => {
    const store = createBraidStore();
    store.setPreferences({ contextPanel: { hidden: ["steps"] } });
    store.setPreferences({ diff: { wrap: true } });

    expect(store.getState().preferences.contextPanel).toEqual({
      hidden: ["steps"],
    });
    expect(storedPreferences().contextPanel).toEqual({ hidden: ["steps"] });
    expect((storedPreferences().diff as Record<string, unknown>).wrap).toBe(
      true,
    );
  });

  it("clears_the_group_when_hidden_is_empty", () => {
    const store = createBraidStore();
    store.setPreferences({ contextPanel: { hidden: ["steps", "files"] } });
    store.setPreferences({ contextPanel: { hidden: [] } });

    expect(store.getState().preferences.contextPanel).toBeUndefined();
    expect(storedPreferences().contextPanel).toBeUndefined();

    window.localStorage.clear();
    expect(
      createBraidStore().getState().preferences.contextPanel,
    ).toBeUndefined();
  });

  it("filters_unknown_items_from_setpreferences_input", () => {
    const store = createBraidStore();
    store.setPreferences({
      contextPanel: {
        hidden: ["steps", "bogus", 5 as unknown as "steps"],
      },
    });

    expect(store.getState().preferences.contextPanel).toEqual({
      hidden: ["steps"],
    });
    expect(storedPreferences().contextPanel).toEqual({ hidden: ["steps"] });
  });

  it("does_not_store_context_panel_when_only_unknown_items_are_supplied", () => {
    const store = createBraidStore();
    store.setPreferences({
      contextPanel: { hidden: ["bogus" as unknown as "steps"] },
    });

    expect(store.getState().preferences.contextPanel).toBeUndefined();
    expect(storedPreferences().contextPanel).toBeUndefined();
  });
});
