import { Tooltip as BaseTooltip } from "@base-ui/react/tooltip";
import type {
  ProviderQuotaSnapshot,
  ProviderQuotaWindow,
} from "@braid/protocol-ts";
import { LoaderCircle, RefreshCw } from "lucide-react";
import { Button } from "@/components/ui/button";
import { useT } from "@/lib/i18n";
import { cn } from "@/lib/utils";
import {
  type CompactQuotaWindow,
  compactQuotaWindowLabel,
  compactQuotaWindows,
  compactStatusCopy,
  formatRemainingPercent,
  formatUsedWithReset,
  type QuotaTone,
  quotaLastUpdatedAge,
  quotaPickerPlanLabel,
  quotaPickerStaleInlineNote,
  quotaRemainingPercent,
  quotaStaleWarningCopy,
  quotaTone,
  quotaUpdatedAge,
  quotaWindowLabel,
  timestampToMs,
} from "./quotaFormat";
import { canonicalQuotaProviderId } from "./types";
import type { ProviderQuotasController } from "./useProviderQuotas";

type QuotaGroup = ProviderQuotaSnapshot["groups"][number];

function readableWindows(group: QuotaGroup): ProviderQuotaWindow[] {
  return group.windows.filter((window) =>
    Number.isFinite(window.remaining_percent),
  );
}

function windowMinutes(window: ProviderQuotaWindow): number | null {
  return typeof window.window_minutes === "number" &&
    Number.isFinite(window.window_minutes)
    ? window.window_minutes
    : null;
}

function sortWindowsShortestFirst(
  windows: ProviderQuotaWindow[],
): ProviderQuotaWindow[] {
  return [...windows].sort((left, right) => {
    const leftMinutes = windowMinutes(left);
    const rightMinutes = windowMinutes(right);
    if (leftMinutes === rightMinutes) {
      return 0;
    }
    if (leftMinutes === null) {
      return 1;
    }
    if (rightMinutes === null) {
      return -1;
    }
    return leftMinutes - rightMinutes;
  });
}

function meterBarToneClass(tone: QuotaTone): string {
  return tone === "danger"
    ? "bg-danger"
    : tone === "warning"
      ? "bg-warning"
      : "bg-success";
}

function meterTextToneClass(tone: QuotaTone): string {
  return tone === "danger"
    ? "text-danger"
    : tone === "warning"
      ? "text-warning"
      : "text-foreground";
}

function QuotaMeter({ window }: { window: CompactQuotaWindow }) {
  const t = useT();
  const { tone, displayPercent } = window;
  return (
    <span
      data-picker-quota-window=""
      data-quota-tone={tone}
      data-quota-low={tone === "danger" ? "true" : undefined}
      data-quota-warning={tone === "warning" ? "true" : undefined}
      className="flex min-w-0 flex-col gap-1"
    >
      <span className="flex min-w-0 items-baseline justify-between gap-1">
        <span className="truncate text-[10px] leading-none text-muted-foreground">
          {compactQuotaWindowLabel(window.minutes, t)}
        </span>
        <span
          className={cn(
            "shrink-0 text-[10px] leading-none font-medium tabular-nums",
            meterTextToneClass(tone),
          )}
        >
          {displayPercent}%
        </span>
      </span>
      <span
        data-picker-quota-track=""
        className="block h-1 w-full overflow-hidden rounded-full bg-border"
      >
        <span
          data-picker-quota-fill=""
          className={cn("block h-full rounded-full", meterBarToneClass(tone))}
          style={{ width: `${displayPercent}%` }}
        />
      </span>
    </span>
  );
}

export type PickerQuotaDetailsProps = {
  snapshot: ProviderQuotaSnapshot;
  /** Current time used to render reset and last-updated copy in the popup. */
  nowMs?: number;
};

/**
 * Hover/focus info trigger at the end of an agent's top line. The popup
 * portals above the picker so it never clips against the cascade column.
 */
