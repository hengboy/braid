import type {
  Project,
  TurnUsage,
  UsageBucket,
  UsageGroup,
  UsageSummary,
} from "@braid/protocol-ts";
import { useQuery } from "@tanstack/react-query";
import { ArrowLeft, ChartColumn, TriangleAlert } from "lucide-react";
import { type ReactNode, useState } from "react";
import { Button } from "@/components/ui/button";
import { projectLabel } from "@/lib/projects";
import { formatTokenCount, formatTokenNumber } from "@/lib/usage";
import { cn } from "@/lib/utils";

/** Trailing periods the usage page offers, in days. */
const PERIODS = [7, 30, 90] as const;
const DEFAULT_PERIOD = 30;
const MONTHS = [
  "Jan",
  "Feb",
  "Mar",
  "Apr",
  "May",
  "Jun",
  "Jul",
  "Aug",
  "Sep",
  "Oct",
  "Nov",
  "Dec",
];

type UsageView = "overview" | "cost" | "tokens";
type Granularity = "daily" | "weekly";

const VIEW_TABS: { id: UsageView; label: string }[] = [
  { id: "overview", label: "Overview" },
  { id: "cost", label: "Cost" },
  { id: "tokens", label: "Tokens" },
];

const GRANULARITY_TABS: { id: Granularity; label: string }[] = [
  { id: "daily", label: "Daily" },
  { id: "weekly", label: "Weekly" },
];

export type ToolHttp = {
  getUsage?: (days?: number) => Promise<UsageSummary>;
};

export type UsagePanelProps = {
  hostId: string;
  /** Visible projects of the active host, used for project labels. */
  projects: Project[];
  http: ToolHttp;
  onBack: () => void;
};

type CostState =
  | { kind: "complete"; amount: number }
  | { kind: "partial"; amount: number; missingTurns: number }
  | { kind: "missing" };

/**
 * Fill the additive fields an older host omits: its groups carry only the
 * all-or-nothing `cost_usd`, and its summary has no reported-cost coverage or
 * trend buckets. Complete costs become complete coverage; an absent cost stays
 * missing with one missing turn so the disclosure still counts that group.
 */
function normalizeCost(cost: UsageGroup["cost"]): UsageGroup["cost"] {
  const reportedUsd = finiteNonNegative(cost.reported_usd);
  const missingTurns = Number.isFinite(cost.missing_turns)
    ? Math.max(0, Math.trunc(cost.missing_turns))
    : 0;
  return {
    reported_usd: reportedUsd,
    reported_turns: Number.isFinite(cost.reported_turns)
      ? Math.max(0, Math.trunc(cost.reported_turns))
      : reportedUsd > 0
        ? 1
        : 0,
    missing_turns: missingTurns,
  };
}

function normalizeGroup(group: UsageGroup): UsageGroup {
  if (group.cost) {
    return { ...group, cost: normalizeCost(group.cost) };
  }
  const costUsd = group.usage.cost_usd;
  const complete = typeof costUsd === "number" && Number.isFinite(costUsd);
  return {
    ...group,
    cost: complete
      ? { reported_usd: costUsd, reported_turns: 1, missing_turns: 0 }
      : { reported_usd: 0, reported_turns: 0, missing_turns: 1 },
  };
}

function normalizeUsage(raw: UsageSummary): UsageSummary {
  const providers = Array.isArray(raw.providers)
    ? raw.providers.map(normalizeGroup)
    : [];
  const models = Array.isArray(raw.models)
    ? raw.models.map(normalizeGroup)
    : [];
  const projects = Array.isArray(raw.projects)
    ? raw.projects.map(normalizeGroup)
    : [];
  const totalsCost = raw.totals?.cost_usd;
  const complete =
    typeof totalsCost === "number" && Number.isFinite(totalsCost);
  const reported = providers.reduce(
    (sum, provider) => sum + finiteNonNegative(provider.cost.reported_usd),
    0,
  );
  const reportedTurns = providers.reduce(
    (sum, provider) => sum + finiteNonNegative(provider.cost.reported_turns),
    0,
  );
  const cost = normalizeCost(
    raw.cost ??
      (complete
        ? {
            reported_usd: totalsCost,
            reported_turns: 1,
            missing_turns: 0,
          }
        : {
            reported_usd: reported,
            reported_turns: reportedTurns,
            missing_turns: providers.filter(
              (provider) => provider.cost.missing_turns > 0,
            ).length,
          }),
  );
  return {
    ...raw,
    cost,
    providers,
    models,
    projects,
    daily: Array.isArray(raw.daily) ? raw.daily : [],
    weekly: Array.isArray(raw.weekly) ? raw.weekly : [],
  };
}

