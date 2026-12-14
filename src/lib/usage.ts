/**
 * Token-count formatting for the usage page. One spelling keeps a total and
 * its `<number> tokens` label from drifting apart.
 */

/** A finite token count without exponent notation, else `0`. */
export function formatTokenNumber(count: number): string {
  return `${Number.isFinite(count) ? Math.trunc(count) : 0}`;
}

/** The usage page's `<number> tokens` label. */
export function formatTokenCount(count: number): string {
  return `${formatTokenNumber(count)} tokens`;
}
