/** @vitest-environment jsdom */

import { beforeEach, describe, expect, it } from "vitest";
import { type BraidStoreApi, createBraidStore } from "../src/store";

const PREFERENCES_KEY = "braid.preferences";

type PreferencesState = {
  followUpBehavior?: unknown;
  preferences?: {
    layout?: {
      sidebarCollapsed?: unknown;
      sidebarPercent?: unknown;
      sidebarWidth?: unknown;
      threadPercent?: unknown;
    };
    drawer?: { open?: unknown; tab?: unknown };
    diff?: { view?: unknown; wrap?: unknown; railWidth?: unknown };
    favoriteModels?: unknown;
  };
};

type PreferencesStore = BraidStoreApi & {
  setPreferences: (patch: Record<string, unknown>) => void;
};

function stateOf(store: BraidStoreApi): PreferencesState {
  return store.getState() as PreferencesState;
}

function preferencesOf(
  store: BraidStoreApi,
): NonNullable<PreferencesState["preferences"]> {
  return stateOf(store).preferences ?? {};
}

function collapsedOf(store: BraidStoreApi): unknown {
  return preferencesOf(store).layout?.sidebarCollapsed;
}

function storedPreferences(): Record<string, unknown> {
  const raw = window.localStorage.getItem(PREFERENCES_KEY) ?? "{}";
  return JSON.parse(raw) as Record<string, unknown>;
}

function seedLegacyPreferences(): void {
  window.localStorage.setItem(
    PREFERENCES_KEY,
    JSON.stringify({
      sidebar: { mode: "inbox", workingShelf: false },
      layout: {
        sidebarPercent: 20,
        threadPercent: 30,
        sidebarCollapsed: true,
      },
      drawer: { open: true, tab: "diff" },
      diff: { view: "split", wrap: false },
      favoriteModels: [{ providerId: "codex", modelId: "gpt-5" }],
      followUpBehavior: "queue",
    }),
  );
}

beforeEach(() => {
  window.localStorage.clear();
});

