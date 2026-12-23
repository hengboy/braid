import type { Project } from "@braid/protocol-ts";
import { ArrowLeft, ExternalLink } from "lucide-react";
import type { MouseEvent, ReactNode } from "react";
import { Button } from "@/components/ui/button";
import { useT } from "@/lib/i18n";
import { projectLabel } from "@/lib/projects";
import { isHttpUrl } from "@/lib/url";
import { cn } from "@/lib/utils";
import { ProjectColorDot } from "./toolListToolbar";
import {
  MILESTONE_EVENT_KINDS,
  TOOL_EVENT_LABEL_KEYS,
  type ToolEvent,
} from "./toolWorkflow";

/** Equally-styled stage filter row shared by both tool pages. */
export function ToolStageFilters<T extends string>({
  stages,
  labels,
  value,
  onChange,
  label,
}: {
  stages: readonly T[];
  labels: Record<T, string>;
  value: T;
  onChange: (next: T) => void;
  label: string;
}) {
  return (
    <fieldset
      aria-label={label}
      className="m-0 mt-3 flex flex-wrap items-center gap-1 border-0 p-0"
    >
      {stages.map((stage) => {
        const active = value === stage;
        return (
          <button
            key={stage}
            type="button"
            aria-pressed={active}
            data-stage={stage}
            onClick={() => onChange(stage)}
            className={cn(
              "inline-flex h-7 cursor-pointer items-center rounded-full border px-2.5 text-xs font-medium transition-colors",
              "focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus",
              active
                ? "border-accent bg-accent/10 text-foreground"
                : "border-border bg-surface-raised text-muted-foreground hover:border-border-strong hover:text-foreground",
            )}
          >
            {labels[stage]}
          </button>
        );
      })}
    </fieldset>
  );
}

/** Shared back/title and project/title rows for the four Issue and PR detail screens. */
export function ToolDetailHeader({
  title,
  badges,
  projectId,
  projects,
  onBack,
  children,
}: {
  title: string;
  badges?: ReactNode;
  projectId: string;
  projects: Project[];
  onBack: () => void;
  children?: ReactNode;
}) {
  const t = useT();
  return (
    <>
      <div className="flex flex-wrap items-center gap-2">
        <Button size="sm" variant="ghost" onClick={onBack}>
          <ArrowLeft aria-hidden="true" className="size-4" />
          {t("Back to list")}
        </Button>
        <h2 className="text-sm font-semibold">{title}</h2>
        {badges}
      </div>
      <div className="flex flex-wrap items-center gap-2">
        <span className="inline-flex items-center gap-1 text-xs text-muted-foreground">
          <ProjectColorDot projectId={projectId} />
          {projectLabel(projectId, projects)}
        </span>
        {children}
      </div>
    </>
  );
}

/** External issue/PR link that routes through the workbench session opener when available. */
export function ToolDetailLink({
  url,
  opener,
  children,
}: {
  url: string;
  opener?: ((url: string) => boolean) | null;
  children: ReactNode;
}) {
  const intercept = (event: MouseEvent<HTMLAnchorElement>, middle: boolean) => {
    if (
      (!middle || event.button === 1) &&
      opener &&
      isHttpUrl(url) &&
      opener(url)
    ) {
      event.preventDefault();
    }
  };
  return (
    <a
      href={url}
      target={opener ? undefined : "_blank"}
      rel="noopener noreferrer"
      onClick={(event) => intercept(event, false)}
      onAuxClick={(event) => intercept(event, true)}
      className="inline-flex min-w-0 items-center gap-1 text-sm font-medium hover:underline"
    >
      {children}
      <ExternalLink
        aria-hidden="true"
        className="size-3 shrink-0 text-muted-foreground"
      />
    </a>
  );
}

