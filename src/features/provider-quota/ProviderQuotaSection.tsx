import type {
  ProviderQuotaSnapshot,
  ProviderQuotaWindow,
} from "@braid/protocol-ts";
import {
  ChartColumn,
  LoaderCircle,
  RefreshCw,
  TriangleAlert,
} from "lucide-react";
import { type ReactNode, useEffect, useState } from "react";
import { AgentLogo } from "@/components/agentic/agent-logo";
import { Badge, type BadgeTone } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Dialog } from "@/components/ui/dialog";
import { useT } from "@/lib/i18n";
import { cn } from "@/lib/utils";
import {
  formatNextRefreshClock,
  formatQuotaPlan,
  formatRemainingPercent,
  formatUsedWithReset,
  nextAutoRefreshAt,
  quotaDetailsStatus,
  quotaFieldNotes,
  quotaLastAttemptAge,
  quotaRemainingPercent,
  quotaResetText,
  quotaStaleNote,
  quotaStatusBadgeLabel,
  quotaStatusCopy,
  quotaTone,
  quotaUpdatedAge,
  quotaWindowLabel,
  snapshotHasWindows,
} from "./quotaFormat";
import type { ProviderQuotaHttp } from "./types";
import {
  type ProviderQuotasController,
  useProviderQuotas,
} from "./useProviderQuotas";

export type ProviderQuotaSectionProps = {
  hostId: string;
  http: ProviderQuotaHttp;
  localOnly?: boolean;
};

function statusTone(snapshot: ProviderQuotaSnapshot): BadgeTone {
  switch (snapshot.status) {
    case "ready":
      return snapshot.stale ? "warning" : "success";
    case "api_key_only":
    case "auth_required":
      return "warning";
    case "error":
      return "danger";
    default:
      return "neutral";
  }
}

function QuotaWindowRow({
  window,
  nowMs,
}: {
  window: ProviderQuotaWindow;
  nowMs: number;
}) {
  const t = useT();
  const remaining = quotaRemainingPercent(window);
  const tone = quotaTone(window.remaining_percent);
  const label = quotaWindowLabel(window, t);
  return (
    <li data-quota-tone={tone} className="flex min-w-0 flex-col gap-1">
      <div className="flex items-baseline justify-between gap-2 text-[11px]">
        <span className="min-w-0 truncate">{label}</span>
        <span
          className={cn(
            "shrink-0 font-medium tabular-nums",
            tone === "danger"
              ? "text-danger"
              : tone === "warning"
                ? "text-warning"
                : undefined,
          )}
        >
          {formatRemainingPercent(window, t)}
        </span>
      </div>
      <div
        role="progressbar"
        aria-label={t("Remaining quota for {window}", { window: label })}
        aria-valuemin={0}
        aria-valuemax={100}
        aria-valuenow={remaining}
        className="h-[5px] overflow-hidden rounded-full bg-border"
      >
        <span
          className={cn(
            "block h-full rounded-full",
            tone === "danger"
              ? "bg-danger"
              : tone === "warning"
                ? "bg-warning"
                : "bg-success",
          )}
          style={{ width: `${remaining}%` }}
        />
      </div>
      <div className="text-[10px] tabular-nums text-muted-foreground">
        {formatUsedWithReset(window, nowMs, t)}
      </div>
    </li>
  );
}

function QuotaReasonPanel({
  snapshot,
  className,
}: {
  snapshot: ProviderQuotaSnapshot;
  className?: string;
}) {
  const t = useT();
  const copy = quotaStatusCopy(snapshot, t);
  return (
    <div
      className={cn(
        "flex flex-col gap-1 rounded-md border border-border bg-surface-muted px-2.5 py-2",
        className,
      )}
    >
      <div
        className={cn(
          "text-[11.5px] font-medium",
          snapshot.status === "error" && "text-danger",
        )}
      >
        {copy.title}
      </div>
      {copy.detail ? (
        <p className="text-[10.5px] leading-relaxed text-muted-foreground">
          {copy.detail}
        </p>
      ) : null}
      {copy.hint ? (
        <p className="text-[10.5px] leading-relaxed text-muted-foreground">
          {copy.hint}
        </p>
      ) : null}
    </div>
  );
}

