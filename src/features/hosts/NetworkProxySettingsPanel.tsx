import type {
  NetworkProxyStatus,
  UpdateNetworkProxyRequest,
} from "@braid/protocol-ts";
import {
  AlertCircle,
  CheckCircle2,
  Globe,
  Loader2,
  RefreshCw,
  ShieldCheck,
} from "lucide-react";
import { useEffect, useState } from "react";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { failureOr } from "@/lib/errors";
import { type Translate, useT } from "@/lib/i18n";
import { cn } from "@/lib/utils";

export type NetworkProxySettingsPanelProps = {
  loadStatus?: () => Promise<NetworkProxyStatus>;
  updateStatus?: (
    body: UpdateNetworkProxyRequest,
  ) => Promise<NetworkProxyStatus>;
};

type Mode = "auto" | "manual";
type Feedback = { tone: "success" | "danger"; message: string };

function sourceLabel(source: string, t: Translate): string {
  switch (source) {
    case "manual":
      return t("Manual proxy");
    case "system":
      return t("System proxy");
    case "environment":
      return t("Environment variable");
    default:
      return t("No proxy");
  }
}

function modeOf(status: NetworkProxyStatus | null): Mode {
  return status?.mode === "manual" ? "manual" : "auto";
}

export function NetworkProxySettingsPanel({
  loadStatus,
  updateStatus,
}: NetworkProxySettingsPanelProps) {
  const t = useT();
  const [status, setStatus] = useState<NetworkProxyStatus | null>(null);
  const [loading, setLoading] = useState(true);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [mode, setMode] = useState<Mode>("auto");
  const [manualUrl, setManualUrl] = useState("");
  const [busy, setBusy] = useState<"refresh" | "save" | null>(null);
  const [feedback, setFeedback] = useState<Feedback | null>(null);

  useEffect(() => {
    let cancelled = false;
    setLoading(true);
    setLoadError(null);
    if (!loadStatus) {
      setStatus(null);
      setLoading(false);
      return;
    }
    void loadStatus()
      .then((next) => {
        if (cancelled) {
          return;
        }
        setStatus(next);
        setMode(modeOf(next));
        setManualUrl(next.manual_url ?? "");
        setLoadError(null);
        setLoading(false);
      })
      .catch((caught: unknown) => {
        if (cancelled) {
          return;
        }
        setLoadError(
          failureOr(caught, t("Could not read network proxy settings.")),
        );
        setStatus(null);
        setLoading(false);
      });
    return () => {
      cancelled = true;
    };
  }, [loadStatus, t]);

  const refresh = async () => {
    if (!loadStatus || busy) {
      return;
    }
    setBusy("refresh");
    setFeedback(null);
    try {
      const next = await loadStatus();
      setStatus(next);
      setMode(modeOf(next));
      setManualUrl(next.manual_url ?? "");
      setLoadError(null);
    } catch (caught) {
      setFeedback({
        tone: "danger",
        message: failureOr(caught, t("Could not read network proxy settings.")),
      });
    } finally {
      setBusy(null);
    }
  };

  const save = async () => {
    if (!updateStatus || busy) {
      return;
    }
    setBusy("save");
    setFeedback(null);
    try {
      const next = await updateStatus({
        mode,
        manual_url: mode === "manual" ? manualUrl.trim() || null : null,
      });
      setStatus(next);
      setMode(modeOf(next));
      setManualUrl(next.manual_url ?? "");
      setFeedback({
        tone: "success",
        message: t("Network proxy settings saved."),
      });
    } catch (caught) {
      setFeedback({
        tone: "danger",
        message: failureOr(caught, t("Could not save network proxy settings.")),
      });
    } finally {
      setBusy(null);
    }
  };

  const selectMode = (next: Mode) => {
    setMode(next);
    setFeedback(null);
    if (next === "manual" && manualUrl.trim() === "" && status?.effective_url) {
      setManualUrl(status.effective_url);
    }
  };

  if (loading) {
    return (
      <div
        aria-busy="true"
        data-testid="network-proxy-settings"
        className="flex flex-col gap-3"
      >
        <span className="sr-only">{t("Loading network proxy settings…")}</span>
        <div className="h-[70px] animate-pulse rounded-card border border-border bg-surface-muted" />
        <div className="h-[150px] animate-pulse rounded-card border border-border bg-surface-muted" />
      </div>
    );
  }

  if (!status && loadError) {
    return (
      <div
        role="alert"
        data-testid="network-proxy-settings"
        className="flex flex-col items-center justify-center gap-2 rounded-card border border-dashed border-border-strong bg-surface/50 px-5 py-10 text-center"
      >
        <div
          aria-hidden="true"
          className="mb-1 grid size-10 place-items-center rounded-xl border border-danger/35 bg-danger-surface text-danger"
        >
          <AlertCircle className="size-5" />
        </div>
        <h3 className="text-xs font-semibold text-foreground">
          {t("Could not read network proxy settings.")}
        </h3>
        <p className="max-w-[380px] text-2xs leading-relaxed text-muted-foreground">
          {loadError}
        </p>
      </div>
    );
  }

  if (!loadStatus || !updateStatus) {
    return (
      <div
        role="status"
        data-testid="network-proxy-settings"
        className="flex flex-col items-center justify-center gap-2 rounded-card border border-dashed border-border-strong bg-surface/50 px-5 py-10 text-center"
      >
        <div
          aria-hidden="true"
          className="mb-1 grid size-10 place-items-center rounded-xl border border-border bg-surface-muted text-muted-foreground"
        >
          <Globe className="size-5" />
        </div>
        <h3 className="text-xs font-semibold text-foreground">
          {t("Network proxy settings unavailable")}
        </h3>
        <p className="max-w-[380px] text-2xs leading-relaxed text-muted-foreground">
          {t("Network proxy settings are unavailable on this host version.")}
        </p>
      </div>
    );
  }

  const effective = status?.error
    ? status.error
    : status?.effective_url
      ? status.effective_url
      : t("Direct connection (no proxy configured)");
  const modeOptions: readonly { value: Mode; label: string; hint: string }[] = [
    {
      value: "auto",
      label: t("Automatic"),
      hint: t("Use the macOS system proxy, then environment variables."),
    },
    {
      value: "manual",
      label: t("Manual"),
      hint: t("Send every external connection through this proxy URL."),
    },
  ];

  return (
    <section
      data-testid="network-proxy-settings"
      className="flex flex-col gap-3"
    >
      <section className="flex flex-col gap-2 rounded-card border border-border bg-surface p-3.5">
        <div className="flex items-center justify-between gap-2">
          <div className="flex items-center gap-2">
            <div
              aria-hidden="true"
              className="grid size-7 shrink-0 place-items-center rounded-lg bg-accent/12 text-accent"
            >
              <ShieldCheck className="size-3.5" />
            </div>
            <div className="min-w-0">
              <div className="text-2xs leading-tight text-muted-foreground">
                {t("Effective proxy")}
              </div>
              <div
                className={cn(
                  "mt-0.5 text-xs font-semibold break-all text-foreground",
                  status?.error && "text-danger",
                )}
              >
                {effective}
              </div>
            </div>
          </div>
          <Button
            type="button"
            variant="ghost"
            size="sm"
            disabled={busy !== null}
            onClick={() => void refresh()}
          >
            {busy === "refresh" ? (
              <Loader2 aria-hidden="true" className="size-3.5 animate-spin" />
            ) : (
              <RefreshCw aria-hidden="true" className="size-3.5" />
            )}
            {t("Refresh")}
          </Button>
        </div>
        <div className="flex flex-wrap items-center gap-1.5 text-2xs text-muted-foreground">
          <span>{t("Source")}:</span>
          <span className="rounded-full bg-surface-muted px-2 py-0.5 font-medium text-foreground">
            {sourceLabel(status?.source ?? "none", t)}
          </span>
          <span className="ml-1">
            {t(
              "Loopback addresses stay direct. All other Braid traffic, the browser, provider CLIs and terminals use this proxy.",
            )}
          </span>
        </div>
      </section>

      <section className="flex flex-col gap-3 rounded-card border border-border bg-surface p-3.5">
        <fieldset className="m-0 flex flex-col gap-2 border-0 p-0">
          <legend className="mb-1 text-xs font-semibold tracking-wide text-foreground uppercase">
            {t("Proxy mode")}
          </legend>
          <div className="grid grid-cols-1 gap-2 sm:grid-cols-2">
            {modeOptions.map((option) => {
              const selected = mode === option.value;
              return (
                <button
                  key={option.value}
                  type="button"
                  aria-pressed={selected}
                  onClick={() => selectMode(option.value)}
                  className={cn(
                    "flex items-start gap-2 rounded-md border p-2 text-left transition-colors",
                    "focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus",
                    selected
                      ? "border-accent bg-surface-raised text-foreground ring-2 ring-accent"
                      : "border-border text-muted-foreground hover:border-border-strong hover:bg-surface-muted hover:text-foreground",
                  )}
                >
                  <span
                    aria-hidden="true"
                    className={cn(
                      "mt-0.5 flex size-4 shrink-0 items-center justify-center rounded-full border",
                      selected
                        ? "border-accent bg-accent text-accent-foreground"
                        : "border-border bg-surface",
                    )}
                  >
                    {selected ? <CheckCircle2 className="size-3" /> : null}
                  </span>
                  <span className="flex min-w-0 flex-col gap-0.5">
                    <span className="text-xs font-medium text-foreground">
                      {option.label}
                    </span>
                    <span className="text-2xs leading-relaxed text-muted-foreground">
                      {option.hint}
                    </span>
                  </span>
                </button>
              );
            })}
          </div>
        </fieldset>

        <div className="flex flex-col gap-1.5">
          <label
            htmlFor="network-proxy-manual-url"
            className="text-xs font-medium text-foreground"
          >
            {t("Proxy URL")}
          </label>
          <Input
            id="network-proxy-manual-url"
            value={manualUrl}
            disabled={mode !== "manual" || busy !== null}
            aria-label={t("Proxy URL")}
            placeholder="http://127.0.0.1:7890 or socks5://user:pass@host:1080"
            onChange={(event) => setManualUrl(event.target.value)}
          />
          <p className="text-2xs leading-relaxed text-muted-foreground">
            {t(
              "Supports http:// (also for HTTPS targets), socks5:// and socks5h://, with optional username and password. Changes apply immediately to new connections.",
            )}
          </p>
        </div>

        {feedback ? (
          <div
            role={feedback.tone === "danger" ? "alert" : "status"}
            className={cn(
              "flex items-start gap-2 rounded-lg border px-2.5 py-2 text-2xs leading-relaxed",
              feedback.tone === "danger"
                ? "border-danger/35 bg-danger-surface text-danger"
                : "border-success/35 bg-success-surface text-success",
            )}
          >
            {feedback.tone === "danger" ? (
              <AlertCircle
                aria-hidden="true"
                className="mt-0.5 size-3.5 shrink-0"
              />
            ) : (
              <CheckCircle2
                aria-hidden="true"
                className="mt-0.5 size-3.5 shrink-0"
              />
            )}
            <div className="min-w-0">{feedback.message}</div>
          </div>
        ) : null}

        <div className="flex items-center justify-end">
          <Button
            type="button"
            disabled={busy !== null}
            onClick={() => void save()}
          >
            {busy === "save" ? (
              <Loader2 aria-hidden="true" className="size-3.5 animate-spin" />
            ) : null}
            {t("Save proxy settings")}
          </Button>
        </div>
      </section>
    </section>
  );
}
