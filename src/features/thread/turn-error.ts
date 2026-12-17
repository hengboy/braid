import type { Turn } from "@braid/protocol-ts";
import { type Translate, translate } from "@/lib/i18n";

const englishT: Translate = (source, vars) => translate("en", source, vars);

/** Fallback for failures recorded before the host persisted a message. */
const LEGACY_REASON_FALLBACK =
  "This failure happened before failure reasons were recorded, so only the error code was kept.";
/** Fallback when the provider reported neither a message nor an error code. */
const NO_REASON_FALLBACK = "The provider did not report a specific reason.";

/**
 * Whether a failed turn renders the timeline error card. Sign-in failures
 * surface on the workspace's own auth-required card, so the timeline does not
 * repeat them.
 */
export function shouldShowTurnError(turn: Turn): boolean {
  return turn.status === "failed" && turn.error_code !== "auth_required";
}

/**
 * One-line failure reason: the first non-empty trimmed line of the persisted
 * message, the legacy code fallback when only an error code survived, or the
 * generic no-reason fallback.
 */
export function turnErrorReason(turn: Turn, t: Translate = englishT): string {
  const lines = (turn.error_message ?? "").split(/\r?\n/);
  for (const line of lines) {
    const trimmed = line.trim();
    if (trimmed) {
      return trimmed;
    }
  }
  if (turn.error_code?.trim()) {
    return t(LEGACY_REASON_FALLBACK);
  }
  return t(NO_REASON_FALLBACK);
}

/**
 * ISO timestamp of the failed turn's finish, or the raw value when it cannot
 * be parsed as a date.
 */
export function turnErrorTime(turn: Turn, t: Translate = englishT): string {
  const value = turn.finished_at ?? turn.created_at;
  if (typeof value !== "number" || !Number.isFinite(value) || value <= 0) {
    return t("Unknown");
  }
  const date = new Date(value);
  return Number.isNaN(date.getTime()) ? String(value) : date.toISOString();
}

/**
 * Full copyable failure report: thread identity (when known), one-line reason,
 * error code, finish time, turn ordinal, provider, model and the raw persisted
 * message.
 */
export function turnErrorReport(
  turn: Turn,
  threadTitle?: string,
  t: Translate = englishT,
): string {
  const none = t("(None)");
  const raw = turn.error_message?.trim() ? turn.error_message : none;
  const lines: string[] = [];
  if (threadTitle?.trim()) {
    lines.push(t("Session: {title}", { title: threadTitle.trim() }));
  }
  lines.push(
    t("Reason: {reason}", { reason: turnErrorReason(turn, t) }),
    t("Error code: {code}", { code: turn.error_code?.trim() || none }),
    t("Time: {time}", { time: turnErrorTime(turn, t) }),
    t("Turn: {ordinal}", { ordinal: turn.ordinal }),
    t("Provider: {provider}", { provider: turn.provider }),
    t("Model: {model}", { model: turn.model }),
    t("Raw error:"),
    raw,
  );
  return lines.join("\n");
}
