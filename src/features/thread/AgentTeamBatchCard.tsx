import type {
  AgentTeamPlaybookDefinition,
  AgentTeamPlaybookRun,
  AgentTeamWorkerDecision,
  AgentTeamWorkerEvent,
  AgentTeamWorkerReplyDecisionParams,
  AgentTeamWorkerSummary,
  Approval,
} from "@braid/protocol-ts";
import { useEffect, useState } from "react";
import { AgentLogo } from "@/components/agentic/agent-logo";
import { MarkdownText } from "@/components/agentic/markdown-text";
import { formatMessageTime } from "@/components/agentic/message-bubble";
import { Button } from "@/components/ui/button";
import { describeError, failureOf } from "@/lib/errors";
import { type Translate, useT } from "@/lib/i18n";
import { cn } from "@/lib/utils";
import {
  AgentTeamApprovalBars,
  type AgentTeamWorkerRelayRequest,
  agentWorkerStatusMeta,
  agentWorkerTitle,
  buildAgentTeamWorkerRelayActions,
  finiteCost,
  formatUsd,
  resolveWorkerMergeTarget,
  workerAtHandle,
  workerDisplayHandle,
  workerDurationLabel,
  workerProgressPercent,
  workerTotalUsage,
  workerWaitingDecision,
} from "./AgentTeamWorkerRow";
import { workerShortId } from "./agent-team-runs";
import {
  currentPlaybookStage,
  playbookAdvanceCommand,
  playbookStageDisplayTitle,
} from "./playbooks";
import type { SessionArtifact } from "./session-artifacts";

/** One aggregated batch of workers sharing a stage or playbook run. */
export type AgentTeamWorkerBatch = {
  id: string;
  title: string;
  workers: AgentTeamWorkerSummary[];
  cumulativeCost: number | null;
};

/** One batch id per direct spawn; concurrent workers share the spawn's created_at. */
function directWorkerBatchId(worker: AgentTeamWorkerSummary): string {
  const createdAt = worker.created_at;
  return typeof createdAt === "number" && Number.isFinite(createdAt)
    ? `workers:${createdAt}`
    : "workers";
}

function isDirectWorkerBatchId(id: string): boolean {
  return id === "workers" || id.startsWith("workers:");
}

/** Groups workers by stage (or playbook run) while preserving dispatch order. */
export function groupAgentTeamWorkers(
  workers: readonly AgentTeamWorkerSummary[],
  playbooks: readonly AgentTeamPlaybookDefinition[] | undefined,
  t: Translate,
): AgentTeamWorkerBatch[] {
  const ordered = [...workers].sort(
    (left, right) =>
      left.created_at - right.created_at ||
      left.worker_id.localeCompare(right.worker_id),
  );
  const groups = new Map<string, AgentTeamWorkerSummary[]>();
  for (const worker of ordered) {
    const id =
      worker.stage_id?.trim() ||
      worker.playbook_run_id?.trim() ||
      directWorkerBatchId(worker);
    const existing = groups.get(id);
    if (existing) {
      existing.push(worker);
    } else {
      groups.set(id, [worker]);
    }
  }
  return [...groups.entries()].map(([id, list]) => {
    const direct = isDirectWorkerBatchId(id);
    const definition = direct
      ? null
      : ((playbooks ?? []).find((playbook) =>
          playbook.stages.some((stage) => stage.stage_id === id),
        ) ?? null);
    const title = direct
      ? t("Agent Workers")
      : playbookStageDisplayTitle(id, definition, t);
    let cost = 0;
    let hasCost = false;
    for (const worker of list) {
      const value = finiteCost(workerTotalUsage(worker));
      if (value !== null) {
        cost += value;
        hasCost = true;
      }
    }
    return {
      id,
      title,
      workers: list,
      cumulativeCost: hasCost ? cost : null,
    };
  });
}

/** Compact status mark: warning dot, spinner ring or success/failure dot. */
export function WorkerStatusMark({
  worker,
  className,
}: {
  worker: AgentTeamWorkerSummary;
  className?: string;
}) {
  const status = worker.status;
  if (status === "running" || status === "preparing") {
    return (
      <span
        aria-hidden="true"
        data-worker-status-mark="running"
        className={cn(
          "inline-block size-2.5 shrink-0 animate-spin rounded-full border-[1.5px] border-accent border-t-transparent",
          className,
        )}
      />
    );
  }
  const tone =
    status === "completed"
      ? "bg-success"
      : status === "failed"
        ? "bg-danger"
        : status === "waiting_decision" || status === "waiting_approval"
          ? "bg-warning"
          : status === "cancelled" || status === "interrupted"
            ? "bg-warning/70"
            : "bg-muted-foreground/45";
  return (
    <span
      aria-hidden="true"
      data-worker-status-mark={status}
      className={cn(
        "inline-block size-1.5 shrink-0 rounded-full",
        tone,
        className,
      )}
    />
  );
}

