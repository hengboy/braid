import type {
  Project,
  ProjectPullRequests,
  PullRequestSummary,
} from "@braid/protocol-ts";
import { useQueries, useQueryClient } from "@tanstack/react-query";
import { ArrowLeft, Check, Copy, ExternalLink, RefreshCw } from "lucide-react";
import { useEffect, useMemo, useState } from "react";
import { useSessionLinkOpener } from "@/components/agentic/session-link-context";
import { Button } from "@/components/ui/button";
import { describeError } from "@/lib/errors";
import { useT } from "@/lib/i18n";
import { projectLabel } from "@/lib/projects";
import { isHttpUrl } from "@/lib/url";
import { cn } from "@/lib/utils";
import {
  type AnalysisRunnerResolution,
  parseMergeResponse,
  parsePrereviewResponse,
  UNAVAILABLE_ANALYSIS_RUNNER,
} from "./analysisRunner";
import {
  ALL_PROJECTS,
  buildToolListSections,
  ProjectColorDot,
  SORT_RECENT,
  type SortOrder,
  ToolListToolbar,
  type ToolProjectStatus,
} from "./toolListToolbar";
import {
  buildReviewPrompt,
  type StartWorkflowSessionInput,
  type StartWorkflowSessionResult,
  type ToolHttp,
  type ToolNavigateTarget,
} from "./toolSession";
import {
  attachReviewThread,
  createDerivedIssue,
  createReviewSession,
  ensureCreatedEvent,
  finishReviewSession,
  linkedIssueNumber,
  mergeLocalPullRequest,
  PR_STAGES,
  type PrStage,
  parseIssueNumberFromBranch,
  prKey,
  prStage,
  recordCommentDraft,
  recordPrereview,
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

/** The page shows at most this many pull requests per project. */
const PROJECT_PULL_REQUEST_LIMIT = 50;

export type PullRequestsPanelProps = {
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

function projectPullRequestKey(hostId: string, projectId: string) {
  return [hostId, "project_pull_request", "list", projectId] as const;
}

type PrView =
  | { kind: "list" }
  | { kind: "prereview"; projectId: string; number: number }
  | { kind: "session"; projectId: string; number: number };

function riskTone(risk: string): "neutral" | "success" | "warning" | "danger" {
  const lower = risk.toLocaleLowerCase();
  if (lower.includes("high") || lower.includes("critical")) {
    return "danger";
  }
  if (lower.includes("medium") || lower.includes("moderate")) {
    return "warning";
  }
  if (lower.includes("low")) {
    return "success";
  }
  return "neutral";
}

function buildLocalCommentDraft(input: {
  number: number;
  title?: string;
  risk?: string;
  summary?: string;
  files?: string[];
  ciNote?: string;
  focus?: string[];
}): string {
  const heading = input.title
    ? `## Pre-review: #${input.number} ${input.title}`
    : `## Pre-review: #${input.number}`;
  const lines = [heading];
  if (input.risk) {
    lines.push("", `Risk: ${input.risk}`);
  }
  if (input.summary) {
    lines.push("", input.summary);
  }
  if (input.ciNote) {
    lines.push("", `CI note: ${input.ciNote}`);
  }
  if (input.files && input.files.length > 0) {
    lines.push("", "Files:", ...input.files.map((file) => `- ${file}`));
  }
  if (input.focus && input.focus.length > 0) {
    lines.push("", "Focus:", ...input.focus.map((item) => `- ${item}`));
  }
  return lines.join("\n");
}

/**
 * Pull requests page: project switcher, Sync, stage filters and per-PR
 * pre-review, review session, derived Issue draft and merge actions. Forge
 * reads stay read-only; analysis results, sessions, drafts and local merge or
 * close transitions live in the per-host workflow state App owns.
 */
export function PullRequestsPanel({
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
}: PullRequestsPanelProps) {
  const t = useT();
  const opener = useSessionLinkOpener();
  const queryClient = useQueryClient();
  const localWorkflow = useToolWorkflowState(hostId);
  const workflow = workflowProp ?? localWorkflow;
  const { state, update } = workflow;
  const [search, setSearch] = useState("");
  const [sort, setSort] = useState<SortOrder>(SORT_RECENT);
  const [projectFilter, setProjectFilter] = useState<string>(ALL_PROJECTS);
  const [stage, setStage] = useState<PrStage>("all");
  const [view, setView] = useState<PrView>({ kind: "list" });
  const [syncing, setSyncing] = useState(false);
  const [pendingPrereview, setPendingPrereview] = useState<
    Record<string, true>
  >({});
  const [pendingMerge, setPendingMerge] = useState<Record<string, true>>({});
  const [actionErrors, setActionErrors] = useState<Record<string, string>>({});
  const [copiedDraft, setCopiedDraft] = useState(false);

  const available = typeof http.getProjectPullRequests === "function";
  const results = useQueries({
    queries: projects.map((project) => ({
      queryKey: projectPullRequestKey(hostId, project.project_id),
      queryFn: () =>
        http.getProjectPullRequests?.(
          project.project_id,
        ) as Promise<ProjectPullRequests>,
      enabled: available,
    })),
  });

  useEffect(() => {
    if (navTarget?.kind !== "pull-request") {
      return;
    }
    setView({
      kind: "prereview",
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
      ensureCreatedEvent(current, { kind: "pr", projectId, number }),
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
            queryKey: projectPullRequestKey(hostId, project.project_id),
          }),
        ),
      );
    } finally {
      setSyncing(false);
    }
  };

  const { rendered, noMatches } = buildToolListSections({
    projects,
    results,
    projectFilter,
    search,
    sort,
    limit: PROJECT_PULL_REQUEST_LIMIT,
    items: (data) => data.pull_requests,
  });

  const projectStatus = useMemo<Record<string, ToolProjectStatus>>(() => {
    const map: Record<string, ToolProjectStatus> = {};
    projects.forEach((project, index) => {
      const result = results[index];
      const data = result?.data;
      const unavailable =
        result?.isError === true || data?.unavailable === true;
      map[project.project_id] = {
        count: data ? data.pull_requests.length : undefined,
        unavailable,
      };
    });
    return map;
  }, [projects, results]);

  const stageLabels: Record<PrStage, string> = {
    all: t("All"),
    new: t("Needs pre-review"),
    prereviewed: t("Pre-reviewed"),
    in_session: t("In review"),
    reviewed: t("Reviewed"),
    merged: t("Merged"),
  };

  const stageSections =
    stage === "all"
      ? rendered
      : rendered
          .map((section) => ({
            ...section,
            rows: section.rows.filter(
              (pullRequest) =>
                prStage(state, section.project.project_id, pullRequest) ===
                stage,
            ),
          }))
          .filter(
            (section) =>
              section.unavailable ||
              section.rows.length > 0 ||
              (!section.data && !section.unavailable),
          );
  const stageNoMatches =
    stage !== "all" && stageSections.length === 0 && !noMatches;

  const findPullRequest = (
    projectId: string,
    number: number,
  ): PullRequestSummary | undefined => {
    const index = projects.findIndex(
      (project) => project.project_id === projectId,
    );
    if (index < 0) {
      return undefined;
    }
    return results[index]?.data?.pull_requests.find(
      (pullRequest) => pullRequest.number === number,
    );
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

  const runPrereview = async (projectId: string, number: number) => {
    const method = http.prereviewPullRequest;
    if (
      typeof method !== "function" ||
      !analysisRunner.available ||
      !analysisRunner.runner
    ) {
      return;
    }
    const key = prKey(projectId, number);
    clearActionError(key);
    setPendingPrereview((current) => ({ ...current, [key]: true }));
    try {
      const raw = await method(projectId, number, analysisRunner.runner);
      const record = parsePrereviewResponse(
        raw,
        analysisRunner.runner.provider_id,
      );
      if (!record) {
        setActionErrors((current) => ({
          ...current,
          [key]: t("The pre-review response could not be read."),
        }));
        return;
      }
      update((current) => recordPrereview(current, projectId, number, record));
    } catch (error) {
      setActionErrors((current) => ({
        ...current,
        [key]: describeError(error, t("Pre-review failed.")),
      }));
    } finally {
      setPendingPrereview((current) => {
        const next = { ...current };
        delete next[key];
        return next;
      });
    }
  };

  const runMerge = async (
    projectId: string,
    number: number,
    headBranch: string,
  ) => {
    const method = http.mergePullRequest;
    if (typeof method !== "function") {
      return;
    }
    const key = prKey(projectId, number);
    clearActionError(key);
    setPendingMerge((current) => ({ ...current, [key]: true }));
    try {
      const raw = await method(projectId, number);
      if (!parseMergeResponse(raw)) {
        setActionErrors((current) => ({
          ...current,
          [key]: t("The host did not merge this pull request."),
        }));
        return;
      }
      update((current) =>
        mergeLocalPullRequest(
          current,
          projectId,
          number,
          linkedIssueNumber(current, projectId, number, headBranch),
        ),
      );
    } catch (error) {
      setActionErrors((current) => ({
        ...current,
        [key]: describeError(error, t("Merge failed.")),
      }));
    } finally {
      setPendingMerge((current) => {
        const next = { ...current };
        delete next[key];
        return next;
      });
    }
  };

  const openReviewSession = (
    projectId: string,
    number: number,
    title?: string,
    headBranch?: string,
  ) => {
    const branch = `review/pr-${number}`;
    update((current) =>
      createReviewSession(current, { projectId, prNumber: number, branch }),
    );
    setView({ kind: "session", projectId, number });
    if (onStartSession) {
      const input: StartWorkflowSessionInput = {
        kind: "review",
        projectId,
        number,
        branch,
        prompt: buildReviewPrompt({ number, title, branch: headBranch }),
        ...(analysisRunner.runner ? { runner: analysisRunner.runner } : {}),
      };
      void onStartSession(input)
        .then((result) => {
          if (result?.threadId) {
            const threadId = result.threadId;
            update((current) =>
              attachReviewThread(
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

  const convertFinding = (
    projectId: string,
    prNumber: number,
    finding: string,
  ) => {
    update((current) =>
      createDerivedIssue(current, {
        projectId,
        sourcePrNumber: prNumber,
        title: finding,
        body: finding,
      }),
    );
  };

  const copyDraft = async (text: string) => {
    try {
      if (navigator.clipboard?.writeText) {
        await navigator.clipboard.writeText(text);
        setCopiedDraft(true);
      }
    } catch {
      setCopiedDraft(false);
    }
  };

  const backToList = () => setView({ kind: "list" });

  const renderActions = (
    projectId: string,
    pullRequest: PullRequestSummary,
  ) => {
    const key = prKey(projectId, pullRequest.number);
    const record = state.prereviews[key];
    const session = state.reviewSessions[key];
    const merged = state.merged[key] === true || pullRequest.state === "merged";
    const prereviewPending = pendingPrereview[key] === true;
    const mergePending = pendingMerge[key] === true;
    const canPrereview =
      typeof http.prereviewPullRequest === "function" &&
      analysisRunner.available;
    const canMerge = typeof http.mergePullRequest === "function" && !merged;
    return (
      <div className="flex flex-wrap items-center gap-1.5">
        <Button
          size="sm"
          variant="secondary"
          disabled={!canPrereview || prereviewPending}
          onClick={() => void runPrereview(projectId, pullRequest.number)}
        >
          {prereviewPending ? t("Pre-reviewing…") : t("Pre-review")}
        </Button>
        {record ? (
          <Button
            size="sm"
            variant="ghost"
            onClick={() =>
              setView({
                kind: "prereview",
                projectId,
                number: pullRequest.number,
              })
            }
          >
            {t("View pre-review")}
          </Button>
        ) : null}
        {session ? (
          <Button
            size="sm"
            variant="ghost"
            onClick={() =>
              setView({
                kind: "session",
                projectId,
                number: pullRequest.number,
              })
            }
          >
            {t("View review session")}
          </Button>
        ) : (
          <Button
            size="sm"
            variant="ghost"
            onClick={() =>
              openReviewSession(
                projectId,
                pullRequest.number,
                pullRequest.title,
                pullRequest.head_branch,
              )
            }
          >
            {t("Open review session")}
          </Button>
        )}
        <Button
          size="sm"
          variant="secondary"
          disabled={!canMerge || mergePending}
          onClick={() =>
            void runMerge(
              projectId,
              pullRequest.number,
              pullRequest.head_branch,
            )
          }
        >
          {mergePending ? t("Merging…") : t("Merge PR")}
        </Button>
      </div>
    );
  };

  const renderCard = (project: Project, pullRequest: PullRequestSummary) => {
    const key = prKey(project.project_id, pullRequest.number);
    const currentStage = prStage(state, project.project_id, pullRequest);
    const record = state.prereviews[key];
    const linkedIssue =
      linkedIssueNumber(
        state,
        project.project_id,
        pullRequest.number,
        pullRequest.head_branch,
      ) ?? state.prIssues[key];
    return (
      <li key={pullRequest.number} data-pr-key={key}>
        <article className="flex flex-col gap-2 rounded-md border border-border bg-surface px-3 py-2">
          <div className="flex flex-wrap items-center gap-2">
            <span className="inline-flex items-center gap-1 text-[11px] text-muted-foreground">
              <ProjectColorDot projectId={project.project_id} />
              {project.name}
            </span>
            {isHttpUrl(pullRequest.url) ? (
              <a
                href={pullRequest.url}
                target={opener ? undefined : "_blank"}
                rel="noopener noreferrer"
                onClick={(event) => {
                  if (
                    opener &&
                    isHttpUrl(pullRequest.url) &&
                    opener(pullRequest.url)
                  ) {
                    event.preventDefault();
                  }
                }}
                onAuxClick={(event) => {
                  if (
                    event.button === 1 &&
                    opener &&
                    isHttpUrl(pullRequest.url) &&
                    opener(pullRequest.url)
                  ) {
                    event.preventDefault();
                  }
                }}
                className="inline-flex min-w-0 items-center gap-1 text-sm font-medium hover:underline"
              >
                <span className="min-w-0 truncate">
                  #{pullRequest.number} {pullRequest.title}
                </span>
                <ExternalLink
                  aria-hidden="true"
                  className="size-3 shrink-0 text-muted-foreground"
                />
              </a>
            ) : (
              <span className="min-w-0 truncate text-sm font-medium">
                #{pullRequest.number} {pullRequest.title}
              </span>
            )}
            <span className="ml-auto flex shrink-0 flex-wrap items-center justify-end gap-1">
              <ToolBadge>{pullRequest.state}</ToolBadge>
              <ToolBadge
                tone={currentStage === "merged" ? "success" : "neutral"}
              >
                {stageLabels[currentStage]}
              </ToolBadge>
              {record?.result.ci_note ? (
                <ToolBadge tone="warning">
                  CI · {record.result.ci_note}
                </ToolBadge>
              ) : null}
            </span>
          </div>
          <p className="text-xs text-muted-foreground">
            <code>{pullRequest.head_branch}</code>
            {" → "}
            <code>{pullRequest.base_branch}</code>
          </p>
          {linkedIssue !== undefined ? (
            <div className="flex items-center gap-1.5">
              <CrossLinkChip
                tone="accent"
                onClick={() =>
                  onNavigate?.({
                    kind: "issue",
                    projectId: project.project_id,
                    number: linkedIssue,
                  })
                }
              >
                {t("From Issue #{number}", { number: linkedIssue })}
              </CrossLinkChip>
            </div>
          ) : null}
          {renderActions(project.project_id, pullRequest)}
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
    headBranch?: string,
  ) => {
    const key = prKey(projectId, number);
    const record = state.prereviews[key];
    const session = state.reviewSessions[key];
    const merged = state.merged[key] === true;
    const canPrereview =
      typeof http.prereviewPullRequest === "function" &&
      analysisRunner.available;
    const canMerge = typeof http.mergePullRequest === "function" && !merged;
    return (
      <div className="flex flex-wrap items-center gap-1.5">
        <Button
          size="sm"
          variant="secondary"
          disabled={!canPrereview || pendingPrereview[key] === true}
          onClick={() => void runPrereview(projectId, number)}
        >
          {pendingPrereview[key] === true
            ? t("Pre-reviewing…")
            : t("Pre-review")}
        </Button>
        {record ? (
          <Button
            size="sm"
            variant="ghost"
            onClick={() => setView({ kind: "prereview", projectId, number })}
          >
            {t("View pre-review")}
          </Button>
        ) : null}
        {session ? (
          <Button
            size="sm"
            variant="ghost"
            onClick={() => setView({ kind: "session", projectId, number })}
          >
            {t("View review session")}
          </Button>
        ) : (
          <Button
            size="sm"
            variant="ghost"
            onClick={() =>
              openReviewSession(projectId, number, title, headBranch)
            }
          >
            {t("Open review session")}
          </Button>
        )}
        <Button
          size="sm"
          variant="secondary"
          disabled={!canMerge || pendingMerge[key] === true}
          onClick={() => void runMerge(projectId, number, headBranch ?? "")}
        >
          {pendingMerge[key] === true ? t("Merging…") : t("Merge PR")}
        </Button>
      </div>
    );
  };

  const renderPrereviewScreen = (projectId: string, number: number) => {
    const pullRequest = findPullRequest(projectId, number);
    const key = prKey(projectId, number);
    const record = state.prereviews[key];
    const linkedIssue =
      state.prIssues[key] ??
      (pullRequest
        ? (parseIssueNumberFromBranch(pullRequest.head_branch) ?? undefined)
        : undefined);
    const events = timelineFor(state, {
      kind: "pr",
      projectId,
      number,
    });
    return (
      <section
        aria-label={t("Pre-review details")}
        data-testid="pre-review-screen"
        className="flex h-full min-h-0 flex-col gap-3 overflow-y-auto bg-background p-4"
      >
        <div className="flex flex-wrap items-center gap-2">
          <Button size="sm" variant="ghost" onClick={backToList}>
            <ArrowLeft aria-hidden="true" className="size-4" />
            {t("Back to list")}
          </Button>
          <h2 className="text-sm font-semibold">
            {t("Pre-review")} · #{number}
          </h2>
        </div>
        <div className="flex flex-wrap items-center gap-2">
          <span className="inline-flex items-center gap-1 text-xs text-muted-foreground">
            <ProjectColorDot projectId={projectId} />
            {projectLabel(projectId, projects)}
          </span>
          {pullRequest && isHttpUrl(pullRequest.url) ? (
            <a
              href={pullRequest.url}
              target={opener ? undefined : "_blank"}
              rel="noopener noreferrer"
              onClick={(event) => {
                if (
                  opener &&
                  isHttpUrl(pullRequest.url) &&
                  opener(pullRequest.url)
                ) {
                  event.preventDefault();
                }
              }}
              onAuxClick={(event) => {
                if (
                  event.button === 1 &&
                  opener &&
                  isHttpUrl(pullRequest.url) &&
                  opener(pullRequest.url)
                ) {
                  event.preventDefault();
                }
              }}
              className="inline-flex min-w-0 items-center gap-1 text-sm font-medium hover:underline"
            >
              <span className="min-w-0 truncate">
                #{pullRequest.number} {pullRequest.title}
              </span>
              <ExternalLink
                aria-hidden="true"
                className="size-3 shrink-0 text-muted-foreground"
              />
            </a>
          ) : pullRequest ? (
            <span className="min-w-0 truncate text-sm font-medium">
              #{pullRequest.number} {pullRequest.title}
            </span>
          ) : null}
          {pullRequest ? <ToolBadge>{pullRequest.state}</ToolBadge> : null}
          {linkedIssue !== undefined ? (
            <CrossLinkChip
              tone="accent"
              onClick={() =>
                onNavigate?.({
                  kind: "issue",
                  projectId,
                  number: linkedIssue,
                })
              }
            >
              {t("From Issue #{number}", { number: linkedIssue })}
            </CrossLinkChip>
          ) : null}
        </div>
        {renderDetailActions(
          projectId,
          number,
          pullRequest?.title,
          pullRequest?.head_branch,
        )}
        {actionErrors[key] ? (
          <p role="alert" className="text-xs text-danger">
            {actionErrors[key]}
          </p>
        ) : null}
        {record ? (
          <div
            data-testid="pre-review-result"
            className="flex flex-col gap-3 rounded-md border border-border bg-surface p-3"
          >
            <div className="flex flex-wrap items-center gap-2">
              <ToolBadge tone={riskTone(record.result.risk)}>
                {t("Risk")}: {record.result.risk}
              </ToolBadge>
              <span className="text-[11px] text-muted-foreground">
                {record.providerId}
              </span>
            </div>
            <p className="text-sm text-foreground">{record.result.summary}</p>
            {record.result.ci_note ? (
              <p className="text-xs text-muted-foreground">
                {t("CI note")}: {record.result.ci_note}
              </p>
            ) : null}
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
            <div className="flex flex-col gap-1">
              <h3 className="text-xs font-semibold text-muted-foreground uppercase">
                {t("Focus")}
              </h3>
              {record.result.focus.length > 0 ? (
                <ul className="flex flex-col gap-1.5">
                  {record.result.focus.map((finding, index) => (
                    <li
                      key={`${index}:${finding}`}
                      className="flex flex-wrap items-center justify-between gap-2 rounded-md border border-border bg-surface-raised px-2 py-1.5 text-xs"
                    >
                      <span className="min-w-0 flex-1">{finding}</span>
                      <Button
                        size="sm"
                        variant="ghost"
                        onClick={() =>
                          convertFinding(projectId, number, finding)
                        }
                      >
                        {t("Convert to issue draft")}
                      </Button>
                    </li>
                  ))}
                </ul>
              ) : record.result.summary ? (
                <div className="flex flex-wrap items-center justify-between gap-2 rounded-md border border-border bg-surface-raised px-2 py-1.5 text-xs">
                  <span className="min-w-0 flex-1">
                    {record.result.summary}
                  </span>
                  <Button
                    size="sm"
                    variant="ghost"
                    onClick={() =>
                      convertFinding(projectId, number, record.result.summary)
                    }
                  >
                    {t("Convert to issue draft")}
                  </Button>
                </div>
              ) : (
                <p className="text-xs text-muted-foreground">
                  {t("No focus items.")}
                </p>
              )}
            </div>
          </div>
        ) : (
          <p className="text-sm text-muted-foreground">
            {t("No pre-review yet.")}
          </p>
        )}
        <ToolTimelineCard events={events} />
      </section>
    );
  };

  const renderSessionScreen = (projectId: string, number: number) => {
    const pullRequest = findPullRequest(projectId, number);
    const key = prKey(projectId, number);
    const session = state.reviewSessions[key];
    const record = state.prereviews[key];
    const draft = state.drafts[key];
    const merged = state.merged[key] === true;
    const linkedIssue =
      linkedIssueNumber(
        state,
        projectId,
        number,
        pullRequest?.head_branch ?? "",
      ) ?? state.prIssues[key];
    const focus = record?.result.focus ?? [];
    const findings =
      focus.length > 0
        ? focus
        : record?.result.summary
          ? [record.result.summary]
          : [];
    const events = timelineFor(state, { kind: "pr", projectId, number });
    const canMerge = typeof http.mergePullRequest === "function" && !merged;
    return (
      <section
        aria-label={t("Review session")}
        data-testid="review-session-screen"
        className="flex h-full min-h-0 flex-col gap-3 overflow-y-auto bg-background p-4"
      >
        <div className="flex flex-wrap items-center gap-2">
          <Button size="sm" variant="ghost" onClick={backToList}>
            <ArrowLeft aria-hidden="true" className="size-4" />
            {t("Back to list")}
          </Button>
          <h2 className="text-sm font-semibold">
            {t("Review session")} · #{number}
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
          {pullRequest && isHttpUrl(pullRequest.url) ? (
            <a
              href={pullRequest.url}
              target={opener ? undefined : "_blank"}
              rel="noopener noreferrer"
              onClick={(event) => {
                if (
                  opener &&
                  isHttpUrl(pullRequest.url) &&
                  opener(pullRequest.url)
                ) {
                  event.preventDefault();
                }
              }}
              onAuxClick={(event) => {
                if (
                  event.button === 1 &&
                  opener &&
                  isHttpUrl(pullRequest.url) &&
                  opener(pullRequest.url)
                ) {
                  event.preventDefault();
                }
              }}
              className="inline-flex min-w-0 items-center gap-1 text-sm font-medium hover:underline"
            >
              <span className="min-w-0 truncate">
                #{pullRequest.number} {pullRequest.title}
              </span>
              <ExternalLink
                aria-hidden="true"
                className="size-3 shrink-0 text-muted-foreground"
              />
            </a>
          ) : pullRequest ? (
            <span className="min-w-0 truncate text-sm font-medium">
              #{pullRequest.number} {pullRequest.title}
            </span>
          ) : null}
          {linkedIssue !== undefined ? (
            <CrossLinkChip
              tone="accent"
              onClick={() =>
                onNavigate?.({
                  kind: "issue",
                  projectId,
                  number: linkedIssue,
                })
              }
            >
              {t("From Issue #{number}", { number: linkedIssue })}
            </CrossLinkChip>
          ) : null}
        </div>
        <div className="flex flex-col gap-1 rounded-md border border-border bg-surface p-3 text-xs">
          <h3 className="font-semibold text-muted-foreground uppercase">
            {t("Worktree")}
          </h3>
          <p className="text-muted-foreground">
            {t("Review branch")}:{" "}
            <code>{session?.branch ?? `review/pr-${number}`}</code>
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
        <div className="flex flex-col gap-1.5 rounded-md border border-border bg-surface p-3">
          <h3 className="text-xs font-semibold text-muted-foreground uppercase">
            {t("Findings and focus")}
          </h3>
          {findings.length > 0 ? (
            <ul className="flex flex-col gap-1.5">
              {findings.map((finding, index) => (
                <li
                  key={`${index}:${finding}`}
                  className="flex flex-wrap items-center justify-between gap-2 rounded-md border border-border bg-surface-raised px-2 py-1.5 text-xs"
                >
                  <span className="min-w-0 flex-1">{finding}</span>
                  <Button
                    size="sm"
                    variant="ghost"
                    onClick={() => convertFinding(projectId, number, finding)}
                  >
                    {t("Convert to issue draft")}
                  </Button>
                </li>
              ))}
            </ul>
          ) : (
            <p className="text-xs text-muted-foreground">
              {t("No findings yet.")}
            </p>
          )}
        </div>
        <div className="flex flex-col gap-2 rounded-md border border-border bg-surface p-3">
          <div className="flex flex-wrap items-center gap-1.5">
            <Button
              size="sm"
              variant="secondary"
              onClick={() => {
                setCopiedDraft(false);
                update((current) =>
                  recordCommentDraft(
                    current,
                    projectId,
                    number,
                    buildLocalCommentDraft({
                      number,
                      title: pullRequest?.title,
                      risk: record?.result.risk,
                      summary: record?.result.summary,
                      files: record?.result.files,
                      ciNote: record?.result.ci_note,
                      focus: record?.result.focus,
                    }),
                  ),
                );
              }}
            >
              {t("Generate comment draft")}
            </Button>
            <Button
              size="sm"
              variant="ghost"
              disabled={!draft}
              onClick={() => draft && void copyDraft(draft.text)}
            >
              <Copy aria-hidden="true" className="size-3.5" />
              {copiedDraft ? t("Copied") : t("Copy comment draft")}
            </Button>
            <Button
              size="sm"
              variant="ghost"
              disabled={session?.status === "done"}
              onClick={() =>
                update((current) =>
                  finishReviewSession(current, projectId, number),
                )
              }
            >
              <Check aria-hidden="true" className="size-3.5" />
              {t("End review")}
            </Button>
            <Button
              size="sm"
              variant="secondary"
              disabled={!canMerge || pendingMerge[key] === true}
              onClick={() =>
                void runMerge(projectId, number, pullRequest?.head_branch ?? "")
              }
            >
              {pendingMerge[key] === true
                ? t("Merging…")
                : merged
                  ? t("Merged")
                  : t("Merge PR")}
            </Button>
          </div>
          {draft ? (
            <textarea
              aria-label={t("Comment draft")}
              readOnly
              value={draft.text}
              rows={Math.min(12, Math.max(4, draft.text.split("\n").length))}
              className="w-full resize-y rounded-md border border-border bg-surface-raised p-2 font-mono text-xs text-foreground focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus"
            />
          ) : (
            <p className="text-xs text-muted-foreground">
              {t("No comment draft yet.")}
            </p>
          )}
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

  if (view.kind === "prereview") {
    return renderPrereviewScreen(view.projectId, view.number);
  }
  if (view.kind === "session") {
    return renderSessionScreen(view.projectId, view.number);
  }

  const prereviewMethodMissing =
    available && typeof http.prereviewPullRequest !== "function";

  return (
    <section
      aria-label={t("Pull requests")}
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
        <h2 className="text-sm font-semibold">{t("Pull requests")}</h2>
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
        searchLabel={t("Search pull requests")}
        sortLabel={t("Sort pull requests")}
      />

      <ToolStageFilters
        stages={PR_STAGES}
        labels={stageLabels}
        value={stage}
        onChange={setStage}
        label={t("Pull request stage")}
      />

      {available && !analysisRunner.available ? (
        <AnalysisUnavailableBanner
          message={t("Pre-review and review analysis need an analysis runner.")}
          hint={t("Choose one in Settings → Composer.")}
          onOpenSettings={onOpenComposerSettings}
        />
      ) : prereviewMethodMissing ? (
        <p className="mt-3 text-xs text-muted-foreground">
          {t("Pre-review is unavailable on this host.")}
        </p>
      ) : null}

      {!available ? (
        <p className="mt-4 text-sm text-muted-foreground">
          {t("Pull requests are unavailable on this host.")}
        </p>
      ) : projects.length === 0 ? (
        <p className="mt-4 text-sm text-muted-foreground">
          {t("No projects to read.")}
        </p>
      ) : noMatches || stageNoMatches ? (
        <p className="mt-4 text-sm text-muted-foreground">
          {t("No matching pull requests.")}
        </p>
      ) : (
        <div className="mt-4 flex flex-col gap-5">
          {stageSections.map(({ project, result, data, unavailable, rows }) => {
            return (
              <section
                key={project.project_id}
                aria-label={t("{project} pull requests", {
                  project: project.name,
                })}
                className="flex flex-col gap-2"
              >
                <h3 className="text-xs font-semibold tracking-wide text-muted-foreground uppercase">
                  {project.name}
                </h3>
                {unavailable ? (
                  <p className="text-sm text-muted-foreground">
                    {t("Pull requests are unavailable for this project.")}
                  </p>
                ) : !data || result?.isPending ? (
                  <p className="text-sm text-muted-foreground">
                    {t("Loading…")}
                  </p>
                ) : rows.length > 0 ? (
                  <ul className="flex flex-col gap-2">
                    {rows.map((pullRequest) =>
                      renderCard(project, pullRequest),
                    )}
                  </ul>
                ) : (
                  <p className="text-sm text-muted-foreground">
                    {t("No open pull requests.")}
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
