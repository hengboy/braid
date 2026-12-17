import { asRecord } from "@braid/client-runtime";
import type {
  QuickPresetDir,
  SessionAccessScope,
  Thread,
} from "@braid/protocol-ts";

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

/**
 * Reads the session access scope a scope or grant command returned, whether
 * the host sent it bare or under `data`.
 */
export function extractAccessScopeResult(
  result: unknown,
): SessionAccessScope | null {
  const direct = asRecord(result);
  const data = asRecord(direct?.data);
  for (const candidate of [direct, data]) {
    if (
      candidate &&
      typeof candidate.thread_id === "string" &&
      Array.isArray(candidate.grants) &&
      typeof candidate.policy_epoch === "number"
    ) {
      return candidate as unknown as SessionAccessScope;
    }
  }
  return null;
}

/** Reads the quick-grant presets a presets command returned, bare or under `data`. */
export function extractQuickPresetsResult(
  result: unknown,
): QuickPresetDir[] | null {
  const direct = asRecord(result);
  const data = asRecord(direct?.data);
  for (const candidate of [
    result,
    direct?.data,
    data?.presets,
    direct?.presets,
  ]) {
    if (
      Array.isArray(candidate) &&
      candidate.every(
        (item) =>
          typeof item === "object" &&
          item !== null &&
          typeof (item as Record<string, unknown>).path === "string" &&
          typeof (item as Record<string, unknown>).preset_id === "string",
      )
    ) {
      return candidate as QuickPresetDir[];
    }
  }
  return null;
}
