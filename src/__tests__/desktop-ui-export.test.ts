import { afterEach, describe, expect, it, vi } from "vitest";
import {
  buildDesktopUiState,
  collectExportableEntries,
  installDesktopUiExporter,
} from "../lib/desktop-ui-export";

function fakeStorage(initial: Record<string, string>) {
  const data = new Map(Object.entries(initial));
  return {
    get length() {
      return data.size;
    },
    key(index: number) {
      return [...data.keys()][index] ?? null;
    },
    getItem(key: string) {
      return data.get(key) ?? null;
    },
    setItem(key: string, value: string) {
      data.set(key, value);
    },
    removeItem(key: string) {
      data.delete(key);
    },
    data,
  };
}

afterEach(() => {
  vi.useRealTimers();
});

describe("desktop UI state export", () => {
  it("collects only braid.* keys and preserves unknown keys", () => {
    const storage = fakeStorage({
      "braid.preferences": '{"theme":"dark"}',
      "braid.custom.unknown": "kept",
      "other.preference": "ignored",
    });
    expect(collectExportableEntries(storage)).toEqual({
      "braid.custom.unknown": "kept",
      "braid.preferences": '{"theme":"dark"}',
    });
  });

  it("builds a versioned snapshot with sorted entries and timestamp", () => {
    expect(
      buildDesktopUiState(
        { "braid.theme": "dark", "braid.active-host": "local" },
        1234,
      ),
    ).toEqual({
      schemaVersion: 1,
      exportedAt: 1234,
      entries: {
        "braid.active-host": "local",
        "braid.theme": "dark",
      },
    });
  });

  it("exports on install, polls changes and flushes on exit", async () => {
    vi.useFakeTimers();
    const storage = fakeStorage({ "braid.theme": "dark" });
    const calls: Record<string, string>[] = [];
    let clock = 100;
    const listeners = new Map<string, () => void>();
    const exporter = installDesktopUiExporter({
      storage,
      now: () => clock,
      pollMs: 50,
      target: {
        async exportDesktopUiState(snapshot) {
          calls.push({ ...snapshot.entries });
        },
      },
      addListener: (type, listener) => {
        listeners.set(type, listener);
      },
      removeListener: (type) => {
        listeners.delete(type);
      },
    });

    await exporter.poll();
    expect(calls).toEqual([{ "braid.theme": "dark" }]);

    storage.setItem("braid.theme", "light");
    clock = 200;
    await vi.advanceTimersByTimeAsync(50);
    expect(calls).toEqual([
      { "braid.theme": "dark" },
      { "braid.theme": "light" },
    ]);

    // Unchanged snapshots do not re-send.
    await exporter.poll();
    expect(calls).toHaveLength(2);

    storage.setItem("braid.composer-drafts", "{}");
    clock = 300;
    listeners.get("beforeunload")?.();
    await vi.waitFor(() => expect(calls).toHaveLength(3));
    expect(calls[2]).toEqual({
      "braid.composer-drafts": "{}",
      "braid.theme": "light",
    });

    exporter.dispose();
    expect(listeners.size).toBe(0);
  });

  it("does not block the UI when export fails and retries on the next change", async () => {
    const storage = fakeStorage({ "braid.theme": "dark" });
    const exportState = vi
      .fn()
      .mockRejectedValueOnce(new Error("disk full"))
      .mockResolvedValueOnce(undefined);
    const exporter = installDesktopUiExporter({
      storage,
      pollMs: 0,
      target: { exportDesktopUiState: exportState },
    });
    await exporter.flush(false);
    expect(exportState).toHaveBeenCalledTimes(1);
    // Failed snapshot clears the signature, so the next poll retries.
    await exporter.poll();
    expect(exportState).toHaveBeenCalledTimes(2);
    exporter.dispose();
  });
});
