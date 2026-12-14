import type { EventEnvelope } from "@braid/protocol-ts";

/**
 * Coalescing window for incoming host event frames. Uses `setTimeout` instead
 * of `requestAnimationFrame` because Braid hides closed desktop windows, which
 * pauses rAF and would accumulate unbounded bursts.
 */
export const EVENT_BATCH_WINDOW_MS = 16;

/** Buffers host event frames and delivers them in ordered batches. */
export type EventBatcher = {
  /** Enqueues one frame for the next batched flush. Ignored after `dispose()`. */
  push(envelope: EventEnvelope): void;
  /** Synchronously delivers all buffered frames and cancels the pending timer. */
  flush(): void;
  /** Cancels any pending timer, drops queued frames, and ignores future pushes. */
  dispose(): void;
};

/**
 * Creates a timer-backed batcher that coalesces `EventEnvelope`s arriving
 * within `intervalMs` into a single ordered callback invocation.
 */
export function createEventBatcher(
  onFlush: (batch: readonly EventEnvelope[]) => void,
  intervalMs = EVENT_BATCH_WINDOW_MS,
): EventBatcher {
  let queue: EventEnvelope[] = [];
  let timer: ReturnType<typeof setTimeout> | null = null;
  let disposed = false;

  const flush = (): void => {
    if (timer !== null) {
      clearTimeout(timer);
      timer = null;
    }
    if (disposed || queue.length === 0) {
      queue = [];
      return;
    }
    const batch = queue;
    queue = [];
    onFlush(batch);
  };

  return {
    push(envelope: EventEnvelope): void {
      if (disposed) {
        return;
      }
      queue.push(envelope);
      if (timer === null) {
        timer = setTimeout(flush, intervalMs);
      }
    },
    flush,
    dispose(): void {
      disposed = true;
      if (timer !== null) {
        clearTimeout(timer);
        timer = null;
      }
      queue = [];
    },
  };
}
