import { createBraidStore } from "@braid/client-runtime";
import type { EventEnvelope } from "@braid/protocol-ts";
import { waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import {
  createEventBatcher,
  EVENT_BATCH_WINDOW_MS,
  shouldAcceptHostFrame,
} from "../app/event-batcher";
import {
  createFakeClient,
  hostDescriptor,
  openThread,
  project,
  renderApp,
  thread,
} from "./support/app-flow-harness";

function textDelta(deltaSeq: number, text: string): EventEnvelope {
  return {
    seq: 0,
    stream_id: "t1",
    event: {
      type: "text_delta",
      thread_id: "t1",
      turn_id: "turn-1",
      delta_seq: deltaSeq,
      text,
    },
  };
}

describe("event batcher", () => {
  afterEach(() => {
    vi.useRealTimers();
  });

  it("coalesces frames within 16ms into one ordered flush", () => {
    vi.useFakeTimers();
    const batches: EventEnvelope[][] = [];
    const batcher = createEventBatcher((batch) => {
      batches.push([...batch]);
    });

    const frames = [
      textDelta(2, "a"),
      textDelta(3, "b"),
      textDelta(4, "c"),
      textDelta(5, "d"),
    ];
    for (const frame of frames) {
      batcher.push(frame);
    }

    vi.advanceTimersByTime(EVENT_BATCH_WINDOW_MS - 1);
    expect(batches).toHaveLength(0);

    vi.advanceTimersByTime(1);
    expect(batches).toHaveLength(1);
    expect(batches[0]).toEqual(frames);

    // A second burst starts a fresh 16ms window.
    const nextFrame = textDelta(6, "e");
    batcher.push(nextFrame);
    vi.advanceTimersByTime(EVENT_BATCH_WINDOW_MS);
    expect(batches).toHaveLength(2);
    expect(batches[1]).toEqual([nextFrame]);
  });

  it("flushes the first delta of a turn immediately for TTFT", () => {
    vi.useFakeTimers();
    const batches: EventEnvelope[][] = [];
    const batcher = createEventBatcher((batch) => {
      batches.push([...batch]);
    });

    const first = textDelta(1, "first");
    batcher.push(first);
    expect(batches).toEqual([[first]]);

    const second = textDelta(2, " later");
    const third = textDelta(3, " tail");
    batcher.push(second);
    batcher.push(third);
    vi.advanceTimersByTime(EVENT_BATCH_WINDOW_MS);
    expect(batches).toEqual([[first], [second, third]]);
  });

  it("flushes buffered frames immediately on flush() and ignores empty flushes", () => {
    vi.useFakeTimers();
    const onFlush = vi.fn();
    const batcher = createEventBatcher(onFlush);

    batcher.flush();
    expect(onFlush).not.toHaveBeenCalled();

    const first = textDelta(2, "x");
    const second = textDelta(3, "y");
    batcher.push(first);
    batcher.push(second);
    batcher.flush();

    expect(onFlush).toHaveBeenCalledTimes(1);
    expect(onFlush).toHaveBeenCalledWith([first, second]);

    // The pending timer was cancelled, so advancing time does not flush again.
    vi.advanceTimersByTime(EVENT_BATCH_WINDOW_MS * 2);
    expect(onFlush).toHaveBeenCalledTimes(1);
  });

  it("cancels pending flush and drops queued frames on dispose()", () => {
    vi.useFakeTimers();
    const onFlush = vi.fn();
    const batcher = createEventBatcher(onFlush);

    batcher.push(textDelta(2, "dropped-1"));
    batcher.push(textDelta(3, "dropped-2"));
    batcher.dispose();

    vi.advanceTimersByTime(EVENT_BATCH_WINDOW_MS * 2);
    expect(onFlush).not.toHaveBeenCalled();

    // Pushes and manual flushes after dispose are no-ops.
    batcher.push(textDelta(4, "ignored"));
    batcher.flush();
    vi.advanceTimersByTime(EVENT_BATCH_WINDOW_MS * 2);
    expect(onFlush).not.toHaveBeenCalled();
  });

  it("applies a 16ms burst to BraidStore with a single subscriber notification", () => {
    vi.useFakeTimers();
    const store = createBraidStore();
    let notifications = 0;
    const unsubscribe = store.subscribe(() => {
      notifications += 1;
    });

    const batcher = createEventBatcher((batch) => {
      store.applyEvents("hostA", batch);
    });

    batcher.push(textDelta(2, "foo"));
    batcher.push(textDelta(3, " "));
    batcher.push(textDelta(4, "bar"));

    expect(notifications).toBe(0);
    vi.advanceTimersByTime(EVENT_BATCH_WINDOW_MS);

    expect(notifications).toBe(1);
    expect(store.getState().hosts.hostA?.hotByThread.t1?.text).toBe("foo bar");
    expect(store.getState().hosts.hostA?.hotByThread.t1?.delta_seq).toBe(4);

    batcher.dispose();
    unsubscribe();
  });

  it("applies 50 streamed deltas in one batch with one notification and bounded merging", () => {
    vi.useFakeTimers();
    const store = createBraidStore();
    let notifications = 0;
    let stateBuilds = 0;
    const unsubscribe = store.subscribe(() => {
      notifications += 1;
      stateBuilds += 1;
    });
    const batcher = createEventBatcher((batch) => {
      store.applyEvents("hostA", batch);
    });
    const frames = Array.from({ length: 50 }, (_, index) =>
      textDelta(index + 2, `${index + 1},`),
    );
    for (const frame of frames) {
      batcher.push(frame);
    }
    expect(notifications).toBe(0);
    expect(stateBuilds).toBe(0);
    vi.advanceTimersByTime(EVENT_BATCH_WINDOW_MS);
    expect(notifications).toBe(1);
    expect(stateBuilds).toBe(1);
    const hot = store.getState().hosts.hostA?.hotByThread.t1;
    expect(hot?.delta_seq).toBe(51);
    expect(hot?.text).toBe(frames.map((_, index) => `${index + 1},`).join(""));
    batcher.dispose();
    unsubscribe();
  });
});

describe("shouldAcceptHostFrame", () => {
  it("accepts the active thread's frames", () => {
    expect(shouldAcceptHostFrame("thread:t1", "t1")).toBe(true);
  });

  it("rejects frames from an inactive thread", () => {
    expect(shouldAcceptHostFrame("thread:t2", "t1")).toBe(false);
  });

  it("rejects thread frames while the workbench shows a draft", () => {
    expect(shouldAcceptHostFrame("thread:t1", null)).toBe(false);
  });

  it("accepts host and workspace streams regardless of the active thread", () => {
    expect(shouldAcceptHostFrame("host:local", null)).toBe(true);
    expect(shouldAcceptHostFrame("workspace:ws-1", "t1")).toBe(true);
    expect(shouldAcceptHostFrame("host:local", "t1")).toBe(true);
  });

  it("tolerates an already prefixed active thread id", () => {
    expect(shouldAcceptHostFrame("thread:t1", "thread:t1")).toBe(true);
    expect(shouldAcceptHostFrame("thread:t2", "thread:t1")).toBe(false);
  });

  it("keeps a transient workspace summary on another thread stream", () => {
    const workspaceUpdated = {
      type: "workspace_updated",
      workspace: { workspace_id: "ws-1" },
    } as unknown as EventEnvelope["event"];
    expect(shouldAcceptHostFrame("thread:other", "t1", workspaceUpdated)).toBe(
      true,
    );
    expect(shouldAcceptHostFrame("thread:other", null, workspaceUpdated)).toBe(
      true,
    );
  });

  it("keeps background task and thread summaries from another thread", () => {
    const backgroundUpdated = {
      type: "background_task_updated",
      task: { task_id: "task-1" },
    } as unknown as EventEnvelope["event"];
    const threadUpdated = {
      type: "thread_updated",
      thread: { thread_id: "other" },
    } as unknown as EventEnvelope["event"];
    expect(shouldAcceptHostFrame("thread:other", "t1", backgroundUpdated)).toBe(
      true,
    );
    expect(shouldAcceptHostFrame("thread:other", null, threadUpdated)).toBe(
      true,
    );
  });

  it("keeps agent team worker summaries from another thread or draft", () => {
    const workerUpdated = {
      type: "agent_team_worker_updated",
      worker: { worker_id: "worker-1", parent_thread_id: "other" },
    } as unknown as EventEnvelope["event"];
    expect(shouldAcceptHostFrame("thread:other", "t1", workerUpdated)).toBe(
      true,
    );
    expect(shouldAcceptHostFrame("thread:other", null, workerUpdated)).toBe(
      true,
    );
  });

  it("still drops non-summary frames from another thread or draft", () => {
    const toolProgress = {
      type: "tool_progress",
      thread_id: "other",
      turn_id: "turn-1",
    } as unknown as EventEnvelope["event"];
    expect(
      shouldAcceptHostFrame("thread:other", "t1", textDelta(2, "x").event),
    ).toBe(false);
    expect(
      shouldAcceptHostFrame("thread:other", null, textDelta(2, "x").event),
    ).toBe(false);
    expect(shouldAcceptHostFrame("thread:other", "t1", toolProgress)).toBe(
      false,
    );
    expect(shouldAcceptHostFrame("thread:other", null, toolProgress)).toBe(
      false,
    );
  });

  it("keeps turn and guardrail notification summaries from another thread or draft", () => {
    for (const type of [
      "turn_completed",
      "turn_updated",
      "turn_interrupted",
      "agent_team_guardrail_blocked",
    ]) {
      const event = { type } as unknown as EventEnvelope["event"];
      expect(shouldAcceptHostFrame("thread:other", "t1", event)).toBe(true);
      expect(shouldAcceptHostFrame("thread:other", null, event)).toBe(true);
    }
  });
});

describe("workbench active thread registration", () => {
  it("clears the active thread on a draft and tracks a selected thread", async () => {
    localStorage.clear();
    const client = createFakeClient();
    const setActiveThread = vi.fn();
    Object.assign(client, { setActiveThread });
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([thread()]);

    const mounted = renderApp(client);
    await waitFor(() => {
      expect(setActiveThread).toHaveBeenCalledWith(null);
    });

    setActiveThread.mockClear();
    await openThread("Auth refactor");
    expect(setActiveThread).toHaveBeenCalledWith("thread-1");
    mounted.unmount();
  });
});
