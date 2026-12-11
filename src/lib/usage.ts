/**
 * Token-count formatting shared by the host usage page and the per-thread
 * session context panel. One spelling keeps the two surfaces from drifting
 * apart: the usage page renders `<number> tokens` and the compact panel reuses
 * the same number with its own unit and layout.
 */

/** A finite token count without exponent notation, else `0`. */
export function formatTokenNumber(count: number): string {
  return `${Number.isFinite(count) ? Math.trunc(count) : 0}`;
}

/** The usage page's `<number> tokens` label. */
export function formatTokenCount(count: number): string {
  return `${formatTokenNumber(count)} tokens`;
}