/** Leader autonomous replies recorded as lightweight single-line logs. */
export function leaderAutonomousEvents(
  workerEvents:
    | Readonly<Record<string, readonly AgentTeamWorkerEvent[]>>
    | undefined,
): AgentTeamWorkerEvent[] {
  if (!workerEvents) {
    return [];
  }
  const collected: AgentTeamWorkerEvent[] = [];
  for (const events of Object.values(workerEvents)) {
    for (const event of events ?? []) {
      if (event.kind === "leader_reply") {
        collected.push(event);
        continue;
      }
      if (event.kind === "decision_answered") {
        const answeredBy = event.payload?.answered_by;
        if (answeredBy === "leader" || answeredBy === "answered_by_leader") {
          collected.push(event);
        }
      }
    }
  }
  collected.sort(
    (left, right) =>
      left.created_at - right.created_at ||
      left.event_id.localeCompare(right.event_id),
  );
  const passthrough: AgentTeamWorkerEvent[] = [];
  const byDecision = new Map<string, AgentTeamWorkerEvent>();
  for (const event of collected) {
    const rawDecision = event.payload?.decision_id;
    const decisionId =
      typeof rawDecision === "string" && rawDecision.trim()
        ? rawDecision.trim()
        : null;
    if (!decisionId) {
      passthrough.push(event);
      continue;
    }
    const existing = byDecision.get(decisionId);
    if (!existing) {
      byDecision.set(decisionId, event);
      continue;
    }
    if (existing.kind !== "leader_reply" && event.kind === "leader_reply") {
      byDecision.set(decisionId, event);
    }
  }
  return [...passthrough, ...byDecision.values()].sort(
    (left, right) =>
      left.created_at - right.created_at ||
      left.event_id.localeCompare(right.event_id),
  );
}

/** Pending escalation decision of one worker, when any. */
export function workerPendingDecision(
  worker: AgentTeamWorkerSummary,
  decisions?: readonly AgentTeamWorkerDecision[],
): AgentTeamWorkerDecision | null {
  if (worker.pending_decision) {
    return worker.pending_decision;
  }
  const pending = (decisions ?? [])
    .filter(
      (decision) =>
        decision.worker_id === worker.worker_id &&
        decision.status === "pending",
    )
    .sort((left, right) => right.created_at - left.created_at)[0];
  return pending ?? null;
}

/** Active run parked on the plan confirmation gate, when any. */
export function playbookPlanConfirmationRun(
  runs: readonly AgentTeamPlaybookRun[] | null | undefined,
): AgentTeamPlaybookRun | null {
  if (!runs || runs.length === 0) {
    return null;
  }
  const ordered = [...runs].sort(
    (left, right) =>
      right.updated_at - left.updated_at ||
      right.playbook_run_id.localeCompare(left.playbook_run_id),
  );
  for (const run of ordered) {
    const stage = currentPlaybookStage(run);
    if (stage?.stage_id !== "plan_confirm") {
      continue;
    }
    if (run.status === "waiting_gate" || stage.status === "waiting_gate") {
      return run;
    }
  }
  return null;
}

/** Latest run that reached its final delivery stage. */
export function playbookDeliveryRun(
  runs: readonly AgentTeamPlaybookRun[] | null | undefined,
): AgentTeamPlaybookRun | null {
  if (!runs || runs.length === 0) {
    return null;
  }
  const ordered = [...runs].sort(
    (left, right) =>
      right.updated_at - left.updated_at ||
      right.playbook_run_id.localeCompare(left.playbook_run_id),
  );
  for (const run of ordered) {
    if (run.status === "completed") {
      return run;
    }
    const deliver = run.stages.find((stage) => stage.stage_id === "deliver");
    if (deliver?.status === "completed") {
      return run;
    }
  }
  return null;
}

export type AgentTeamPlanRow = {
  worker: AgentTeamWorkerSummary;
  direction: string;
  writeScope: string;
  verifyCommands: string;
};

/** Plan confirmation table rows built from implementer/worker write scopes. */
export function agentTeamPlanRows(
  workers: readonly AgentTeamWorkerSummary[],
): AgentTeamPlanRow[] {
  const implementers = workers.filter(
    (worker) => worker.agent_id === "implementer",
  );
  const scoped = workers.filter(
    (worker) => (worker.task_packet?.write_scope?.length ?? 0) > 0,
  );
  const selected =
    implementers.length > 0
      ? implementers
      : scoped.length > 0
        ? scoped
        : workers;
  return selected.map((worker) => ({
    worker,
    direction: worker.direction?.trim() || workerShortId(worker),
    writeScope:
      worker.task_packet.write_scope.length > 0
        ? worker.task_packet.write_scope.join(", ")
        : "—",
    verifyCommands:
      worker.task_packet.verify_commands.length > 0
        ? worker.task_packet.verify_commands.join(" · ")
        : "—",
  }));
}

/** Direction count of a worker set derived from their readable directions. */
const MERGED_WRITE_PERMISSION_POLICIES = new Set([
  "auto_write",
  "isolated_write",
  "full_access",
]);