function finiteNonNegative(value: number): number {
  return Number.isFinite(value) && value > 0 ? value : 0;
}

function formatUsd(value: number | null | undefined): string | null {
  if (typeof value !== "number" || !Number.isFinite(value)) {
    return null;
  }
  return `$${value.toFixed(2)}`;
}

function formatUsdValue(value: number): string {
  return formatUsd(Number.isFinite(value) ? value : 0) ?? "$0.00";
}

function parseDayKey(key: string): Date {
  const [year, month, day] = key.split("-").map(Number);
  return new Date(
    Date.UTC(
      Number.isFinite(year) ? year : 1970,
      (Number.isFinite(month) ? month : 1) - 1,
      Number.isFinite(day) ? day : 1,
    ),
  );
}

function addDays(date: Date, days: number): Date {
  return new Date(date.getTime() + days * 86_400_000);
}

function formatDay(date: Date): string {
  return `${MONTHS[date.getUTCMonth()]} ${date.getUTCDate()}`;
}

function formatRange(start: Date, end: Date): string {
  if (start.getTime() === end.getTime()) {
    return formatDay(start);
  }
  if (
    start.getUTCFullYear() === end.getUTCFullYear() &&
    start.getUTCMonth() === end.getUTCMonth()
  ) {
    return `${formatDay(start)}–${end.getUTCDate()}`;
  }
  return `${formatDay(start)}–${formatDay(end)}`;
}

function costStateOf(usage: TurnUsage, cost: UsageGroup["cost"]): CostState {
  if (typeof usage.cost_usd === "number" && Number.isFinite(usage.cost_usd)) {
    return { kind: "complete", amount: usage.cost_usd };
  }
  if (
    cost.reported_turns > 0 ||
    (Number.isFinite(cost.reported_usd) && cost.reported_usd > 0)
  ) {
    return {
      kind: "partial",
      amount: cost.reported_usd,
      missingTurns: cost.missing_turns,
    };
  }
  return { kind: "missing" };
}

function missingTurnsTitle(turns: number): string {
  if (turns <= 0) {
    return "No cost reported for these turns";
  }
  return `${turns} ${turns === 1 ? "turn" : "turns"} missing cost`;
}

function sharePercent(part: number, whole: number): string {
  if (!Number.isFinite(whole) || whole <= 0) {
    return "0%";
  }
  const percent = Math.round((part / whole) * 100);
  return `${Math.max(0, percent)}%`;
}

function costShareLabel(state: CostState, reportedCost: number): string {
  if (state.kind === "missing") {
    return "—";
  }
  if (!Number.isFinite(reportedCost) || reportedCost <= 0) {
    return "—";
  }
  return sharePercent(state.amount, reportedCost);
}

function StatePanel({
  icon,
  title,
  children,
  action,
}: {
  icon: ReactNode;
  title: string;
  children: ReactNode;
  action?: ReactNode;
}) {
  return (
    <div className="flex flex-1 flex-col items-center justify-center gap-2.5 px-6 py-16 text-center">
      <div className="grid size-11 place-items-center rounded-card border border-border bg-surface text-muted-foreground">
        {icon}
      </div>
      <h3 className="text-[13.5px] font-semibold">{title}</h3>
      <div className="max-w-[360px] text-[11.5px] leading-relaxed text-muted-foreground">
        {children}
      </div>
      {action ? <div className="mt-1 flex gap-2">{action}</div> : null}
    </div>
  );
}

