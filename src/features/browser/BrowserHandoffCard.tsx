import type { BrowserHandoff } from "@braid/protocol-ts";
import { Check, Hand, MonitorUp, X } from "lucide-react";
import { useEffect, useState } from "react";
import { Button } from "@/components/ui/button";

export type BrowserHandoffCardProps = {
  handoff?: BrowserHandoff | null;
  legacyWaiting?: boolean;
  handoffBusy?: boolean;
  handoffError?: string | null;
  nativeWindowSupported?: boolean;
  onOpenNativeWindow?: () => void;
  onReturnControl?: () => void;
  onCancelHandoff?: () => void;
  onExtendHandoff?: () => void;
};

/**
 * Shared waiting/handoff card for the streamed canvas and the desktop native
 * surface. Renders whenever a handoff is active or an older host still uses
 * `sessionStatus = waiting_human`.
 */
export function BrowserHandoffCard({
  handoff = null,
  legacyWaiting = false,
  handoffBusy = false,
  handoffError = null,
  nativeWindowSupported = true,
  onOpenNativeWindow,
  onReturnControl,
  onCancelHandoff,
  onExtendHandoff,
}: BrowserHandoffCardProps) {
  const handoffActive =
    handoff?.status === "waiting" || handoff?.status === "human_processing";
  const visible = handoff ? handoffActive : legacyWaiting;
  const [dismissed, setDismissed] = useState(false);

  useEffect(() => {
    setDismissed(false);
  }, [handoff?.handoff_id, handoff?.status, legacyWaiting, Boolean(handoff)]);

  if (!visible || dismissed) {
    return null;
  }

  return (
    <section
      aria-label="等待人工协作"
      data-testid="browser-handoff-card"
      data-handoff-status={handoff?.status ?? ""}
      className="absolute inset-x-3 top-3 z-20 mx-auto flex max-w-md flex-col gap-2 rounded-card border border-warning/60 bg-surface-raised/95 p-3 text-xs shadow-2xl backdrop-blur"
    >
      <div className="flex items-start gap-2">
        <span className="mt-0.5 flex size-6 shrink-0 items-center justify-center rounded-full bg-warning-surface text-warning">
          <Hand aria-hidden="true" className="size-3.5" />
        </span>
        <div className="min-w-0 flex-1">
          <p className="text-sm font-semibold text-foreground">
            {handoffActive && handoff
              ? handoff.status === "human_processing"
                ? "你正在处理，完成后交还 Agent"
                : "等待你处理"
              : "需要人工完成验证或登录"}
          </p>
          <p className="mt-0.5 text-muted-foreground">
            {(handoffActive ? handoff?.reason?.trim() : "") ||
              "登录、2FA / Passkey、支付确认或验证码请在原生窗口完成，Braid 不会向 Agent 暴露凭据。"}
          </p>
          {handoffActive && handoff?.next_step?.trim() ? (
            <p className="mt-0.5 text-muted-foreground">
              完成后 Agent 将继续：{handoff.next_step.trim()}
            </p>
          ) : null}
          {handoffError ? (
            <p role="alert" className="mt-1 text-danger">
              {handoffError}
            </p>
          ) : null}
        </div>
        <button
          type="button"
          aria-label="关闭协作提示"
          className="inline-flex size-5 shrink-0 items-center justify-center rounded-full text-muted-foreground hover:bg-surface-muted hover:text-foreground"
          onClick={() => setDismissed(true)}
        >
          <X aria-hidden="true" className="size-3" />
        </button>
      </div>
      <div className="flex flex-wrap gap-1.5">
        <Button
          size="sm"
          variant="secondary"
          disabled={!nativeWindowSupported}
          onClick={onOpenNativeWindow}
        >
          <MonitorUp aria-hidden="true" className="size-3.5" />
          在原生窗口完成
        </Button>
        <Button
          size="sm"
          className="bg-success text-accent-foreground hover:bg-success/90"
          disabled={handoffBusy}
          onClick={onReturnControl}
        >
          <Check aria-hidden="true" className="size-3.5" />
          已完成，交还 Agent 继续
        </Button>
        {handoffActive ? (
          <>
            <Button
              size="sm"
              variant="secondary"
              disabled={handoffBusy}
              onClick={onExtendHandoff}
            >
              延长等待
            </Button>
            <Button
              size="sm"
              variant="secondary"
              disabled={handoffBusy}
              onClick={onCancelHandoff}
            >
              取消交接
            </Button>
          </>
        ) : null}
      </div>
    </section>
  );
}
