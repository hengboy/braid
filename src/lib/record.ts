/**
 * The one narrowing helper for an untrusted JSON object.
 *
 * Command results, RPC payloads and persisted preferences all arrive as
 * `unknown`. Every reader that has to inspect one of their members calls this
 * guard instead of restating the same `typeof`/`Array.isArray` test, so the
 * definition of "a JSON object" lives in one place.
 */
export function asRecord(value: unknown): Record<string, unknown> | null {
  return typeof value === "object" && value !== null && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : null;
}