function UsageSkeleton() {
  return (
    <div className="mt-4 flex flex-col gap-3.5" aria-busy="true">
      <span className="sr-only">Loading usage…</span>
      <div className="grid grid-cols-2 gap-px overflow-hidden rounded-card border border-border bg-border">
        <div className="h-[82px] animate-pulse bg-surface-muted" />
        <div className="h-[82px] animate-pulse bg-surface-muted" />
      </div>
      <div className="h-[168px] animate-pulse rounded-card border border-border bg-surface-muted" />
      <div className="grid grid-cols-[repeat(auto-fit,minmax(225px,1fr))] gap-2.5">
        <div className="h-[188px] animate-pulse rounded-card border border-border bg-surface-muted" />
        <div className="h-[188px] animate-pulse rounded-card border border-border bg-surface-muted" />
        <div className="h-[188px] animate-pulse rounded-card border border-border bg-surface-muted" />
      </div>
    </div>
  );
}

function UsageHero({ data, view }: { data: UsageSummary; view: UsageView }) {
  const showTokens = view !== "cost";
  const showCost = view !== "tokens";
  const totalTokens = finiteNonNegative(data.totals.total_tokens);
  const inputTokens = finiteNonNegative(data.totals.input_tokens);
  const outputTokens = finiteNonNegative(data.totals.output_tokens);
  const providerCount = data.providers.length;
  const missingProviders = data.providers.filter(
    (provider) => provider.cost.missing_turns > 0,
  ).length;
  const missingTurns = data.cost.missing_turns;
  const missingExplanation =
    missingProviders > 0
      ? `${missingProviders} of ${providerCount} providers missing cost`
      : missingTurns > 0
        ? `${missingTurns} turns missing cost`
        : "No cost was reported for this period";
  const completeCost =
    data.totals.cost_usd !== null ? formatUsd(data.totals.cost_usd) : null;
  const reportedCost = finiteNonNegative(data.cost.reported_usd);
  const hasReportedCost =
    data.cost.reported_turns > 0 ||
    reportedCost > 0 ||
    data.providers.some(
      (provider) =>
        (typeof provider.usage.cost_usd === "number" &&
          Number.isFinite(provider.usage.cost_usd)) ||
        provider.cost.reported_usd > 0,
    );

  return (
    <div className="grid grid-cols-[repeat(auto-fit,minmax(190px,1fr))] gap-px overflow-hidden rounded-card border border-border bg-border">
      {showTokens ? (
        <div className="flex min-w-0 flex-col gap-1 bg-surface px-4 py-3.5">
          <span className="text-[9.5px] tracking-wider text-muted-foreground uppercase">
            Total tokens
          </span>
          <span className="text-[25px] leading-tight font-semibold tracking-tight tabular-nums">
            {formatTokenNumber(totalTokens)}{" "}
            <small className="text-xs font-medium tracking-normal text-muted-foreground">
              tokens
            </small>
          </span>
          <span className="text-[10.5px] tabular-nums text-muted-foreground">
            in {formatTokenNumber(inputTokens)} · out{" "}
            {formatTokenNumber(outputTokens)}
          </span>
        </div>
      ) : null}
      {showCost ? (
        <div className="flex min-w-0 flex-col gap-1 bg-surface px-4 py-3.5">
          <span className="text-[9.5px] tracking-wider text-muted-foreground uppercase">
            Cost
          </span>
          {completeCost !== null ? (
            <>
              <span className="text-[25px] leading-tight font-semibold tracking-tight tabular-nums">
                {completeCost}
              </span>
              <span className="text-[10.5px] tabular-nums text-muted-foreground">
                {`All ${providerCount} providers reported a cost`}
              </span>
            </>
          ) : hasReportedCost ? (
            <>
              <span className="text-[25px] leading-tight font-semibold tracking-tight tabular-nums">
                {formatUsdValue(reportedCost)}{" "}
                <small className="text-xs font-medium tracking-normal text-muted-foreground">
                  reported
                </small>
              </span>
              <span className="text-[10.5px] tabular-nums text-muted-foreground">
                <span className="text-warning">Partial</span>
                {` · ${missingExplanation}`}
              </span>
            </>
          ) : (
            <>
              <span className="text-[17px] font-semibold tracking-normal text-warning">
                Unavailable
              </span>
              <span className="text-[10.5px] tabular-nums text-warning">
                {missingExplanation}
              </span>
            </>
          )}
        </div>
      ) : null}
    </div>
  );
}