/**
 * Distinct business directions whose write-capable workers merged into the main workspace.
 * Read-only research/scout and reviewer workers never contribute a merged write direction.
 */
export function mergedWriteDirectionCount(
  workers: readonly AgentTeamWorkerSummary[],
): number {
  const directions = new Set<string>();
  for (const worker of workers) {
    if (worker.worktree_merge_state !== "merged") {
      continue;
    }
    if (!MERGED_WRITE_PERMISSION_POLICIES.has(worker.permission_policy)) {
      continue;
    }
    if (worker.agent_id === "scout" || worker.agent_id === "reviewer") {
      continue;
    }
    directions.add(
      worker.direction?.trim() || workerShortId(worker) || worker.worker_id,
    );
  }
  return directions.size;
}

export type AgentTeamBatchCardProps = {
  batch: AgentTeamWorkerBatch;
  reviewRoundsLimit?: number;
  approvals?: readonly Approval[];
  relatedWorkers?: readonly AgentTeamWorkerSummary[];
  workerArtifacts?: Readonly<Record<string, SessionArtifact | undefined>>;
  onOpenWorker?: (workerId: string, title?: string) => void;
  onOpenDiff?: (workerId: string, title?: string) => void;
  onPrefillComposer?: (request: AgentTeamWorkerRelayRequest) => void;
  onSetArtifactPinned?: (artifact: SessionArtifact, pinned: boolean) => void;
  onCommand?: (command: Record<string, unknown>) => unknown;
};

/** Compact aggregated batch card: one ~44px row per business direction. */
export function AgentTeamBatchCard({
  batch,
  reviewRoundsLimit = 2,
  approvals = [],
  relatedWorkers = [],
  workerArtifacts,
  onOpenWorker,
  onOpenDiff,
  onPrefillComposer,
  onSetArtifactPinned,
  onCommand,
}: AgentTeamBatchCardProps) {
  const t = useT();
  const pendingApprovals = approvals.filter(
    (approval) =>
      approval.status === "pending" &&
      batch.workers.some(
        (worker) => worker.worker_id === approval.agent_team_worker_id,
      ),
  );
  return (
    <section
      data-testid="agent-team-batch-card"
      data-agent-team-batch={batch.id}
      className="overflow-hidden rounded-card border border-border bg-surface"
    >
      <div className="flex items-center justify-between gap-2.5 border-b border-border/65 px-3.5 py-2">
        <div className="flex min-w-0 items-center gap-2 text-xs font-medium">
          <span className="min-w-0 truncate">{batch.title}</span>
          <span className="shrink-0 font-normal text-muted-foreground">
            {batch.workers.length === 1
              ? t("1 direction")
              : t("{count} directions", { count: batch.workers.length })}
          </span>
        </div>
        {batch.cumulativeCost !== null ? (
          <span
            data-agent-team-batch-cost
            className="shrink-0 text-[11px] text-muted-foreground tabular-nums"
          >
            {t("Cumulative {cost}", {
              cost: formatUsd(batch.cumulativeCost),
            })}
          </span>
        ) : null}
      </div>
      <div className="flex flex-col">
        {batch.workers.map((worker) => (
          <AgentTeamBatchRow
            key={worker.worker_id}
            worker={worker}
            reviewRoundsLimit={reviewRoundsLimit}
            relatedWorkers={relatedWorkers}
            artifact={workerArtifacts?.[worker.worker_id]}
            onOpenWorker={onOpenWorker}
            onOpenDiff={onOpenDiff}
            onPrefillComposer={onPrefillComposer}
            onSetArtifactPinned={onSetArtifactPinned}
            onCommand={onCommand}
          />
        ))}
      </div>
      {pendingApprovals.length > 0 ? (
        <div className="border-t border-border/50 px-3.5 py-2">
          <AgentTeamApprovalBars
            approvals={pendingApprovals}
            onCommand={onCommand ?? (() => undefined)}
          />
        </div>
      ) : null}
    </section>
  );
}