function QuotaDetailsDialog({
  snapshot,
  quota,
  open,
  onOpenChange,
  nowMs,
}: {
  snapshot: ProviderQuotaSnapshot;
  quota: ProviderQuotasController;
  open: boolean;
  onOpenChange: (open: boolean) => void;
  nowMs: number;
}) {
  const t = useT();
  const [copyState, setCopyState] = useState<"idle" | "copied" | "failed">(
    "idle",
  );
  useEffect(() => {
    if (!open) {
      setCopyState("idle");
    }
  }, [open]);
  const updated = quotaUpdatedAge(snapshot.updated_at, nowMs, t);
  const lastAttempt = quotaLastAttemptAge(snapshot.last_attempt_at, nowMs, t);
  const rows: Array<{ label: string; value: ReactNode }> = [
    { label: t("Source command / RPC"), value: snapshot.source },
  ];
  if (typeof snapshot.duration_ms === "number") {
    rows.push({
      label: t("Duration"),
      value: t("{ms} ms", { ms: Math.round(snapshot.duration_ms) }),
    });
  }
  if (typeof snapshot.exit_code === "number") {
    rows.push({ label: t("Exit code"), value: String(snapshot.exit_code) });
  }
  if (snapshot.plan?.trim()) {
    rows.push({ label: t("Plan"), value: formatQuotaPlan(snapshot.plan) });
  }
  if (snapshot.message) {
    rows.push({ label: t("Message"), value: snapshot.message });
  }
  if (snapshot.hint) {
    rows.push({ label: t("Hint"), value: snapshot.hint });
  }
  if (updated) {
    rows.push({ label: t("Updated"), value: updated });
  }
  if (lastAttempt) {
    rows.push({ label: t("Last attempt"), value: lastAttempt });
  }
  if (snapshot.consecutive_failures > 0) {
    rows.push({
      label: t("Consecutive failures"),
      value: String(snapshot.consecutive_failures),
    });
  }
  const notes = quotaFieldNotes(snapshot, t);
  const rawOutput = snapshot.raw_output?.trim() ? snapshot.raw_output : null;
  const statusLine = quotaDetailsStatus(snapshot, t);
  const planSuffix = snapshot.plan?.trim()
    ? t(" · Plan {plan}", { plan: formatQuotaPlan(snapshot.plan) })
    : "";
  const title = t("{name} · Quota read details", {
    name: snapshot.display_name,
  });
  const description = `${statusLine}${planSuffix}`;

  const copyRaw = async () => {
    if (!rawOutput) {
      return;
    }
    try {
      if (typeof navigator === "undefined" || !navigator.clipboard?.writeText) {
        throw new Error("clipboard unavailable");
      }
      await navigator.clipboard.writeText(rawOutput);
      setCopyState("copied");
    } catch {
      setCopyState("failed");
    }
  };

  const closeAndRetry = () => {
    onOpenChange(false);
    void quota.refresh(snapshot.provider_id);
  };

  return (
    <Dialog
      open={open}
      onOpenChange={onOpenChange}
      title={title}
      description={description}
      className="flex max-h-[calc(100vh-2rem)] w-[min(560px,calc(100vw-2rem))] flex-col"
      bodyClassName="min-h-0 flex-1 overflow-y-auto pr-1"
    >
      <div className="flex flex-col gap-3 text-[11px]">
        <dl className="grid grid-cols-[auto_1fr] gap-x-3 gap-y-1">
          {rows.map((row) => (
            <div key={row.label} className="contents">
              <dt className="text-muted-foreground">{row.label}</dt>
              <dd className="min-w-0 break-words [overflow-wrap:anywhere]">
                {row.value}
              </dd>
            </div>
          ))}
        </dl>
        {notes.length > 0 ? (
          <div className="flex flex-col gap-1 rounded-md border border-border bg-surface-muted px-2.5 py-2">
            <h4 className="text-[11px] font-medium">{t("Field notes")}</h4>
            <ul className="flex list-disc flex-col gap-1 pl-4 text-[10.5px] leading-relaxed text-muted-foreground">
              {notes.map((note) => (
                <li key={note}>{note}</li>
              ))}
            </ul>
          </div>
        ) : null}
        <div className="flex min-w-0 flex-col gap-1">
          <div className="flex flex-wrap items-center gap-1.5">
            <span className="text-[10.5px] text-muted-foreground">
              {t("Raw output (redacted, read-only)")}
            </span>
            <Badge tone="neutral" className="text-[10px]">
              {t("Read-only · no credentials")}
            </Badge>
          </div>
          {rawOutput ? (
            <pre
              data-quota-raw-output=""
              className="max-h-48 overflow-auto rounded bg-background p-1.5 font-mono text-[10px] break-words whitespace-pre-wrap"
            >
              {rawOutput}
            </pre>
          ) : (
            <p className="text-[10.5px] text-muted-foreground">
              {t("No raw output")}
            </p>
          )}
        </div>
        <p className="text-[10px] leading-relaxed text-muted-foreground">
          {t(
            "Local host only; actual fields and commands depend on the local CLI version.",
          )}
        </p>
        <div className="flex flex-wrap items-center gap-2 border-t border-border pt-2">
          <Button
            size="sm"
            variant="secondary"
            className="h-7 px-2 text-[10.5px]"
            disabled={!rawOutput}
            onClick={() => void copyRaw()}
          >
            {t("Copy raw output")}
          </Button>
          {copyState === "copied" ? (
            <span role="status" className="text-[10px] text-muted-foreground">
              {t("Copied raw output")}
            </span>
          ) : null}
          {copyState === "failed" ? (
            <span role="status" className="text-[10px] text-danger">
              {t("Could not copy to clipboard.")}
            </span>
          ) : null}
          <div className="ml-auto flex items-center gap-2">
            {snapshot.status === "error" ? (
              <Button
                size="sm"
                variant="secondary"
                className="h-7 px-2 text-[10.5px]"
                onClick={closeAndRetry}
              >
                {t("Close and retry")}
              </Button>
            ) : null}
            <Button
              size="sm"
              variant="ghost"
              className="h-7 px-2 text-[10.5px]"
              onClick={() => onOpenChange(false)}
            >
              {t("Close")}
            </Button>
          </div>
        </div>
      </div>
    </Dialog>
  );
}

