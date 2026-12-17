import type { EventEnvelope } from "@braid/protocol-ts";

/**
 * Coalescing window for incoming host event frames. Uses `setTimeout` instead
 * of `requestAnimationFrame` because Braid hides closed desktop windows, which
 * pauses rAF and would accumulate unbounded bursts.
 */
export const EVENT_BATCH_WINDOW_MS = 16;

/** First streamed delta of a turn (`delta_seq === 1`) bypasses the batch window for TTFT. */
function isFirstTurnDelta(envelope: EventEnvelope): boolean {
  const event = envelope.event;
  return (
    (event.type === "text_delta" || event.type === "reasoning_delta") &&
    event.delta_seq === 1
  );
}

/** Buffers host event frames and delivers them in ordered batches. */
export type EventBatcher = {
  push(envelope: EventEnvelope): void;
  flush(): void;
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
      if (isFirstTurnDelta(envelope) && timer === null) {
        flush();
        return;
      }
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