function AgentTeamBatchRow({
  worker,
  reviewRoundsLimit,
  relatedWorkers,
  artifact,
  onOpenWorker,
  onOpenDiff,
  onPrefillComposer,
  onSetArtifactPinned,
  onCommand,
}: {
  worker: AgentTeamWorkerSummary;
  reviewRoundsLimit: number;
  relatedWorkers: readonly AgentTeamWorkerSummary[];
  artifact?: SessionArtifact;
  onOpenWorker?: (workerId: string, title?: string) => void;
  onOpenDiff?: (workerId: string, title?: string) => void;
  onPrefillComposer?: (request: AgentTeamWorkerRelayRequest) => void;
  onSetArtifactPinned?: (artifact: SessionArtifact, pinned: boolean) => void;
  onCommand?: (command: Record<string, unknown>) => unknown;
}) {
  const t = useT();
  const waiting = workerWaitingDecision(worker);
  const pending = worker.pending_decision ?? null;
  const title = agentWorkerTitle(worker);
  const handle = workerDisplayHandle(worker);
  const status = agentWorkerStatusMeta(worker.status);
  const activeStatus =
    worker.status === "queued" ||
    worker.status === "preparing" ||
    worker.status === "running" ||
    worker.status === "waiting_approval";
  const percent = workerProgressPercent(worker);
  const isReviewRework =
    worker.agent_id === "reviewer" && worker.review_round > 0;
  const description = waiting
    ? pending?.question?.trim() || t("Waiting decision")
    : worker.latest_progress?.trim() || worker.title.trim() || t(status.label);
  const mergeTarget = resolveWorkerMergeTarget(worker, relatedWorkers);
  const running =
    worker.status === "queued" ||
    worker.status === "preparing" ||
    worker.status === "running";
  const relayActions = buildAgentTeamWorkerRelayActions({
    worker,
    relatedWorkers,
    artifact,
    onOpenDiff,
    onPrefillComposer,
    onSetArtifactPinned,
    onMerge:
      mergeTarget && onCommand
        ? (target) => {
            void onCommand({
              method: "agent_team_worktree_merge",
              thread_id: target.parent_thread_id,
              worker_id: target.worker_id,
            });
          }
        : undefined,
    t,
  });
  return (
    <div
      data-agent-team-worker={worker.worker_id}
      data-agent-team-worker-status={worker.status}
      data-agent-team-worker-verdict={worker.verdict ?? undefined}
      data-testid={`agent-team-worker-${worker.worker_id}`}
      className={cn(
        "group/row relative border-t border-border/50 first:border-t-0",
        waiting && "bg-warning-surface/25",
      )}
    >
      <div className="flex w-full items-center gap-2">
        <button
          type="button"
          aria-label={`${workerAtHandle(worker)} · ${t(status.label)} · ${description}`}
          onClick={() => onOpenWorker?.(worker.worker_id, title)}
          className="flex min-w-0 flex-1 items-center gap-3 px-3.5 py-2.5 text-left transition-colors hover:bg-foreground/[0.028] focus-visible:outline-2 focus-visible:outline-offset-[-2px] focus-visible:outline-focus"
        >
          <span className="flex w-[214px] shrink-0 items-center gap-2">
            <WorkerStatusMark worker={worker} />
            <AgentLogo
              providerId={worker.provider}
              className="size-4 shrink-0 text-foreground/80"
            />
            <span
              title={handle}
              className="min-w-0 truncate font-mono text-xs font-medium text-foreground"
            >
              {handle}
            </span>
          </span>
          <span
            className={cn(
              "min-w-0 flex-1 truncate text-xs",
              waiting ? "text-warning" : "text-muted-foreground",
            )}
          >
            {description}
          </span>
          <span className="flex shrink-0 items-center gap-2.5 text-[11.5px] text-muted-foreground tabular-nums">
            {waiting ? (
              <span
                data-agent-worker-row-state="waiting"
                className="font-medium text-warning"
              >
                {t("Waiting decision")}
              </span>
            ) : null}
            {percent !== null ? (
              <span
                data-agent-worker-row-state="progress"
                className={cn(
                  !waiting && activeStatus && "font-medium text-accent",
                )}
              >
                {`${percent}%`}
              </span>
            ) : null}
            {!waiting && percent === null && isReviewRework ? (
              <span data-agent-worker-row-state="rework">
                {t("Rework R{current}/{limit}", {
                  current: worker.review_round,
                  limit: reviewRoundsLimit,
                })}
              </span>
            ) : null}
            {!waiting &&
            percent === null &&
            !isReviewRework &&
            worker.status === "completed" ? (
              <span data-agent-worker-row-state="done" className="text-success">
                ✓
              </span>
            ) : null}
            <span data-agent-worker-row-elapsed>
              {workerDurationLabel(worker, t)}
            </span>
          </span>
        </button>
        {onOpenWorker ? (
          <button
            type="button"
            aria-label={t("Details")}
            title={t("Details")}
            data-testid={`agent-team-worker-open-${worker.worker_id}`}
            onClick={() => onOpenWorker(worker.worker_id, title)}
            className="shrink-0 cursor-pointer px-2.5 py-2 text-sm text-muted-foreground transition-colors hover:text-foreground focus-visible:outline-2 focus-visible:outline-offset-[-2px] focus-visible:outline-focus"
          >
            ›
          </button>
        ) : null}
      </div>
      {!running && relayActions.length > 0 ? (
        <div
          data-testid="agent-worker-relay"
          className="pointer-events-none absolute top-1/2 right-8 z-10 flex -translate-y-1/2 items-center gap-1 rounded-md border border-border bg-surface-raised/95 px-1.5 py-1 opacity-0 shadow-sm transition-opacity group-hover/row:pointer-events-auto group-hover/row:opacity-100 group-focus-within/row:pointer-events-auto group-focus-within/row:opacity-100"
        >
          {relayActions.map((action) => (
            <Button
              key={action.key}
              size="sm"
              variant={action.variant}
              disabled={action.disabled}
              title={action.title}
              data-agent-worker-relay-action={action.key}
              className="h-6 px-1.5 text-[11px]"
              onClick={action.onClick}
            >
              {action.label}
            </Button>
          ))}
        </div>
      ) : null}
    </div>
  );
}

