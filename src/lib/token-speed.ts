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

function median(values: number[]): number | null {
  if (values.length === 0) {
    return null;
  }
  const sorted = [...values].sort((left, right) => left - right);
  const middle = Math.floor(sorted.length / 2);
  return sorted.length % 2 === 1
    ? sorted[middle]
    : (sorted[middle - 1] + sorted[middle]) / 2;
}

/**
 * Session summary: median TTFT across completed turns with data, and total output
 * tokens divided by total generation time. Failed, cancelled and incomplete turns
 * do not contribute.
 */
export function summarizeSessionSpeed(turns: readonly TurnSpeedFacts[]): {
  ttftMs: number | null;
  tps: number | null;
} {
  const valid = turns.filter(
    (turn) =>
      turn.status === "completed" &&
      turn.started_at != null &&
      turn.first_token_at != null &&
      turn.finished_at != null &&
      turn.finished_at > turn.first_token_at &&
      (turn.usage?.output_tokens ?? 0) > 0,
  );
  const ttftMs = median(
    valid.map(turnTtftMs).filter((value): value is number => value !== null),
  );
  const outputTokens = valid.reduce(
    (total, turn) => total + (turn.usage?.output_tokens ?? 0),
    0,
  );
  const generationMs = valid.reduce(
    (total, turn) =>
      total + ((turn.finished_at ?? 0) - (turn.first_token_at ?? 0)),
    0,
  );
  return {
    ttftMs,
    tps:
      generationMs > 0 && outputTokens > 0
        ? outputTokens / (generationMs / 1000)
        : null,
  };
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