function QuotaCard({
  snapshot,
  quota,
}: {
  snapshot: ProviderQuotaSnapshot;
  quota: ProviderQuotasController;
}) {
  const t = useT();
  const [detailsOpen, setDetailsOpen] = useState(false);
  const hasWindows = snapshotHasWindows(snapshot);
  const errorStale =
    snapshot.status === "error" && snapshot.stale && hasWindows;
  const showWindows =
    hasWindows &&
    (snapshot.status === "ready" ||
      (snapshot.status === "error" && snapshot.stale));
  const showReason =
    snapshot.status !== "ready" && (!showWindows || errorStale);
  const canRefresh = snapshot.status === "ready" || snapshot.status === "error";
  const refreshDisabled = quota.refreshing;
  const refreshLabel = quota.refreshing
    ? t("Refreshing…")
    : snapshot.status === "error"
      ? t("Retry")
      : t("Refresh");
  const updated = quotaUpdatedAge(snapshot.updated_at, quota.nowMs, t);
  const lastAttempt = quotaLastAttemptAge(
    snapshot.last_attempt_at,
    quota.nowMs,
    t,
  );
  const showGroupName = snapshot.groups.length > 1;
  const detailsLabel =
    snapshot.status === "unsupported" ? t("View note") : t("View details");

  return (
    <article
      aria-label={snapshot.display_name}
      className="flex min-w-0 flex-col gap-2.5 rounded-card border border-border bg-surface px-3 pt-3 pb-3"
    >
      <div className="flex items-start gap-2.5">
        <AgentLogo
          providerId={snapshot.provider_id}
          className="mt-0.5 size-5 shrink-0 text-foreground"
        />
        <div className="flex min-w-0 flex-1 flex-col gap-0.5">
          <div className="flex flex-wrap items-center gap-1.5">
            <h3 className="text-xs font-semibold">{snapshot.display_name}</h3>
            {snapshot.plan ? (
              <Badge tone="neutral" className="text-[10px]">
                {formatQuotaPlan(snapshot.plan)}
              </Badge>
            ) : null}
            <Badge tone={statusTone(snapshot)} className="text-[10px]">
              {quotaStatusBadgeLabel(snapshot, t)}
            </Badge>
          </div>
          <p className="text-[10px] break-words text-muted-foreground">
            {t("Source: {source}", { source: snapshot.source })}
          </p>
        </div>
      </div>

      {showReason ? <QuotaReasonPanel snapshot={snapshot} /> : null}

      {showWindows ? (
        <>
          <div
            className={cn(
              "flex flex-col gap-2.5",
              snapshot.stale && "opacity-60",
            )}
          >
            {snapshot.groups.map((group) =>
              group.windows.length === 0 ? null : (
                <div key={group.id} className="flex flex-col gap-1.5">
                  {showGroupName ? (
                    <h4 className="text-[9.5px] font-semibold tracking-wider text-muted-foreground uppercase">
                      {group.name}
                    </h4>
                  ) : null}
                  <ul aria-label={group.name} className="flex flex-col gap-2.5">
                    {group.windows.map((window) => (
                      <QuotaWindowRow
                        key={window.id}
                        window={window}
                        nowMs={quota.nowMs}
                      />
                    ))}
                  </ul>
                </div>
              ),
            )}
          </div>
          {snapshot.stale ? (
            <p className="text-[10px] text-muted-foreground">
              {quotaStaleNote(snapshot.updated_at, quota.nowMs, t)}
            </p>
          ) : null}
        </>
      ) : null}

      <div className="mt-auto flex flex-wrap items-center gap-2 border-t border-border pt-2 text-[10px] text-muted-foreground">
        {updated ? <span>{updated}</span> : null}
        {lastAttempt ? <span>{lastAttempt}</span> : null}
        <div className="ml-auto flex items-center gap-2">
          <Button
            size="sm"
            variant="ghost"
            className="h-6 px-2 text-[10.5px]"
            aria-haspopup="dialog"
            onClick={() => setDetailsOpen(true)}
          >
            {detailsLabel}
          </Button>
          {canRefresh ? (
            <Button
              size="sm"
              variant="secondary"
              className="h-6 px-2 text-[10.5px]"
              disabled={refreshDisabled}
              onClick={() => void quota.refresh(snapshot.provider_id)}
            >
              {quota.refreshing ? (
                <LoaderCircle
                  aria-hidden="true"
                  className="size-3 animate-spin"
                />
              ) : (
                <RefreshCw aria-hidden="true" className="size-3" />
              )}
              {refreshLabel}
            </Button>
          ) : null}
        </div>
      </div>

      <QuotaDetailsDialog
        snapshot={snapshot}
        quota={quota}
        open={detailsOpen}
        onOpenChange={setDetailsOpen}
        nowMs={quota.nowMs}
      />
    </article>
  );
}