/** Clickable chip that jumps to the counterpart Issue or Pull request. */
export function CrossLinkChip({
  children,
  onClick,
  tone = "neutral",
}: {
  children: ReactNode;
  onClick: () => void;
  tone?: "neutral" | "accent";
}) {
  return (
    <button
      type="button"
      onClick={onClick}
      className={cn(
        "inline-flex cursor-pointer items-center gap-1 rounded-full border px-2 py-0.5 text-[11px] font-medium transition-colors",
        "focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus",
        tone === "accent"
          ? "border-accent/40 bg-accent/10 text-accent hover:bg-accent/15"
          : "border-border bg-surface-raised text-muted-foreground hover:border-border-strong hover:text-foreground",
      )}
    >
      {children}
    </button>
  );
}

/** Combined per-item timeline with milestone emphasis on key nodes. */
export function ToolTimelineCard({ events }: { events: ToolEvent[] }) {
  const t = useT();
  return (
    <section
      aria-label={t("Timeline")}
      data-testid="tool-timeline"
      className="flex flex-col gap-2 rounded-md border border-border bg-surface p-3"
    >
      <h3 className="text-xs font-semibold tracking-wide text-muted-foreground uppercase">
        {t("Timeline")}
      </h3>
      <ol className="flex flex-col gap-1.5">
        {events.map((event) => {
          const milestone = MILESTONE_EVENT_KINDS.has(event.kind);
          return (
            <li
              key={event.id}
              data-event-kind={event.kind}
              data-milestone={milestone ? "true" : undefined}
              className={cn(
                "flex items-start gap-2 rounded-md border px-2 py-1.5 text-xs",
                milestone
                  ? "border-accent/40 bg-accent/10 text-foreground"
                  : "border-border bg-surface-raised text-muted-foreground",
              )}
            >
              <span
                aria-hidden="true"
                className={cn(
                  "mt-1 size-1.5 shrink-0 rounded-full",
                  milestone ? "bg-accent" : "bg-muted-foreground",
                )}
              />
              <span className="min-w-0 flex-1">
                <span className="block font-medium text-foreground">
                  {t(TOOL_EVENT_LABEL_KEYS[event.kind])}
                </span>
                {event.detail ? (
                  <span className="block min-w-0 break-words text-[11px] text-muted-foreground">
                    {event.detail}
                  </span>
                ) : null}
              </span>
              {event.at > 0 ? (
                <time
                  dateTime={new Date(event.at).toISOString()}
                  className="shrink-0 text-[10px] text-muted-foreground tabular-nums"
                >
                  {new Date(event.at).toLocaleTimeString([], {
                    hour: "2-digit",
                    minute: "2-digit",
                  })}
                </time>
              ) : null}
            </li>
          );
        })}
      </ol>
    </section>
  );
}

/** Banner shown when no analysis runner can be resolved on this host. */
export function AnalysisUnavailableBanner({
  message,
  hint,
  onOpenSettings,
}: {
  message: string;
  hint: string;
  onOpenSettings?: () => void;
}) {
  const t = useT();
  return (
    <div
      role="status"
      data-testid="analysis-unavailable-banner"
      className="mt-3 flex flex-wrap items-center justify-between gap-2 rounded-md border border-warning/30 bg-warning-surface px-3 py-2 text-xs text-warning"
    >
      <span className="min-w-0 flex-1">
        {message} {hint}
      </span>
      {onOpenSettings ? (
        <Button size="sm" variant="secondary" onClick={onOpenSettings}>
          {t("Open Settings → Composer")}
        </Button>
      ) : null}
    </div>
  );
}

/** Compact badge used for risk, feasibility, stage and linkage states. */
export function ToolBadge({
  children,
  tone = "neutral",
}: {
  children: ReactNode;
  tone?: "neutral" | "accent" | "success" | "warning" | "danger";
}) {
  const toneClass =
    tone === "accent"
      ? "border-accent/40 bg-accent/10 text-accent"
      : tone === "success"
        ? "border-success/30 bg-success-surface text-success"
        : tone === "warning"
          ? "border-warning/30 bg-warning-surface text-warning"
          : tone === "danger"
            ? "border-danger/30 bg-danger-surface text-danger"
            : "border-border bg-surface-raised text-muted-foreground";
  return (
    <span
      className={cn(
        "inline-flex shrink-0 items-center rounded-sm border px-1.5 py-0.5 text-[10px] font-medium",
        toneClass,
      )}
    >
      {children}
    </span>
  );
}
