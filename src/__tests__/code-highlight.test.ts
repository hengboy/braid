import { describe, expect, it, vi } from "vitest";

type PostedMessage = Record<string, unknown>;

class RecordingWorker {
  static instances: RecordingWorker[] = [];
  onmessage: ((event: MessageEvent) => void) | null = null;
  onerror: ((event: ErrorEvent) => void) | null = null;
  posted: PostedMessage[] = [];
  constructor() {
    RecordingWorker.instances.push(this);
  }
  postMessage(message: PostedMessage): void {
    this.posted.push(message);
  }
  terminate(): void {}
  addEventListener(): void {}
  removeEventListener(): void {}
}

describe("code highlight request coordination", () => {
  it("cancels obsolete requests per blockKey and resolves superseded callers to null", async () => {
    vi.stubGlobal("Worker", RecordingWorker);
    const { HIGHLIGHT_DEBOUNCE_MS, requestHighlight } = await import(
      "../lib/code-highlight"
    );
    expect(HIGHLIGHT_DEBOUNCE_MS).toBe(150);

    const first = requestHighlight("ts", ["a"], "dark", "block-1");
    const worker = RecordingWorker.instances[0];
    expect(worker).toBeDefined();
    const firstRequest = worker?.posted[0];
    expect(firstRequest).toMatchObject({
      language: "typescript",
      lines: ["a"],
      blockKey: "block-1",
    });

    const second = requestHighlight("ts", ["a", "b"], "dark", "block-1");
    const secondRequest = worker?.posted.at(-1);
    expect(secondRequest).toMatchObject({
      language: "typescript",
      lines: ["a", "b"],
      blockKey: "block-1",
    });
    expect(worker?.posted).toContainEqual({
      type: "cancel",
      id: firstRequest?.id,
    });
    await expect(first.result).resolves.toBeNull();

    const secondId = secondRequest?.id;
    // A late worker answer for the superseded id is dropped.
    worker?.onmessage?.({
      data: { id: firstRequest?.id, lines: [[{ content: "stale" }]] },
    } as MessageEvent);
    let resolved = false;
    void second.result.then(() => {
      resolved = true;
    });
    await Promise.resolve();
    expect(resolved).toBe(false);

    worker?.onmessage?.({
      data: {
        id: secondId,
        lines: [[{ content: "fresh", color: "#fff" }]],
      },
    } as MessageEvent);
    await expect(second.result).resolves.toEqual([
      [{ content: "fresh", color: "#fff" }],
    ]);

    const third = requestHighlight("ts", ["c"], "dark", "block-2");
    third.cancel();
    await expect(third.result).resolves.toBeNull();
  });
});