function UsageRow({
  label,
  rank,
  group,
  view,
  maxMetric,
  totalTokens,
  reportedCost,
}: {
  label: string;
  rank: number;
  group: UsageGroup;
  view: UsageView;
  maxMetric: number;
  totalTokens: number;
  reportedCost: number;
}) {
  const tokens = finiteNonNegative(group.usage.total_tokens);
  const inputTokens = finiteNonNegative(group.usage.input_tokens);
  const outputTokens = finiteNonNegative(group.usage.output_tokens);
  const costState = costStateOf(group.usage, group.cost);
  const isCost = view === "cost";
  const missingCostRow = isCost && costState.kind === "missing";
  const metric =
    isCost && costState.kind !== "missing" ? costState.amount : tokens;
  const width =
    metric > 0
      ? Math.max(2, Math.round((metric / Math.max(1, maxMetric)) * 100))
      : 0;
  const share = isCost
    ? costShareLabel(costState, reportedCost)
    : sharePercent(tokens, totalTokens);

  let topValue: ReactNode;
  if (isCost) {
    if (costState.kind === "complete") {
      topValue = (
        <span className="tabular-nums">{formatUsdValue(costState.amount)}</span>
      );
    } else if (costState.kind === "partial") {
      topValue = (
        <span
          className="tabular-nums text-warning"
          title={missingTurnsTitle(costState.missingTurns)}
        >
          {formatUsdValue(costState.amount)} reported
        </span>
      );
    } else {
      topValue = (
        <span
          className="text-[10.5px] font-normal text-warning"
          title="No cost reported for these turns"
        >
          Cost unavailable
        </span>
      );
    }
  } else {
    topValue = <span className="tabular-nums">{formatTokenCount(tokens)}</span>;
  }

  let subLeft: ReactNode;
  if (isCost) {
    subLeft = <span className="truncate">{formatTokenCount(tokens)}</span>;
  } else if (view === "overview") {
    if (costState.kind === "complete") {
      subLeft = (
        <span className="truncate">{formatUsdValue(costState.amount)}</span>
      );
    } else if (costState.kind === "partial") {
      subLeft = (
        <span
          className="truncate text-warning"
          title={missingTurnsTitle(costState.missingTurns)}
        >
          {formatUsdValue(costState.amount)} reported
        </span>
      );
    } else {
      subLeft = (
        <span
          className="truncate text-warning"
          title="No cost reported for these turns"
        >
          Cost unavailable
        </span>
      );
    }
  } else {
    subLeft = (
      <span className="truncate">
        {`in ${formatTokenNumber(inputTokens)} · out ${formatTokenNumber(outputTokens)}`}
      </span>
    );
  }

  return (
    <li className="flex min-w-0 flex-col gap-1">
      <div className="flex items-baseline justify-between gap-2 text-xs">
        <span className="flex min-w-0 items-baseline gap-1.5">
          <span className="flex-[0_0_10px] text-[9px] tabular-nums text-muted-foreground">
            {rank}
          </span>
          <span className="truncate" title={label}>
            {label}
          </span>
        </span>
        <span className="shrink-0 font-medium">{topValue}</span>
      </div>
      {missingCostRow ? null : (
        <div className="h-[5px] overflow-hidden rounded-full bg-border">
          <span
            className="block h-full rounded-full"
            style={{
              width: `${width}%`,
              background:
                "linear-gradient(90deg, color-mix(in oklch, var(--color-accent) 62%, transparent), var(--color-accent))",
            }}
          />
        </div>
      )}
      <div className="flex justify-between gap-2 text-[10px] tabular-nums text-muted-foreground">
        {subLeft}
        <span className="shrink-0">{share}</span>
      </div>
    </li>
  );
}

