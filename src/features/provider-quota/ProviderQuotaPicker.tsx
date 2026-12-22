import { Tooltip as BaseTooltip } from "@base-ui/react/tooltip";
import type {
  ProviderQuotaSnapshot,
  ProviderQuotaWindow,
} from "@braid/protocol-ts";
import { LoaderCircle, RefreshCw } from "lucide-react";
import { AgentLogo } from "@/components/agentic/agent-logo";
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
  quotaPickerHasDetails,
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
        className="inline-flex size-4 shrink-0 items-center justify-center rounded-full text-[10px] leading-none text-muted-foreground hover:text-foreground focus-visible:outline-2 focus-visible:outline-offset-1 focus-visible:outline-focus"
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
 * Compact inline agent quota line for the picker footer: per-window bars and
 * remaining percentages for ready or stale cached rows, skeleton cells while
 * loading and a wrapped status reason otherwise.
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
        className="inline-flex min-w-0 items-center gap-1.5"
      >
        {[0, 1].map((index) => (
          <span
            key={index}
            data-picker-quota-loading-cell=""
            className="inline-flex min-w-0 items-center gap-1"
          >
            <span className="block h-2.5 w-6 max-w-full animate-pulse rounded bg-surface-muted" />
            <span className="block h-1 w-6 max-w-full animate-pulse rounded-full bg-surface-muted" />
          </span>
        ))}
      </span>
    );
  }
  if (!snapshot) {
    return null;
  }
  const windows = compactQuotaWindows(snapshot);
  const renderWindows = (dimmed = false) => (
    <span
      className={cn(
        "inline-flex min-w-0 flex-wrap items-center gap-x-1.5 gap-y-1",
        dimmed && "opacity-60",
      )}
    >
      {windows.map((window) => {
        const tone = window.tone;
        return (
          <span
            key={window.minutes ?? "primary"}
            data-picker-quota-window=""
            data-quota-tone={tone}
            data-quota-low={tone === "danger" ? "true" : undefined}
            data-quota-warning={tone === "warning" ? "true" : undefined}
            className="inline-flex items-center gap-1 whitespace-nowrap"
          >
            <span aria-hidden="true" className="opacity-40">
              ·
            </span>
            <span
              data-picker-quota-track=""
              className="block h-1 w-[26px] shrink-0 overflow-hidden rounded-full bg-border"
            >
              <span
                data-picker-quota-fill=""
                className={cn(
                  "block h-full rounded-full",
                  tone === "danger"
                    ? "bg-danger"
                    : tone === "warning"
                      ? "bg-warning"
                      : "bg-success",
                )}
                style={{ width: `${window.displayPercent}%` }}
              />
            </span>
            <span className="text-muted-foreground">
              {compactQuotaWindowLabel(window.minutes, t)}
            </span>
            <b
              className={cn(
                "font-mono text-[9.5px] leading-none font-semibold",
                tone === "danger"
                  ? "text-danger"
                  : tone === "warning"
                    ? "text-warning"
                    : "text-foreground/85",
              )}
            >
              {window.displayPercent}%
            </b>
          </span>
        );
      })}
    </span>
  );
  if (snapshot.status === "ready") {
    if (windows.length === 0) {
      return (
        <span
          data-picker-quota-summary="ready"
          data-picker-quota-status=""
          className="inline-flex min-w-0 items-center gap-1 text-[10px] leading-snug"
        >
          <span
            aria-hidden="true"
            data-picker-quota-dot="muted"
            className="size-1.5 shrink-0 rounded-full bg-muted-foreground/40"
          />
          <span aria-hidden="true" className="min-w-0 text-muted-foreground">
            {t("Ready")}
          </span>
        </span>
      );
    }
    return (
      <span
        data-picker-quota-summary="ready"
        className="inline-flex min-w-0 items-center"
      >
        {renderWindows()}
      </span>
    );
  }
  if (snapshot.status === "error" && snapshot.stale && windows.length > 0) {
    return (
      <span
        data-picker-quota-summary="stale"
        className="inline-flex min-w-0 flex-wrap items-center gap-x-1.5 gap-y-1"
      >
        {renderWindows(true)}
        <span className="inline-flex min-w-0 items-center gap-1">
          <span
            aria-hidden="true"
            className="size-1.5 shrink-0 rounded-full bg-danger"
          />
          <span
            data-picker-quota-stale-note=""
            className="min-w-0 text-[10px] leading-snug text-danger/80"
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
    <span
      data-picker-quota-summary={snapshot.status}
      data-picker-quota-status=""
      title={reason}
      className={cn(
        "inline-flex min-w-0 items-center gap-1 text-[10px] leading-snug whitespace-normal",
        snapshot.status === "error"
          ? "text-danger"
          : snapshot.status === "api_key_only" ||
              snapshot.status === "auth_required"
            ? "text-warning"
            : "text-muted-foreground",
      )}
    >
      <span
        aria-hidden="true"
        data-picker-quota-dot={dotTone}
        className={cn(
          "size-1.5 shrink-0 rounded-full",
          dotTone === "danger"
            ? "bg-danger"
            : dotTone === "warning"
              ? "bg-warning"
              : "bg-muted-foreground/40",
        )}
      />
      <span className="min-w-0 whitespace-normal">{summaryText}</span>
    </span>
  );
}

