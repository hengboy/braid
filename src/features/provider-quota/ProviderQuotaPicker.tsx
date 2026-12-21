import type { ProviderQuotaSnapshot } from "@braid/protocol-ts";
import { LoaderCircle, RefreshCw } from "lucide-react";
import { Button } from "@/components/ui/button";
import { useT } from "@/lib/i18n";
import { cn } from "@/lib/utils";
import {
  allRefreshableCoolingDown,
  compactQuotaSummary,
  compactStatusCopy,
  quotaUpdatedAge,
  refreshCooldownSeconds,
  timestampToMs,
} from "./quotaFormat";
import type { ProviderQuotasController } from "./useProviderQuotas";

export type PickerQuotaSummaryProps = {
  snapshot?: ProviderQuotaSnapshot | null;
  loading?: boolean;
};

/**
 * One compact line under an agent label in the model picker. It is aria-hidden
 * so the agent option keeps its label as the only accessible name.
 */
export function PickerQuotaSummary({
  snapshot,
  loading = false,
}: PickerQuotaSummaryProps) {
  const t = useT();
  if (loading && !snapshot) {
    return (
      <span
        aria-hidden="true"
        data-picker-quota-summary="loading"
        className="mt-0.5 block h-2.5 w-20 animate-pulse rounded bg-surface-muted"
      />
    );
  }
  if (!snapshot) {
    return null;
  }
  if (snapshot.status === "ready") {
    const summary = compactQuotaSummary(snapshot, t);
    const text = summary
      ? t("Remaining {summary}", { summary: summary.summary })
      : t("Ready");
    return (
      <span
        aria-hidden="true"
        data-picker-quota-summary="ready"
        data-quota-low={summary?.low ? "true" : undefined}
        className={cn(
          "mt-0.5 block truncate text-[10px] leading-tight tabular-nums",
          summary?.low ? "text-danger" : "text-muted-foreground",
        )}
      >
        {text}
      </span>
    );
  }
  return (
    <span
      aria-hidden="true"
      data-picker-quota-summary={snapshot.status}
      className={cn(
        "mt-0.5 block truncate text-[10px] leading-tight",
        snapshot.status === "error"
          ? "text-danger"
          : snapshot.status === "api_key_only" ||
              snapshot.status === "auth_required"
            ? "text-warning"
            : "text-muted-foreground",
      )}
    >
      {compactStatusCopy(snapshot, t)}
    </span>
  );
}

export type PickerQuotaFooterProps = {
  quota: ProviderQuotasController;
  onOpenUsage?: () => void;
};

/**
 * Picker footer beneath the cascade columns: freshness dot, updated age,
 * auto-refresh/cache note, manual refresh with cooldown and the full usage
 * link. The footer only mounts when the local host exposes quota reads.
 */
export function PickerQuotaFooter({
  quota,
  onOpenUsage,
}: PickerQuotaFooterProps) {
  const t = useT();
  const data = quota.data;
  const snapshots = data?.snapshots ?? [];
  const loading = quota.isLoading && !data;
  const unavailable = quota.isError && !data;
  const hasError =
    quota.refreshFailed ||
    snapshots.some((snapshot) => snapshot.status === "error");
  const hasAuthNotice = snapshots.some(
    (snapshot) =>
      snapshot.status === "auth_required" || snapshot.status === "api_key_only",
  );
  const hasReady = snapshots.some((snapshot) => snapshot.status === "ready");
  const dotTone =
    unavailable || hasError
      ? "error"
      : hasAuthNotice
        ? "auth"
        : loading || snapshots.length === 0
          ? "loading"
          : hasReady
            ? "ok"
            : "loading";
  const dotClass =
    dotTone === "error"
      ? "bg-danger"
      : dotTone === "auth"
        ? "bg-warning"
        : dotTone === "ok"
          ? "bg-success"
          : "bg-muted-foreground/50";
  const latestUpdatedAt = snapshots.reduce<number | null>(
    (latest, snapshot) => {
      const at = snapshot.updated_at;
      if (typeof at !== "number" || !Number.isFinite(at) || at <= 0) {
        return latest;
      }
      const ms = timestampToMs(at);
      return latest === null || ms > latest ? ms : latest;
    },
    null,
  );
  const updated = quotaUpdatedAge(latestUpdatedAt, quota.nowMs, t);
  const autoMinutes = Math.max(
    1,
    Math.round((data?.auto_refresh_secs ?? 300) / 60),
  );
  const cacheSeconds = data?.cache_ttl_secs ?? 60;
  const cooling = allRefreshableCoolingDown(snapshots, quota.nowMs);
  const cooldown = refreshCooldownSeconds(snapshots, quota.nowMs);
  const refreshDisabled = quota.refreshing || cooling;
  const refreshLabel =
    cooling && cooldown > 0
      ? t("Refresh in {seconds}s", { seconds: cooldown })
      : t("Refresh");

  return (
    <div
      data-picker-quota-footer=""
      className="flex shrink-0 flex-wrap items-center gap-2 border-t border-border px-2 py-1.5 text-[10px] text-muted-foreground"
    >
      {unavailable ? (
        <>
          <span
            aria-hidden="true"
            data-picker-quota-dot="error"
            className="size-1.5 shrink-0 rounded-full bg-danger"
          />
          <span>{t("Quota unavailable")}</span>
          <Button
            size="sm"
            variant="ghost"
            className="h-5 px-1.5 text-[10px]"
            onClick={() => void quota.refetch()}
          >
            {t("Retry")}
          </Button>
        </>
      ) : (
        <>
          <span
            aria-hidden="true"
            data-picker-quota-dot={dotTone}
            className={cn("size-1.5 shrink-0 rounded-full", dotClass)}
          />
          {loading ? (
            <span>{t("Loading quotas…")}</span>
          ) : (
            <>
              {updated ? <span>{updated}</span> : null}
              <span>
                {t("Auto refresh {minutes} min · cache {seconds}s", {
                  minutes: autoMinutes,
                  seconds: cacheSeconds,
                })}
              </span>
            </>
          )}
          <Button
            size="sm"
            variant="ghost"
            className="h-5 px-1.5 text-[10px]"
            disabled={refreshDisabled}
            onClick={() => void quota.refresh()}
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
        </>
      )}
      {onOpenUsage ? (
        <Button
          size="sm"
          variant="ghost"
          className="ml-auto h-5 px-1.5 text-[10px]"
          onClick={onOpenUsage}
        >
          {t("Full usage →")}
        </Button>
      ) : null}
    </div>
  );
}
