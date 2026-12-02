/** @vitest-environment jsdom */

import { beforeEach, describe, expect, it } from "vitest";
import { type BraidStoreApi, createBraidStore } from "../src/store";

const PREFERENCES_KEY = "braid.preferences";

type PreferencesState = {
  followUpBehavior?: unknown;
  preferences?: {
    sidebar?: { mode?: unknown; workingShelf?: unknown };
    layout?: {
      sidebarCollapsed?: unknown;
      sidebarPercent?: unknown;
      threadPercent?: unknown;
    };
    drawer?: { open?: unknown; tab?: unknown };
    diff?: { view?: unknown; wrap?: unknown };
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

function sidebarOf(store: BraidStoreApi): {
  mode?: unknown;
  workingShelf?: unknown;
} {
  return preferencesOf(store).sidebar ?? {};
}

function collapsedOf(store: BraidStoreApi): unknown {
  return preferencesOf(store).layout?.sidebarCollapsed;
}

function storedPreferences(): Record<string, unknown> {
  const raw = window.localStorage.getItem(PREFERENCES_KEY) ?? "{}";
  return JSON.parse(raw) as Record<string, unknown>;
}

function storeWithPreferences(
  patch: Record<string, unknown>,
): PreferencesStore {
  const store = createBraidStore();
  const extended = store as PreferencesStore;
  extended.setPreferences(patch);
  return extended;
}

beforeEach(() => {
  window.localStorage.clear();
});

// REQ-015/AC-018: sidebar values are validated before they reach runtime state.
describe("persisted sidebar preferences", () => {
  it("sidebar_defaults_are_inbox_visible_working_and_expanded", () => {
    const store = createBraidStore();
    expect(sidebarOf(store)).toMatchObject({
      mode: "inbox",
      workingShelf: true,
    });
    expect(collapsedOf(store)).toBe(false);
  });

  it("valid_sidebar_preferences_restore_from_storage", () => {
    window.localStorage.setItem(
      PREFERENCES_KEY,
      JSON.stringify({
        sidebar: { mode: "folders", workingShelf: false },
        layout: { sidebarCollapsed: true },
      }),
    );
    const store = createBraidStore();
    expect(sidebarOf(store)).toMatchObject({
      mode: "folders",
      workingShelf: false,
    });
    expect(collapsedOf(store)).toBe(true);
    expect(preferencesOf(store).layout?.sidebarCollapsed).toBe(true);
  });

  it("unknown_mode_and_invalid_booleans_fall_back_to_defaults", () => {
    window.localStorage.setItem(
      PREFERENCES_KEY,
      JSON.stringify({
        sidebar: { mode: "archive", workingShelf: "yes" },
        layout: { sidebarCollapsed: 1 },
      }),
    );
    const store = createBraidStore();
    expect(sidebarOf(store)).toMatchObject({
      mode: "inbox",
      workingShelf: true,
    });
    expect(collapsedOf(store)).toBe(false);
  });

  it("set_preferences_merges_sidebar_without_dropping_existing_fields", () => {
    window.localStorage.setItem(
      PREFERENCES_KEY,
      JSON.stringify({
        followUpBehavior: "queue",
        favoriteModels: [{ providerId: "codex", modelId: "gpt-5" }],
        layout: {
          sidebarPercent: 20,
          threadPercent: 30,
          sidebarCollapsed: true,
        },
        drawer: { open: true, tab: "diff" },
        diff: { view: "split", wrap: false },
        sidebar: { mode: "folders", workingShelf: false },
      }),
    );
    const store = createBraidStore();
    (store as PreferencesStore).setPreferences({ sidebar: { mode: "inbox" } });

    expect(sidebarOf(store)).toMatchObject({
      mode: "inbox",
      workingShelf: false,
    });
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

    expect(storedPreferences()).toMatchObject({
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
    });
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
    const store = storeWithPreferences({
      sidebar: { mode: "folders", workingShelf: false },
      layout: { sidebarCollapsed: true },
    });
    expect(sidebarOf(store)).toMatchObject({
      mode: "folders",
      workingShelf: false,
    });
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
      "sidebar",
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
});