export type PickerQuotaFooterProps = {
  quota: ProviderQuotasController;
  onOpenUsage?: () => void;
  /** Selected agent whose remaining quota is shown at the footer's left. */
  agent?: {
    providerId: string;
    label: string;
  } | null;
};

/**
 * Picker footer beneath the cascade columns: freshness dot, updated age,
 * cache/auto-refresh note, manual refresh and the full usage link. The footer
 * only mounts when the local host exposes quota reads.
 */
export function PickerQuotaFooter({
  quota,
  onOpenUsage,
  agent = null,
}: PickerQuotaFooterProps) {
  const t = useT();
  const data = quota.data;
  const snapshots = data?.snapshots ?? [];
  const loading = quota.isLoading && !data;
  const unavailable = quota.isError && !data;
  const focusCanonical = agent
    ? canonicalQuotaProviderId(agent.providerId)
    : null;
  const focusSnapshot =
    focusCanonical !== null
      ? snapshots.find(
          (snapshot) =>
            canonicalQuotaProviderId(snapshot.provider_id) === focusCanonical,
        )
      : undefined;
  const focusPlanLabel = quotaPickerPlanLabel(focusSnapshot);
  const showFocusQuota =
    agent !== null && (focusSnapshot !== undefined || quota.isLoading);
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
  const cacheNote = t("Reuses cache for 1 min · checks every 5 min while open");
  const freshnessTitle = [updated, cacheNote].filter(Boolean).join(" · ");
  const refreshDisabled = quota.refreshing;
  const refreshLabel = quota.refreshing ? t("Refreshing…") : t("Refresh quota");

  return (
    <div
      data-picker-quota-footer=""
      className="flex shrink-0 flex-wrap items-center gap-x-2 gap-y-1 border-t border-border bg-surface-muted/45 px-2.5 py-1.5 text-[10px] text-muted-foreground"
    >
      {agent ? (
        <div
          data-picker-quota-agent=""
          className="flex min-w-0 flex-1 flex-wrap items-center gap-x-1.5 gap-y-1"
        >
          <AgentLogo
            providerId={agent.providerId}
            className="size-4 shrink-0 text-foreground/85"
          />
          <span className="shrink-0 font-semibold whitespace-nowrap text-foreground/85">
            {agent.label}
          </span>
          {focusPlanLabel ? (
            <span
              data-picker-plan-label={focusPlanLabel}
              className="shrink-0 whitespace-nowrap text-muted-foreground"
            >
              {focusPlanLabel}
            </span>
          ) : null}
          {showFocusQuota ? (
            <PickerQuotaSummary
              snapshot={focusSnapshot}
              loading={quota.isLoading}
              nowMs={quota.nowMs}
            />
          ) : !loading && !unavailable ? (
            <span className="text-muted-foreground/70">
              {t("No official plan quota")}
            </span>
          ) : null}
          {focusSnapshot && quotaPickerHasDetails(focusSnapshot) ? (
            <PickerQuotaDetails snapshot={focusSnapshot} nowMs={quota.nowMs} />
          ) : null}
        </div>
      ) : null}
      <div className="ml-auto flex shrink-0 items-center gap-1.5">
        <span
          aria-hidden="true"
          data-picker-quota-dot={unavailable ? "error" : dotTone}
          title={freshnessTitle}
          className={cn("size-1.5 shrink-0 rounded-full", dotClass)}
        />
        {updated ? <span className="sr-only">{updated}</span> : null}
        <span className="sr-only">{cacheNote}</span>
        {loading ? (
          <span className="sr-only">{t("Loading quotas…")}</span>
        ) : null}
        {unavailable ? (
          <>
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
          <Button
            size="sm"
            variant="ghost"
            className="h-5 px-1 text-[10px]"
            aria-label={refreshLabel}
            title={refreshLabel}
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
          </Button>
        )}
        {onOpenUsage ? (
          <Button
            size="sm"
            variant="ghost"
            className="h-5 px-1.5 text-[10px] font-semibold text-accent hover:bg-surface-muted hover:text-accent"
            onClick={onOpenUsage}
          >
            {t("Full usage →")}
          </Button>
        ) : null}
      </div>
    </div>
  );
}
