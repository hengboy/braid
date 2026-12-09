/**
 * The one narrowing helper for an untrusted JSON object.
 *
 * Socket frames, HTTP bodies and persisted preferences all arrive as `unknown`.
 * Every reader that has to inspect one of their members calls this guard
 * instead of restating the same `typeof`/`Array.isArray` test, so the
 * definition of "a JSON object" lives in one place.
 */
export function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}
