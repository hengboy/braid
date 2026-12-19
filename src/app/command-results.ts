import { asRecord } from "@braid/client-runtime";
import type {
  HostAccessScopeDefaults,
  PathAccessMode,
  PathGrantSource,
  QuickPresetDir,
  SessionAccessScope,
  SessionPathGrant,
  SshAgentState,
  Thread,
} from "@braid/protocol-ts";

export type DraftPathGrantSpec = {
  path: string;
  access_mode: PathAccessMode;
  source: PathGrantSource;
};

export type DraftGrantChanges = {
  revoke: { grant_id: string; canonical_path: string }[];
  updateMode: {
    grant_id: string;
    canonical_path: string;
    access_mode: PathAccessMode;
  }[];
  add: DraftPathGrantSpec[];
};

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

/**
 * Reads the host-level session defaults a defaults command returned, whether
 * the host sent it bare or under `data`.
 */
export function extractHostAccessScopeDefaultsResult(
  result: unknown,
): HostAccessScopeDefaults | null {
  const direct = asRecord(result);
  const data = asRecord(direct?.data);
  for (const candidate of [direct, data]) {
    if (
      candidate &&
      Array.isArray(candidate.grants) &&
      Array.isArray(candidate.capabilities) &&
      typeof candidate.revision === "number" &&
      typeof candidate.locked === "boolean"
    ) {
      return candidate as unknown as HostAccessScopeDefaults;
    }
  }
  return null;
}

/** Reads the SSH agent state snapshot a command returned, bare or under `data`. */
export function extractSshAgentStateResult(
  result: unknown,
): SshAgentState | null {
  const direct = asRecord(result);
  const data = asRecord(direct?.data);
  for (const candidate of [direct, data]) {
    const settings = asRecord(candidate?.settings);
    if (
      candidate &&
      settings &&
      typeof settings.enabled === "boolean" &&
      typeof settings.revision === "number" &&
      Array.isArray(candidate.keys) &&
      Array.isArray(candidate.known_hosts) &&
      Array.isArray(candidate.pending_sign_requests)
    ) {
      return candidate as unknown as SshAgentState;
    }
  }
  return null;
}

/**
 * Classifies a host access defaults save failure by structured code or an
 * anchored message prefix, so validation paths naming "locked" or "conflict"
 * are never mistaken for lock or conflict state.
 */
export function classifyHostAccessDefaultsError(
  error: unknown,
  message: string,
): { conflict: boolean; forbidden: boolean } {
  const record = asRecord(error);
  const data = asRecord(record?.data);
  const code = (
    typeof data?.code === "string"
      ? data.code
      : typeof record?.code === "string"
        ? record.code
        : ""
  )
    .trim()
    .toLowerCase();
  const trimmedLowerMessage = message.trim().toLowerCase();
  const forbidden =
    code === "forbidden" || trimmedLowerMessage.startsWith("forbidden:");
  const conflict =
    !forbidden &&
    (code === "conflict" || trimmedLowerMessage.startsWith("conflict:"));
  return { conflict, forbidden };
}

/**
 * Diffs a newly created thread's actual path grants against the draft's
 * desired scope: grants to revoke, mode changes for shared paths, and missing
 * desired grants to add.
 */
export function planDraftGrantChanges(
  currentGrants: readonly SessionPathGrant[],
  desiredGrants: readonly DraftPathGrantSpec[],
): DraftGrantChanges {
  const desiredByPath = new Map(
    desiredGrants.map((grant) => [grant.path, grant] as const),
  );
  const currentPaths = new Set(
    currentGrants.map((grant) => grant.canonical_path),
  );
  const changes: DraftGrantChanges = {
    revoke: [],
    updateMode: [],
    add: [],
  };
  for (const grant of currentGrants) {
    const target = desiredByPath.get(grant.canonical_path);
    if (!target) {
      changes.revoke.push({
        grant_id: grant.grant_id,
        canonical_path: grant.canonical_path,
      });
      continue;
    }
    if (target.access_mode !== grant.access_mode) {
      changes.updateMode.push({
        grant_id: grant.grant_id,
        canonical_path: grant.canonical_path,
        access_mode: target.access_mode,
      });
    }
  }
  for (const grant of desiredGrants) {
    if (!currentPaths.has(grant.path)) {
      changes.add.push(grant);
    }
  }
  return changes;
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