/** Lightweight single-line record of a Leader autonomous reply. */
export function AgentTeamAutoLog({
  event,
  handle,
}: {
  event: AgentTeamWorkerEvent;
  handle: string;
}) {
  const t = useT();
  return (
    <div
      data-testid="agent-team-auto-log"
      data-agent-team-auto-log-kind={event.kind}
      className="flex items-center justify-between gap-2.5 px-1.5 py-0.5 text-xs text-muted-foreground"
    >
      <span className="min-w-0 truncate">
        ↳{" "}
        {t("Orchestrator replied to @{handle}: {summary}", {
          handle,
          summary: event.summary,
        })}
      </span>
      <span className="shrink-0 font-mono text-[10.5px] tabular-nums">
        {formatMessageTime(event.created_at)}
      </span>
    </div>
  );
}

export type AgentTeamPlanCardProps = {
  run: AgentTeamPlaybookRun;
  planArtifactName?: string | null;
  /** Path of the plan artifact, used by the open-full-artifact action. */
  planArtifactPath?: string | null;
  /** Reads the bound plan artifact's Markdown body for inline preview. */
  onReadPlanArtifact?: (artifactId: string) => Promise<string> | string;
  /** Opens the full plan artifact in a workspace file tab. */
  onOpenArtifact?: (path: string) => void;
  onAdvance?: (run: AgentTeamPlaybookRun, note?: string | null) => unknown;
  onRequestPlanRevision?: (run: AgentTeamPlaybookRun) => unknown;
  onCommand?: (command: Record<string, unknown>) => unknown;
};

