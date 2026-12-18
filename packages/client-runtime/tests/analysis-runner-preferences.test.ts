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

describe("persisted analysis runner preference", () => {
  it("stays absent until chosen", () => {
    expect(
      createBraidStore().getState().preferences.analysisRunner,
    ).toBeUndefined();
  });

  it("reads a stored follow or custom runner", () => {
    seedPreferences({ analysisRunner: { mode: "follow" } });
    expect(createBraidStore().getState().preferences.analysisRunner).toEqual({
      mode: "follow",
    });

    window.localStorage.clear();
    seedPreferences({
      analysisRunner: {
        mode: "custom",
        providerId: "codex",
        modelId: "codex-max",
        reasoningEffort: null,
      },
    });
    expect(createBraidStore().getState().preferences.analysisRunner).toEqual({
      mode: "custom",
      providerId: "codex",
      modelId: "codex-max",
      reasoningEffort: null,
    });
  });

  it("drops invalid modes, empty ids, blank efforts and unknown fields", () => {
    seedPreferences({
      analysisRunner: {
        mode: "auto",
        providerId: "codex",
        modelId: "codex-max",
      },
    });
    expect(
      createBraidStore().getState().preferences.analysisRunner,
    ).toBeUndefined();

    window.localStorage.clear();
    seedPreferences({
      analysisRunner: {
        mode: "custom",
        providerId: "",
        modelId: "",
        reasoningEffort: "",
        permissionMode: "full_access",
      },
    });
    expect(createBraidStore().getState().preferences.analysisRunner).toEqual({
      mode: "custom",
    });
  });

  it("writes the runner and keeps sibling preference groups", () => {
    seedPreferences({
      drawer: { open: true, tab: "diff" },
      composerDefaults: { providerId: "codex", modelId: "codex-max" },
    });
    const store = createBraidStore();
    store.setPreferences({
      analysisRunner: {
        mode: "custom",
        providerId: "claude",
        modelId: "claude-sonnet",
        reasoningEffort: "high",
      },
    });

    expect(store.getState().preferences.analysisRunner).toEqual({
      mode: "custom",
      providerId: "claude",
      modelId: "claude-sonnet",
      reasoningEffort: "high",
    });
    const stored = storedPreferences();
    expect(stored.analysisRunner).toEqual({
      mode: "custom",
      providerId: "claude",
      modelId: "claude-sonnet",
      reasoningEffort: "high",
    });
    expect(stored.drawer).toEqual({ open: true, tab: "diff" });
    expect(stored.composerDefaults).toEqual({
      providerId: "codex",
      modelId: "codex-max",
    });
  });

  it("merges successive runner patches and drops a rejected mode", () => {
    const store = createBraidStore();
    store.setPreferences({
      analysisRunner: {
        mode: "custom",
        providerId: "codex",
        modelId: "codex-max",
        reasoningEffort: "high",
      },
    });
    store.setPreferences({ analysisRunner: { mode: "follow" } });
    expect(store.getState().preferences.analysisRunner).toEqual({
      mode: "follow",
      providerId: "codex",
      modelId: "codex-max",
      reasoningEffort: "high",
    });

    store.setPreferences({
      analysisRunner: { mode: "bogus" } as unknown as {
        mode: "follow" | "custom";
      },
    });
    expect(store.getState().preferences.analysisRunner).toBeUndefined();
    expect(storedPreferences().analysisRunner).toBeUndefined();
  });

  it("never replaces the stored group when another preference is written", () => {
    const store = createBraidStore();
    store.setPreferences({ analysisRunner: { mode: "follow" } });
    store.setPreferences({ appearance: { seasonalEffects: false } });
    expect(store.getState().preferences.analysisRunner).toEqual({
      mode: "follow",
    });
    expect(storedPreferences().analysisRunner).toEqual({ mode: "follow" });
  });
});
