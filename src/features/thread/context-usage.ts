import type { ContextUsage } from "@braid/protocol-ts";

/** One million tokens, the threshold where compact labels switch to `M`. */
const ONE_MILLION = 1_000_000;
/** A 1M binary context window is shown as exactly `1M`. */
const ONE_M_CONTEXT_WINDOW = 1_048_576;

/** Clamps unusable token values to zero so formatting stays stable. */
function normalizeTokens(value: number): number {
  return Number.isFinite(value) && value > 0 ? value : 0;
}

/** Formats with at most `digits` decimals, dropping trailing zeros/dot. */
function toFixedCompact(value: number, digits: number): string {
  const fixed = value.toFixed(digits);
  return fixed.includes(".") ? fixed.replace(/\.?0+$/, "") : fixed;
}

/**
 * Compact token unit used by the inline Context row and the tooltip's
 * `Model context limit` and `Remaining` rows: under 1,000 as-is, thousands
 * with `k` and at most one decimal, millions with `M` and at most two.
 */
export function formatContextTokens(value: number): string {
  const tokens = normalizeTokens(value);
  if (Math.round(tokens) === ONE_M_CONTEXT_WINDOW) {
    return "1M";
  }
  if (tokens >= ONE_MILLION) {
    return `${toFixedCompact(tokens / ONE_MILLION, 2)}M`;
  }
  if (tokens >= 1000) {
    return `${toFixedCompact(tokens / 1000, 1)}k`;
  }
  return String(Math.round(tokens));
}

/** Exact grouped token count for the tooltip's `Usage` row. */
export function formatExactTokenCount(value: number): string {
  const tokens = Math.round(normalizeTokens(value));
  return String(tokens).replace(/\B(?=(\d{3})+(?!\d))/g, ",");
}

/** Rounded 0–100 occupancy percent; absent or empty windows read 0. */
export function getContextUsagePercent(
  usage: ContextUsage | null | undefined,
): number {
  if (
    !usage ||
    !Number.isFinite(usage.window_tokens) ||
    usage.window_tokens <= 0
  ) {
    return 0;
  }
  const used = Number.isFinite(usage.used_tokens) ? usage.used_tokens : 0;
  const percent = Math.round((used / usage.window_tokens) * 100);
  return Math.min(100, Math.max(0, percent));
}

/** Remaining tokens clamped at zero; absent or empty windows have none. */
export function getContextRemainingTokens(
  usage: ContextUsage | null | undefined,
): number {
  if (
    !usage ||
    !Number.isFinite(usage.window_tokens) ||
    usage.window_tokens <= 0
  ) {
    return 0;
  }
  const used = Number.isFinite(usage.used_tokens) ? usage.used_tokens : 0;
  return Math.max(0, Math.round(usage.window_tokens - used));
}
