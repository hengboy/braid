import type { IssueSummary, Project, ProjectIssues } from "@braid/protocol-ts";
import { useQueries, useQueryClient } from "@tanstack/react-query";
import { ArrowLeft, Check, ExternalLink, RefreshCw } from "lucide-react";
import { useEffect, useMemo, useState } from "react";
import { useSessionLinkOpener } from "@/components/agentic/session-link-context";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { describeError } from "@/lib/errors";
import { useT } from "@/lib/i18n";
import { projectLabel } from "@/lib/projects";
import { isHttpUrl } from "@/lib/url";
import { cn } from "@/lib/utils";
import {
  type AnalysisRunnerResolution,
  parseResearchResponse,
  UNAVAILABLE_ANALYSIS_RUNNER,
} from "./analysisRunner";
import {
  ALL_PROJECTS,
  buildToolListSections,
  ProjectColorDot,
  SORT_RECENT,
  SORT_TITLE,
  type SortOrder,
  ToolListToolbar,
  type ToolProjectStatus,
} from "./toolListToolbar";
import {
  buildImplementationPrompt,
  type StartWorkflowSessionInput,
  type StartWorkflowSessionResult,
  type ToolHttp,
  type ToolNavigateTarget,
} from "./toolSession";
import {
  attachImplementationThread,
  createImplementationSession,
  type DerivedIssue,
  ensureCreatedEvent,
  finishImplementationSession,
  ISSUE_STAGES,
  type IssueStage,
  issueKey,
  issueStage,
  linkedPrNumber,
  linkPrToIssue,
  prKey,
  recordResearch,
  type ToolNavTarget,
  type ToolWorkflowController,
  timelineFor,
  useToolWorkflowState,
} from "./toolWorkflow";
import {
  AnalysisUnavailableBanner,
  CrossLinkChip,
  ToolBadge,
  ToolStageFilters,
  ToolTimelineCard,
} from "./toolWorkflowParts";

/** The page shows at most this many issues per project. */
const PROJECT_ISSUE_LIMIT = 50;

export type IssuesPanelProps = {
  hostId: string;
  projects: Project[];
  http: ToolHttp;
  onBack: () => void;
  analysisRunner?: AnalysisRunnerResolution;
  workflow?: ToolWorkflowController;
  navTarget?: ToolNavTarget | null;
  onNavigate?: (target: ToolNavigateTarget) => void;
  onOpenComposerSettings?: () => void;
  onStartSession?: (
    input: StartWorkflowSessionInput,
  ) => Promise<StartWorkflowSessionResult>;
  onOpenThread?: (threadId: string, projectId: string) => void;
};

type IssueRow =
  | { kind: "forge"; issue: IssueSummary }
  | { kind: "derived"; issue: DerivedIssue };

type IssueView =
  | { kind: "list" }
  | { kind: "research"; projectId: string; number: number }
  | { kind: "session"; projectId: string; number: number };

function projectIssueKey(hostId: string, projectId: string) {
  return [hostId, "project_issue", "list", projectId] as const;
}

function rowNumber(row: IssueRow): number {
  return row.issue.number;
}

function rowTitle(row: IssueRow): string {
  return row.issue.title;
}

function rowUrl(row: IssueRow): string {
  return row.kind === "forge" ? row.issue.url : "";
}

function rowLabels(row: IssueRow): string[] {
  return row.kind === "forge" ? row.issue.labels : [];
}

function isDerivedRow(
  row: IssueRow,
): row is { kind: "derived"; issue: DerivedIssue } {
  return row.kind === "derived";
}

function feasiblePresentation(feasible: string): {
  tone: "neutral" | "success" | "warning" | "danger";
  label: string;
} {
  const value = feasible.trim().toLocaleLowerCase();
  if (!value) {
    return { tone: "neutral", label: "Unknown" };
  }
  if (value.includes("unlikely") || value.includes("not")) {
    return { tone: "danger", label: "Unlikely" };
  }
  if (value.includes("needs")) {
    return { tone: "warning", label: "Needs info" };
  }
  if (value.includes("likely") || value.includes("feasible")) {
    return { tone: "success", label: "Likely" };
  }
  return { tone: "neutral", label: feasible };
}

/**
 * Issues page: project switcher, Sync, stage filters, research, implementation
 * session entry and locally derived Issue drafts produced from PR findings.
 * Forge reads stay read-only; research results, derived drafts, sessions and
 * PR back-links live in the per-host workflow state App owns.
 */
