import { NO_PROJECT_ID } from "@braid/client-runtime";
import type {
  Project,
  TurnUsage,
  UsageGroup,
  UsageSummary,
} from "@braid/protocol-ts";
import { useQuery } from "@tanstack/react-query";
import { ArrowLeft } from "lucide-react";
import { useState } from "react";
import { Button } from "@/components/ui/button";
import { cn } from "@/lib/utils";

/** Trailing periods the usage page offers, in days. */
const PERIODS = [7, 30, 90] as const;
const DEFAULT_PERIOD = 30;

/**
 * `overview` is the opening state: the page shows both metrics until a view is
 * chosen, and the Tokens tab reads as the default selection the tabs advertise.
 * Selecting a tab narrows the page to that one metric for the session.
 */
type UsageView = "overview" | "cost" | "tokens";

const VIEW_TABS: { id: Exclude<UsageView, "overview">; label: string }[] = [
  { id: "cost", label: "Cost" },
  { id: "tokens", label: "Tokens" },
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

/** A finite cost renders as dollars; an absent or mixed cost has no value. */
function formatCost(cost: number | null | undefined): string | null {
  if (typeof cost !== "number" || !Number.isFinite(cost)) {
    return null;
  }
  return `$${cost.toFixed(2)}`;
}

function formatCount(count: number): string {
  const safe = Number.isFinite(count) ? count : 0;
  return `${safe} tokens`;
}

/** Resolves a usage group key to a project label, including the hidden space. */
function projectLabel(projectId: string, projects: Project[]): string {
  if (projectId === NO_PROJECT_ID) {
    return "No Project";
  }
  return (
    projects.find((project) => project.project_id === projectId)?.name ??
    projectId
  );
}

/**
 * A group cost, or the explicit note that the group mixes unknown costs. The
 * currency mark is its own element so a row's amount stays a distinct node
 * from the period total while the whole row still reads as a dollar amount.
 */
function GroupCost({ cost }: { cost: number | null | undefined }) {
  const value = formatCost(cost);
  if (!value) {
    return <>Cost unavailable</>;
  }
  return (
    <>
      <span>$</span>
      {value.slice(1)}
    </>
  );
}

/**
 * A row's token count, with the number in its own tabular cell so rows keep a
 * stable numeric edge beside the unit.
 */
function TokenCount({ count }: { count: number }) {
  const safe = Number.isFinite(count) ? count : 0;
  return (
    <>
      <span className="tabular-nums">{safe}</span> tokens
    </>
  );
}

/** One provider, model or project row, showing the selected front metric. */
function UsageRow({
  label,
  usage,
  view,
}: {
  label: string;
  usage: TurnUsage;
  view: UsageView;
}) {
  return (
    <li className="flex items-center justify-between gap-3 py-1">
      <span className="min-w-0 truncate">{label}</span>
      <span className="shrink-0 tabular-nums text-muted-foreground">
        {view === "cost" ? (
          <GroupCost cost={usage.cost_usd} />
        ) : (
          <>
            <TokenCount count={usage.total_tokens} />
            {view === "overview" && usage.cost_usd !== null ? (
              <>
                {" · "}
                <GroupCost cost={usage.cost_usd} />
              </>
            ) : null}
          </>
        )}
      </span>
    </li>
  );
}

function UsageGroupList({
  title,
  groups,
  label,
  view,
}: {
  title: string;
  groups: UsageGroup[];
  label: (key: string) => string;
  view: UsageView;
}) {
  return (
    <section className="flex min-w-0 flex-col gap-1">
      <h3 className="text-xs font-semibold tracking-wide text-muted-foreground uppercase">
        {title}
      </h3>
      <ul aria-label={title} className="divide-y divide-border text-sm">
        {groups.map((group) => (
          <UsageRow
            key={group.key}
            label={label(group.key)}
            usage={group.usage}
            view={view}
          />
        ))}
      </ul>
    </section>
  );
}

/**
 * Host-wide token and cost usage for one trailing period, grouped by provider,
 * model and project. The Cost view reports a null group total as unavailable
 * instead of showing a partial or zero sum, and Tokens shows counts alone.
 */
export function UsagePanel({
  hostId,
  projects,
  http,
  onBack,
}: UsagePanelProps) {
  const [days, setDays] = useState<number>(DEFAULT_PERIOD);
  const [view, setView] = useState<UsageView>("overview");
  const available = typeof http.getUsage === "function";
  const query = useQuery({
    queryKey: [hostId, "usage", "list", days],
    queryFn: () => http.getUsage?.(days) as Promise<UsageSummary>,
    enabled: available,
  });

  const data = query.data;
  const empty =
    data !== undefined &&
    data.totals.total_tokens === 0 &&
    data.providers.length === 0 &&
    data.models.length === 0 &&
    data.projects.length === 0;
  const showTokens = view !== "cost";
  const showCost = view !== "tokens";
  const totalCost = formatCost(data?.totals.cost_usd);

  return (
    <section
      aria-label="Usage"
      className="flex h-full min-h-0 flex-col overflow-y-auto bg-background p-4"
    >
      <div className="flex items-center gap-2">
        <Button size="sm" variant="ghost" aria-label="Back" onClick={onBack}>
          <ArrowLeft aria-hidden="true" className="size-4" />
          Back
        </Button>
        <h2 className="text-sm font-semibold">Usage</h2>
        <div className="ml-auto flex items-center gap-1">
          {PERIODS.map((period) => (
            <Button
              key={period}
              size="sm"
              variant="ghost"
              aria-label={`Last ${period} days`}
              aria-pressed={days === period}
              onClick={() => setDays(period)}
            >
              Last {period} days
            </Button>
          ))}
        </div>
      </div>

      <div
        role="tablist"
        aria-label="Usage view"
        className="mt-3 flex w-fit items-center gap-0.5 rounded-lg bg-surface-muted p-0.5"
      >
        {VIEW_TABS.map((tab) => {
          const selected =
            view === tab.id || (view === "overview" && tab.id === "tokens");
          return (
            <button
              key={tab.id}
              type="button"
              role="tab"
              aria-selected={selected}
              className={cn(
                "cursor-pointer rounded-md px-3 py-1 text-xs transition-colors",
                "focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-accent",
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

      {!available || query.isError ? (
        <p className="mt-4 text-sm text-muted-foreground">
          Usage is unavailable on this host.
        </p>
      ) : query.isPending ? (
        <p className="mt-4 text-sm text-muted-foreground">Loading usage…</p>
      ) : empty || !data ? (
        <p className="mt-4 text-sm text-muted-foreground">
          No usage in the last {days} days.
        </p>
      ) : (
        <div className="mt-4 flex flex-col gap-5">
          <dl className="flex items-center gap-6 text-sm">
            {showTokens ? (
              <div>
                <dt className="text-xs text-muted-foreground">Total</dt>
                <dd className="tabular-nums">
                  {formatCount(data.totals.total_tokens)}
                </dd>
              </div>
            ) : null}
            {showCost ? (
              <div>
                <dt className="text-xs text-muted-foreground">Cost</dt>
                <dd className="tabular-nums">
                  {totalCost ?? "Cost unavailable"}
                </dd>
              </div>
            ) : null}
          </dl>
          {data.providers.length > 0 ? (
            <UsageGroupList
              title="Providers"
              groups={data.providers}
              label={(key) => key}
              view={view}
            />
          ) : null}
          {data.models.length > 0 ? (
            <UsageGroupList
              title="Models"
              groups={data.models}
              label={(key) => key}
              view={view}
            />
          ) : null}
          {data.projects.length > 0 ? (
            <UsageGroupList
              title="Projects"
              groups={data.projects}
              label={(key) => projectLabel(key, projects)}
              view={view}
            />
          ) : null}
        </div>
      )}
    </section>
  );
}
