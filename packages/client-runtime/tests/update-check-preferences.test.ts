/** @vitest-environment jsdom */

import { beforeEach, describe, expect, it } from "vitest";
import { createBraidStore, resolveUpdateChecksPreferences } from "../src/store";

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

describe("persisted update checks preference", () => {
  it("resolves_missing_preferences_to_enabled_every_six_hours", () => {
    expect(resolveUpdateChecksPreferences(undefined)).toEqual({
      enabled: true,
      intervalHours: 6,
    });
    expect(resolveUpdateChecksPreferences(null)).toEqual({
      enabled: true,
      intervalHours: 6,
    });
    expect(
      createBraidStore().getState().preferences.updateChecks,
    ).toBeUndefined();
  });

  it("only_disables_checks_when_enabled_is_explicitly_false", () => {
    expect(resolveUpdateChecksPreferences({ enabled: true })).toEqual({
      enabled: true,
      intervalHours: 6,
    });
    expect(resolveUpdateChecksPreferences({ enabled: false })).toEqual({
      enabled: false,
      intervalHours: 6,
    });
    expect(resolveUpdateChecksPreferences({ enabled: "no" })).toEqual({
      enabled: true,
      intervalHours: 6,
    });
  });

  it("accepts_only_the_whitelisted_intervals", () => {
    for (const intervalHours of [1, 6, 12, 24]) {
      expect(resolveUpdateChecksPreferences({ intervalHours })).toEqual({
        enabled: true,
        intervalHours,
      });
    }
    for (const intervalHours of [0, 2, 3, 48, "6", null]) {
      expect(resolveUpdateChecksPreferences({ intervalHours })).toEqual({
        enabled: true,
        intervalHours: 6,
      });
    }
  });

  it("reads_a_stored_schedule_group", () => {
    seedPreferences({ updateChecks: { enabled: false, intervalHours: 12 } });
    expect(createBraidStore().getState().preferences.updateChecks).toEqual({
      enabled: false,
      intervalHours: 12,
    });
  });

  it("drops_invalid_values_and_unknown_fields_on_read", () => {
    seedPreferences({
      updateChecks: {
        enabled: "yes",
        intervalHours: 3,
        notify: true,
      },
    });
    expect(
      createBraidStore().getState().preferences.updateChecks,
    ).toBeUndefined();

    window.localStorage.clear();
    seedPreferences({ updateChecks: { intervalHours: 3 } });
    expect(
      createBraidStore().getState().preferences.updateChecks,
    ).toBeUndefined();

    window.localStorage.clear();
    seedPreferences({ updateChecks: "hourly" });
    expect(
      createBraidStore().getState().preferences.updateChecks,
    ).toBeUndefined();

    window.localStorage.clear();
    seedPreferences({ updateChecks: { enabled: false, intervalHours: 3 } });
    expect(createBraidStore().getState().preferences.updateChecks).toEqual({
      enabled: false,
    });
  });

  it("sanitizes_written_values_and_persists_across_restarts", () => {
    const store = createBraidStore();
    store.setPreferences({
      updateChecks: {
        enabled: true,
        intervalHours: 24,
        extra: "kept out",
      } as unknown as { enabled?: boolean; intervalHours?: 1 | 6 | 12 | 24 },
    });

    expect(store.getState().preferences.updateChecks).toEqual({
      enabled: true,
      intervalHours: 24,
    });
    expect(storedPreferences().updateChecks).toEqual({
      enabled: true,
      intervalHours: 24,
    });
    expect(createBraidStore().getState().preferences.updateChecks).toEqual({
      enabled: true,
      intervalHours: 24,
    });
  });

  it("drops_an_invalid_interval_patch_and_keeps_sibling_groups", () => {
    seedPreferences({
      drawer: { open: true, tab: "diff" },
      updateChecks: { enabled: false, intervalHours: 6 },
    });
    const store = createBraidStore();
    store.setPreferences({
      updateChecks: { intervalHours: 3 as unknown as 6 },
    });

    expect(store.getState().preferences.updateChecks).toEqual({
      enabled: false,
    });
    expect(storedPreferences().updateChecks).toEqual({ enabled: false });
    expect(storedPreferences().drawer).toEqual({ open: true, tab: "diff" });
  });

  it("merges_successive_schedule_updates_without_touching_other_groups", () => {
    const store = createBraidStore();
    store.setPreferences({ updateChecks: { enabled: false } });
    store.setPreferences({ updateChecks: { intervalHours: 1 } });

    expect(store.getState().preferences.updateChecks).toEqual({
      enabled: false,
      intervalHours: 1,
    });
    expect(storedPreferences().updateChecks).toEqual({
      enabled: false,
      intervalHours: 1,
    });
  });
});
