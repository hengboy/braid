import { asRecord } from "@braid/client-runtime";
import type { Thread } from "@braid/protocol-ts";

let commandCounter = 0;

/** One client-local command id; the host uses it to deduplicate a retry. */
export function nextCommandId(): string {
  commandCounter += 1;
  return `cmd-${Date.now()}-${commandCounter}`;
}

/**
 * Reads the thread a thread-creating command returned. The host answers with
 * the committed row either bare, directly under `data`, or nested as
 * `data.thread`.
 */
export function createdThreadFromCommand(result: unknown): Thread | null {
  const direct = asRecord(result);
  const data = asRecord(direct?.data);
  for (const candidate of [direct, data, asRecord(data?.thread)]) {
    if (candidate && typeof candidate.thread_id === "string") {
      return candidate as unknown as Thread;
    }
  }
  return null;
}
