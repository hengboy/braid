import type {
  PluginListResponse,
  Project,
  TurnUsage,
  UsageBucket,
  UsageCost,
  UsageGroup,
  UsageSource,
  UsageSourceUsage,
  UsageSummary,
} from "@braid/protocol-ts";
import { useQuery } from "@tanstack/react-query";
import { ArrowLeft, ChartColumn, TriangleAlert } from "lucide-react";
import { type ReactNode, useState } from "react";
import { Button } from "@/components/ui/button";
import { Skeleton } from "@/components/ui/skeleton";
import { type Translate, useT } from "@/lib/i18n";
import { projectLabel } from "@/lib/projects";
import { formatTokenCount, formatTokenNumber } from "@/lib/usage";
import { cn } from "@/lib/utils";
import { isPluginActive } from "../plugins";
import {
  type ProviderQuotaHttp,
  ProviderQuotaSection,
} from "../provider-quota";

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
type UsageSourceFilter = "all" | "main_session" | "agent_team";

/** Qualified key of the hot-pluggable Agent Team plugin. */
const AGENT_TEAM_PLUGIN_KEY = "braid.agent-team";

const VIEW_TABS: { id: UsageView; label: string }[] = [
  { id: "overview", label: "Overview" },
  { id: "cost", label: "Cost" },
  { id: "tokens", label: "Tokens" },
];

const GRANULARITY_TABS: { id: Granularity; label: string }[] = [
  { id: "daily", label: "Daily" },
  { id: "weekly", label: "Weekly" },
];

const SOURCE_TABS: { id: UsageSourceFilter; label: string }[] = [
  { id: "all", label: "All chains" },
  { id: "main_session", label: "Main Session only" },
  { id: "agent_team", label: "Agent Team only" },
];

export type ToolHttp = {
  getUsage?: (days?: number) => Promise<UsageSummary>;
  /** Plugin list read used to detect the Agent Team plugin when no prop is supplied. */
  listPlugins?: () => Promise<PluginListResponse>;
} & ProviderQuotaHttp;