function UsageCard({
  title,
  groups,
  label,
  view,
  totalTokens,
  reportedCost,
}: {
  title: string;
  groups: UsageGroup[];
  label: (key: string) => string;
  view: UsageView;
  totalTokens: number;
  reportedCost: number;
}) {
  const isCost = view === "cost";
  const metricOf = (group: UsageGroup): number => {
    if (!isCost) {
      return finiteNonNegative(group.usage.total_tokens);
    }
    const state = costStateOf(group.usage, group.cost);
    return state.kind === "missing" ? -1 : state.amount;
  };
  const sorted = [...groups].sort((a, b) => metricOf(b) - metricOf(a));
  const maxMetric = Math.max(
    1,
    ...sorted.map((group) => Math.max(0, metricOf(group))),
  );

  return (
    <article className="flex min-w-0 flex-col gap-2 rounded-card border border-border bg-surface px-3 pt-2.5 pb-3">
      <h3 className="flex items-baseline justify-between gap-2 text-[9.5px] font-semibold tracking-wider text-muted-foreground uppercase">
        <span>{title}</span>
        <span
          aria-hidden="true"
          className="text-[10px] font-medium tracking-normal normal-case tabular-nums"
        >
          {groups.length}
        </span>
      </h3>
      <ul aria-label={title} className="flex flex-col gap-2.5">
        {sorted.map((group, index) => (
          <UsageRow
            key={group.key}
            rank={index + 1}
            label={label(group.key)}
            group={group}
            view={view}
            maxMetric={maxMetric}
            totalTokens={totalTokens}
            reportedCost={reportedCost}
          />
        ))}
      </ul>
    </article>
  );
}

