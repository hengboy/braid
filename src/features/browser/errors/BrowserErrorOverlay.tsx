import type { BrowserNavigationError } from "@braid/protocol-ts";
import {
  AlertTriangle,
  Clock,
  ExternalLink,
  Globe,
  Pause,
  Play,
  RefreshCw,
  ServerOff,
  ShieldAlert,
  ShieldBan,
  WifiOff,
  X,
} from "lucide-react";
import { type ComponentType, useEffect, useRef, useState } from "react";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardHeader, CardTitle } from "@/components/ui/card";
import { type Translate, useT } from "@/lib/i18n";
import { isHttpUrl } from "@/lib/url";

const DEFAULT_AUTO_RETRY_INTERVAL_MS = 5000;

export type BrowserErrorOverlayProps = {
  error: BrowserNavigationError;
  proceedBusy?: boolean;
  proceedError?: string | null;
  autoRetryIntervalMs?: number;
  onRetry: () => void;
  onProceedUnsafe?: (challengeId: string) => void | Promise<void>;
  onOpenExternal?: () => void;
  onDismiss?: () => void;
};

type ErrorPresentation = {
  title: string;
  description: string;
  tone: "warning" | "danger";
  Icon: ComponentType<{ className?: string; "aria-hidden"?: boolean }>;
};

function describeNavigationError(
  error: BrowserNavigationError,
  t: Translate,
): ErrorPresentation {
  switch (error.kind) {
    case "connection_refused":
      return {
        title: t("Nothing is running at this address yet"),
        description: t(
          "No service is listening on this address yet. Start your dev server and this page will retry automatically.",
        ),
        tone: "warning",
        Icon: ServerOff,
      };
    case "cert_invalid":
      if (error.can_proceed_unsafe && error.challenge_id) {
        return {
          title: t("Local HTTPS certificate is not trusted"),
          description: t(
            "This local development server uses a self-signed certificate. Only proceed if you trust the server running on this machine.",
          ),
          tone: "danger",
          Icon: ShieldAlert,
        };
      }
      return {
        title: t("HTTPS certificate is not trusted"),
        description: t(
          "This site's certificate is not trusted. Braid blocks bypassing certificate errors on public origins to protect your session.",
        ),
        tone: "danger",
        Icon: ShieldAlert,
      };
    case "dns_failed":
      return {
        title: t("This site can't be reached"),
        description: t(
          "The server address could not be found. Check the domain spelling or your DNS settings.",
        ),
        tone: "warning",
        Icon: Globe,
      };
    case "timed_out":
      return {
        title: t("The connection timed out"),
        description: t(
          "The server took too long to respond. Try reloading or checking whether the server is busy.",
        ),
        tone: "warning",
        Icon: Clock,
      };
    case "offline":
      return {
        title: t("You appear to be offline"),
        description: t(
          "Check your network connection and try loading this page again.",
        ),
        tone: "warning",
        Icon: WifiOff,
      };
    case "connection_reset":
      return {
        title: t("The connection was reset"),
        description: t(
          "The server closed the connection unexpectedly while loading this page.",
        ),
        tone: "warning",
        Icon: AlertTriangle,
      };
    case "blocked":
      return {
        title: t("Navigation blocked by browser policy"),
        description: t(
          "This origin is blocked by the current project's isolated browser space policy.",
        ),
        tone: "danger",
        Icon: ShieldBan,
      };
    default:
      return {
        title: t("This page failed to load"),
        description: t(
          "An unexpected error prevented the browser from loading this address.",
        ),
        tone: "danger",
        Icon: AlertTriangle,
      };
  }
}

/**
 * Classified navigation error overlay displayed over the browser canvas with
 * optional local self-signed certificate bypass and lightweight auto-retry.
 */
