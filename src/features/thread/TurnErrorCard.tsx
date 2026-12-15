import type { Turn } from "@braid/protocol-ts";
import { useState } from "react";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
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
  const [expanded, setExpanded] = useState(false);
  const [copyError, setCopyError] = useState<string | null>(null);
  const detailId = `turn-error-details-${turn.turn_id}`;
  const reason = turnErrorReason(turn);
  const relativeTime = formatRelativeActivity(
    turn.finished_at ?? turn.created_at,
    Date.now(),
  );
  const timeLabel = relativeTime || turnErrorTime(turn);
  const rawMessage = turn.error_message?.trim() ? turn.error_message : "（无）";

  const copyText = async (value: string) => {
    try {
      await navigator.clipboard.writeText(value);
      setCopyError(null);
    } catch {
      setCopyError("无法复制到剪贴板。");
    }
  };

  return (
    <div
      data-testid="turn-error-card"
      data-turn-id={turn.turn_id}
      className="rounded-md border border-danger/60 bg-danger-surface px-2.5 py-2 text-xs text-danger"
    >
      <div className="flex flex-wrap items-center gap-2">
        <Badge tone="danger">ERROR</Badge>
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
        第 {turn.ordinal} 轮 · {timeLabel}
      </p>
      <div className="mt-2 flex flex-wrap items-center gap-2">
        <Button
          size="sm"
          variant="ghost"
          aria-expanded={expanded}
          aria-controls={detailId}
          onClick={() => setExpanded((current) => !current)}
        >
          {expanded ? "收起详情" : "查看详情"}
        </Button>
        <Button
          size="sm"
          variant="ghost"
          onClick={() => void copyText(turnErrorReason(turn))}
        >
          复制原因
        </Button>
        {expanded ? (
          <Button
            size="sm"
            variant="ghost"
            onClick={() => void copyText(turnErrorReport(turn, threadTitle))}
          >
            复制全部
          </Button>
        ) : null}
        {onRetry ? (
          <Button size="sm" variant="outline" onClick={() => onRetry(turn)}>
            重试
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
            <dt className="text-danger/80">错误码</dt>
            <dd className="min-w-0 break-words font-mono">
              {turn.error_code?.trim() || "（无）"}
            </dd>
            <dt className="text-danger/80">时间</dt>
            <dd className="min-w-0 break-words font-mono">
              {turnErrorTime(turn)}
            </dd>
            <dt className="text-danger/80">轮次</dt>
            <dd className="min-w-0 break-words">第 {turn.ordinal} 轮</dd>
            <dt className="text-danger/80">提供方</dt>
            <dd className="min-w-0 break-words font-mono">{turn.provider}</dd>
            <dt className="text-danger/80">模型</dt>
            <dd className="min-w-0 break-words font-mono">{turn.model}</dd>
          </dl>
          <pre className="max-h-48 overflow-auto whitespace-pre-wrap break-words rounded bg-surface-muted p-2 font-mono text-[11px] text-foreground">
            {rawMessage}
          </pre>
          <p className="text-[11px] text-muted-foreground">
            详情来自宿主持久化的失败记录
          </p>
        </div>
      ) : null}
    </div>
  );
}