/** Focal plan confirmation card with the plan body and write scope / verify table. */
export function AgentTeamPlanCard({
  run,
  planArtifactName,
  planArtifactPath,
  onReadPlanArtifact,
  onOpenArtifact,
  onAdvance,
  onRequestPlanRevision,
  onCommand,
}: AgentTeamPlanCardProps) {
  const t = useT();
  const [busy, setBusy] = useState<"advance" | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [planContent, setPlanContent] = useState<string | null>(null);
  const [planLoading, setPlanLoading] = useState(false);
  const [planLoadError, setPlanLoadError] = useState(false);
  const [planExpanded, setPlanExpanded] = useState(false);
  const stage =
    run.stages.find((entry) => entry.stage_id === "plan_confirm") ??
    currentPlaybookStage(run);
  const directions = stage?.plan_directions ?? [];
  const conflicts = stage?.plan_scope_conflicts ?? [];
  const artifactId = stage?.plan_artifact_id?.trim() || null;
  const artifactBound = artifactId !== null;
  useEffect(() => {
    let cancelled = false;
    setPlanContent(null);
    setPlanLoadError(false);
    setPlanExpanded(false);
    if (!artifactId || !onReadPlanArtifact) {
      setPlanLoading(false);
      return;
    }
    setPlanLoading(true);
    const load = async () => {
      try {
        const text = await onReadPlanArtifact(artifactId);
        if (!cancelled) {
          setPlanContent(text);
          setPlanLoading(false);
        }
      } catch {
        if (!cancelled) {
          setPlanLoadError(true);
          setPlanLoading(false);
        }
      }
    };
    void load();
    return () => {
      cancelled = true;
    };
  }, [artifactId, onReadPlanArtifact]);
  const count = directions.length;
  const artifactLabel = planArtifactName?.trim() || artifactId;
  const advance = onAdvance
    ? () => onAdvance(run)
    : onCommand
      ? () =>
          onCommand(playbookAdvanceCommand(run.thread_id, run.playbook_run_id))
      : null;
  const requestRevision = onRequestPlanRevision
    ? () => onRequestPlanRevision(run)
    : null;
  const runAdvance = async (invoke: () => unknown) => {
    if (busy) {
      return;
    }
    setBusy("advance");
    setError(null);
    try {
      const result = await invoke();
      const failure = failureOf(result, t);
      if (failure) {
        setError(failure);
      }
    } catch (cause) {
      setError(
        describeError(cause, t("The playbook action could not be sent.")),
      );
    } finally {
      setBusy(null);
    }
  };
  return (
    <section
      data-testid="agent-team-plan-card"
      data-playbook-run={run.playbook_run_id}
      className="overflow-hidden rounded-card border border-border bg-surface"
    >
      <div className="flex items-center justify-between gap-2.5 border-b border-border/65 px-3.5 py-2">
        <div className="flex min-w-0 items-center gap-2 text-xs font-medium">
          <span aria-hidden="true" className="text-success">
            ✓
          </span>
          <span className="min-w-0 truncate">{t("Plan confirmation")}</span>
          <span className="shrink-0 font-normal text-muted-foreground">
            {count === 1
              ? t("1 direction")
              : t("{count} directions", { count })}
          </span>
        </div>
        {artifactLabel ? (
          <span className="shrink-0 font-mono text-[11px] text-muted-foreground">
            {artifactLabel}
          </span>
        ) : null}
      </div>
      <div className="flex flex-col gap-2.5 px-3.5 py-3">
        {artifactBound ? (
          <div
            data-testid="agent-team-plan-content"
            className="flex flex-col gap-1.5 rounded-md border border-border bg-surface-muted px-2.5 py-2"
          >
            <div className="flex flex-wrap items-center justify-between gap-2">
              <span className="text-[11px] font-medium text-muted-foreground">
                {t("Plan document")}
              </span>
              <div className="flex items-center gap-1.5">
                {planContent !== null ? (
                  <Button
                    size="sm"
                    variant="ghost"
                    aria-expanded={planExpanded}
                    onClick={() => setPlanExpanded((expanded) => !expanded)}
                  >
                    {t(planExpanded ? "Collapse plan" : "Show full plan")}
                  </Button>
                ) : null}
                {planArtifactPath && onOpenArtifact ? (
                  <Button
                    size="sm"
                    variant="outline"
                    onClick={() => onOpenArtifact(planArtifactPath)}
                  >
                    {t("Open full artifact")}
                  </Button>
                ) : null}
              </div>
            </div>
            {planLoading ? (
              <p className="text-[11.5px] text-muted-foreground">
                {t("Loading plan…")}
              </p>
            ) : planLoadError ? (
              <p role="alert" className="text-[11.5px] text-danger">
                {t("The plan content could not be loaded.")}
              </p>
            ) : planContent !== null ? (
              <div
                className={cn(
                  "rounded-md border border-border bg-surface px-2.5 py-2 text-xs",
                  !planExpanded && "max-h-64 overflow-y-auto",
                )}
              >
                <MarkdownText text={planContent} onOpenFile={onOpenArtifact} />
              </div>
            ) : null}
          </div>
        ) : null}
        <table className="w-full border-collapse text-xs">
          <thead>
            <tr className="text-[11px] text-muted-foreground">
              <th className="border-b border-border/55 px-2.5 py-1.5 text-left font-medium">
                {t("Direction")}
              </th>
              <th className="border-b border-border/55 px-2.5 py-1.5 text-left font-medium">
                {t("Write scope")}
              </th>
              <th className="border-b border-border/55 px-2.5 py-1.5 text-left font-medium">
                {t("Verify commands")}
              </th>
            </tr>
          </thead>
          <tbody>
            {directions.map((direction, index) => {
              const directionLabel = direction.direction.trim() || "—";
              const writeScope = direction.write_scope.join(", ").trim() || "—";
              const verifyCommands =
                direction.verify_commands.join(" · ").trim() || "—";
              return (
                <tr
                  key={`${directionLabel}:${index}`}
                  data-agent-team-plan-row={directionLabel}
                >
                  <td className="border-b border-border/55 px-2.5 py-1.5 font-mono text-accent">
                    {directionLabel}
                  </td>
                  <td className="border-b border-border/55 px-2.5 py-1.5 font-mono text-muted-foreground">
                    {writeScope}
                  </td>
                  <td className="border-b border-border/55 px-2.5 py-1.5 font-mono text-muted-foreground">
                    {verifyCommands}
                  </td>
                </tr>
              );
            })}
          </tbody>
        </table>
        {conflicts.length > 0 ? (
          <div
            role="alert"
            data-agent-team-plan-conflicts
            className="rounded-md border border-warning/40 bg-warning-surface px-2.5 py-2 text-[11.5px] text-warning"
          >
            <p className="font-medium">
              {t("write_scope static check detected {count} conflicts", {
                count: conflicts.length,
              })}
            </p>
            <ul className="mt-1 list-disc pl-4">
              {conflicts.map((conflict, index) => (
                <li
                  key={`${conflict}:${index}`}
                  data-agent-team-plan-conflict
                  className="break-words"
                >
                  {conflict}
                </li>
              ))}
            </ul>
          </div>
        ) : null}
        {!artifactBound ? (
          <p
            role="status"
            data-agent-team-plan-waiting
            className="text-[11.5px] font-medium text-warning"
          >
            {t("Waiting for Orchestrator to submit a structured plan…")}
          </p>
        ) : null}
        <div className="flex flex-wrap items-center justify-between gap-2">
          <span
            className={cn(
              "text-[11.5px]",
              conflicts.length > 0
                ? "font-medium text-warning"
                : "text-muted-foreground",
            )}
          >
            {conflicts.length > 0
              ? t("write_scope static check detected {count} conflicts", {
                  count: conflicts.length,
                })
              : t(
                  "write_scope static check 0 conflicts · confirm to auto-run implementation, review and delivery",
                )}
          </span>
          <div className="flex items-center gap-1.5">
            <Button
              size="sm"
              variant="outline"
              disabled={busy !== null || !requestRevision}
              onClick={() => {
                requestRevision?.();
              }}
            >
              {t("Request revision")}
            </Button>
            <Button
              size="sm"
              variant="default"
              disabled={busy !== null || !advance || !artifactBound}
              onClick={() => {
                if (advance && artifactBound) {
                  void runAdvance(advance);
                }
              }}
            >
              {t("Confirm plan and run")}
            </Button>
          </div>
        </div>
        {error ? (
          <p role="alert" className="text-[11px] text-danger">
            {error}
          </p>
        ) : null}
      </div>
    </section>
  );
}