function QuotaSkeleton() {
  const t = useT();
  return (
    <div className="flex flex-col gap-2.5" aria-busy="true">
      <span className="sr-only">{t("Loading plan quotas…")}</span>
      <div className="grid grid-cols-1 gap-2.5 lg:grid-cols-2">
        <div className="h-[132px] animate-pulse rounded-card border border-border bg-surface-muted" />
        <div className="h-[132px] animate-pulse rounded-card border border-border bg-surface-muted" />
      </div>
    </div>
  );
}

/**
 * Usage-page section for official plan quotas read from local agent CLIs. It
 * stays hidden on remote hosts and hosts without the quota HTTP surface.
 */
export function ProviderQuotaSection({
  hostId,
  http,
  localOnly,
}: ProviderQuotaSectionProps) {
  const t = useT();
  const visible =
    localOnly === true && typeof http.getProviderQuotas === "function";
  const quota = useProviderQuotas({ hostId, http, enabled: visible });
  if (!visible) {
    return null;
  }

  const data = quota.data;
  const snapshots = data?.snapshots ?? [];
  const nextAtMs = data ? nextAutoRefreshAt(data) : null;
  const autoMinutes = Math.max(
    1,
    Math.round((data?.auto_refresh_secs ?? 300) / 60),
  );
  const cacheSeconds = data?.cache_ttl_secs ?? 60;
  const nextText =
    nextAtMs !== null && nextAtMs > quota.nowMs
      ? t(" · next auto refresh at {time}", {
          time: formatNextRefreshClock(nextAtMs),
        })
      : "";
  const subtitle = `${t(
    "Auto refresh every {minutes} min while visible · {cache}s cache · failure backoff 1–2–4–8–10 min",
    { minutes: autoMinutes, cache: cacheSeconds },
  )}${nextText}`;
  const refreshAllDisabled = quota.refreshing;
  const refreshAllLabel = quota.refreshing
    ? t("Refreshing…")
    : t("Refresh all");
  const allUnavailable =
    snapshots.length > 0 &&
    snapshots.every(
      (snapshot) =>
        snapshot.status === "not_installed" ||
        snapshot.status === "unsupported",
    );

  return (
    <section
      aria-label={t("Official plan quotas")}
      className="mt-4 flex flex-col gap-2.5 border-t border-border pt-4"
    >
      <div className="flex flex-wrap items-start gap-2">
        <div className="min-w-0 flex-1">
          <div className="flex flex-wrap items-center gap-2">
            <h2 className="text-[13.5px] font-semibold">
              {t("Official plan quotas")}
            </h2>
            <Badge tone="neutral" className="text-[10px]">
              {t("Local host only")}
            </Badge>
          </div>
          <p className="mt-0.5 text-[10.5px] leading-relaxed text-muted-foreground">
            {subtitle}
          </p>
        </div>
        <div className="flex items-center gap-2">
          {quota.refreshFailed ? (
            <span role="status" className="text-[10.5px] text-danger">
              {t("Refresh failed")}
            </span>
          ) : null}
          <Button
            size="sm"
            variant="secondary"
            disabled={refreshAllDisabled}
            onClick={() => void quota.refresh()}
          >
            {quota.refreshing ? (
              <LoaderCircle
                aria-hidden="true"
                className="size-3.5 animate-spin"
              />
            ) : (
              <RefreshCw aria-hidden="true" className="size-3.5" />
            )}
            {refreshAllLabel}
          </Button>
        </div>
      </div>

      {quota.isError && !data ? (
        <div
          role="alert"
          className="flex flex-col items-center justify-center gap-2 rounded-card border border-border bg-surface-muted px-6 py-8 text-center"
        >
          <div className="grid size-9 place-items-center rounded-card border border-border bg-surface text-muted-foreground">
            <TriangleAlert aria-hidden="true" className="size-4" />
          </div>
          <h3 className="text-[12.5px] font-semibold">
            {t("Plan quotas are unavailable on this host.")}
          </h3>
          <p className="max-w-[360px] text-[11px] leading-relaxed text-muted-foreground">
            {t("The host did not answer the official plan quota read.")}
          </p>
          <Button
            size="sm"
            variant="secondary"
            onClick={() => void quota.refetch()}
          >
            {t("Try again")}
          </Button>
        </div>
      ) : quota.isLoading && !data ? (
        <QuotaSkeleton />
      ) : !data || snapshots.length === 0 || allUnavailable ? (
        <div className="flex flex-col items-center justify-center gap-2 rounded-card border border-border bg-surface-muted px-6 py-10 text-center">
          <div className="grid size-9 place-items-center rounded-card border border-border bg-surface text-muted-foreground">
            <ChartColumn aria-hidden="true" className="size-4" />
          </div>
          <h3 className="text-[12.5px] font-semibold">
            {t("No local agent CLI quota sources were found.")}
          </h3>
          <p className="max-w-[360px] text-[11px] leading-relaxed text-muted-foreground">
            {t("Check the local agent CLIs on this host, then refresh.")}
          </p>
        </div>
      ) : (
        <div className="grid grid-cols-1 gap-2.5 lg:grid-cols-2">
          {snapshots.map((snapshot) => (
            <QuotaCard
              key={snapshot.provider_id}
              snapshot={snapshot}
              quota={quota}
            />
          ))}
        </div>
      )}
    </section>
  );
}
