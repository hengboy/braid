/**
 * The one narrowing helper for an untrusted JSON object.
 *
 * Socket frames, HTTP bodies, persisted preferences and the workbench's command
 * results all arrive as `unknown`. Every reader that has to inspect one of
 * their members calls one of these guards instead of restating the same
 * `typeof`/`Array.isArray` test, so the definition of "a JSON object" lives in
 * one place.
 */
export function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

/**
 * The same narrowing as a projected value.
 *
 * A reader that only needs the object reads this instead of branching twice;
 * it returns the value itself, so identity is preserved for a caller that hands
 * the record on.
 */
export function asRecord(value: unknown): Record<string, unknown> | null {
  return isRecord(value) ? value : null;
}
