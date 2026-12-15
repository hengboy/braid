import type { Turn } from "@braid/protocol-ts";

/** Fallback for failures recorded before the host persisted a message. */
const LEGACY_REASON_FALLBACK =
  "这条失败发生在原因记录功能之前，只留下了错误码。";
/** Fallback when the provider reported neither a message nor an error code. */
const NO_REASON_FALLBACK = "提供方未返回具体原因。";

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
export function turnErrorReason(turn: Turn): string {
  const lines = (turn.error_message ?? "").split(/\r?\n/);
  for (const line of lines) {
    const trimmed = line.trim();
    if (trimmed) {
      return trimmed;
    }
  }
  if (turn.error_code?.trim()) {
    return LEGACY_REASON_FALLBACK;
  }
  return NO_REASON_FALLBACK;
}

/**
 * ISO timestamp of the failed turn's finish, or the raw value when it cannot
 * be parsed as a date.
 */
export function turnErrorTime(turn: Turn): string {
  const value = turn.finished_at ?? turn.created_at;
  if (typeof value !== "number" || !Number.isFinite(value) || value <= 0) {
    return "未知";
  }
  const date = new Date(value);
  return Number.isNaN(date.getTime()) ? String(value) : date.toISOString();
}

/**
 * Full copyable failure report: thread identity (when known), one-line reason,
 * error code, finish time, turn ordinal, provider, model and the raw persisted
 * message.
 */
export function turnErrorReport(turn: Turn, threadTitle?: string): string {
  const raw = turn.error_message?.trim() ? turn.error_message : "（无）";
  const lines: string[] = [];
  if (threadTitle?.trim()) {
    lines.push(`会话：${threadTitle.trim()}`);
  }
  lines.push(
    `原因：${turnErrorReason(turn)}`,
    `错误码：${turn.error_code?.trim() || "（无）"}`,
    `时间：${turnErrorTime(turn)}`,
    `轮次：第 ${turn.ordinal} 轮`,
    `提供方：${turn.provider}`,
    `模型：${turn.model}`,
    "原始报错：",
    raw,
  );
  return lines.join("\n");
}
