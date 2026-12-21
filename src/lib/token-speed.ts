import type { Turn, TurnItem } from "@braid/protocol-ts";

/** Fields needed to derive one turn's TTFT and TPS. */
export type TurnSpeedFacts = Pick<
  Turn,
  "started_at" | "first_token_at" | "finished_at" | "usage" | "items"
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
  generation_ms?: number | null;
  items?: readonly TurnItem[] | null;
};

/**
 * Active model generation time inside one turn: the union of streamed reasoning
 * and answer segment durations. Tool execution, approvals and other gaps between
 * provider requests are excluded.
 */
function activeGenerationMs(items: readonly TurnItem[]): number {
  const spans: Array<[number, number]> = [];
  for (const item of items) {
    if (item.kind !== "reasoning" && item.kind !== "assistant_text") {
      continue;
    }
    const start = item.created_at;
    const end = item.finished_at;
    if (
      !Number.isFinite(start) ||
      end == null ||
      !Number.isFinite(end) ||
      end <= start
    ) {
      continue;
    }
    spans.push([start, end]);
  }
  if (spans.length === 0) {
    return 0;
  }
  spans.sort((left, right) => left[0] - right[0]);
  let total = 0;
  let [spanStart, spanEnd] = spans[0];
  for (let index = 1; index < spans.length; index += 1) {
    const [start, end] = spans[index];
    if (start <= spanEnd) {
      spanEnd = Math.max(spanEnd, end);
    } else {
      total += spanEnd - spanStart;
      spanStart = start;
      spanEnd = end;
    }
  }
  return total + (spanEnd - spanStart);
}

/**
 * One turn's average TPS: explicitly reported output tokens divided by active
 * model generation time. Provider-reported generation time is authoritative;
 * older turns without it estimate from streamed timeline segments, then fall
 * back to the first-token-to-finish window and finally the whole turn window.
 */
export function computeTps(turn: TurnSpeedWindow): number | null {
  if (turn.finished_at == null) {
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
  let durationMs =
    turn.generation_ms != null &&
    Number.isFinite(turn.generation_ms) &&
    turn.generation_ms > 0
      ? turn.generation_ms
      : 0;
  if (durationMs <= 0) {
    durationMs = activeGenerationMs(turn.items ?? []);
  }
  if (durationMs <= 0 && turn.first_token_at != null) {
    if (turn.first_token_at < 0 || turn.finished_at <= turn.first_token_at) {
      return null;
    }
    durationMs = turn.finished_at - turn.first_token_at;
  }
  if (
    durationMs <= 0 &&
    turn.started_at != null &&
    turn.finished_at > turn.started_at
  ) {
    durationMs = turn.finished_at - turn.started_at;
  }
  if (durationMs <= 0) {
    return null;
  }
  return outputTokens / (durationMs / 1000);
}

/** One turn's TPS derived from its persisted timing and usage fields. */
export function turnTps(turn: TurnSpeedFacts): number | null {
  return computeTps({
    started_at: turn.started_at,
    first_token_at: turn.first_token_at,
    finished_at: turn.finished_at,
    output_tokens: turn.usage?.output_tokens,
    generation_ms: turn.usage?.generation_ms,
    items: turn.items,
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
