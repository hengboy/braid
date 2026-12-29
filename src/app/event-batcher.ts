import type { EventEnvelope } from "@braid/protocol-ts";

/**
 * Coalescing window for incoming host event frames. Uses `setTimeout` instead
 * of `requestAnimationFrame` because Braid hides closed desktop windows, which
 * pauses rAF and would accumulate unbounded bursts.
 */
export const EVENT_BATCH_WINDOW_MS = 16;

const THREAD_STREAM_PREFIX = "thread:";

/**
 * Client mirror of the host's global summary channel (`is_summary_event` in
 * `crates/braid-core/src/runtime/event_bus.rs`). The host forwards these kinds
 * on the originating stream id, so they are kept on any stream. Keep in sync
 * with the Rust list.
 */
const GLOBAL_SUMMARY_EVENT_TYPES: ReadonlySet<string> = new Set([
  "turn_completed",
  "turn_updated",
  "turn_interrupted",
  "agent_team_worker_updated",
  "agent_team_guardrail_blocked",
  "agent_team_policy_updated",
  "approval_requested",
  "approval_resolved",
  "action_approval_requested",
  "action_approval_resolved",
  "auth_required",
  "thread_updated",
  "thread_renamed",
  "thread_deleted",
  "project_deleted",
  "workspace_updated",
  "pull_requests_updated",
  "background_task_updated",
  "remote_hosts_updated",
  "providers_updated",
  "browser_space_updated",
  "browser_session_updated",
  "browser_session_opened_by_agent",
  "browser_lease_changed",
  "browser_approval_requested",
  "browser_approval_resolved",
  "browser_download_updated",
  "browser_runtime_download_progress",
  "browser_subagent_updated",
  "browser_subagent_step_recorded",
  "browser_agent_cursor",
]);

/**
 * Whether a host frame belongs to the workbench's current thread view. Host
 * and workspace streams are always kept, and global summary events are kept on
 * any stream because the host forwards them with the originating stream id. A
 * `thread:` stream is otherwise dropped unless it names the active thread, so
 * a replaced subscription's trailing frames cannot leak into the store. A null
 * active thread (draft) accepts no non-summary thread frames.
 */
export function shouldAcceptHostFrame(
  streamId: string,
  activeThreadId: string | null,
  event?: EventEnvelope["event"],
): boolean {
  if (!streamId.startsWith(THREAD_STREAM_PREFIX)) {
    return true;
  }
  if (event !== undefined && GLOBAL_SUMMARY_EVENT_TYPES.has(event.type)) {
    return true;
  }
  if (activeThreadId === null) {
    return false;
  }
  const threadId = streamId.slice(THREAD_STREAM_PREFIX.length);
  const activeId = activeThreadId.startsWith(THREAD_STREAM_PREFIX)
    ? activeThreadId.slice(THREAD_STREAM_PREFIX.length)
    : activeThreadId;
  return threadId === activeId;
}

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