export function PickerQuotaDetails({
  snapshot,
  nowMs = Date.now(),
}: PickerQuotaDetailsProps) {
  const t = useT();
  const groups = snapshot.groups
    .map((group) => ({
      group,
      windows: sortWindowsShortestFirst(readableWindows(group)),
    }))
    .filter((entry) => entry.windows.length > 0);
  const planLabel = quotaPickerPlanLabel(snapshot);
  const subtitle = [planLabel, t("Official plan · this host")]
    .filter((part): part is string => Boolean(part))
    .join(" · ");
  const providerName = snapshot.display_name.trim() || snapshot.provider_id;
  const updated = quotaLastUpdatedAge(snapshot.updated_at, nowMs, t);
  const staleWarning = snapshot.stale
    ? quotaStaleWarningCopy(snapshot.updated_at, nowMs, t)
    : null;
  const showAntigravityNote =
    canonicalQuotaProviderId(snapshot.provider_id) === "antigravity" &&
    groups.length > 1;
  return (
    <BaseTooltip.Root>
      <BaseTooltip.Trigger
        delay={120}
        data-picker-quota-info=""
        aria-label={t("More quota details")}
        className="ml-auto inline-flex size-4 shrink-0 items-center justify-center rounded-full text-[10px] leading-none text-muted-foreground hover:text-foreground focus-visible:outline-2 focus-visible:outline-offset-1 focus-visible:outline-focus"
        onClick={(event) => {
          event.stopPropagation();
        }}
        onKeyDown={(event) => {
          if (event.key !== "Escape") {
            event.stopPropagation();
          }
        }}
      >
        <span aria-hidden="true">ⓘ</span>
      </BaseTooltip.Trigger>
      <BaseTooltip.Portal>
        <BaseTooltip.Positioner
          side="top"
          align="end"
          sideOffset={6}
          className="z-50"
        >
          <BaseTooltip.Popup
            role="tooltip"
            data-picker-quota-tooltip=""
            onClick={(event) => {
              event.stopPropagation();
            }}
            className="max-w-64 rounded-card border border-border-strong/80 bg-surface-raised p-2 text-[10.5px] text-foreground shadow-2xl outline-none"
          >
            <div className="mb-1.5">
              <div className="truncate text-[11px] font-semibold">
                {providerName}
              </div>
              <div className="text-[9.5px] text-muted-foreground">
                {subtitle}
              </div>
            </div>
            {staleWarning ? (
              <div
                data-picker-quota-stale-warning=""
                className="mb-1.5 rounded border border-danger/30 bg-danger/5 px-1.5 py-1 text-[9.5px] leading-snug text-danger"
              >
                {staleWarning}
              </div>
            ) : null}
            {groups.length === 1 ? (
              <div className="mb-1 font-medium">
                {t("Remaining quota and reset times")}
              </div>
            ) : null}
            <div className="flex flex-col gap-1.5">
              {groups.map(({ group, windows }) => (
                <div key={group.id} className="flex flex-col gap-1">
                  {groups.length > 1 ? (
                    <div className="text-[9.5px] font-semibold tracking-wider text-muted-foreground">
                      {group.name.trim() || group.id}
                    </div>
                  ) : null}
                  {windows.map((window) => {
                    const tone = quotaTone(window.remaining_percent);
                    return (
                      <div
                        key={window.id}
                        data-picker-quota-detail-window=""
                        className="flex flex-col gap-0.5"
                      >
                        <div className="flex items-baseline justify-between gap-3">
                          <span className="min-w-0">
                            {quotaWindowLabel(window, t)}
                          </span>
                          <span
                            className={cn(
                              "shrink-0 font-semibold tabular-nums",
                              tone === "danger"
                                ? "text-danger"
                                : tone === "warning"
                                  ? "text-warning"
                                  : "text-foreground",
                            )}
                          >
                            {formatRemainingPercent(window, t)}
                          </span>
                        </div>
                        <span className="block h-[5px] w-full overflow-hidden rounded-full bg-border">
                          <span
                            className={cn(
                              "block h-full rounded-full",
                              meterBarToneClass(tone),
                            )}
                            style={{
                              width: `${quotaRemainingPercent(window)}%`,
                            }}
                          />
                        </span>
                        <div className="text-[9.5px] tabular-nums text-muted-foreground">
                          {formatUsedWithReset(window, nowMs, t)}
                        </div>
                      </div>
                    );
                  })}
                </div>
              ))}
            </div>
            {showAntigravityNote ? (
              <div className="mt-1.5 text-[9.5px] leading-snug text-muted-foreground">
                {t(
                  "Inline shows Gemini Models; all groups and windows for this account are listed here.",
                )}
              </div>
            ) : null}
            {updated ? (
              <div className="mt-1.5 border-t border-border pt-1 text-[9.5px] text-muted-foreground">
                {updated}
              </div>
            ) : null}
          </BaseTooltip.Popup>
        </BaseTooltip.Positioner>
      </BaseTooltip.Portal>
    </BaseTooltip.Root>
  );
}

export type PickerQuotaSummaryProps = {
  snapshot?: ProviderQuotaSnapshot | null;
  loading?: boolean;
  /** Current time used to render the stale inline note. */
  nowMs?: number;
};

/**
 * Compact quota line under an agent's top line in the model picker: dual
 * window meters for ready or stale cached rows, a skeleton while loading and
 * a wrapped reason line otherwise.
 */