function UsageTrend({
  data,
  buckets,
  granularity,
  view,
  onGranularityChange,
}: {
  data: UsageSummary;
  buckets: UsageBucket[];
  granularity: Granularity;
  view: UsageView;
  onGranularityChange: (granularity: Granularity) => void;
}) {
  const isCost = view === "cost";
  const dailyStart =
    data.daily.length > 0 ? parseDayKey(data.daily[0].key) : null;
  const dailyEnd =
    data.daily.length > 0
      ? parseDayKey(data.daily[data.daily.length - 1].key)
      : null;

  const labelFor = (bucket: UsageBucket): string => {
    const start = parseDayKey(bucket.key);
    if (granularity === "daily") {
      return formatDay(start);
    }
    const weekEnd = addDays(start, 6);
    const clampedStart =
      dailyStart && dailyStart.getTime() > start.getTime() ? dailyStart : start;
    const clampedEnd =
      dailyEnd && dailyEnd.getTime() < weekEnd.getTime() ? dailyEnd : weekEnd;
    const end =
      clampedEnd.getTime() < clampedStart.getTime() ? clampedStart : clampedEnd;
    return formatRange(clampedStart, end);
  };
  // Weekly labels clamp to the period's daily keys; fall back to week bounds
  // when an older host only returns weekly buckets.
  const rangeLabel =
    dailyStart && dailyEnd
      ? formatRange(dailyStart, dailyEnd)
      : buckets.length > 0
        ? formatRange(
            parseDayKey(buckets[0].key),
            addDays(
              parseDayKey(buckets[buckets.length - 1].key),
              granularity === "weekly" ? 6 : 0,
            ),
          )
        : "";

  const bucketValue = (bucket: UsageBucket): number =>
    isCost
      ? finiteNonNegative(bucket.cost.reported_usd)
      : finiteNonNegative(bucket.usage.total_tokens);
  const maxValue = buckets.reduce(
    (max, bucket) => Math.max(max, bucketValue(bucket)),
    0,
  );
  const scaleMax = maxValue > 0 ? maxValue : 1;
  const count = buckets.length;
  const dailyStep = count > 0 ? Math.ceil(count / 6) : 1;

  const showLabel = (index: number): boolean => {
    if (count <= 7) {
      return true;
    }
    if (granularity === "weekly") {
      return index % 2 === 0 || index === count - 1;
    }
    return index % dailyStep === 0 || index === count - 1;
  };

  const hasMissingCost =
    isCost && buckets.some((bucket) => bucket.cost.missing_turns > 0);
  const reportedTurns = buckets.reduce(
    (sum, bucket) => sum + finiteNonNegative(bucket.cost.reported_turns),
    0,
  );
  const granularityLabel = granularity === "daily" ? "Daily" : "Weekly";
  const metricLabel = isCost ? "cost" : "tokens";

  return (
    <section className="flex min-w-0 flex-col gap-2 rounded-card border border-border bg-surface px-3.5 py-2.5">
      <div className="flex flex-wrap items-center gap-2">
        <h3 className="text-[9.5px] font-semibold tracking-wider text-muted-foreground uppercase">
          Trend
        </h3>
        <span className="text-[10.5px] text-muted-foreground">
          {`${granularityLabel} ${metricLabel} · ${rangeLabel}`}
        </span>
        <div
          role="tablist"
          aria-label="Usage trend granularity"
          className="ml-auto inline-flex items-center gap-0.5 rounded-lg border border-border bg-surface-muted p-0.5"
        >
          {GRANULARITY_TABS.map((tab) => {
            const selected = granularity === tab.id;
            return (
              <button
                key={tab.id}
                type="button"
                role="tab"
                aria-selected={selected}
                className={cn(
                  "cursor-pointer rounded-md px-2 py-0.5 text-[10.5px] transition-colors",
                  "focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus",
                  selected
                    ? "bg-surface-raised font-medium text-foreground shadow-sm"
                    : "text-muted-foreground hover:text-foreground",
                )}
                onClick={() => onGranularityChange(tab.id)}
              >
                {tab.label}
              </button>
            );
          })}
        </div>
      </div>
      <div className="flex min-w-0 gap-2">
        <div className="mb-4 flex h-28 w-[38px] shrink-0 flex-col justify-between text-right text-[9px] tabular-nums text-muted-foreground">
          <span>
            {isCost ? formatUsdValue(maxValue) : formatTokenNumber(maxValue)}
          </span>
          <span>0</span>
        </div>
        {maxValue > 0 ? (
          <div className="flex min-w-0 flex-1 items-end gap-0.5">
            {buckets.map((bucket, index) => {
              const label = labelFor(bucket);
              const tokens = finiteNonNegative(bucket.usage.total_tokens);
              const reported = finiteNonNegative(bucket.cost.reported_usd);
              const value = bucketValue(bucket);
              const hasReportedCost =
                reported > 0 || bucket.cost.reported_turns > 0;
              const costMissing =
                isCost && bucket.cost.missing_turns > 0 && hasReportedCost;
              const costTip =
                bucket.cost.missing_turns > 0
                  ? hasReportedCost
                    ? `${formatUsdValue(reported)} reported (${bucket.cost.missing_turns} missing)`
                    : "cost unavailable"
                  : formatUsdValue(reported);
              const tip = `${label} · ${formatTokenCount(tokens)} · ${costTip}`;
              const height =
                value > 0
                  ? Math.max(2, Math.round((value / scaleMax) * 100))
                  : 0;
              const hollow =
                isCost && bucket.cost.missing_turns > 0 && !hasReportedCost;
              return (
                <div
                  key={bucket.key}
                  className="flex min-w-0 flex-1 flex-col items-center gap-1"
                >
                  <div className="flex h-28 w-full items-end justify-center">
                    {hollow ? (
                      <span
                        className="block h-[7px] w-full max-w-[22px] rounded-t-[3px] border border-b-0 border-dashed border-warning bg-transparent"
                        title={tip}
                      />
                    ) : value > 0 ? (
                      <span
                        className={cn(
                          "block min-h-[2px] w-full max-w-[22px] rounded-t-[3px] rounded-b-[1px]",
                          costMissing &&
                            "border border-warning bg-[repeating-linear-gradient(135deg,var(--color-warning)_0,var(--color-warning)_2px,transparent_2px,transparent_5px)]",
                        )}
                        style={
                          costMissing
                            ? { height: `${height}%` }
                            : {
                                height: `${height}%`,
                                background:
                                  "linear-gradient(180deg, var(--color-accent), color-mix(in oklch, var(--color-accent) 68%, transparent))",
                              }
                        }
                        title={tip}
                      />
                    ) : null}
                  </div>
                  <span className="h-3 text-[9px] leading-3 whitespace-nowrap text-muted-foreground tabular-nums">
                    {showLabel(index) ? label : ""}
                  </span>
                </div>
              );
            })}
          </div>
        ) : (
          <div className="flex h-28 flex-1 items-center justify-center rounded-lg border border-dashed border-border text-[11px] text-muted-foreground">
            {isCost
              ? reportedTurns > 0
                ? "Reported cost is $0.00 for this period."
                : "No cost was reported in this period."
              : "No tokens were used in this period."}
          </div>
        )}
      </div>
      {hasMissingCost ? (
        <p className="text-[10px] text-muted-foreground">
          {
            "Bars sum only the turns that reported a cost; zero-dollar buckets have no bar height."
          }
        </p>
      ) : null}
    </section>
  );
}

