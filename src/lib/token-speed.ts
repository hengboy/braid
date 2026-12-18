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

/** Raw turn timing and output-token facts needed to derive one turn's TPS. */
export type TurnSpeedWindow = {
  started_at?: number | null;
  first_token_at?: number | null;
  finished_at?: number | null;
  output_tokens?: number | null;
};

/**
 * One turn's average TPS: explicitly reported output tokens divided by the
 * whole turn duration from start to completion, including any pre-output wait.
 * A first output observation is still required for the turn to be eligible.
 */
export function computeTps(turn: TurnSpeedWindow): number | null {
  if (
    turn.started_at == null ||
    turn.first_token_at == null ||
    turn.finished_at == null ||
    turn.first_token_at < turn.started_at ||
    turn.finished_at <= turn.started_at
  ) {
    return null;
  }
  const outputTokens = turn.output_tokens;
  if (
    outputTokens == null ||
    !Number.isFinite(outputTokens) ||
    outputTokens < 0
  ) {
    return null;
  }
  return outputTokens / ((turn.finished_at - turn.started_at) / 1000);
}

/** One turn's TPS derived from its persisted timing and usage fields. */
export function turnTps(turn: TurnSpeedFacts): number | null {
  return computeTps({
    started_at: turn.started_at,
    first_token_at: turn.first_token_at,
    finished_at: turn.finished_at,
    output_tokens: turn.usage?.output_tokens,
  });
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
