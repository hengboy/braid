import { Check, Pause } from "lucide-react";
import { Button } from "@/components/ui/button";
import { useT } from "@/lib/i18n";
import type { BrowserControlMode } from "../BrowserToolbar";

export type BrowserActivityBannerProps = {
  controlMode: BrowserControlMode;
  controlBusy?: boolean;
  onTakeControl: () => void;
  onReturnControl: () => void;
};

/**
 * Contextual activity banner mounted directly below the browser toolbar.
 *
 * Completely hidden during ordinary human browsing (`human` / `idle`); surfaces
 * automatically when the agent drives the page or requests human collaboration.
 */
export function BrowserActivityBanner({
  controlMode,
  controlBusy = false,
  onTakeControl,
  onReturnControl,
}: BrowserActivityBannerProps) {
  const t = useT();

  if (controlMode === "human" || controlMode === "idle") {
    return null;
  }

  if (controlMode === "waiting_human") {
    return (
      <div
        role="status"
        aria-live="polite"
        data-testid="browser-waiting-banner"
        className="flex shrink-0 items-center justify-between gap-2 border-b border-warning/40 bg-warning-surface/90 px-3 py-1.5 text-xs text-warning"
      >
        <div className="flex min-w-0 items-center gap-2">
          <span className="relative flex size-2 shrink-0">
            <span
              aria-hidden="true"
              className="absolute inline-flex h-full w-full animate-ping rounded-full bg-warning opacity-75"
            />
            <span
              aria-hidden="true"
              className="relative inline-flex size-2 rounded-full bg-warning"
            />
          </span>
          <span className="truncate font-medium">
            {t("Agent is waiting for you to sign in or confirm")}
          </span>
        </div>
        <Button
          size="sm"
          disabled={controlBusy}
          className="h-6 shrink-0 border-none bg-success px-2.5 text-[11px] font-medium text-accent-foreground hover:bg-success/90"
          onClick={onReturnControl}
        >
          <Check aria-hidden="true" className="size-3" />
          <span>{t("Done, resume Agent")}</span>
        </Button>
      </div>
    );
  }

  return (
    <div
      role="status"
      aria-live="polite"
      data-testid="browser-agent-banner"
      className="flex shrink-0 items-center justify-between gap-2 border-b border-accent/30 bg-accent/10 px-3 py-1.5 text-xs text-accent"
    >
      <div className="flex min-w-0 items-center gap-2">
        <span className="relative flex size-2 shrink-0">
          <span
            aria-hidden="true"
            className="absolute inline-flex h-full w-full animate-ping rounded-full bg-accent opacity-75"
          />
          <span
            aria-hidden="true"
            className="relative inline-flex size-2 rounded-full bg-accent"
          />
        </span>
        <span className="truncate font-medium">
          {t(
            "Agent is driving this page · click or scroll anywhere to take over",
          )}
        </span>
      </div>
      <Button
        size="sm"
        variant="secondary"
        aria-label={t("Pause agent")}
        title={t("Pause agent")}
        disabled={controlBusy}
        className="h-6 shrink-0 px-2 text-[11px]"
        onClick={onTakeControl}
      >
        <Pause aria-hidden="true" className="size-3" />
        <span>{t("Pause")}</span>
      </Button>
    </div>
  );
}