describe("persisted preferences without the removed sidebar group", () => {
  it("stored_sidebar_group_is_ignored_and_other_groups_restore", () => {
    seedLegacyPreferences();
    const store = createBraidStore();

    expect(Object.keys(preferencesOf(store))).not.toContain("sidebar");
    expect(preferencesOf(store).layout).toMatchObject({
      sidebarPercent: 20,
      threadPercent: 30,
      sidebarCollapsed: true,
    });
    expect(preferencesOf(store).drawer).toEqual({ open: true, tab: "diff" });
    expect(preferencesOf(store).diff).toEqual({ view: "split", wrap: false });
    expect(preferencesOf(store).favoriteModels).toEqual([
      { providerId: "codex", modelId: "gpt-5" },
    ]);
    expect(stateOf(store).followUpBehavior).toBe("queue");
    expect(collapsedOf(store)).toBe(true);
  });

  it("later_preference_write_drops_sidebar_and_preserves_other_groups", () => {
    seedLegacyPreferences();
    const store = createBraidStore();
    store.setFollowUpBehavior("steer");

    const stored = storedPreferences();
    expect(Object.keys(stored)).not.toContain("sidebar");
    expect(stored).toMatchObject({
      layout: {
        sidebarPercent: 20,
        threadPercent: 30,
        sidebarCollapsed: true,
      },
      drawer: { open: true, tab: "diff" },
      diff: { view: "split", wrap: false },
      favoriteModels: [{ providerId: "codex", modelId: "gpt-5" }],
      followUpBehavior: "steer",
    });
  });

  it("set_preferences_write_also_drops_sidebar_and_preserves_other_groups", () => {
    seedLegacyPreferences();
    const store = createBraidStore() as PreferencesStore;
    store.setPreferences({ diff: { wrap: true } });

    const stored = storedPreferences();
    expect(Object.keys(stored)).not.toContain("sidebar");
    expect(stored).toMatchObject({
      layout: {
        sidebarPercent: 20,
        threadPercent: 30,
        sidebarCollapsed: true,
      },
      drawer: { open: true, tab: "diff" },
      diff: { view: "split", wrap: true },
      favoriteModels: [{ providerId: "codex", modelId: "gpt-5" }],
      followUpBehavior: "queue",
    });
  });

  it("layout_defaults_apply_without_a_sidebar_group", () => {
    const store = createBraidStore();
    expect(collapsedOf(store)).toBe(false);
    expect(Object.keys(preferencesOf(store))).not.toContain("sidebar");
  });

  it("composer_defaults_round_trip_survives_sibling_preference_write", () => {
    const store = createBraidStore() as PreferencesStore;
    store.setPreferences({
      composerDefaults: {
        providerId: "codex",
        modelId: "gpt-5-codex",
        reasoningEffort: "high",
        permissionMode: "auto_accept_edits",
      },
    });
    store.setPreferences({ diff: { wrap: true } });
    const stored = storedPreferences();
    expect(stored.composerDefaults).toEqual({
      providerId: "codex",
      modelId: "gpt-5-codex",
      reasoningEffort: "high",
      permissionMode: "auto_accept_edits",
    });
    expect((stored.diff as Record<string, unknown>).wrap).toBe(true);
  });

  it("persisted_json_never_carries_messages_tokens_or_credentials", () => {
    const tokenLike = "a".repeat(64);
    window.localStorage.setItem(
      PREFERENCES_KEY,
      JSON.stringify({
        user_message: { text: "quasar ledger" },
        assistant_message: "secret answer",
        token: tokenLike,
        authorization: "Bearer abc",
        credential: "password-123",
        layout: { sidebarPercent: 10 },
      }),
    );
    const store = createBraidStore() as PreferencesStore;
    store.setPreferences({ layout: { sidebarCollapsed: true } });
    expect(collapsedOf(store)).toBe(true);

    const raw = window.localStorage.getItem(PREFERENCES_KEY) ?? "";
    expect(raw).not.toContain("quasar ledger");
    expect(raw).not.toContain("secret answer");
    expect(raw).not.toContain(tokenLike);
    expect(raw).not.toMatch(/[0-9a-f]{64}/i);
    const lowered = raw.toLowerCase();
    for (const forbidden of ["token", "auth", "credential", "message"]) {
      expect(lowered, forbidden).not.toContain(forbidden);
    }
    const recognized = new Set([
      "layout",
      "drawer",
      "diff",
      "favoriteModels",
      "followUpBehavior",
    ]);
    expect(
      Object.keys(storedPreferences()).every((key) => recognized.has(key)),
    ).toBe(true);
  });

  it("stored_finite_rail_width_restores", () => {
    window.localStorage.setItem(
      PREFERENCES_KEY,
      JSON.stringify({ diff: { view: "split", railWidth: 312 } }),
    );
    const store = createBraidStore();

    expect(preferencesOf(store).diff).toEqual({
      view: "split",
      railWidth: 312,
    });
  });

  it("null_rail_width_round_trips_as_a_reset_marker", () => {
    const store = createBraidStore() as PreferencesStore;
    store.setPreferences({ diff: { railWidth: null } });

    const second = createBraidStore();
    expect(preferencesOf(second).diff?.railWidth).toBeNull();
    expect(storedPreferences().diff).toHaveProperty("railWidth", null);
  });

  it("invalid_rail_width_is_dropped", () => {
    window.localStorage.setItem(
      PREFERENCES_KEY,
      JSON.stringify({ diff: { view: "unified", railWidth: "312" } }),
    );
    const store = createBraidStore();

    expect(preferencesOf(store).diff).toEqual({ view: "unified" });
  });

  it("non_positive_rail_width_is_dropped", () => {
    window.localStorage.setItem(
      PREFERENCES_KEY,
      JSON.stringify({ diff: { view: "unified", railWidth: 0 } }),
    );
    expect(preferencesOf(createBraidStore()).diff).toEqual({ view: "unified" });

    window.localStorage.setItem(
      PREFERENCES_KEY,
      JSON.stringify({ diff: { view: "unified", railWidth: -100 } }),
    );
    expect(preferencesOf(createBraidStore()).diff).toEqual({ view: "unified" });
  });

  it("pixel_sidebar_width_restores_next_to_the_legacy_percent", () => {
    window.localStorage.setItem(
      PREFERENCES_KEY,
      JSON.stringify({ layout: { sidebarWidth: 288, sidebarPercent: 19 } }),
    );
    const store = createBraidStore();

    expect(preferencesOf(store).layout).toMatchObject({
      sidebarWidth: 288,
      sidebarPercent: 19,
    });
  });

  it("pixel_sidebar_width_round_trips_through_preferences", () => {
    const store = createBraidStore() as PreferencesStore;
    store.setPreferences({ layout: { sidebarWidth: 264 } });

    expect(storedPreferences().layout).toMatchObject({ sidebarWidth: 264 });
    expect(preferencesOf(createBraidStore()).layout?.sidebarWidth).toBe(264);
  });

  it("invalid_sidebar_width_is_dropped", () => {
    for (const invalid of [0, -24, "288", null]) {
      window.localStorage.setItem(
        PREFERENCES_KEY,
        JSON.stringify({
          layout: { sidebarWidth: invalid, sidebarCollapsed: true },
        }),
      );
      expect(
        preferencesOf(createBraidStore()).layout?.sidebarWidth,
      ).toBeUndefined();
    }
  });
});
