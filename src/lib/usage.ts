import type { Translate } from "@/lib/i18n";

/**
 * Token-count formatting for the usage page. Compact numbers keep large totals
 * legible; `formatTokenCount` pairs the number with its unit.
 */

function trimDecimal(value: string): string {
  return value.includes(".")
    ? value.replace(/0+$/, "").replace(/\.$/, "")
    : value;
}

/** A finite token count as a compact number (`200`, `670K`, `12.43M`), else `0`. */
export function formatTokenNumber(count: number): string {
  if (!Number.isFinite(count) || count <= 0) {
    return "0";
  }
  if (count >= 1_000_000_000) {
    return `${trimDecimal((count / 1_000_000_000).toFixed(2))}B`;
  }
  if (count >= 1_000_000) {
    return `${trimDecimal((count / 1_000_000).toFixed(2))}M`;
  }
  if (count >= 1_000) {
    return `${trimDecimal((count / 1_000).toFixed(1))}K`;
  }
  return `${Math.trunc(count)}`;
}

/** The usage page's `<number> tokens` label. */
export function formatTokenCount(count: number, t?: Translate): string {
  const number = formatTokenNumber(count);
  return t ? t("{count} tokens", { count: number }) : `${number} tokens`;
}
