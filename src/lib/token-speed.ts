import type { Turn } from "@braid/protocol-ts";

/** Fields needed to derive one turn's TTFT and TPS. */
export type TurnSpeedFacts = Pick<
  Turn,
  "started_at" | "first_token_at" | "finished_at" | "usage"
> & {
  status?: Turn["status"];
};

/** One turn's TTFT: first output token receipt minus turn start, in milliseconds. */
export function turnTtftMs(turn: TurnSpeedFacts): number | null {
  if (
    turn.started_at == null ||
    turn.first_token_at == null ||
    turn.first_token_at < turn.started_at
  ) {
    return null;
  }
  return turn.first_token_at - turn.started_at;
}

/** One turn's TPS: output tokens divided by time from first token to completion. */
export function turnTps(turn: TurnSpeedFacts): number | null {
  if (
    turn.first_token_at == null ||
    turn.finished_at == null ||
    turn.finished_at <= turn.first_token_at
  ) {
    return null;
  }
  const outputTokens = turn.usage?.output_tokens ?? 0;
  if (outputTokens <= 0) {
    return null;
  }
  return outputTokens / ((turn.finished_at - turn.first_token_at) / 1000);
}

/** Formats TTFT as `820ms` or `1.46s`, and missing values as an em dash. */
export function formatTtft(ms: number | null | undefined): string {
  if (ms == null || !Number.isFinite(ms)) {
    return "—";
  }
  if (ms < 1000) {
    return `${Math.round(ms)}ms`;
  }
  return `${(ms / 1000).toFixed(2)}s`;
}

/** Formats TPS as `42.1 tok/s`, and missing values as an em dash. */
export function formatTps(tps: number | null | undefined): string {
  if (tps == null || !Number.isFinite(tps)) {
    return "—";
  }
  return `${tps.toFixed(1)} tok/s`;
}
