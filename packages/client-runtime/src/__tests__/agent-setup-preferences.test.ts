/** @vitest-environment jsdom */

import { beforeEach, describe, expect, it } from "vitest";
import { createBraidStore } from "../store";

const PREFERENCES_KEY = "braid.preferences";

beforeEach(() => {
  window.localStorage.clear();
});

describe("agentSetup preferences", () => {
  it("round-trips a completed timestamp and preserves sibling fields", () => {
    const store = createBraidStore();
    store.setPreferences({
      agentSetup: { completedAt: 1_700_000_000_000 },
      language: "zh",
      composerDefaults: { providerId: "codex", modelId: "codex-model-1" },
    });

    expect(store.getState().preferences.agentSetup).toEqual({
      completedAt: 1_700_000_000_000,
    });
    const stored = JSON.parse(
      window.localStorage.getItem(PREFERENCES_KEY) ?? "{}",
    );
    expect(stored.agentSetup).toEqual({ completedAt: 1_700_000_000_000 });
    expect(stored.language).toBe("zh");
    expect(stored.composerDefaults).toEqual({
      providerId: "codex",
      modelId: "codex-model-1",
    });

    const reloaded = createBraidStore();
    expect(reloaded.getState().preferences.agentSetup).toEqual({
      completedAt: 1_700_000_000_000,
    });
    expect(reloaded.getState().preferences.language).toBe("zh");

    reloaded.setPreferences({ agentSetup: { completedAt: 1_700_000_000_001 } });
    expect(reloaded.getState().preferences.agentSetup).toEqual({
      completedAt: 1_700_000_000_001,
    });
    expect(createBraidStore().getState().preferences.agentSetup).toEqual({
      completedAt: 1_700_000_000_001,
    });
  });

  it("drops invalid stored values and omits an empty group", () => {
    for (const value of [
      { completedAt: 0 },
      { completedAt: -1 },
      { completedAt: "1700" },
      { completedAt: null },
      {},
      "invalid",
    ]) {
      window.localStorage.setItem(
        PREFERENCES_KEY,
        JSON.stringify({ agentSetup: value }),
      );
      const store = createBraidStore();
      expect(store.getState().preferences.agentSetup).toBeUndefined();
    }

    window.localStorage.setItem(
      PREFERENCES_KEY,
      JSON.stringify({
        agentSetup: { completedAt: 42, extra: true },
        language: "en",
      }),
    );
    expect(createBraidStore().getState().preferences.agentSetup).toEqual({
      completedAt: 42,
    });

    const store = createBraidStore();
    store.setPreferences({
      agentSetup: { completedAt: Number.NaN },
    });
    expect(store.getState().preferences.agentSetup).toBeUndefined();
    expect(
      JSON.parse(window.localStorage.getItem(PREFERENCES_KEY) ?? "{}"),
    ).not.toHaveProperty("agentSetup");
  });
});
