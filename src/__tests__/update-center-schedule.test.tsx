import type { UpdateChecksPreferences } from "@braid/client-runtime";
import { act, renderHook } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { useUpdateCenter } from "../features/host-status/useUpdateCenter";
import { makeHostDescriptor } from "./host-fixtures";

const HOUR_MS = 60 * 60 * 1000;

function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((done) => {
    resolve = done;
  });
  return { promise, resolve };
}

function createClient(
  handler?: (command: Record<string, unknown>) => Promise<unknown> | undefined,
) {
  const submit = vi.fn(async (command: Record<string, unknown>) => {
    if (command.method === "provider_update_check") {
      const custom = handler?.(command);
      if (custom) {
        return custom;
      }
      return { providers: [] };
    }
    return {};
  });
  const checkCalls = () =>
    submit.mock.calls.filter(
      ([command]) => command.method === "provider_update_check",
    ).length;
  return {
    client: { hostId: "local-host", submit },
    submit,
    checkCalls,
  };
}

async function flush() {
  await act(async () => {
    await Promise.resolve();
    await Promise.resolve();
    await Promise.resolve();
  });
}

async function advance(ms: number) {
  await act(async () => {
    vi.advanceTimersByTime(ms);
    await Promise.resolve();
    await Promise.resolve();
    await Promise.resolve();
  });
}

beforeEach(() => {
  vi.useFakeTimers();
});

afterEach(() => {
  vi.useRealTimers();
});

describe("useUpdateCenter automatic check schedule", () => {
  it("checks exactly once on mount", async () => {
    const { client, checkCalls } = createClient();
    const { unmount } = renderHook(() =>
      useUpdateCenter(client, makeHostDescriptor(), {
        enabled: true,
        intervalHours: 1,
      }),
    );
    await flush();
    expect(checkCalls()).toBe(1);

    await advance(HOUR_MS - 1);
    expect(checkCalls()).toBe(1);
    unmount();
  });

  it("waits for the host connection before checking and retries on reconnect", async () => {
    const { client, checkCalls } = createClient();
    const { result, rerender, unmount } = renderHook(
      ({ connected }: { connected: boolean }) =>
        useUpdateCenter(
          client,
          makeHostDescriptor(),
          { enabled: true, intervalHours: 1 },
          connected,
        ),
      { initialProps: { connected: false } },
    );
    await flush();
    expect(checkCalls()).toBe(0);
    expect(result.current.checkError).toBeNull();

    rerender({ connected: true });
    await flush();
    expect(checkCalls()).toBe(1);

    rerender({ connected: false });
    await flush();
    rerender({ connected: true });
    await flush();
    expect(checkCalls()).toBe(2);
    unmount();
  });

  it("re-checks on the configured interval", async () => {
    const { client, checkCalls } = createClient();
    const { unmount } = renderHook(() =>
      useUpdateCenter(client, makeHostDescriptor(), {
        enabled: true,
        intervalHours: 1,
      }),
    );
    await flush();
    expect(checkCalls()).toBe(1);

    await advance(HOUR_MS);
    expect(checkCalls()).toBe(2);
    await advance(HOUR_MS);
    expect(checkCalls()).toBe(3);
    unmount();
  });

  it("schedules no recurring check when disabled but still checks on launch", async () => {
    const { client, checkCalls } = createClient();
    const { unmount } = renderHook(() =>
      useUpdateCenter(client, makeHostDescriptor(), {
        enabled: false,
        intervalHours: 1,
      }),
    );
    await flush();
    expect(checkCalls()).toBe(1);

    await advance(24 * HOUR_MS);
    expect(checkCalls()).toBe(1);
    unmount();
  });

  it("reschedules when the interval changes", async () => {
    const { client, checkCalls } = createClient();
    const { rerender, unmount } = renderHook(
      ({ updateChecks }: { updateChecks: UpdateChecksPreferences }) =>
        useUpdateCenter(client, makeHostDescriptor(), updateChecks),
      {
        initialProps: {
          updateChecks: {
            enabled: true,
            intervalHours: 1,
          } as UpdateChecksPreferences,
        },
      },
    );
    await flush();
    expect(checkCalls()).toBe(1);

    await advance(HOUR_MS);
    expect(checkCalls()).toBe(2);

    rerender({ updateChecks: { enabled: true, intervalHours: 6 } });
    await flush();
    expect(checkCalls()).toBe(2);

    await advance(HOUR_MS);
    expect(checkCalls()).toBe(2);

    await advance(5 * HOUR_MS);
    expect(checkCalls()).toBe(3);
    unmount();
  });

  it("skips a tick whose previous check is still in flight", async () => {
    const pending = deferred<unknown>();
    let custom = true;
    const { client, checkCalls } = createClient(() => {
      if (custom) {
        custom = false;
        return pending.promise;
      }
      return undefined;
    });
    const { unmount } = renderHook(() =>
      useUpdateCenter(client, makeHostDescriptor(), {
        enabled: true,
        intervalHours: 1,
      }),
    );
    await flush();
    expect(checkCalls()).toBe(1);

    await advance(HOUR_MS);
    expect(checkCalls()).toBe(1);

    await act(async () => {
      pending.resolve({ providers: [] });
      await Promise.resolve();
      await Promise.resolve();
    });

    await advance(HOUR_MS);
    expect(checkCalls()).toBe(2);
    unmount();
  });

  it("does not reset the timer when rerendered with the same schedule", async () => {
    const { client, checkCalls } = createClient();
    const { rerender, unmount } = renderHook(
      ({ updateChecks }: { updateChecks: UpdateChecksPreferences }) =>
        useUpdateCenter(client, makeHostDescriptor(), updateChecks),
      {
        initialProps: {
          updateChecks: {
            enabled: true,
            intervalHours: 1,
          } as UpdateChecksPreferences,
        },
      },
    );
    await flush();
    expect(checkCalls()).toBe(1);

    await advance(HOUR_MS / 2);
    rerender({ updateChecks: { enabled: true, intervalHours: 1 } });
    await flush();
    expect(checkCalls()).toBe(1);

    await advance(HOUR_MS / 2);
    expect(checkCalls()).toBe(2);

    await advance(HOUR_MS);
    expect(checkCalls()).toBe(3);
    unmount();
  });

  it("resets the timer and checks once when the host client changes", async () => {
    const first = createClient();
    const second = createClient();
    const { rerender, unmount } = renderHook(
      ({ client }: { client: typeof first.client }) =>
        useUpdateCenter(client, makeHostDescriptor(), {
          enabled: true,
          intervalHours: 1,
        }),
      { initialProps: { client: first.client } },
    );
    await flush();
    expect(first.checkCalls()).toBe(1);

    await advance(HOUR_MS / 2);
    rerender({ client: second.client });
    await flush();
    expect(second.checkCalls()).toBe(1);
    expect(first.checkCalls()).toBe(1);

    await advance(HOUR_MS / 2);
    expect(second.checkCalls()).toBe(1);
    expect(first.checkCalls()).toBe(1);

    await advance(HOUR_MS / 2);
    expect(second.checkCalls()).toBe(2);
    unmount();
  });

  it("clears the timer on unmount", async () => {
    const { client, checkCalls } = createClient();
    const { unmount } = renderHook(() =>
      useUpdateCenter(client, makeHostDescriptor(), {
        enabled: true,
        intervalHours: 1,
      }),
    );
    await flush();
    expect(checkCalls()).toBe(1);

    await advance(HOUR_MS);
    expect(checkCalls()).toBe(2);

    unmount();
    await advance(6 * HOUR_MS);
    expect(checkCalls()).toBe(2);
  });
});
