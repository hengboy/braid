import type { Turn } from "@braid/protocol-ts";
import { useState } from "react";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { useT } from "@/lib/i18n";
import { formatRelativeActivity } from "./ThreadRow";
import { turnErrorReason, turnErrorReport, turnErrorTime } from "./turn-error";

export type TurnErrorCardProps = {
  turn: Turn;
  /** Thread title included in the copied report when the workspace knows it. */
  threadTitle?: string;
  /** Resends the failed turn's original prompt as a new turn; absent hides retry. */
  onRetry?: (turn: Turn) => void;
};

/**
 * Failed-turn card in the timeline. Collapsed it shows the one-line reason,
 * ordinal and age; expanded it lists the persisted failure record and the raw
 * provider message so a provider error can be inspected and copied verbatim.
 */
export function TurnErrorCard({
  turn,
  threadTitle,
  onRetry,
}: TurnErrorCardProps) {
  const t = useT();
  const [expanded, setExpanded] = useState(false);
  const [copyError, setCopyError] = useState<string | null>(null);
  const detailId = `turn-error-details-${turn.turn_id}`;
  const reason = turnErrorReason(turn, t);
  const relativeTime = formatRelativeActivity(
    turn.finished_at ?? turn.created_at,
    Date.now(),
    t,
  );
  const timeLabel = relativeTime || turnErrorTime(turn, t);
  const rawMessage = turn.error_message?.trim()
    ? turn.error_message
    : t("(None)");

  const copyText = async (value: string) => {
    try {
      await navigator.clipboard.writeText(value);
      setCopyError(null);
    } catch {
      setCopyError(t("Could not copy to clipboard."));
    }
  };

  return (
    <div
      data-testid="turn-error-card"
      data-turn-id={turn.turn_id}
      className="rounded-md border border-danger/60 bg-danger-surface px-2.5 py-2 text-xs text-danger"
    >
      <div className="flex flex-wrap items-center gap-2">
        <Badge tone="danger">{t("ERROR")}</Badge>
        <span
          data-testid="turn-error-reason"
          className="min-w-0 flex-1 break-words font-medium"
        >
          {reason}
        </span>
      </div>
      <p
        data-testid="turn-error-meta"
        className="mt-1 text-[11px] text-danger/80"
      >
        {t("Turn {ordinal} · {time}", {
          ordinal: turn.ordinal,
          time: timeLabel,
        })}
      </p>
      <div className="mt-2 flex flex-wrap items-center gap-2">
        <Button
          size="sm"
          variant="ghost"
          aria-expanded={expanded}
          aria-controls={detailId}
          onClick={() => setExpanded((current) => !current)}
        >
          {t(expanded ? "Hide details" : "Show details")}
        </Button>
        <Button
          size="sm"
          variant="ghost"
          onClick={() => void copyText(turnErrorReason(turn, t))}
        >
          {t("Copy reason")}
        </Button>
        {expanded ? (
          <Button
            size="sm"
            variant="ghost"
            onClick={() => void copyText(turnErrorReport(turn, threadTitle, t))}
          >
            {t("Copy all")}
          </Button>
        ) : null}
        {onRetry ? (
          <Button size="sm" variant="outline" onClick={() => onRetry(turn)}>
            {t("Retry")}
          </Button>
        ) : null}
      </div>
      {copyError ? (
        <p role="alert" className="mt-1 text-danger">
          {copyError}
        </p>
      ) : null}
      {expanded ? (
        <div
          id={detailId}
          data-testid="turn-error-details"
          className="mt-2 flex flex-col gap-2 border-t border-danger/30 pt-2"
        >
          <dl className="grid grid-cols-[auto_1fr] gap-x-2 gap-y-1 text-[11px]">
            <dt className="text-danger/80">{t("Error code")}</dt>
            <dd className="min-w-0 break-words font-mono">
              {turn.error_code?.trim() || t("(None)")}
            </dd>
            <dt className="text-danger/80">{t("Time")}</dt>
            <dd className="min-w-0 break-words font-mono">
              {turnErrorTime(turn, t)}
            </dd>
            <dt className="text-danger/80">{t("Turn")}</dt>
            <dd className="min-w-0 break-words">
              {t("Turn {ordinal}", { ordinal: turn.ordinal })}
            </dd>
            <dt className="text-danger/80">{t("Provider")}</dt>
            <dd className="min-w-0 break-words font-mono">{turn.provider}</dd>
            <dt className="text-danger/80">{t("Model")}</dt>
            <dd className="min-w-0 break-words font-mono">{turn.model}</dd>
          </dl>
          <pre className="max-h-48 overflow-auto whitespace-pre-wrap break-words rounded bg-surface-muted p-2 font-mono text-[11px] text-foreground">
            {rawMessage}
          </pre>
          <p className="text-[11px] text-muted-foreground">
            {t("Details come from the failure record persisted by the host.")}
          </p>
        </div>
      ) : null}
    </div>
  );
}