export type AgentTeamDecisionCardProps = {
  worker: AgentTeamWorkerSummary;
  decision: AgentTeamWorkerDecision | null;
  threadId?: string;
  onReplyDecision?: (
    params: AgentTeamWorkerReplyDecisionParams,
  ) => Promise<unknown> | unknown;
  onCommand?: (command: Record<string, unknown>) => unknown;
  onOpenWorker?: (workerId: string, title?: string) => void;
};

/** Focused escalation card for one worker waiting on a user decision. */
export function AgentTeamDecisionCard({
  worker,
  decision,
  threadId,
  onReplyDecision,
  onCommand,
  onOpenWorker,
}: AgentTeamDecisionCardProps) {
  const t = useT();
  const options = decision?.options ?? [];
  const recommended = decision?.recommended_option?.trim() ?? "";
  const [selected, setSelected] = useState<string>(
    recommended || options[0] || "",
  );
  const [customText, setCustomText] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [sent, setSent] = useState(false);
  const title = agentWorkerTitle(worker);
  const handle = workerAtHandle(worker);
  const resolvedThreadId = threadId || worker.parent_thread_id || "";
  const replyText = options.length > 0 ? selected : customText.trim();
  const canRequest = Boolean(onReplyDecision || onCommand);
  const escalateMeta = [
    t("Escalated by Leader"),
    decision?.impact?.trim() ?? "",
  ]
    .filter(Boolean)
    .join(" · ");
  const send = async () => {
    if (!replyText || busy || sent || !canRequest) {
      return;
    }
    setBusy(true);
    setError(null);
    const params: AgentTeamWorkerReplyDecisionParams = {
      thread_id: resolvedThreadId,
      worker_id: worker.worker_id,
      decision_id: decision?.decision_id ?? null,
      text: replyText,
    };
    try {
      const result = onReplyDecision
        ? await onReplyDecision(params)
        : await onCommand?.({
            method: "agent_team_worker_reply_decision",
            ...params,
          });
      const failure = failureOf(result, t);
      if (failure) {
        setError(failure);
        return;
      }
      setSent(true);
    } catch (cause) {
      setError(
        describeError(cause, t("The decision reply could not be sent.")),
      );
    } finally {
      setBusy(false);
    }
  };
  return (
    <section
      data-testid="agent-team-decision-card"
      data-agent-team-decision-worker={worker.worker_id}
      data-agent-team-decision-id={decision?.decision_id ?? undefined}
      className="overflow-hidden rounded-card border border-warning/35 border-l-[3px] border-l-warning bg-surface"
    >
      <div className="flex items-center justify-between gap-2 border-b border-border/65 px-3.5 py-2.5">
        <div className="flex min-w-0 items-center gap-2 text-[12.5px] font-semibold">
          <span
            aria-hidden="true"
            className="inline-block size-1.5 shrink-0 rounded-full bg-warning"
          />
          <span className="shrink-0">{t("Needs your call")}</span>
          <AgentLogo
            providerId={worker.provider}
            className="size-3.5 shrink-0 text-foreground/80"
          />
          <span className="min-w-0 truncate font-mono text-[11.5px] font-normal text-muted-foreground">
            {handle}
          </span>
        </div>
        <span className="shrink-0 text-[11px] text-muted-foreground">
          {escalateMeta}
        </span>
      </div>
      <div className="flex flex-col gap-2.5 px-3.5 py-3">
        <p className="text-[13px] leading-relaxed text-foreground">
          {decision?.question?.trim() ||
            t("The worker is waiting for a decision to continue.")}
        </p>
        {options.length > 0 ? (
          <div className="flex flex-col gap-1.5">
            {options.map((option) => {
              const isSelected = selected === option;
              return (
                <button
                  key={option}
                  type="button"
                  aria-pressed={isSelected}
                  data-choice-option={option}
                  disabled={sent}
                  onClick={() => setSelected(option)}
                  className={cn(
                    "flex w-full cursor-pointer items-start justify-between gap-2.5 rounded-lg border px-2.5 py-2 text-left transition-colors focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus disabled:cursor-default",
                    isSelected
                      ? "border-accent/55 bg-accent/[0.08]"
                      : "border-border bg-surface-muted hover:border-border-strong",
                  )}
                >
                  <span className="min-w-0 text-[12.5px] font-medium text-foreground">
                    {option}
                  </span>
                  {option === recommended ? (
                    <span className="shrink-0 rounded-full border border-accent/30 bg-accent/10 px-1.5 py-px text-[10px] font-medium text-accent">
                      {t("Recommended")}
                    </span>
                  ) : null}
                </button>
              );
            })}
          </div>
        ) : (
          <textarea
            rows={2}
            aria-label={t("Decision reply")}
            placeholder={t("Type a decision reply…")}
            value={customText}
            disabled={sent || busy}
            onChange={(event) => setCustomText(event.target.value)}
            className="w-full resize-none rounded-lg border border-border bg-surface-muted px-2.5 py-2 text-[12.5px] text-foreground placeholder:text-muted-foreground/75 focus-visible:border-border-strong focus-visible:outline-none disabled:opacity-60"
          />
        )}
        <div className="flex flex-wrap items-center gap-2">
          <Button
            size="sm"
            variant="default"
            disabled={busy || sent || !replyText || !canRequest}
            onClick={() => void send()}
          >
            {t("Send decision & resume Worker")}
          </Button>
          {onOpenWorker ? (
            <Button
              size="sm"
              variant="ghost"
              onClick={() => onOpenWorker(worker.worker_id, title)}
            >
              {t("Open details to reply custom")}
            </Button>
          ) : null}
          {sent ? (
            <span role="status" className="text-xs text-success">
              {`✓ ${t("Decision sent · {handle} resumed", { handle })}`}
            </span>
          ) : null}
        </div>
        {error ? (
          <p role="alert" className="text-xs text-danger">
            {error}
          </p>
        ) : null}
      </div>
    </section>
  );
}