export function IssuesPanel({
  hostId,
  projects,
  http,
  onBack,
  analysisRunner = UNAVAILABLE_ANALYSIS_RUNNER,
  workflow: workflowProp,
  navTarget,
  onNavigate,
  onOpenComposerSettings,
  onStartSession,
  onOpenThread,
}: IssuesPanelProps) {
  const t = useT();
  const opener = useSessionLinkOpener();
  const queryClient = useQueryClient();
  const localWorkflow = useToolWorkflowState(hostId);
  const workflow = workflowProp ?? localWorkflow;
  const { state, update } = workflow;
  const [search, setSearch] = useState("");
  const [sort, setSort] = useState<SortOrder>(SORT_RECENT);
  const [projectFilter, setProjectFilter] = useState<string>(ALL_PROJECTS);
  const [stage, setStage] = useState<IssueStage>("all");
  const [view, setView] = useState<IssueView>({ kind: "list" });
  const [syncing, setSyncing] = useState(false);
  const [pendingResearch, setPendingResearch] = useState<Record<string, true>>(
    {},
  );
  const [actionErrors, setActionErrors] = useState<Record<string, string>>({});
  const [linkValues, setLinkValues] = useState<Record<string, string>>({});
  const [linkErrors, setLinkErrors] = useState<Record<string, string>>({});

  const available = typeof http.getProjectIssues === "function";
  const results = useQueries({
    queries: projects.map((project) => ({
      queryKey: projectIssueKey(hostId, project.project_id),
      queryFn: () =>
        http.getProjectIssues?.(project.project_id) as Promise<ProjectIssues>,
      enabled: available,
    })),
  });

  useEffect(() => {
    if (navTarget?.kind !== "issue") {
      return;
    }
    setView({
      kind: "research",
      projectId: navTarget.projectId,
      number: navTarget.number,
    });
  }, [
    navTarget?.kind,
    navTarget?.nonce,
    navTarget?.number,
    navTarget?.projectId,
  ]);

  useEffect(() => {
    if (view.kind === "list") {
      return;
    }
    const projectId = view.projectId;
    const number = view.number;
    update((current) =>
      ensureCreatedEvent(current, { kind: "issue", projectId, number }),
    );
  }, [view, update]);

  const sync = async () => {
    if (!available || syncing) {
      return;
    }
    setSyncing(true);
    try {
      await Promise.all(
        projects.map((project) =>
          queryClient.invalidateQueries({
            queryKey: projectIssueKey(hostId, project.project_id),
          }),
        ),
      );
    } finally {
      setSyncing(false);
    }
  };

  const { sections } = buildToolListSections({
    projects,
    results,
    projectFilter,
    search,
    sort,
    limit: PROJECT_ISSUE_LIMIT,
    items: (data) => data.issues,
  });

  const projectStatus = useMemo<Record<string, ToolProjectStatus>>(() => {
    const map: Record<string, ToolProjectStatus> = {};
    projects.forEach((project, index) => {
      const result = results[index];
      const data = result?.data;
      const unavailable =
        result?.isError === true || data?.unavailable === true;
      const derivedCount = state.derivedIssues.filter(
        (issue) => issue.projectId === project.project_id,
      ).length;
      map[project.project_id] = {
        count: (data ? data.issues.length : 0) + derivedCount,
        unavailable,
      };
    });
    return map;
  }, [projects, results, state.derivedIssues]);

  const stageLabels: Record<IssueStage, string> = {
    all: t("All"),
    new: t("Needs research"),
    researched: t("Researched"),
    in_session: t("In progress"),
    done: t("Implemented"),
  };

  const needle = search.trim().toLocaleLowerCase();
  const stageSections = sections
    .map((section) => {
      const derivedRows: IssueRow[] = state.derivedIssues
        .filter(
          (issue) =>
            issue.projectId === section.project.project_id &&
            (needle === "" || issue.title.toLocaleLowerCase().includes(needle)),
        )
        .map((issue) => ({ kind: "derived" as const, issue }));
      const combined: IssueRow[] = [
        ...section.rows.map((issue) => ({ kind: "forge" as const, issue })),
        ...derivedRows,
      ];
      const ordered =
        sort === SORT_TITLE
          ? [...combined].sort((left, right) =>
              rowTitle(left)
                .toLocaleLowerCase()
                .localeCompare(rowTitle(right).toLocaleLowerCase()),
            )
          : combined;
      const rows = ordered
        .filter(
          (row) =>
            stage === "all" ||
            issueStage(state, section.project.project_id, rowNumber(row)) ===
              stage,
        )
        .slice(0, PROJECT_ISSUE_LIMIT);
      const keep =
        section.unavailable ||
        (!section.data && !section.unavailable) ||
        rows.length > 0 ||
        (stage === "all" && needle === "");
      return { ...section, rows, keep };
    })
    .filter((section) => section.keep);

  const derivedTotal = state.derivedIssues.filter(
    (issue) =>
      projectFilter === ALL_PROJECTS || issue.projectId === projectFilter,
  ).length;
  const loadedTotal =
    sections.reduce(
      (count, section) =>
        count + (section.data ? section.data.issues.length : 0),
      0,
    ) + derivedTotal;
  const visibleRowCount = stageSections.reduce(
    (count, section) => count + section.rows.length,
    0,
  );
  const anyPending = sections.some(
    (section) => !section.data && !section.unavailable,
  );
  const anyUnavailable = sections.some((section) => section.unavailable);
  const noMatches =
    loadedTotal > 0 && visibleRowCount === 0 && !anyPending && !anyUnavailable;

  const findIssue = (
    projectId: string,
    number: number,
  ): IssueRow | undefined => {
    const derived = state.derivedIssues.find(
      (issue) => issue.projectId === projectId && issue.number === number,
    );
    if (derived) {
      return { kind: "derived", issue: derived };
    }
    const index = projects.findIndex(
      (project) => project.project_id === projectId,
    );
    if (index < 0) {
      return undefined;
    }
    const issue = results[index]?.data?.issues.find(
      (candidate) => candidate.number === number,
    );
    return issue ? { kind: "forge", issue } : undefined;
  };

  const clearActionError = (key: string) => {
    setActionErrors((current) => {
      if (!(key in current)) {
        return current;
      }
      const next = { ...current };
      delete next[key];
      return next;
    });
  };

  const runResearch = async (projectId: string, number: number) => {
    const method = http.researchIssue;
    if (
      typeof method !== "function" ||
      !analysisRunner.available ||
      !analysisRunner.runner
    ) {
      return;
    }
    const key = issueKey(projectId, number);
    clearActionError(key);
    setPendingResearch((current) => ({ ...current, [key]: true }));
    try {
      const raw = await method(projectId, number, analysisRunner.runner);
      const record = parseResearchResponse(
        raw,
        analysisRunner.runner.provider_id,
      );
      if (!record) {
        setActionErrors((current) => ({
          ...current,
          [key]: t("The research response could not be read."),
        }));
        return;
      }
      update((current) => recordResearch(current, projectId, number, record));
    } catch (error) {
      setActionErrors((current) => ({
        ...current,
        [key]: describeError(error, t("Research failed.")),
      }));
    } finally {
      setPendingResearch((current) => {
        const next = { ...current };
        delete next[key];
        return next;
      });
    }
  };

  const openImplementationSession = (
    projectId: string,
    number: number,
    title?: string,
  ) => {
    const branch = `fix/issue-${number}`;
    update((current) =>
      createImplementationSession(current, {
        projectId,
        issueNumber: number,
        branch,
      }),
    );
    setView({ kind: "session", projectId, number });
    if (onStartSession) {
      const input: StartWorkflowSessionInput = {
        kind: "implementation",
        projectId,
        number,
        branch,
        prompt: buildImplementationPrompt({ number, title }),
        ...(analysisRunner.runner ? { runner: analysisRunner.runner } : {}),
      };
      void onStartSession(input)
        .then((result) => {
          if (result?.threadId) {
            const threadId = result.threadId;
            update((current) =>
              attachImplementationThread(
                current,
                projectId,
                number,
                threadId,
                result.worktree,
              ),
            );
          }
        })
        .catch(() => undefined);
    }
  };

  const linkPullRequest = (projectId: string, issueNumber: number) => {
    const key = issueKey(projectId, issueNumber);
    const raw = (linkValues[key] ?? "").trim().replace(/^#/, "");
    const prNumber = Number.parseInt(raw, 10);
    if (
      !Number.isFinite(prNumber) ||
      prNumber <= 0 ||
      String(prNumber) !== raw
    ) {
      setLinkErrors((current) => ({
        ...current,
        [key]: t("Enter a valid pull request number."),
      }));
      return;
    }
    setLinkErrors((current) => {
      const next = { ...current };
      delete next[key];
      return next;
    });
    setLinkValues((current) => ({ ...current, [key]: "" }));
    update((current) =>
      linkPrToIssue(current, projectId, prNumber, issueNumber),
    );
  };

  const backToList = () => setView({ kind: "list" });

  const renderActions = (projectId: string, row: IssueRow) => {
    const number = rowNumber(row);
    const key = issueKey(projectId, number);
    const record = state.researches[key];
    const session = state.implementationSessions[key];
    const pending = pendingResearch[key] === true;
    const canResearch =
      typeof http.researchIssue === "function" && analysisRunner.available;
    return (
      <div className="flex flex-wrap items-center gap-1.5">
        <Button
          size="sm"
          variant="secondary"
          disabled={!canResearch || pending}
          onClick={() => void runResearch(projectId, number)}
        >
          {pending ? t("Researching…") : t("Research")}
        </Button>
        {record ? (
          <Button
            size="sm"
            variant="ghost"
            onClick={() => setView({ kind: "research", projectId, number })}
          >
            {t("View research")}
          </Button>
        ) : null}
        {session ? (
          <Button
            size="sm"
            variant="ghost"
            onClick={() => setView({ kind: "session", projectId, number })}
          >
            {t("View implementation session")}
          </Button>
        ) : (
          <Button
            size="sm"
            variant="ghost"
            onClick={() =>
              openImplementationSession(projectId, number, rowTitle(row))
            }
          >
            {t("Open implementation session")}
          </Button>
        )}
      </div>
    );
  };

  const renderCard = (project: Project, row: IssueRow) => {
    const number = rowNumber(row);
    const key = issueKey(project.project_id, number);
    const currentStage = issueStage(state, project.project_id, number);
    const derived = isDerivedRow(row);
    const url = rowUrl(row);
    const labels = rowLabels(row);
    const linkedPr = linkedPrNumber(state, project.project_id, number);
    const closed =
      state.issueClosed[key] === true ||
      (linkedPr !== undefined &&
        state.merged[prKey(project.project_id, linkedPr)] === true);
    return (
      <li key={derived ? row.issue.id : number} data-issue-key={key}>
        <article className="flex flex-col gap-2 rounded-md border border-border bg-surface px-3 py-2">
          <div className="flex flex-wrap items-center gap-2">
            <span className="inline-flex items-center gap-1 text-[11px] text-muted-foreground">
              <ProjectColorDot projectId={project.project_id} />
              {project.name}
            </span>
            {url && isHttpUrl(url) ? (
              <a
                href={url}
                target={opener ? undefined : "_blank"}
                rel="noopener noreferrer"
                onClick={(event) => {
                  if (opener && isHttpUrl(url) && opener(url)) {
                    event.preventDefault();
                  }
                }}
                onAuxClick={(event) => {
                  if (
                    event.button === 1 &&
                    opener &&
                    isHttpUrl(url) &&
                    opener(url)
                  ) {
                    event.preventDefault();
                  }
                }}
                className="inline-flex min-w-0 items-center gap-1 text-sm font-medium hover:underline"
              >
                <span className="shrink-0 tabular-nums text-muted-foreground">
                  #{derived ? row.issue.displayNumber : number}
                </span>
                <span className="min-w-0 truncate">{rowTitle(row)}</span>
                <ExternalLink
                  aria-hidden="true"
                  className="size-3 shrink-0 text-muted-foreground"
                />
              </a>
            ) : (
              <span className="inline-flex min-w-0 items-center gap-1 text-sm font-medium">
                <span className="shrink-0 tabular-nums text-muted-foreground">
                  #{derived ? row.issue.displayNumber : number}
                </span>
                <span className="min-w-0 truncate">{rowTitle(row)}</span>
              </span>
            )}
            <span className="ml-auto flex shrink-0 flex-wrap items-center justify-end gap-1">
              {derived ? (
                <ToolBadge tone="accent">{t("Issue draft")}</ToolBadge>
              ) : null}
              <ToolBadge tone={closed ? "success" : "neutral"}>
                {stageLabels[currentStage]}
              </ToolBadge>
            </span>
          </div>
          {derived ? (
            <div className="flex items-center gap-1.5">
              <CrossLinkChip
                tone="accent"
                onClick={() =>
                  onNavigate?.({
                    kind: "pull-request",
                    projectId: project.project_id,
                    number: row.issue.sourcePrNumber,
                  })
                }
              >
                {t("From PR #{number}", { number: row.issue.sourcePrNumber })}
              </CrossLinkChip>
            </div>
          ) : linkedPr !== undefined ? (
            <div className="flex items-center gap-1.5">
              <CrossLinkChip
                onClick={() =>
                  onNavigate?.({
                    kind: "pull-request",
                    projectId: project.project_id,
                    number: linkedPr,
                  })
                }
              >
                {t("Produced PR #{number}", { number: linkedPr })}
              </CrossLinkChip>
              {closed ? (
                <ToolBadge tone="success">{t("Issue closed")}</ToolBadge>
              ) : null}
            </div>
          ) : null}
          {labels.length > 0 ? (
            <ul
              aria-label={t("{title} labels", { title: rowTitle(row) })}
              className="flex flex-wrap gap-1"
            >
              {labels.map((label) => (
                <li
                  key={label}
                  className="rounded-sm bg-surface-raised px-1 text-[10px] text-muted-foreground"
                >
                  {label}
                </li>
              ))}
            </ul>
          ) : null}
          {renderActions(project.project_id, row)}
          {actionErrors[key] ? (
            <p role="alert" className="text-xs text-danger">
              {actionErrors[key]}
            </p>
          ) : null}
        </article>
      </li>
    );
  };

  const renderDetailActions = (
    projectId: string,
    number: number,
    title?: string,
  ) => {
    const key = issueKey(projectId, number);
    const record = state.researches[key];
    const session = state.implementationSessions[key];
    const canResearch =
      typeof http.researchIssue === "function" && analysisRunner.available;
    return (
      <div className="flex flex-wrap items-center gap-1.5">
        <Button
          size="sm"
          variant="secondary"
          disabled={!canResearch || pendingResearch[key] === true}
          onClick={() => void runResearch(projectId, number)}
        >
          {pendingResearch[key] === true ? t("Researching…") : t("Research")}
        </Button>
        {record ? (
          <Button
            size="sm"
            variant="ghost"
            onClick={() => setView({ kind: "research", projectId, number })}
          >
            {t("View research")}
          </Button>
        ) : null}
        {session ? (
          <Button
            size="sm"
            variant="ghost"
            onClick={() => setView({ kind: "session", projectId, number })}
          >
            {t("View implementation session")}
          </Button>
        ) : (
          <Button
            size="sm"
            variant="ghost"
            onClick={() => openImplementationSession(projectId, number, title)}
          >
            {t("Open implementation session")}
          </Button>
        )}
      </div>
    );
  };

  const renderResearchScreen = (projectId: string, number: number) => {
    const row = findIssue(projectId, number);
    const key = issueKey(projectId, number);
    const record = state.researches[key];
    const derived = row && isDerivedRow(row) ? row.issue : undefined;
    const linkedPr = linkedPrNumber(state, projectId, number);
    const events = timelineFor(state, { kind: "issue", projectId, number });
    return (
      <section
        aria-label={t("Research details")}
        data-testid="research-screen"
        className="flex h-full min-h-0 flex-col gap-3 overflow-y-auto bg-background p-4"
      >
        <div className="flex flex-wrap items-center gap-2">
          <Button size="sm" variant="ghost" onClick={backToList}>
            <ArrowLeft aria-hidden="true" className="size-4" />
            {t("Back to list")}
          </Button>
          <h2 className="text-sm font-semibold">
            {t("Research")} · #{derived ? derived.displayNumber : number}
          </h2>
        </div>
        <div className="flex flex-wrap items-center gap-2">
          <span className="inline-flex items-center gap-1 text-xs text-muted-foreground">
            <ProjectColorDot projectId={projectId} />
            {projectLabel(projectId, projects)}
          </span>
          {row && rowUrl(row) && isHttpUrl(rowUrl(row)) ? (
            <a
              href={rowUrl(row)}
              target={opener ? undefined : "_blank"}
              rel="noopener noreferrer"
              onClick={(event) => {
                const target = rowUrl(row);
                if (opener && isHttpUrl(target) && opener(target)) {
                  event.preventDefault();
                }
              }}
              onAuxClick={(event) => {
                const target = rowUrl(row);
                if (
                  event.button === 1 &&
                  opener &&
                  isHttpUrl(target) &&
                  opener(target)
                ) {
                  event.preventDefault();
                }
              }}
              className="inline-flex min-w-0 items-center gap-1 text-sm font-medium hover:underline"
            >
              <span className="min-w-0 truncate">{rowTitle(row)}</span>
              <ExternalLink
                aria-hidden="true"
                className="size-3 shrink-0 text-muted-foreground"
              />
            </a>
          ) : row ? (
            <span className="min-w-0 truncate text-sm font-medium">
              {rowTitle(row)}
            </span>
          ) : null}
          {derived ? (
            <CrossLinkChip
              tone="accent"
              onClick={() =>
                onNavigate?.({
                  kind: "pull-request",
                  projectId,
                  number: derived.sourcePrNumber,
                })
              }
            >
              {t("From PR #{number}", { number: derived.sourcePrNumber })}
            </CrossLinkChip>
          ) : linkedPr !== undefined ? (
            <CrossLinkChip
              onClick={() =>
                onNavigate?.({
                  kind: "pull-request",
                  projectId,
                  number: linkedPr,
                })
              }
            >
              {t("Produced PR #{number}", { number: linkedPr })}
            </CrossLinkChip>
          ) : null}
        </div>
        {renderDetailActions(
          projectId,
          number,
          row ? rowTitle(row) : undefined,
        )}
        {actionErrors[key] ? (
          <p role="alert" className="text-xs text-danger">
            {actionErrors[key]}
          </p>
        ) : null}
        {record ? (
          <div
            data-testid="research-result"
            className="flex flex-col gap-3 rounded-md border border-border bg-surface p-3"
          >
            <div className="flex flex-wrap items-center gap-2">
              <ToolBadge
                tone={feasiblePresentation(record.result.feasible).tone}
              >
                {t("Feasible")}:{" "}
                {t(feasiblePresentation(record.result.feasible).label)}
              </ToolBadge>
              <span className="text-[11px] text-muted-foreground">
                {record.providerId}
              </span>
            </div>
            <p className="text-sm text-foreground">{record.result.summary}</p>
            {record.result.files.length > 0 ? (
              <div className="flex flex-col gap-1">
                <h3 className="text-xs font-semibold text-muted-foreground uppercase">
                  {t("Files")}
                </h3>
                <ul className="flex flex-wrap gap-1">
                  {record.result.files.map((file) => (
                    <li key={file}>
                      <code className="rounded-sm bg-surface-raised px-1.5 py-0.5 text-[11px]">
                        {file}
                      </code>
                    </li>
                  ))}
                </ul>
              </div>
            ) : null}
            {record.result.plan.length > 0 ? (
              <div className="flex flex-col gap-1">
                <h3 className="text-xs font-semibold text-muted-foreground uppercase">
                  {t("Plan")}
                </h3>
                <ul className="list-disc pl-4 text-xs text-foreground">
                  {record.result.plan.map((step, index) => (
                    <li key={`${index}:${step}`}>{step}</li>
                  ))}
                </ul>
              </div>
            ) : null}
            {record.result.risks.length > 0 ? (
              <div className="flex flex-col gap-1">
                <h3 className="text-xs font-semibold text-muted-foreground uppercase">
                  {t("Risks")}
                </h3>
                <ul className="list-disc pl-4 text-xs text-foreground">
                  {record.result.risks.map((risk, index) => (
                    <li key={`${index}:${risk}`}>{risk}</li>
                  ))}
                </ul>
              </div>
            ) : null}
            {record.result.split.length > 0 ? (
              <div className="flex flex-col gap-1">
                <h3 className="text-xs font-semibold text-muted-foreground uppercase">
                  {t("Split suggestion")}
                </h3>
                <ul className="list-disc pl-4 text-xs text-foreground">
                  {record.result.split.map((item, index) => (
                    <li key={`${index}:${item}`}>{item}</li>
                  ))}
                </ul>
              </div>
            ) : null}
            {record.result.estimate ? (
              <p className="text-xs text-muted-foreground">
                {t("Estimate")}: {record.result.estimate}
              </p>
            ) : null}
          </div>
        ) : (
          <p className="text-sm text-muted-foreground">
            {t("No research yet.")}
          </p>
        )}
        <ToolTimelineCard events={events} />
      </section>
    );
  };

  const renderSessionScreen = (projectId: string, number: number) => {
    const row = findIssue(projectId, number);
    const key = issueKey(projectId, number);
    const session = state.implementationSessions[key];
    const derived = row && isDerivedRow(row) ? row.issue : undefined;
    const linkedPr = linkedPrNumber(state, projectId, number);
    const linkedMerged =
      linkedPr !== undefined &&
      state.merged[prKey(projectId, linkedPr)] === true;
    const closed = state.issueClosed[key] === true || linkedMerged;
    const events = timelineFor(state, { kind: "issue", projectId, number });
    const title = row ? rowTitle(row) : undefined;
    return (
      <section
        aria-label={t("Implementation session")}
        data-testid="implementation-session-screen"
        className="flex h-full min-h-0 flex-col gap-3 overflow-y-auto bg-background p-4"
      >
        <div className="flex flex-wrap items-center gap-2">
          <Button size="sm" variant="ghost" onClick={backToList}>
            <ArrowLeft aria-hidden="true" className="size-4" />
            {t("Back to list")}
          </Button>
          <h2 className="text-sm font-semibold">
            {t("Implementation session")} · #
            {derived ? derived.displayNumber : number}
          </h2>
          <ToolBadge tone={session?.status === "done" ? "success" : "accent"}>
            {session?.status === "done" ? t("Done") : t("Running")}
          </ToolBadge>
        </div>
        <div className="flex flex-wrap items-center gap-2">
          <span className="inline-flex items-center gap-1 text-xs text-muted-foreground">
            <ProjectColorDot projectId={projectId} />
            {projectLabel(projectId, projects)}
          </span>
          {row ? (
            <span className="min-w-0 truncate text-sm font-medium">
              {title}
            </span>
          ) : null}
          {derived ? (
            <CrossLinkChip
              tone="accent"
              onClick={() =>
                onNavigate?.({
                  kind: "pull-request",
                  projectId,
                  number: derived.sourcePrNumber,
                })
              }
            >
              {t("From PR #{number}", { number: derived.sourcePrNumber })}
            </CrossLinkChip>
          ) : null}
        </div>
        <div className="flex flex-col gap-1 rounded-md border border-border bg-surface p-3 text-xs">
          <h3 className="font-semibold text-muted-foreground uppercase">
            {t("Worktree")}
          </h3>
          <p className="text-muted-foreground">
            {t("Fix branch")}:{" "}
            <code>{session?.branch ?? `fix/issue-${number}`}</code>
          </p>
          <p className="min-w-0 break-all text-muted-foreground">
            {t("Worktree path")}: <code>{session?.worktree ?? "—"}</code>
          </p>
          {session?.threadId ? (
            <div className="mt-1">
              <Button
                size="sm"
                variant="secondary"
                disabled={!onOpenThread}
                onClick={() =>
                  onOpenThread?.(session.threadId ?? "", projectId)
                }
              >
                {t("Open Braid session")}
              </Button>
            </div>
          ) : null}
        </div>
        <div className="flex flex-col gap-2 rounded-md border border-border bg-surface p-3">
          <h3 className="text-xs font-semibold text-muted-foreground uppercase">
            {t("Linked pull request")}
          </h3>
          <div className="flex flex-wrap items-center gap-1.5">
            {linkedPr !== undefined ? (
              <>
                <CrossLinkChip
                  tone="accent"
                  onClick={() =>
                    onNavigate?.({
                      kind: "pull-request",
                      projectId,
                      number: linkedPr,
                    })
                  }
                >
                  {t("Produced PR #{number}", { number: linkedPr })}
                </CrossLinkChip>
                {linkedMerged ? (
                  <ToolBadge tone="success">{t("Merged")}</ToolBadge>
                ) : null}
                {closed ? (
                  <ToolBadge tone="success">{t("Issue closed")}</ToolBadge>
                ) : null}
              </>
            ) : (
              <span className="text-xs text-muted-foreground">
                {t("No pull request linked yet.")}
              </span>
            )}
          </div>
          <div className="flex flex-wrap items-end gap-1.5">
            <div className="flex min-w-32 flex-1 flex-col gap-1">
              <label
                htmlFor={`link-pr-${key}`}
                className="text-[11px] font-medium text-muted-foreground"
              >
                {t("Link PR number")}
              </label>
              <Input
                id={`link-pr-${key}`}
                type="text"
                inputMode="numeric"
                value={linkValues[key] ?? ""}
                onChange={(event) =>
                  setLinkValues((current) => ({
                    ...current,
                    [key]: event.target.value,
                  }))
                }
                className="h-8 text-xs"
              />
            </div>
            <Button
              size="sm"
              variant="secondary"
              onClick={() => linkPullRequest(projectId, number)}
            >
              {t("Link PR")}
            </Button>
          </div>
          {linkErrors[key] ? (
            <p role="alert" className="text-xs text-danger">
              {linkErrors[key]}
            </p>
          ) : null}
        </div>
        <div className="flex flex-wrap items-center gap-1.5">
          <Button
            size="sm"
            variant="ghost"
            disabled={session?.status === "done"}
            onClick={() =>
              update((current) =>
                finishImplementationSession(current, projectId, number),
              )
            }
          >
            <Check aria-hidden="true" className="size-3.5" />
            {t("Mark implementation done")}
          </Button>
          <Button
            size="sm"
            variant="secondary"
            disabled={
              typeof http.researchIssue !== "function" ||
              !analysisRunner.available ||
              pendingResearch[key] === true
            }
            onClick={() => void runResearch(projectId, number)}
          >
            {pendingResearch[key] === true ? t("Researching…") : t("Research")}
          </Button>
        </div>
        {actionErrors[key] ? (
          <p role="alert" className="text-xs text-danger">
            {actionErrors[key]}
          </p>
        ) : null}
        <ToolTimelineCard events={events} />
      </section>
    );
  };

  if (view.kind === "research") {
    return renderResearchScreen(view.projectId, view.number);
  }
  if (view.kind === "session") {
    return renderSessionScreen(view.projectId, view.number);
  }

  const researchMethodMissing =
    available && typeof http.researchIssue !== "function";

  return (
    <section
      aria-label={t("Issues")}
      className="flex h-full min-h-0 flex-col overflow-y-auto bg-background p-4"
    >
      <div className="flex items-center gap-2">
        <Button
          size="sm"
          variant="ghost"
          aria-label={t("Back")}
          onClick={onBack}
        >
          <ArrowLeft aria-hidden="true" className="size-4" />
          {t("Back")}
        </Button>
        <h2 className="text-sm font-semibold">{t("Issues")}</h2>
        <Button
          size="sm"
          variant="ghost"
          className="ml-auto"
          aria-busy={syncing || undefined}
          data-syncing={syncing ? "true" : undefined}
          disabled={!available || syncing}
          onClick={() => void sync()}
        >
          <RefreshCw
            aria-hidden="true"
            data-spin={syncing ? "true" : undefined}
            className={cn("size-3.5", syncing && "animate-spin")}
          />
          {t("Sync")}
        </Button>
      </div>

      <ToolListToolbar
        search={search}
        onSearchChange={setSearch}
        sort={sort}
        onSortChange={setSort}
        projectFilter={projectFilter}
        onProjectFilterChange={setProjectFilter}
        projects={projects}
        projectStatus={projectStatus}
        searchLabel={t("Search issues")}
        sortLabel={t("Sort issues")}
      />

      <ToolStageFilters
        stages={ISSUE_STAGES}
        labels={stageLabels}
        value={stage}
        onChange={setStage}
        label={t("Issue stage")}
      />

      {available && !analysisRunner.available ? (
        <AnalysisUnavailableBanner
          message={t("Issue research needs an analysis runner.")}
          hint={t("Choose one in Settings → Composer.")}
          onOpenSettings={onOpenComposerSettings}
        />
      ) : researchMethodMissing ? (
        <p className="mt-3 text-xs text-muted-foreground">
          {t("Research is unavailable on this host.")}
        </p>
      ) : null}

      {!available ? (
        <p className="mt-4 text-sm text-muted-foreground">
          {t("Issues are unavailable on this host.")}
        </p>
      ) : projects.length === 0 ? (
        <p className="mt-4 text-sm text-muted-foreground">
          {t("No projects to read.")}
        </p>
      ) : noMatches ? (
        <p className="mt-4 text-sm text-muted-foreground">
          {t("No matching issues.")}
        </p>
      ) : (
        <div className="mt-4 flex flex-col gap-5">
          {stageSections.map(({ project, result, data, unavailable, rows }) => {
            return (
              <section
                key={project.project_id}
                aria-label={t("{project} issues", { project: project.name })}
                className="flex flex-col gap-2"
              >
                <h3 className="text-xs font-semibold tracking-wide text-muted-foreground uppercase">
                  {project.name}
                </h3>
                {unavailable && rows.length === 0 ? (
                  <p className="text-sm text-muted-foreground">
                    {t("Issues are unavailable for this project.")}
                  </p>
                ) : !data || result?.isPending ? (
                  rows.length > 0 ? (
                    <ul className="flex flex-col gap-2">
                      {rows.map((row) => renderCard(project, row))}
                    </ul>
                  ) : (
                    <p className="text-sm text-muted-foreground">
                      {t("Loading…")}
                    </p>
                  )
                ) : rows.length > 0 ? (
                  <ul className="flex flex-col gap-2">
                    {rows.map((row) => renderCard(project, row))}
                  </ul>
                ) : (
                  <p className="text-sm text-muted-foreground">
                    {t("No open issues.")}
                  </p>
                )}
              </section>
            );
          })}
        </div>
      )}
    </section>
  );
}