function UsageReport({
  data,
  view,
  days,
  projects,
  granularity,
  onGranularityChange,
}: {
  data: UsageSummary;
  view: UsageView;
  days: number;
  projects: Project[];
  granularity: Granularity;
  onGranularityChange: (granularity: Granularity) => void;
}) {
  const buckets = granularity === "weekly" ? data.weekly : data.daily;
  const hasTrend = data.daily.length > 0 || data.weekly.length > 0;
  const anyMissingGroup = [
    ...data.providers,
    ...data.models,
    ...data.projects,
  ].some((group) => group.cost.missing_turns > 0);
  const legend =
    view === "cost"
      ? `Bars rank reported cost · % is share of reported cost${anyMissingGroup ? " · missing rows have no bar" : ""}`
      : "Bars rank tokens · % is share of tokens";
  const totalTokens = finiteNonNegative(data.totals.total_tokens);
  const reportedCost =
    Number.isFinite(data.cost.reported_usd) && data.cost.reported_usd > 0
      ? data.cost.reported_usd
      : 0;

  return (
    <div className="mt-4 flex flex-col gap-4">
      <UsageHero data={data} view={view} />
      {hasTrend ? (
        <UsageTrend
          data={data}
          buckets={buckets}
          granularity={granularity}
          view={view}
          onGranularityChange={onGranularityChange}
        />
      ) : null}
      <div className="flex flex-wrap items-baseline gap-2">
        <h2 className="text-[10px] font-semibold tracking-wider text-muted-foreground uppercase">
          Distribution
        </h2>
        <span className="ml-auto text-[10px] text-muted-foreground">
          {legend}
        </span>
      </div>
      <div className="grid grid-cols-[repeat(auto-fit,minmax(225px,1fr))] items-start gap-2.5">
        <UsageCard
          title="Providers"
          groups={data.providers}
          label={(key) => key}
          view={view}
          totalTokens={totalTokens}
          reportedCost={reportedCost}
        />
        <UsageCard
          title="Models"
          groups={data.models}
          label={(key) => key}
          view={view}
          totalTokens={totalTokens}
          reportedCost={reportedCost}
        />
        <UsageCard
          title="Projects"
          groups={data.projects}
          label={(key) => projectLabel(key, projects)}
          view={view}
          totalTokens={totalTokens}
          reportedCost={reportedCost}
        />
      </div>
      <p className="my-0.5 text-[10.5px] leading-relaxed text-muted-foreground">
        {`Usage covers the trailing ${days} days across every project on this host. Per-group costs are shown only when every included turn reports one; the cost total sums the turns that reported one.`}
      </p>
    </div>
  );
}

/**
 * Host-wide usage for one trailing period: a summary hero, a token or cost
 * trend, and provider, model and project distribution cards. Cost totals show
 * reported partial sums when some turns omitted a cost, and never invent one.
 */
