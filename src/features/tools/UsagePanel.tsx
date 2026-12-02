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

/** Trailing periods the usage page offers, in days. */
const PERIODS = [7, 30, 90] as const;
const DEFAULT_PERIOD = 30;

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

/** A finite cost renders as dollars; an absent or mixed cost renders nothing. */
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

/** One provider, model or project row. Cost is omitted for a mixed group. */
function UsageRow({ label, usage }: { label: string; usage: TurnUsage }) {
  const cost = formatCost(usage.cost_usd);
  return (
    <li className="flex items-center justify-between gap-3 py-1">
      <span className="min-w-0 truncate">{label}</span>
      <span className="shrink-0 tabular-nums text-muted-foreground">
        {formatCount(usage.total_tokens)}
        {cost ? ` · ${cost}` : ""}
      </span>
    </li>
  );
}

function UsageGroupList({
  title,
  groups,
  label,
}: {
  title: string;
  groups: UsageGroup[];
  label: (key: string) => string;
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
          />
        ))}
      </ul>
    </section>
  );
}

/**
 * Host-wide token and cost usage for one trailing period, grouped by provider,
 * model and project. A group whose turns do not all report a cost carries a
 * null total, which this page omits instead of showing a partial or zero sum.
 */
export function UsagePanel({
  hostId,
  projects,
  http,
  onBack,
}: UsagePanelProps) {
  const [days, setDays] = useState<number>(DEFAULT_PERIOD);
  const getUsage = http.getUsage;
  const available = typeof getUsage === "function";
  const query = useQuery({
    queryKey: [hostId, "usage", "list", days],
    queryFn: () => getUsage?.(days) as Promise<UsageSummary>,
    enabled: available,
  });

  const data = query.data;
  const empty =
    data !== undefined &&
    data.totals.total_tokens === 0 &&
    data.providers.length === 0 &&
    data.models.length === 0 &&
    data.projects.length === 0;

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
            <div>
              <dt className="text-xs text-muted-foreground">Total</dt>
              <dd className="tabular-nums">
                {formatCount(data.totals.total_tokens)}
              </dd>
            </div>
            {formatCost(data.totals.cost_usd) ? (
              <div>
                <dt className="text-xs text-muted-foreground">Cost</dt>
                <dd className="tabular-nums">
                  {formatCost(data.totals.cost_usd)}
                </dd>
              </div>
            ) : null}
          </dl>
          {data.providers.length > 0 ? (
            <UsageGroupList
              title="Providers"
              groups={data.providers}
              label={(key) => key}
            />
          ) : null}
          {data.models.length > 0 ? (
            <UsageGroupList
              title="Models"
              groups={data.models}
              label={(key) => key}
            />
          ) : null}
          {data.projects.length > 0 ? (
            <UsageGroupList
              title="Projects"
              groups={data.projects}
              label={(key) => projectLabel(key, projects)}
            />
          ) : null}
        </div>
      )}
    </section>
  );
}