export function PickerQuotaSummary({
  snapshot,
  loading = false,
  nowMs = Date.now(),
}: PickerQuotaSummaryProps) {
  const t = useT();
  if (loading && !snapshot) {
    return (
      <span
        aria-hidden="true"
        data-picker-quota-summary="loading"
        className="mt-1 grid min-w-0 grid-cols-2 gap-1.5"
      >
        {[0, 1].map((index) => (
          <span
            key={index}
            data-picker-quota-loading-cell=""
            className="flex min-w-0 flex-col gap-1"
          >
            <span className="block h-2.5 w-10 max-w-full animate-pulse rounded bg-surface-muted" />
            <span className="block h-1 w-full animate-pulse rounded-full bg-surface-muted" />
          </span>
        ))}
      </span>
    );
  }
  if (!snapshot) {
    return null;
  }
  const windows = compactQuotaWindows(snapshot);
  if (snapshot.status === "ready") {
    if (windows.length === 0) {
      return (
        <span className="mt-1 flex min-w-0 items-start gap-1 text-[10px] leading-snug">
          <span
            aria-hidden="true"
            data-picker-quota-dot="muted"
            className="mt-[3px] size-1.5 shrink-0 rounded-full bg-muted-foreground/40"
          />
          <span
            aria-hidden="true"
            data-picker-quota-summary="ready"
            data-picker-quota-status=""
            className="min-w-0 flex-1 text-muted-foreground"
          >
            {t("Ready")}
          </span>
        </span>
      );
    }
    return (
      <span
        data-picker-quota-summary="ready"
        className="mt-1 grid min-w-0 grid-cols-2 gap-1.5"
      >
        {windows.map((window) => (
          <QuotaMeter key={window.minutes ?? "primary"} window={window} />
        ))}
      </span>
    );
  }
  if (snapshot.status === "error" && snapshot.stale && windows.length > 0) {
    return (
      <span
        data-picker-quota-summary="stale"
        className="mt-1 flex min-w-0 flex-col gap-1"
      >
        <span className="grid min-w-0 grid-cols-2 gap-1.5 opacity-60">
          {windows.map((window) => (
            <QuotaMeter key={window.minutes ?? "primary"} window={window} />
          ))}
        </span>
        <span className="flex min-w-0 items-start gap-1">
          <span
            aria-hidden="true"
            className="mt-[3px] size-1.5 shrink-0 rounded-full bg-danger"
          />
          <span
            data-picker-quota-stale-note=""
            className="min-w-0 flex-1 text-[10px] leading-snug text-danger/80"
          >
            {quotaPickerStaleInlineNote(snapshot.updated_at, nowMs, t)}
          </span>
        </span>
      </span>
    );
  }
  const summaryText = compactStatusCopy(snapshot, t);
  const reason = snapshot.message?.trim() || summaryText;
  const dotTone =
    snapshot.status === "error"
      ? "danger"
      : snapshot.status === "api_key_only" ||
          snapshot.status === "auth_required"
        ? "warning"
        : "muted";
  return (
    <span className="mt-1 flex min-w-0 flex-wrap items-start gap-1 text-[10px] leading-snug">
      <span
        aria-hidden="true"
        data-picker-quota-dot={dotTone}
        className={cn(
          "mt-[3px] size-1.5 shrink-0 rounded-full",
          dotTone === "danger"
            ? "bg-danger"
            : dotTone === "warning"
              ? "bg-warning"
              : "bg-muted-foreground/40",
        )}
      />
      <span
        aria-hidden="true"
        data-picker-quota-summary={snapshot.status}
        data-picker-quota-status=""
        title={reason}
        className={cn(
          "min-w-0 flex-1 text-[10px] leading-snug break-words whitespace-normal",
          snapshot.status === "error"
            ? "text-danger"
            : snapshot.status === "api_key_only" ||
                snapshot.status === "auth_required"
              ? "text-warning"
              : "text-muted-foreground",
        )}
      >
        {summaryText}
      </span>
    </span>
  );
}

export type PickerQuotaFooterProps = {
  quota: ProviderQuotasController;
  onOpenUsage?: () => void;
};

/**
 * Picker footer beneath the cascade columns: freshness dot, updated age,
 * cache/auto-refresh note, manual refresh and the full usage link. The footer
 * only mounts when the local host exposes quota reads.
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
  const refreshDisabled = quota.refreshing;
  const refreshLabel = quota.refreshing ? t("Refreshing…") : t("Refresh quota");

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
                {t("Reuses cache for 1 min · checks every 5 min while open")}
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