export function UsagePanel({
  hostId,
  projects,
  http,
  onBack,
}: UsagePanelProps) {
  const [days, setDays] = useState<number>(DEFAULT_PERIOD);
  const [view, setView] = useState<UsageView>("overview");
  const [granularityOverride, setGranularityOverride] =
    useState<Granularity | null>(null);
  const available = typeof http.getUsage === "function";
  const query = useQuery({
    queryKey: [hostId, "usage", "list", days],
    queryFn: async () => {
      const raw = (await http.getUsage?.(days)) as UsageSummary;
      return normalizeUsage(raw);
    },
    enabled: available,
  });

  const data = query.data;
  const empty =
    data !== undefined &&
    data.totals.total_tokens === 0 &&
    data.providers.length === 0 &&
    data.models.length === 0 &&
    data.projects.length === 0;
  const granularity: Granularity =
    granularityOverride ?? (days === 90 ? "weekly" : "daily");

  const selectPeriod = (period: number) => {
    setDays(period);
    setGranularityOverride(null);
  };

  return (
    <section
      aria-label="Usage"
      className="flex h-full min-h-0 flex-col overflow-y-auto bg-background p-5"
    >
      <div className="flex flex-wrap items-center gap-2.5">
        <Button
          size="sm"
          variant="ghost"
          aria-label="Back"
          className="-ml-1"
          onClick={onBack}
        >
          <ArrowLeft aria-hidden="true" className="size-4" />
          Back
        </Button>
        <div className="min-w-0">
          <h1 className="text-[17px] font-semibold tracking-tight">Usage</h1>
          <p className="mt-0.5 text-[11px] text-muted-foreground">
            Host-wide tokens and cost · Last {days} days
          </p>
        </div>
        <div className="ml-auto flex flex-wrap items-center gap-0.5">
          {PERIODS.map((period) => (
            <Button
              key={period}
              size="sm"
              variant="ghost"
              className={cn(
                "text-[11.5px]",
                days === period &&
                  "bg-surface-muted font-medium text-foreground",
              )}
              aria-label={`Last ${period} days`}
              aria-pressed={days === period}
              onClick={() => selectPeriod(period)}
            >
              Last {period} days
            </Button>
          ))}
        </div>
      </div>

      <div className="mt-3 flex flex-wrap items-center gap-2.5">
        <div
          role="tablist"
          aria-label="Usage view"
          className="flex w-fit items-center gap-0.5 rounded-lg border border-border bg-surface-muted p-0.5"
        >
          {VIEW_TABS.map((tab) => {
            const selected = view === tab.id;
            return (
              <button
                key={tab.id}
                type="button"
                role="tab"
                aria-selected={selected}
                className={cn(
                  "cursor-pointer rounded-md px-2.5 py-1 text-[11.5px] transition-colors",
                  "focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus",
                  selected
                    ? "bg-surface-raised font-medium text-foreground shadow-sm"
                    : "text-muted-foreground hover:text-foreground",
                )}
                onClick={() => setView(tab.id)}
              >
                {tab.label}
              </button>
            );
          })}
        </div>
        <span className="ml-auto text-[10.5px] text-muted-foreground">
          Cost comes from each turn's reported usage
        </span>
      </div>

      {!available ? (
        <StatePanel
          icon={<TriangleAlert aria-hidden="true" className="size-5" />}
          title="Usage is unavailable on this host."
        >
          <p>
            This host does not expose usage reporting, so there is nothing to
            show here.
          </p>
        </StatePanel>
      ) : query.isError ? (
        <StatePanel
          icon={<TriangleAlert aria-hidden="true" className="size-5" />}
          title="Usage is unavailable on this host."
          action={
            <Button
              size="sm"
              variant="secondary"
              onClick={() => void query.refetch()}
            >
              Try again
            </Button>
          }
        >
          <p>
            The host did not answer the usage read. Pull requests and issues are
            unaffected.
          </p>
        </StatePanel>
      ) : query.isPending ? (
        <UsageSkeleton />
      ) : empty || !data ? (
        <StatePanel
          icon={<ChartColumn aria-hidden="true" className="size-5" />}
          title={`No usage in the last ${days} days.`}
        >
          <p>
            Start a session on this host and token and cost totals will appear
            here.
          </p>
        </StatePanel>
      ) : (
        <UsageReport
          data={data}
          view={view}
          days={days}
          projects={projects}
          granularity={granularity}
          onGranularityChange={setGranularityOverride}
        />
      )}
    </section>
  );
}