export function BrowserErrorOverlay({
  error,
  proceedBusy = false,
  proceedError = null,
  autoRetryIntervalMs = DEFAULT_AUTO_RETRY_INTERVAL_MS,
  onRetry,
  onProceedUnsafe,
  onOpenExternal,
  onDismiss,
}: BrowserErrorOverlayProps) {
  const t = useT();
  const intervalSeconds = Math.max(1, Math.ceil(autoRetryIntervalMs / 1000));
  const [autoRetryEnabled, setAutoRetryEnabled] = useState(
    error.auto_retry_eligible,
  );
  const [secondsLeft, setSecondsLeft] = useState(intervalSeconds);
  const onRetryRef = useRef(onRetry);
  onRetryRef.current = onRetry;

  useEffect(() => {
    setAutoRetryEnabled(error.auto_retry_eligible);
    setSecondsLeft(intervalSeconds);
  }, [
    error.auto_retry_eligible,
    error.kind,
    error.occurred_at,
    error.url,
    intervalSeconds,
  ]);

  useEffect(() => {
    if (!error.auto_retry_eligible || !autoRetryEnabled || proceedBusy) {
      return;
    }
    if (secondsLeft <= 0) {
      setSecondsLeft(intervalSeconds);
      onRetryRef.current();
      return;
    }
    const timer = window.setTimeout(() => {
      setSecondsLeft((current) => Math.max(0, current - 1));
    }, 1000);
    return () => {
      window.clearTimeout(timer);
    };
  }, [
    autoRetryEnabled,
    error.auto_retry_eligible,
    intervalSeconds,
    proceedBusy,
    secondsLeft,
  ]);

  const presentation = describeNavigationError(error, t);
  const Icon = presentation.Icon;
  const challengeId =
    error.kind === "cert_invalid" &&
    error.can_proceed_unsafe &&
    typeof error.challenge_id === "string" &&
    error.challenge_id.length > 0
      ? error.challenge_id
      : null;
  const canOpenExternal = Boolean(onOpenExternal && isHttpUrl(error.url));

  return (
    <div
      data-testid="browser-error-overlay"
      data-error-kind={error.kind}
      className="absolute inset-0 z-20 flex items-center justify-center overflow-auto bg-surface/92 p-4 backdrop-blur-sm"
    >
      <Card
        className={
          presentation.tone === "danger"
            ? "w-full max-w-lg border-danger/40 shadow-2xl"
            : "w-full max-w-lg border-warning/40 shadow-2xl"
        }
      >
        <CardHeader>
          <div className="flex items-start justify-between gap-2">
            <div className="flex items-start gap-2.5">
              <span
                className={
                  presentation.tone === "danger"
                    ? "flex size-8 shrink-0 items-center justify-center rounded-lg bg-danger-surface text-danger"
                    : "flex size-8 shrink-0 items-center justify-center rounded-lg bg-warning-surface text-warning"
                }
              >
                <Icon aria-hidden={true} className="size-4" />
              </span>
              <div className="min-w-0">
                <CardTitle className="text-sm">{presentation.title}</CardTitle>
                <p className="mt-1 font-mono text-[11px] break-all text-muted-foreground">
                  {error.url}
                </p>
              </div>
            </div>
            {onDismiss ? (
              <button
                type="button"
                aria-label={t("Dismiss error")}
                title={t("Dismiss error")}
                onClick={onDismiss}
                className="inline-flex size-6 shrink-0 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-surface-muted hover:text-foreground"
              >
                <X aria-hidden="true" className="size-3.5" />
              </button>
            ) : null}
          </div>
        </CardHeader>
        <CardContent className="flex flex-col gap-3 text-xs">
          <p className="leading-relaxed text-muted-foreground">
            {presentation.description}
          </p>

          <div className="flex flex-wrap items-center gap-2 rounded-md border border-border bg-surface px-2.5 py-1.5">
            <code
              data-testid="browser-error-code"
              className="font-mono text-[11px] font-medium text-foreground"
            >
              {error.error_code}
            </code>
            {error.message && error.message !== error.error_code ? (
              <span className="min-w-0 break-words text-[11px] text-muted-foreground">
                {error.message}
              </span>
            ) : null}
          </div>

          {error.auto_retry_eligible ? (
            <div
              data-testid="browser-error-auto-retry"
              className="flex flex-wrap items-center justify-between gap-2 rounded-md border border-border bg-surface/70 px-2.5 py-1.5 text-[11px] text-muted-foreground"
            >
              <span>
                {autoRetryEnabled
                  ? t("Retrying automatically in {seconds}s…", {
                      seconds: secondsLeft,
                    })
                  : t("Auto-retry paused")}
              </span>
              <button
                type="button"
                onClick={() => {
                  setAutoRetryEnabled((enabled) => {
                    const next = !enabled;
                    if (next) {
                      setSecondsLeft(intervalSeconds);
                    }
                    return next;
                  });
                }}
                className="inline-flex items-center gap-1 rounded px-1.5 py-0.5 font-medium text-foreground transition-colors hover:bg-surface-muted"
              >
                {autoRetryEnabled ? (
                  <>
                    <Pause aria-hidden="true" className="size-3" />
                    <span>{t("Pause auto-retry")}</span>
                  </>
                ) : (
                  <>
                    <Play aria-hidden="true" className="size-3" />
                    <span>{t("Resume auto-retry")}</span>
                  </>
                )}
              </button>
            </div>
          ) : null}

          {proceedError ? (
            <p role="alert" className="break-words text-danger">
              {proceedError}
            </p>
          ) : null}

          <div className="flex flex-wrap items-center gap-2 pt-1">
            <Button
              type="button"
              size="sm"
              variant="secondary"
              disabled={proceedBusy}
              onClick={() => {
                setSecondsLeft(intervalSeconds);
                onRetry();
              }}
            >
              <RefreshCw aria-hidden="true" className="size-3.5" />
              <span>{t("Retry")}</span>
            </Button>

            {challengeId && onProceedUnsafe ? (
              <Button
                type="button"
                size="sm"
                variant="danger"
                data-testid="browser-error-proceed-unsafe"
                disabled={proceedBusy}
                onClick={() => void onProceedUnsafe(challengeId)}
              >
                <ShieldAlert aria-hidden="true" className="size-3.5" />
                <span>
                  {proceedBusy
                    ? t("Trusting certificate…")
                    : t("Proceed Anyway (Unsafe)")}
                </span>
              </Button>
            ) : null}

            {canOpenExternal ? (
              <Button
                type="button"
                size="sm"
                variant="secondary"
                disabled={proceedBusy}
                onClick={onOpenExternal}
              >
                <ExternalLink aria-hidden="true" className="size-3.5" />
                <span>{t("Open in system browser")}</span>
              </Button>
            ) : null}

            {onDismiss ? (
              <Button
                type="button"
                size="sm"
                variant="ghost"
                disabled={proceedBusy}
                onClick={onDismiss}
              >
                {t("Dismiss")}
              </Button>
            ) : null}
          </div>
        </CardContent>
      </Card>
    </div>
  );
}