export type UsagePanelProps = {
  hostId: string;
  /** Visible projects of the active host, used for project labels. */
  projects: Project[];
  http: ToolHttp;
  /** Whether this host is the local embedded host that can read CLI quotas. */
  localOnly?: boolean;
  /**
   * Whether the `braid.agent-team` plugin is active. When omitted, the panel
   * reads the host plugin list if the client exposes it.
   */
  agentTeamPluginEnabled?: boolean;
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

function emptyTurnUsage(): TurnUsage {
  return {
    input_tokens: 0,
    output_tokens: 0,
    total_tokens: 0,
    cost_usd: null,
  };
}

function normalizeGroupCost(
  usage: TurnUsage,
  cost: UsageCost | undefined,
): UsageCost {
  if (cost) {
    return normalizeCost(cost);
  }
  const costUsd = usage.cost_usd;
  return typeof costUsd === "number" && Number.isFinite(costUsd)
    ? { reported_usd: costUsd, reported_turns: 1, missing_turns: 0 }
    : { reported_usd: 0, reported_turns: 0, missing_turns: 1 };
}

function normalizeGroup(group: UsageGroup): UsageGroup {
  return {
    ...group,
    cost: normalizeGroupCost(group.usage, group.cost),
  };
}

function normalizeSourceUsage(source: UsageSourceUsage): UsageSourceUsage {
  const usage = source.usage ?? emptyTurnUsage();
  return {
    ...source,
    usage,
    cost: normalizeGroupCost(usage, source.cost),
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
  const sources = Array.isArray(raw.sources)
    ? raw.sources.map(normalizeSourceUsage)
    : [];
  const byAgent = Array.isArray(raw.by_agent)
    ? raw.by_agent.map(normalizeGroup)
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
    sources,
    by_agent: byAgent,
    daily: Array.isArray(raw.daily) ? raw.daily : [],
    weekly: Array.isArray(raw.weekly) ? raw.weekly : [],
  };
}

function finiteNonNegative(value: number): number {
  return Number.isFinite(value) && value > 0 ? value : 0;
}

function hasUsageActivity(
  usage: TurnUsage | null | undefined,
  cost?: UsageCost,
): boolean {
  if (!usage) {
    return false;
  }
  const reportedCost =
    typeof usage.cost_usd === "number" &&
    Number.isFinite(usage.cost_usd) &&
    usage.cost_usd > 0;
  const costCoverage =
    cost !== undefined &&
    (finiteNonNegative(cost.reported_usd) > 0 ||
      finiteNonNegative(cost.reported_turns) > 0 ||
      finiteNonNegative(cost.missing_turns) > 0);
  return (
    finiteNonNegative(usage.total_tokens) > 0 ||
    finiteNonNegative(usage.input_tokens) > 0 ||
    finiteNonNegative(usage.output_tokens) > 0 ||
    reportedCost ||
    costCoverage
  );
}

/**
 * Whether a summary carries historical Agent Team usage. The panel keeps
 * source filtering and the BY AGENT card visible for this history even after
 * the Agent Team plugin is disabled.
 */
export function hasAgentTeamHistory(data: UsageSummary): boolean {
  const teamSource = data.sources.find(
    (entry) => entry.source === "agent_team",
  );
  if (teamSource && hasUsageActivity(teamSource.usage, teamSource.cost)) {
    return true;
  }
  return data.by_agent.some((group) => group.key !== "main_session");
}

function sourceEntry(
  data: UsageSummary,
  source: Exclude<UsageSource, "unknown">,
): UsageSourceUsage | undefined {
  return data.sources.find((entry) => entry.source === source);
}

function scopedSummaryForSource(
  data: UsageSummary,
  source: Exclude<UsageSource, "unknown">,
): UsageSummary {
  const entry = sourceEntry(data, source);
  const usage = entry?.usage ?? emptyTurnUsage();
  const cost = entry?.cost ?? {
    reported_usd: 0,
    reported_turns: 0,
    missing_turns: 0,
  };
  return {
    ...data,
    totals: usage,
    cost,
    providers: [],
    models: [],
    projects: [],
    sources: data.sources,
    by_agent: data.by_agent.filter((group) =>
      source === "main_session"
        ? group.key === "main_session"
        : group.key !== "main_session",
    ),
    daily: [],
    weekly: [],
  };
}

function sourceFilterLabel(
  source: Exclude<UsageSource, "unknown">,
  t: Translate,
): string {
  return source === "main_session" ? t("Main Session") : t("Agent Team");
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

function formatDay(date: Date, t: Translate): string {
  return t("{month} {day}", {
    month: t(MONTHS[date.getUTCMonth()] ?? ""),
    day: date.getUTCDate(),
  });
}

function formatRange(start: Date, end: Date, t: Translate): string {
  if (start.getTime() === end.getTime()) {
    return formatDay(start, t);
  }
  if (
    start.getUTCFullYear() === end.getUTCFullYear() &&
    start.getUTCMonth() === end.getUTCMonth()
  ) {
    return t("{start}–{day}", {
      start: formatDay(start, t),
      day: end.getUTCDate(),
    });
  }
  return t("{start}–{end}", {
    start: formatDay(start, t),
    end: formatDay(end, t),
  });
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

function missingTurnsTitle(turns: number, t: Translate): string {
  if (turns <= 0) {
    return t("No cost reported for these turns");
  }
  return turns === 1
    ? t("1 turn missing cost")
    : t("{turns} turns missing cost", { turns });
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
  const t = useT();
  return (
    <div className="mt-4 flex flex-col gap-3.5" aria-busy="true">
      <span className="sr-only">{t("Loading usage…")}</span>
      <div className="grid grid-cols-2 gap-px overflow-hidden rounded-card border border-border bg-border">
        <Skeleton className="h-[82px] bg-surface-muted" />
        <Skeleton className="h-[82px] bg-surface-muted" />
      </div>
      <Skeleton className="h-[168px] rounded-card border border-border bg-surface-muted" />
      <div className="grid grid-cols-[repeat(auto-fit,minmax(225px,1fr))] gap-2.5">
        <Skeleton className="h-[188px] rounded-card border border-border bg-surface-muted" />
        <Skeleton className="h-[188px] rounded-card border border-border bg-surface-muted" />
        <Skeleton className="h-[188px] rounded-card border border-border bg-surface-muted" />
      </div>
    </div>
  );
}

function UsageHero({ data, view }: { data: UsageSummary; view: UsageView }) {
  const t = useT();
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
      ? t("{missing} of {total} providers missing cost", {
          missing: missingProviders,
          total: providerCount,
        })
      : missingTurns > 0
        ? t("{turns} turns missing cost", { turns: missingTurns })
        : t("No cost was reported for this period");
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
            {t("Total tokens")}
          </span>
          <span className="text-[25px] leading-tight font-semibold tracking-tight tabular-nums">
            {formatTokenNumber(totalTokens)}{" "}
            <small className="text-xs font-medium tracking-normal text-muted-foreground">
              {t("tokens")}
            </small>
          </span>
          <span className="text-[10.5px] tabular-nums text-muted-foreground">
            {t("in {input} · out {output}", {
              input: formatTokenNumber(inputTokens),
              output: formatTokenNumber(outputTokens),
            })}
          </span>
        </div>
      ) : null}
      {showCost ? (
        <div className="flex min-w-0 flex-col gap-1 bg-surface px-4 py-3.5">
          <span className="text-[9.5px] tracking-wider text-muted-foreground uppercase">
            {t("Cost")}
          </span>
          {completeCost !== null ? (
            <>
              <span className="text-[25px] leading-tight font-semibold tracking-tight tabular-nums">
                {completeCost}
              </span>
              <span className="text-[10.5px] tabular-nums text-muted-foreground">
                {providerCount > 0
                  ? t("All {count} providers reported a cost", {
                      count: providerCount,
                    })
                  : t("All turns reported a cost")}
              </span>
            </>
          ) : hasReportedCost ? (
            <>
              <span className="text-[25px] leading-tight font-semibold tracking-tight tabular-nums">
                {formatUsdValue(reportedCost)}{" "}
                <small className="text-xs font-medium tracking-normal text-muted-foreground">
                  {t("reported")}
                </small>
              </span>
              <span className="text-[10.5px] tabular-nums text-muted-foreground">
                <span className="text-warning">{t("Partial")}</span>
                {t(" · {detail}", { detail: missingExplanation })}
              </span>
            </>
          ) : (
            <>
              <span className="text-[17px] font-semibold tracking-normal text-warning">
                {t("Unavailable")}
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
  const t = useT();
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
          title={missingTurnsTitle(costState.missingTurns, t)}
        >
          {t("{amount} reported", {
            amount: formatUsdValue(costState.amount),
          })}
        </span>
      );
    } else {
      topValue = (
        <span
          className="text-[10.5px] font-normal text-warning"
          title={t("No cost reported for these turns")}
        >
          {t("Cost unavailable")}
        </span>
      );
    }
  } else {
    topValue = (
      <span className="tabular-nums">{formatTokenCount(tokens, t)}</span>
    );
  }

  let subLeft: ReactNode;
  if (isCost) {
    subLeft = <span className="truncate">{formatTokenCount(tokens, t)}</span>;
  } else if (view === "overview") {
    if (costState.kind === "complete") {
      subLeft = (
        <span className="truncate">{formatUsdValue(costState.amount)}</span>
      );
    } else if (costState.kind === "partial") {
      subLeft = (
        <span
          className="truncate text-warning"
          title={missingTurnsTitle(costState.missingTurns, t)}
        >
          {t("{amount} reported", {
            amount: formatUsdValue(costState.amount),
          })}
        </span>
      );
    } else {
      subLeft = (
        <span
          className="truncate text-warning"
          title={t("No cost reported for these turns")}
        >
          {t("Cost unavailable")}
        </span>
      );
    }
  } else {
    subLeft = (
      <span className="truncate">
        {t("in {input} · out {output}", {
          input: formatTokenNumber(inputTokens),
          output: formatTokenNumber(outputTokens),
        })}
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
  const t = useT();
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
      return formatDay(start, t);
    }
    const weekEnd = addDays(start, 6);
    const clampedStart =
      dailyStart && dailyStart.getTime() > start.getTime() ? dailyStart : start;
    const clampedEnd =
      dailyEnd && dailyEnd.getTime() < weekEnd.getTime() ? dailyEnd : weekEnd;
    const end =
      clampedEnd.getTime() < clampedStart.getTime() ? clampedStart : clampedEnd;
    return formatRange(clampedStart, end, t);
  };
  // Weekly labels clamp to the period's daily keys; fall back to week bounds
  // when an older host only returns weekly buckets.
  const rangeLabel =
    dailyStart && dailyEnd
      ? formatRange(dailyStart, dailyEnd, t)
      : buckets.length > 0
        ? formatRange(
            parseDayKey(buckets[0].key),
            addDays(
              parseDayKey(buckets[buckets.length - 1].key),
              granularity === "weekly" ? 6 : 0,
            ),
            t,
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
  const granularityLabel = granularity === "daily" ? t("Daily") : t("Weekly");
  const metricLabel = isCost ? t("cost") : t("tokens");

  return (
    <section className="flex min-w-0 flex-col gap-2 rounded-card border border-border bg-surface px-3.5 py-2.5">
      <div className="flex flex-wrap items-center gap-2">
        <h3 className="text-[9.5px] font-semibold tracking-wider text-muted-foreground uppercase">
          {t("Trend")}
        </h3>
        <span className="text-[10.5px] text-muted-foreground">
          {t("{granularity} {metric} · {range}", {
            granularity: granularityLabel,
            metric: metricLabel,
            range: rangeLabel,
          })}
        </span>
        <div
          role="tablist"
          aria-label={t("Usage trend granularity")}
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
                {t(tab.label)}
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
                    ? t("{amount} reported ({turns} missing)", {
                        amount: formatUsdValue(reported),
                        turns: bucket.cost.missing_turns,
                      })
                    : t("cost unavailable")
                  : formatUsdValue(reported);
              const tip = t("{label} · {tokens} · {cost}", {
                label,
                tokens: formatTokenCount(tokens, t),
                cost: costTip,
              });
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
                ? t("Reported cost is $0.00 for this period.")
                : t("No cost was reported in this period.")
              : t("No tokens were used in this period.")}
          </div>
        )}
      </div>
      {hasMissingCost ? (
        <p className="text-[10px] text-muted-foreground">
          {t(
            "Bars sum only the turns that reported a cost; zero-dollar buckets have no bar height.",
          )}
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
  scope,
  showAgentTeam,
}: {
  data: UsageSummary;
  view: UsageView;
  days: number;
  projects: Project[];
  granularity: Granularity;
  onGranularityChange: (granularity: Granularity) => void;
  scope: UsageSourceFilter;
  showAgentTeam: boolean;
}) {
  const t = useT();
  const buckets = granularity === "weekly" ? data.weekly : data.daily;
  const hasTrend =
    scope === "all" && (data.daily.length > 0 || data.weekly.length > 0);
  const anyMissingGroup = [
    ...data.providers,
    ...data.models,
    ...data.projects,
    ...(showAgentTeam ? data.by_agent : []),
  ].some((group) => group.cost.missing_turns > 0);
  const legend =
    view === "cost"
      ? anyMissingGroup
        ? t(
            "Bars rank reported cost · % is share of reported cost · missing rows have no bar",
          )
        : t("Bars rank reported cost · % is share of reported cost")
      : t("Bars rank tokens · % is share of tokens");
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
          {t("Distribution")}
        </h2>
        <span className="ml-auto text-[10px] text-muted-foreground">
          {legend}
        </span>
      </div>
      <div className="grid grid-cols-[repeat(auto-fit,minmax(225px,1fr))] items-start gap-2.5">
        {showAgentTeam ? (
          <UsageCard
            title={t("By Agent")}
            groups={data.by_agent}
            label={(key) =>
              key === "main_session" ? t("Main Session") : `@${key}`
            }
            view={view}
            totalTokens={totalTokens}
            reportedCost={reportedCost}
          />
        ) : null}
        {scope === "all" ? (
          <>
            <UsageCard
              title={t("Providers")}
              groups={data.providers}
              label={(key) => key}
              view={view}
              totalTokens={totalTokens}
              reportedCost={reportedCost}
            />
            <UsageCard
              title={t("Models")}
              groups={data.models}
              label={(key) => key}
              view={view}
              totalTokens={totalTokens}
              reportedCost={reportedCost}
            />
            <UsageCard
              title={t("Projects")}
              groups={data.projects}
              label={(key) => projectLabel(key, projects, t("No Project"))}
              view={view}
              totalTokens={totalTokens}
              reportedCost={reportedCost}
            />
          </>
        ) : null}
      </div>
      {scope === "all" ? (
        <p className="my-0.5 text-[10.5px] leading-relaxed text-muted-foreground">
          {t(
            "Usage covers the trailing {days} days across every project on this host. Per-group costs are shown only when every included turn reports one; the cost total sums the turns that reported one.",
            { days },
          )}
        </p>
      ) : (
        <p className="my-0.5 text-[10.5px] leading-relaxed text-muted-foreground">
          {t(
            "Totals and per-agent cost reflect the selected source. Trend and provider, model and project breakdown are shown under All chains.",
          )}
        </p>
      )}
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
  localOnly = true,
  agentTeamPluginEnabled,
  onBack,
}: UsagePanelProps) {
  const t = useT();
  const [days, setDays] = useState<number>(DEFAULT_PERIOD);
  const [view, setView] = useState<UsageView>("overview");
  const [granularityOverride, setGranularityOverride] =
    useState<Granularity | null>(null);
  const [sourceScope, setSourceScope] = useState<UsageSourceFilter>("all");
  const available = typeof http.getUsage === "function";
  const query = useQuery({
    queryKey: [hostId, "usage", "list", days],
    queryFn: async () => {
      const raw = (await http.getUsage?.(days)) as UsageSummary;
      return normalizeUsage(raw);
    },
    enabled: available,
  });
  const pluginsQuery = useQuery({
    queryKey: [hostId, "usage", "agent-team-plugin"],
    queryFn: async () => {
      const response = await http.listPlugins!();
      return response.plugins;
    },
    enabled:
      agentTeamPluginEnabled === undefined &&
      typeof http.listPlugins === "function",
  });
  const pluginEnabled =
    agentTeamPluginEnabled ??
    (pluginsQuery.data
      ? isPluginActive(pluginsQuery.data, AGENT_TEAM_PLUGIN_KEY)
      : false);

  const data = query.data;
  const showAgentTeam =
    data !== undefined && (pluginEnabled || hasAgentTeamHistory(data));
  const effectiveScope: UsageSourceFilter = showAgentTeam ? sourceScope : "all";
  const scopedEntry =
    data !== undefined && effectiveScope !== "all"
      ? sourceEntry(data, effectiveScope)
      : undefined;
  const reportData =
    data !== undefined && effectiveScope !== "all"
      ? scopedSummaryForSource(data, effectiveScope)
      : data;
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
      aria-label={t("Usage")}
      className="flex h-full min-h-0 flex-col overflow-y-auto bg-background p-5"
    >
      <div className="flex flex-wrap items-center gap-2.5">
        <Button
          size="sm"
          variant="ghost"
          aria-label={t("Back")}
          className="-ml-1"
          onClick={onBack}
        >
          <ArrowLeft aria-hidden="true" className="size-4" />
          {t("Back")}
        </Button>
        <div className="min-w-0">
          <h1 className="text-[17px] font-semibold tracking-tight">
            {t("Usage")}
          </h1>
          <p className="mt-0.5 text-[11px] text-muted-foreground">
            {t("Host-wide tokens and cost · Last {days} days", { days })}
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
              aria-label={t("Last {period} days", { period })}
              aria-pressed={days === period}
              onClick={() => selectPeriod(period)}
            >
              {t("Last {period} days", { period })}
            </Button>
          ))}
        </div>
      </div>

      <div className="mt-3 flex flex-wrap items-center gap-2.5">
        {showAgentTeam ? (
          <div
            role="tablist"
            aria-label={t("Usage source")}
            className="flex w-fit items-center gap-0.5 rounded-lg border border-border bg-surface-muted p-0.5"
          >
            {SOURCE_TABS.map((tab) => {
              const selected = effectiveScope === tab.id;
              return (
                <button
                  key={tab.id}
                  type="button"
                  role="tab"
                  aria-selected={selected}
                  data-usage-source={tab.id}
                  className={cn(
                    "cursor-pointer rounded-md px-2.5 py-1 text-[11.5px] transition-colors",
                    "focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus",
                    selected
                      ? "bg-surface-raised font-medium text-foreground shadow-sm"
                      : "text-muted-foreground hover:text-foreground",
                  )}
                  onClick={() => setSourceScope(tab.id)}
                >
                  {t(tab.label)}
                </button>
              );
            })}
          </div>
        ) : null}
        <div
          role="tablist"
          aria-label={t("Usage view")}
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
                {t(tab.label)}
              </button>
            );
          })}
        </div>
        <span className="ml-auto text-[10.5px] text-muted-foreground">
          {t("Cost comes from each turn's reported usage")}
        </span>
      </div>

      {!available ? (
        <StatePanel
          icon={<TriangleAlert aria-hidden="true" className="size-5" />}
          title={t("Usage is unavailable on this host.")}
        >
          <p>
            {t(
              "This host does not expose usage reporting, so there is nothing to show here.",
            )}
          </p>
        </StatePanel>
      ) : query.isError ? (
        <StatePanel
          icon={<TriangleAlert aria-hidden="true" className="size-5" />}
          title={t("Usage is unavailable on this host.")}
          action={
            <Button
              size="sm"
              variant="secondary"
              onClick={() => void query.refetch()}
            >
              {t("Try again")}
            </Button>
          }
        >
          <p>
            {t(
              "The host did not answer the usage read. Pull requests and issues are unaffected.",
            )}
          </p>
        </StatePanel>
      ) : query.isPending ? (
        <UsageSkeleton />
      ) : empty || !data ? (
        <StatePanel
          icon={<ChartColumn aria-hidden="true" className="size-5" />}
          title={t("No usage in the last {days} days.", { days })}
        >
          <p>
            {t(
              "Start a session on this host and token and cost totals will appear here.",
            )}
          </p>
        </StatePanel>
      ) : effectiveScope !== "all" && !scopedEntry ? (
        <StatePanel
          icon={<ChartColumn aria-hidden="true" className="size-5" />}
          title={t("No usage from {source} in the last {days} days.", {
            source: sourceFilterLabel(effectiveScope, t),
            days,
          })}
        >
          <p>{t("Switch back to All chains to see the host total.")}</p>
        </StatePanel>
      ) : (
        <UsageReport
          data={reportData ?? data}
          view={view}
          days={days}
          projects={projects}
          granularity={granularity}
          onGranularityChange={setGranularityOverride}
          scope={effectiveScope}
          showAgentTeam={showAgentTeam}
        />
      )}

      <ProviderQuotaSection
        hostId={hostId}
        http={http}
        localOnly={localOnly !== false}
      />
    </section>
  );
}