/** Lightweight final delivery focus card after a run completes. */
export function AgentTeamDeliveryCard({
  run,
  workers,
}: {
  run: AgentTeamPlaybookRun;
  workers: readonly AgentTeamWorkerSummary[];
}) {
  const t = useT();
  const ordered = [...workers].sort(
    (left, right) =>
      (right.finished_at ?? right.created_at) -
        (left.finished_at ?? left.created_at) ||
      right.worker_id.localeCompare(left.worker_id),
  );
  const orchestratorSummary =
    ordered
      .find(
        (worker) =>
          worker.agent_id === "orchestrator" && worker.result_summary?.trim(),
      )
      ?.result_summary?.trim() ?? "";
  const count = mergedWriteDirectionCount(workers);
  let additions = 0;
  let deletions = 0;
  for (const worker of workers) {
    for (const file of worker.changed_files ?? []) {
      if (
        typeof file.additions === "number" &&
        Number.isFinite(file.additions)
      ) {
        additions += Math.max(0, file.additions);
      }
      if (
        typeof file.deletions === "number" &&
        Number.isFinite(file.deletions)
      ) {
        deletions += Math.max(0, file.deletions);
      }
    }
  }
  const fallbackSummary =
    count === 0
      ? t("Completed delivery and passed verification")
      : count === 1
        ? t("Merged 1 direction and passed verification")
        : t("Merged {count} directions and passed verification", { count });
  const summary = orchestratorSummary || fallbackSummary;
  return (
    <section
      data-testid="agent-team-delivery-card"
      data-playbook-run={run.playbook_run_id}
      className="rounded-card border border-border bg-surface px-3.5 py-3"
    >
      <div className="flex items-center justify-between gap-2">
        <div className="flex min-w-0 items-center gap-2 text-xs font-medium">
          <span aria-hidden="true" className="text-success">
            ✓
          </span>
          <span>{t("Final delivery")}</span>
        </div>
        <span className="shrink-0 font-mono text-[11px] text-muted-foreground">
          {run.playbook_id}
        </span>
      </div>
      <p
        data-agent-team-delivery-summary
        className="mt-1.5 text-xs leading-relaxed text-muted-foreground"
      >
        {summary}
      </p>
      {additions + deletions > 0 ? (
        <p className="mt-1 text-[11px] tabular-nums">
          <span className="text-success">+{additions}</span>{" "}
          <span className="text-danger">-{deletions}</span>
        </p>
      ) : null}
    </section>
  );
}

/** Accent divider marking an in-place promotion to Orchestrator mode. */
export function AgentTeamHandoffDivider({ rounds }: { rounds: number }) {
  const t = useT();
  return (
    <div
      data-testid="orchestrator-handoff-divider"
      className="flex items-center gap-2.5 text-[11px] text-accent"
    >
      <span aria-hidden="true" className="h-px flex-1 bg-accent/30" />
      <span className="min-w-0 text-center">
        {t(
          "Switched to Orchestrator · kept {rounds} discussion rounds with structured handoff brief",
          { rounds },
        )}
      </span>
      <span aria-hidden="true" className="h-px flex-1 bg-accent/30" />
    </div>
  );
}
