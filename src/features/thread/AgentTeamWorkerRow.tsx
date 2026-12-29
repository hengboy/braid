import type {
  AgentTeamVerdict,
  AgentTeamWorkerStatus,
  AgentTeamWorkerSummary,
  Approval,
  ApprovalOutcome,
  ToolFileChange,
  Turn,
  TurnUsage,
} from "@braid/protocol-ts";
import { ArrowUpRight, ChevronRight } from "lucide-react";
import { useEffect, useState } from "react";
import { AgentLogo } from "@/components/agentic/agent-logo";
import { ApprovalCard } from "@/components/agentic/approval-card";
import { MarkdownText } from "@/components/agentic/markdown-text";
import type { OpenFileHandler } from "@/components/agentic/open-file";
import {
  StatusIcon,
  type StatusIconKind,
} from "@/components/agentic/status-icon";
import { formatElapsed } from "@/components/agentic/subagent-row";
import { Badge, type BadgeTone } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { describeError, failureOf } from "@/lib/errors";
import { type Translate, useT } from "@/lib/i18n";
import { cn } from "@/lib/utils";
import {
  shortAgentTeamModel as shortWorkerModel,
  workerShortId,
  agentTeamWorktreeMergeLabel as workerWorktreeMergeLabel,
} from "./agent-team-runs";
import type { SessionArtifact } from "./session-artifacts";
import { useApprovalResponder } from "./use-approval-responder";

/** Display and status presentation for one Agent Worker. */
export type AgentTeamWorkerStatusMeta = {
  label: string;
  tone: BadgeTone;
  kind: StatusIconKind;
};

const WORKER_STATUS: Record<AgentTeamWorkerStatus, AgentTeamWorkerStatusMeta> =
  {
    queued: { label: "Queued", tone: "neutral", kind: "queued" },
    preparing: { label: "Preparing", tone: "info", kind: "loading" },
    running: { label: "Running", tone: "info", kind: "running" },
    waiting_approval: {
      label: "Waiting approval",
      tone: "warning",
      kind: "waiting",
    },
    waiting_decision: {
      label: "Waiting decision",
      tone: "warning",
      kind: "waiting",
    },
    completed: { label: "Completed", tone: "success", kind: "done" },
    failed: { label: "Failed", tone: "danger", kind: "failed" },
    cancelled: { label: "Stopped", tone: "warning", kind: "interrupted" },
    interrupted: {
      label: "Interrupted",
      tone: "warning",
      kind: "interrupted",
    },
    unknown: { label: "Unknown", tone: "neutral", kind: "unknown" },
  };

const ACTIVE_WORKER_STATUSES: ReadonlySet<AgentTeamWorkerStatus> = new Set([
  "queued",
  "preparing",
  "running",
  "waiting_approval",
]);

const TERMINAL_WORKER_STATUSES: ReadonlySet<AgentTeamWorkerStatus> = new Set([
  "completed",
  "failed",
  "cancelled",
  "interrupted",
]);

export function agentWorkerStatusMeta(
  status: AgentTeamWorkerStatus,
): AgentTeamWorkerStatusMeta {
  return WORKER_STATUS[status] ?? WORKER_STATUS.unknown;
}

export function agentWorkerActive(worker: AgentTeamWorkerSummary): boolean {
  return ACTIVE_WORKER_STATUSES.has(worker.status);
}

export function agentWorkerTerminal(worker: AgentTeamWorkerSummary): boolean {
  return TERMINAL_WORKER_STATUSES.has(worker.status);
}

/** Human label naming the agent behind one worker. */
export function agentWorkerAgentLabel(worker: AgentTeamWorkerSummary): string {
  const agentId = worker.agent_id?.trim();
  return agentId ? `@${agentId}` : `#${workerShortId(worker)}`;
}

/** Title shown on cards, lists and tabs. */
export function agentWorkerTitle(worker: AgentTeamWorkerSummary): string {
  return (
    worker.title.trim() ||
    worker.agent_id?.trim() ||
    workerShortId(worker) ||
    worker.worker_id
  );
}

/** Default review rework budget assumed when no policy was loaded. */
export const DEFAULT_WORKER_REVIEW_ROUNDS_LIMIT = 2;

/**
 * Readable worker handle: `agent/direction` when the Leader assigned a
 * business direction, otherwise `agent #short`.
 */
export function workerDisplayHandle(worker: AgentTeamWorkerSummary): string {
  const agent = worker.agent_id?.trim() || "worker";
  const direction = worker.direction?.trim();
  if (direction) {
    return `${agent}/${direction}`;
  }
  return `${agent} #${workerShortId(worker)}`;
}

/** `@`-prefixed handle used in cards and the worker panel header. */
export function workerAtHandle(worker: AgentTeamWorkerSummary): string {
  return `@${workerDisplayHandle(worker)}`;
}

/** Whether a worker is parked on an escalation decision needing an answer. */
export function workerWaitingDecision(worker: AgentTeamWorkerSummary): boolean {
  return (
    worker.status === "waiting_decision" ||
    worker.pending_decision?.status === "pending"
  );
}

/**
 * Percentage reported by a worker: prefers the structured
 * `latest_progress_percent` (including 0), then parses the latest progress
 * line. Returns null when neither reports a usable number.
 */
export function workerProgressPercent(
  worker: AgentTeamWorkerSummary,
): number | null {
  const structured = worker.latest_progress_percent;
  if (typeof structured === "number" && Number.isFinite(structured)) {
    return Math.max(0, Math.min(100, structured));
  }
  const text = worker.latest_progress?.trim() ?? "";
  const match = text.match(/(\d{1,3})\s*%/);
  if (!match) {
    return null;
  }
  const value = Number.parseInt(match[1] ?? "", 10);
  if (!Number.isFinite(value)) {
    return null;
  }
  return Math.max(0, Math.min(100, value));
}

/** Minimal one-line status used by compact sidebar and context rows. */
export function workerCompactStatus(
  worker: AgentTeamWorkerSummary,
  t: Translate,
  reviewRoundsLimit = DEFAULT_WORKER_REVIEW_ROUNDS_LIMIT,
): string {
  if (workerWaitingDecision(worker)) {
    return t("Waiting decision");
  }
  const percent = workerProgressPercent(worker);
  if (percent !== null) {
    return `${percent}%`;
  }
  if (worker.agent_id === "reviewer" && worker.review_round > 0) {
    return `R${worker.review_round}/${reviewRoundsLimit}`;
  }
  if (worker.status === "completed") {
    return "✓";
  }
  return t(agentWorkerStatusMeta(worker.status).label);
}

/** Stage bucket of one worker used by the context panel navigation list. */
export function workerStageBucket(worker: AgentTeamWorkerSummary): string {
  const stage = worker.stage_id?.trim();
  if (stage === "research" || stage === "scout") {
    return "research";
  }
  if (stage === "implement" || stage === "review") {
    return "implement_review";
  }
  if (stage === "deliver") {
    return "deliver";
  }
  if (stage === "plan_confirm") {
    return "plan_confirm";
  }
  if (stage) {
    return stage;
  }
  const agent = worker.agent_id?.trim();
  if (agent === "scout") {
    return "research";
  }
  if (agent === "implementer" || agent === "reviewer") {
    return "implement_review";
  }
  if (agent === "orchestrator") {
    return "deliver";
  }
  return "workers";
}

/** Human title of one stage bucket. */
export function workerStageBucketTitle(bucket: string, t: Translate): string {
  switch (bucket) {
    case "research":
      return t("Research");
    case "implement_review":
      return t("Implementation & review");
    case "deliver":
      return t("Delivery");
    case "plan_confirm":
      return t("Plan");
    case "workers":
      return t("Agent Workers");
    default: {
      const spaced = bucket.replace(/[_-]+/g, " ").trim();
      return spaced
        ? `${spaced.charAt(0).toUpperCase()}${spaced.slice(1)}`
        : bucket;
    }
  }
}

/** Cumulative usage across every follow-up turn of a worker. */
export function workerTotalUsage(
  worker: AgentTeamWorkerSummary,
): TurnUsage | null {
  return worker.total_usage ?? worker.usage ?? null;
}

/** Verdict badge tone. */
export function agentWorkerVerdictTone(
  verdict: AgentTeamVerdict | null | undefined,
): BadgeTone {
  switch (verdict) {
    case "approved":
    case "done":
      return "success";
    case "changes_requested":
    case "gap":
      return "warning";
    case "blocked":
      return "danger";
    default:
      return "neutral";
  }
}

/** Whether one worker still owns an unmerged isolated worktree. */
export function workerHasActiveWorktree(
  worker: AgentTeamWorkerSummary,
): boolean {
  return (
    worker.isolation_mode === "isolated_worktree" &&
    (worker.worktree_merge_state === "pending" ||
      worker.worktree_merge_state === "conflict")
  );
}

/** Compact token formatting shared by worker cards and the cost rollup. */
export function formatCompactTokens(tokens: number): string {
  if (!Number.isFinite(tokens) || tokens <= 0) {
    return "0";
  }
  if (tokens >= 1_000_000) {
    const value = (tokens / 1_000_000).toFixed(2).replace(/\.?0+$/, "");
    return `${value}M`;
  }
  if (tokens >= 1000) {
    const value = (tokens / 1000).toFixed(1).replace(/\.0$/, "");
    return value === "1000" ? "1M" : `${value}k`;
  }
  return String(Math.round(tokens));
}

/** Compact USD formatting; tiny costs keep three decimals. */
export function formatUsd(value: number): string {
  if (!Number.isFinite(value)) {
    return "—";
  }
  const digits = Math.abs(value) >= 0.1 ? 2 : 3;
  return `$${value.toFixed(digits)}`;
}

/** Elapsed label of one worker's lifetime. */
export function workerDurationLabel(
  worker: AgentTeamWorkerSummary,
  t: Translate,
  now?: number,
): string {
  return formatElapsed(
    worker.started_at ?? worker.created_at,
    worker.finished_at,
    now,
    t,
  );
}

/** One line of the conversation-wide cost breakdown. */
export type SessionCostItem = {
  key: string;
  label: string;
  provider: string;
  tokens: number;
  costUsd: number | null;
  missingCost: boolean;
  durationMs: number;
  workerId?: string;
};

/** Conversation-wide usage rollup across Main Session turns and workers. */
export type SessionCostSummary = {
  items: SessionCostItem[];
  tokens: number;
  costUsd: number;
  /** True when at least one completed turn/worker omitted a finite cost. */
  partial: boolean;
  missingCostCount: number;
  hasUsage: boolean;
  durationMs: number;
};

export function usageTokens(usage: TurnUsage | null | undefined): number {
  if (!usage || !Number.isFinite(usage.total_tokens)) {
    return 0;
  }
  return Math.max(0, usage.total_tokens);
}

export function finiteCost(usage: TurnUsage | null | undefined): number | null {
  if (!usage || typeof usage.cost_usd !== "number") {
    return null;
  }
  return Number.isFinite(usage.cost_usd) ? usage.cost_usd : null;
}

function spanMs(start?: number | null, end?: number | null): number {
  if (start == null || end == null) {
    return 0;
  }
  return Math.max(0, end - start);
}

/**
 * Aggregates Main Session turns and every Agent Worker into one breakdown,
 * strictly preserving partial-cost semantics: unreported costs are never
 * fabricated, and the rollup flags itself partial whenever any completed
 * turn or worker omitted a finite cost.
 */
export function summarizeSessionCost(
  turns: readonly Turn[] | undefined,
  workers: readonly AgentTeamWorkerSummary[] | undefined,
): SessionCostSummary {
  const items: SessionCostItem[] = [];
  const mainTurns = (turns ?? []).filter(
    (turn) => turn.rolled_back_at == null && turn.status !== "queued",
  );
  let mainTokens = 0;
  let mainCost = 0;
  let mainHasCost = false;
  let mainMissing = false;
  let mainDuration = 0;
  for (const turn of mainTurns) {
    const usage = turn.usage ?? null;
    mainTokens += usageTokens(usage);
    const cost = finiteCost(usage);
    if (cost !== null) {
      mainCost += cost;
      mainHasCost = true;
    } else if (usage !== null || TERMINAL_MAIN_STATUSES.has(turn.status)) {
      mainMissing = true;
    }
    mainDuration += spanMs(turn.started_at, turn.finished_at);
  }
  if (mainTurns.length > 0) {
    items.push({
      key: "main_session",
      label: "Main Session",
      provider: mainTurns[mainTurns.length - 1]?.provider ?? "",
      tokens: mainTokens,
      costUsd: mainHasCost ? mainCost : null,
      missingCost: mainMissing,
      durationMs: mainDuration,
    });
  }
  let totalTokens = mainTokens;
  let totalCost = mainHasCost ? mainCost : 0;
  let missingCount = mainMissing ? 1 : 0;
  let hasUsage = mainTurns.some((turn) => turn.usage != null);
  for (const worker of workers ?? []) {
    const usage = workerTotalUsage(worker);
    const tokens = usageTokens(usage);
    const cost = finiteCost(usage);
    const missing =
      cost === null &&
      (usage !== null || TERMINAL_WORKER_STATUSES.has(worker.status));
    totalTokens += tokens;
    if (cost !== null) {
      totalCost += cost;
    }
    if (missing) {
      missingCount += 1;
    }
    if (usage != null) {
      hasUsage = true;
    }
    items.push({
      key: worker.worker_id,
      label: `${agentWorkerAgentLabel(worker)} (#W${workerShortId(worker)})`,
      provider: worker.provider,
      tokens,
      costUsd: cost,
      missingCost: missing,
      durationMs: spanMs(
        worker.started_at ?? worker.created_at,
        worker.finished_at,
      ),
      workerId: worker.worker_id,
    });
  }
  return {
    items,
    tokens: totalTokens,
    costUsd: totalCost,
    partial: missingCount > 0,
    missingCostCount: missingCount,
    hasUsage,
    durationMs: items.reduce((total, item) => total + item.durationMs, 0),
  };
}

const TERMINAL_MAIN_STATUSES: ReadonlySet<Turn["status"]> = new Set([
  "completed",
  "failed",
  "cancelled",
  "interrupted",
]);

/** Prefill request emitted by one-click relay actions. */
export type AgentTeamWorkerRelayRequest = {
  agentId?: string;
  workerShortId?: string;
  text: string;
};

/** Finds the upstream implementer worker a reviewer result refers to. */
export function resolveRelayTargetWorker(
  reviewer: AgentTeamWorkerSummary,
  workers: readonly AgentTeamWorkerSummary[] | undefined,
): AgentTeamWorkerSummary | undefined {
  const candidates = workers ?? [];
  const linkedIds = [
    reviewer.task_packet.workspace_from_worker_id,
    ...reviewer.task_packet.upstream_worker_ids,
  ].filter(
    (id): id is string => typeof id === "string" && id.trim().length > 0,
  );
  for (const id of linkedIds) {
    const linked = candidates.find(
      (worker) =>
        worker.worker_id === id ||
        worker.short_id === id ||
        workerShortId(worker) === id,
    );
    if (linked) {
      return linked;
    }
  }
  return [...candidates]
    .filter(
      (worker) =>
        worker.worker_id !== reviewer.worker_id &&
        (worker.agent_id === "implementer" ||
          worker.isolation_mode === "isolated_worktree") &&
        worker.status === "completed",
    )
    .sort(
      (left, right) =>
        (right.finished_at ?? right.created_at) -
          (left.finished_at ?? left.created_at) ||
        right.worker_id.localeCompare(left.worker_id),
    )[0];
}

/** Worktree worker the merge relay should target for this worker. */
export function resolveWorkerMergeTarget(
  worker: AgentTeamWorkerSummary,
  relatedWorkers: readonly AgentTeamWorkerSummary[] | undefined,
): AgentTeamWorkerSummary | undefined {
  if (worker.agent_id === "reviewer") {
    const targetWorker = resolveRelayTargetWorker(worker, relatedWorkers);
    if (targetWorker && workerHasActiveWorktree(targetWorker)) {
      return targetWorker;
    }
    return workerHasActiveWorktree(worker) ? worker : undefined;
  }
  return workerHasActiveWorktree(worker) ? worker : undefined;
}

/** One one-click relay action offered by a worker card or compact row. */
export type AgentTeamWorkerRelayAction = {
  key: string;
  label: string;
  variant: "default" | "outline" | "secondary" | "ghost" | "danger";
  disabled: boolean;
  title?: string;
  onClick: () => void;
};

/**
 * Derives the status/verdict-aware one-click relay actions of one worker,
 * shared by the full timeline card and the compact batch row.
 */
export function buildAgentTeamWorkerRelayActions(input: {
  worker: AgentTeamWorkerSummary;
  relatedWorkers?: readonly AgentTeamWorkerSummary[];
  artifact?: SessionArtifact;
  onOpenDiff?: (workerId: string, title?: string) => void;
  onPrefillComposer?: (request: AgentTeamWorkerRelayRequest) => void;
  onSetArtifactPinned?: (artifact: SessionArtifact, pinned: boolean) => void;
  /** Present when merging is available; receives the resolved merge target. */
  onMerge?: (target: AgentTeamWorkerSummary) => void;
  mergeBusy?: boolean;
  t: Translate;
}): AgentTeamWorkerRelayAction[] {
  const {
    worker,
    relatedWorkers,
    artifact,
    onOpenDiff,
    onPrefillComposer,
    onSetArtifactPinned,
    onMerge,
    mergeBusy = false,
    t,
  } = input;
  const agentId = worker.agent_id?.trim() ?? "";
  const shortId = workerShortId(worker);
  const title = agentWorkerTitle(worker);
  const targetWorker =
    agentId === "reviewer"
      ? resolveRelayTargetWorker(worker, relatedWorkers)
      : undefined;
  const mergeTarget = resolveWorkerMergeTarget(worker, relatedWorkers);
  const actions: AgentTeamWorkerRelayAction[] = [];

  if (agentId === "scout") {
    if (artifact && onSetArtifactPinned && artifact.path) {
      actions.push({
        key: "pin",
        label: artifact.pinned ? t("Pinned") : t("Pin"),
        variant: artifact.pinned ? "default" : "outline",
        disabled: false,
        title: t("Pin as default handoff context"),
        onClick: () => onSetArtifactPinned(artifact, !artifact.pinned),
      });
    }
    actions.push({
      key: "dispatch-implementer",
      label: t("Dispatch @implementer"),
      variant: "default",
      disabled: !onPrefillComposer,
      onClick: () =>
        onPrefillComposer?.({
          agentId: "implementer",
          text: `@implementer Based on @worker:${shortId}, implement the next step.`,
        }),
    });
  } else if (agentId === "implementer") {
    actions.push({
      key: "dispatch-reviewer",
      label: t("Dispatch @reviewer"),
      variant: "default",
      disabled: !onPrefillComposer,
      onClick: () =>
        onPrefillComposer?.({
          agentId: "reviewer",
          workerShortId: shortId,
          text: `@reviewer Review @worker:${shortId} and report findings.`,
        }),
    });
    if (onOpenDiff) {
      actions.push({
        key: "view-diff",
        label: t("View diff"),
        variant: "outline",
        disabled: false,
        onClick: () => onOpenDiff(worker.worker_id, title),
      });
    }
    if (mergeTarget && onMerge) {
      actions.push({
        key: "merge",
        label: t("Merge to workspace"),
        variant: "secondary",
        disabled: mergeBusy,
        onClick: () => onMerge(mergeTarget),
      });
    }
  } else if (agentId === "reviewer") {
    if (worker.verdict === "changes_requested") {
      actions.push({
        key: "send-back",
        label: targetWorker
          ? t("Send back to @implementer (#W{shortId})", {
              shortId: workerShortId(targetWorker),
            })
          : t("Send back to @implementer"),
        variant: "secondary",
        disabled: !onPrefillComposer || !targetWorker,
        onClick: () => {
          if (!targetWorker) {
            return;
          }
          const targetShortId = workerShortId(targetWorker);
          onPrefillComposer?.({
            workerShortId: targetShortId,
            text: `@worker:${targetShortId} Address the review findings from @worker:${shortId} and rerun verification.`,
          });
        },
      });
    } else if (worker.verdict === "approved") {
      if (mergeTarget && onMerge) {
        actions.push({
          key: "merge-approved",
          label: t("Merge to workspace"),
          variant: "secondary",
          disabled: mergeBusy,
          onClick: () => onMerge(mergeTarget),
        });
      }
    }
    if (targetWorker && onOpenDiff) {
      actions.push({
        key: "view-target-diff",
        label: t("View diff"),
        variant: "outline",
        disabled: false,
        onClick: () => onOpenDiff(targetWorker.worker_id, targetWorker.title),
      });
    }
  }
  return actions;
}

/** Pending and resolved approvals raised by one Agent Worker. */
export function AgentTeamApprovalBars({
  approvals,
  onCommand,
}: {
  approvals: Approval[];
  onCommand: (command: Record<string, unknown>) => unknown;
}) {
  const { errors, respond } = useApprovalResponder(onCommand, {
    fallback: "The decision could not be sent.",
    includePayload: true,
  });
  if (approvals.length === 0) {
    return null;
  }
  return (
    <div className="flex flex-col gap-1.5">
      {approvals.map((approval) =>
        approval.status === "pending" ? (
          <ApprovalCard
            key={approval.approval_id}
            approval={approval}
            error={errors[approval.approval_id] ?? null}
            onRespond={(outcome: ApprovalOutcome) =>
              respond(approval, {
                outcome,
                modified_input: null,
                answer: null,
              })
            }
          />
        ) : (
          <p
            key={approval.approval_id}
            className="rounded-md border border-border bg-surface-muted px-2 py-1 text-xs text-muted-foreground"
          >
            {approval.approval_id} · {approval.status}
          </p>
        ),
      )}
    </div>
  );
}

function changedFileTotals(files: readonly ToolFileChange[]): {
  additions: number;
  deletions: number;
} {
  let additions = 0;
  let deletions = 0;
  for (const file of files) {
    if (typeof file.additions === "number" && Number.isFinite(file.additions)) {
      additions += Math.max(0, file.additions);
    }
    if (typeof file.deletions === "number" && Number.isFinite(file.deletions)) {
      deletions += Math.max(0, file.deletions);
    }
  }
  return { additions, deletions };
}

function verificationDuration(ms: number): string {
  if (!Number.isFinite(ms) || ms <= 0) {
    return "0ms";
  }
  if (ms < 1000) {
    return `${Math.round(ms)}ms`;
  }
  return `${(ms / 1000).toFixed(1)}s`;
}

export type AgentTeamWorkerRowProps = {
  worker: AgentTeamWorkerSummary;
  /** Approvals attached to this thread; the card filters by worker id. */
  approvals?: readonly Approval[];
  /** All thread workers, used to resolve reviewer relay targets. */
  relatedWorkers?: readonly AgentTeamWorkerSummary[];
  /** Persisted or derived report artifact of this worker, for Pin relay. */
  artifact?: SessionArtifact;
  /** Whether the Agent Team plugin is enabled; false disables relay actions. */
  onOpenWorker?: (workerId: string, title?: string) => void;
  onOpenDiff?: (workerId: string, title?: string) => void;
  onPrefillComposer?: (request: AgentTeamWorkerRelayRequest) => void;
  onSetArtifactPinned?: (artifact: SessionArtifact, pinned: boolean) => void;
  onCommand?: (command: Record<string, unknown>) => unknown;
  onOpenFile?: OpenFileHandler;
  onOpenDiffPath?: (path?: string | null) => void;
};

/**
 * Main-timeline Agent Worker card: agent/provider metadata, structured verdict,
 * cumulative cost, routing note, verification gate, changed files, approvals
 * and the status/verdict-aware one-click relay action bar.
 */
export function AgentTeamWorkerRow({
  worker,
  approvals = [],
  relatedWorkers = [],
  artifact,
  onOpenWorker,
  onOpenDiff,
  onPrefillComposer,
  onSetArtifactPinned,
  onCommand,
  onOpenFile,
  onOpenDiffPath,
}: AgentTeamWorkerRowProps) {
  const t = useT();
  const [mergeBusy, setMergeBusy] = useState(false);
  const [mergeError, setMergeError] = useState<string | null>(null);
  const status = agentWorkerStatusMeta(worker.status);
  const active = agentWorkerActive(worker);
  const usage = workerTotalUsage(worker);
  const title = agentWorkerTitle(worker);
  const workerTitle = worker.title.trim();
  const workerGoal = worker.task_packet?.goal?.trim() ?? "";
  const agentId = worker.agent_id?.trim() ?? "";
  const agentLabel = agentWorkerAgentLabel(worker);
  const shortId = workerShortId(worker);
  const modelLabel = [
    shortWorkerModel(worker.model),
    worker.reasoning_effort?.trim(),
  ]
    .filter(Boolean)
    .join(" · ");
  const workerApprovals = approvals.filter(
    (approval) => approval.agent_team_worker_id === worker.worker_id,
  );
  const pendingApproval = workerApprovals.some(
    (approval) => approval.status === "pending",
  );
  const [expanded, setExpanded] = useState(false);
  useEffect(() => {
    if (pendingApproval) {
      setExpanded(true);
    }
  }, [pendingApproval]);
  const files = worker.changed_files ?? [];
  const totals = changedFileTotals(files);
  const verifications = worker.verification_results ?? [];
  const verificationPassed =
    verifications.length > 0 && verifications.every((result) => result.passed);
  const routingNote = worker.routing_note?.trim() ?? "";
  const resultSummary = worker.result_summary?.trim() ?? "";
  const executable = agentWorkerTerminal(worker);

  const mergeWorker = async (target: AgentTeamWorkerSummary) => {
    if (!onCommand || mergeBusy) {
      return;
    }
    setMergeBusy(true);
    setMergeError(null);
    try {
      const result = await onCommand({
        method: "agent_team_worktree_merge",
        thread_id: target.parent_thread_id,
        worker_id: target.worker_id,
      });
      const failure = failureOf(result, t);
      if (failure) {
        setMergeError(failure);
      }
    } catch (cause) {
      setMergeError(describeError(cause, t("The command could not be sent.")));
    } finally {
      setMergeBusy(false);
    }
  };

  const relayActions = buildAgentTeamWorkerRelayActions({
    worker,
    relatedWorkers,
    artifact,
    onOpenDiff,
    onPrefillComposer,
    onSetArtifactPinned,
    onMerge: onCommand
      ? (target) => {
          void mergeWorker(target);
        }
      : undefined,
    mergeBusy,
    t,
  });

  return (
    <div
      data-agent-team-worker={worker.worker_id}
      data-agent-team-worker-status={worker.status}
      data-agent-team-worker-verdict={worker.verdict ?? undefined}
      data-testid={`agent-team-worker-${worker.worker_id}`}
      className="min-w-0 overflow-hidden rounded-card border border-border bg-surface"
    >
      <div className="flex flex-wrap items-center justify-between gap-2 border-b border-border/70 px-3 py-2">
        <div className="flex min-w-0 flex-wrap items-center gap-1.5">
          <button
            type="button"
            aria-expanded={expanded}
            aria-label={
              expanded
                ? t("Collapse Agent Worker details")
                : t("Expand Agent Worker details")
            }
            onClick={() => setExpanded((current) => !current)}
            className="flex size-5 shrink-0 items-center justify-center rounded-sm text-muted-foreground hover:text-foreground focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus"
          >
            <ChevronRight
              aria-hidden="true"
              className={cn(
                "size-3 transition-transform",
                expanded && "rotate-90",
              )}
            />
          </button>
          <StatusIcon
            kind={status.kind}
            size="sm"
            label={t(status.label)}
            data-running-marker={active ? "" : undefined}
          />
          <AgentLogo
            providerId={worker.provider}
            className="size-4 shrink-0 text-foreground/75"
          />
          <span
            data-agent-team-worker-agent={agentId || shortId}
            className="text-xs font-semibold text-foreground"
          >
            {agentLabel}
          </span>
          {workerTitle ? (
            <span
              data-agent-team-worker-title
              title={workerTitle}
              className="min-w-0 max-w-[16rem] truncate text-xs font-medium text-foreground/90"
            >
              {workerTitle}
            </span>
          ) : null}
          <Badge
            tone="neutral"
            data-agent-team-worker-short-id={shortId}
            className="px-1.5 py-0 text-[10px] font-mono"
          >
            {`#W${shortId}`}
          </Badge>
          <Badge tone={status.tone} className="px-1.5 py-0 text-[10px]">
            {t(status.label)}
          </Badge>
          {worker.verdict ? (
            <Badge
              tone={agentWorkerVerdictTone(worker.verdict)}
              data-agent-team-worker-verdict-badge={worker.verdict}
              className="px-1.5 py-0 text-[10px]"
            >
              {worker.verdict}
            </Badge>
          ) : null}
          {worker.isolation_mode === "isolated_worktree" &&
          worker.worktree_merge_state !== "none" ? (
            <Badge
              tone={
                worker.worktree_merge_state === "conflict"
                  ? "danger"
                  : worker.worktree_merge_state === "merged"
                    ? "success"
                    : "warning"
              }
              className="px-1.5 py-0 text-[10px]"
            >
              {t(workerWorktreeMergeLabel(worker.worktree_merge_state))}
            </Badge>
          ) : null}
          <span
            title={worker.model}
            className="hidden font-mono text-[10px] text-muted-foreground sm:inline"
          >
            {`${worker.provider}${modelLabel ? ` / ${modelLabel}` : ""}`}
          </span>
        </div>
        <div className="flex shrink-0 items-center gap-2 text-[11px] text-muted-foreground tabular-nums">
          <span data-agent-team-worker-duration>
            {workerDurationLabel(worker, t)}
          </span>
          <span data-agent-team-worker-tokens>
            {`${formatCompactTokens(usageTokens(usage))} tok`}
          </span>
          <span
            data-agent-team-worker-cost
            data-cost-partial={
              usage && finiteCost(usage) === null ? "true" : undefined
            }
          >
            {finiteCost(usage) === null
              ? "—"
              : formatUsd(finiteCost(usage) ?? 0)}
            {usage && finiteCost(usage) === null ? ` · ${t("Partial")}` : ""}
          </span>
          {onOpenWorker ? (
            <Button
              size="sm"
              variant="ghost"
              className="h-6 px-1.5 text-[11px]"
              data-testid={`agent-team-worker-open-${worker.worker_id}`}
              onClick={() => onOpenWorker(worker.worker_id, title)}
            >
              {t("Details")}
              <ArrowUpRight aria-hidden="true" className="size-3" />
            </Button>
          ) : null}
        </div>
      </div>

      {workerGoal ? (
        <div
          data-agent-team-worker-goal
          title={workerGoal}
          className="truncate border-b border-border/70 px-3 py-1.5 text-[11px] text-muted-foreground"
        >
          {workerGoal}
        </div>
      ) : null}

      {expanded ? (
        <div className="flex select-text flex-col gap-2 px-3 py-2.5 text-xs">
          {resultSummary ? (
            <div
              data-agent-team-worker-result
              className="min-w-0 max-w-full overflow-hidden text-foreground/90"
            >
              <MarkdownText
                text={resultSummary}
                className="text-xs leading-relaxed"
              />
            </div>
          ) : null}
          {worker.error_message?.trim() ? (
            <p role="alert" className="text-xs text-danger">
              {worker.error_message.trim()}
            </p>
          ) : null}
          {routingNote ? (
            <div
              data-testid="agent-worker-routing-note"
              data-agent-team-worker-routing-note
              className="flex w-fit max-w-full flex-wrap items-center gap-1.5 rounded-md border border-border bg-surface-muted px-2 py-1 text-[11px]"
            >
              <span className="shrink-0 font-semibold text-accent">
                {t("Cross-harness heterogeneous routing")}
              </span>
              <span className="min-w-0 break-words text-muted-foreground">
                {routingNote}
              </span>
            </div>
          ) : null}
          {files.length > 0 ? (
            <div
              data-testid="agent-worker-changed-files"
              className="flex flex-col gap-1 rounded-md border border-border bg-surface-muted px-2.5 py-1.5"
            >
              <div className="flex items-center justify-between gap-2 text-[11px] text-muted-foreground">
                <span>
                  {files.length === 1
                    ? t("1 changed file")
                    : t("{count} changed files", { count: files.length })}
                </span>
                <span className="tabular-nums">
                  <span className="text-success">+{totals.additions}</span>{" "}
                  <span className="text-danger">-{totals.deletions}</span>
                </span>
              </div>
              {files.map((file) => (
                <div
                  key={file.path}
                  data-agent-worker-file={file.path}
                  className="flex items-center justify-between gap-2 font-mono text-[11px]"
                >
                  {onOpenFile || onOpenDiffPath ? (
                    <button
                      type="button"
                      title={file.path}
                      onClick={() => {
                        if (onOpenFile) {
                          onOpenFile(file.path);
                        } else {
                          onOpenDiffPath?.(file.path);
                        }
                      }}
                      className="min-w-0 flex-1 cursor-pointer truncate text-left text-foreground underline decoration-border-strong underline-offset-2 hover:text-accent focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus"
                    >
                      {file.path}
                    </button>
                  ) : (
                    <span title={file.path} className="min-w-0 flex-1 truncate">
                      {file.path}
                    </span>
                  )}
                  <span className="shrink-0 tabular-nums">
                    {file.is_new ? (
                      <span className="mr-1 rounded border border-success/35 bg-success-surface px-1 font-sans text-[9px] text-success">
                        {t("NEW")}
                      </span>
                    ) : null}
                    <span className="text-success">+{file.additions ?? 0}</span>{" "}
                    <span className="text-danger">-{file.deletions ?? 0}</span>
                  </span>
                </div>
              ))}
            </div>
          ) : null}
          {verifications.length > 0 ? (
            <div
              data-testid="agent-worker-verification"
              data-verification-passed={verificationPassed ? "true" : "false"}
              className={cn(
                "flex flex-wrap items-center gap-2 rounded-md border px-2.5 py-1.5 text-[11px]",
                verificationPassed
                  ? "border-success/35 bg-success-surface text-success"
                  : "border-danger/35 bg-danger-surface text-danger",
              )}
            >
              <strong className="shrink-0">
                {verificationPassed
                  ? t("Verification Gate passed")
                  : t("Verification Gate failed")}
              </strong>
              {verifications.map((result, index) => (
                <span
                  key={`${result.command}:${index}`}
                  data-agent-worker-verification-command={result.command}
                  title={result.output_preview || undefined}
                  className="min-w-0 font-mono break-all"
                >
                  {result.command} {result.passed ? "✓" : "✗"}
                  {` (${verificationDuration(result.duration_ms)}${
                    result.passed
                      ? ""
                      : `, ${
                          result.timed_out
                            ? t("Timed out")
                            : t("exit {code}", {
                                code: result.exit_code ?? "?",
                              })
                        }`
                  })`}
                </span>
              ))}
            </div>
          ) : null}
          <AgentTeamApprovalBars
            approvals={workerApprovals}
            onCommand={onCommand ?? (() => undefined)}
          />
        </div>
      ) : null}

      {relayActions.length > 0 ? (
        <div
          data-testid="agent-worker-relay"
          className="flex flex-wrap items-center justify-between gap-2 border-t border-border/70 bg-surface-muted/55 px-3 py-2"
        >
          <span className="text-[11px] text-muted-foreground">
            {t("One-click relay")}
          </span>
          <div className="flex flex-wrap items-center gap-1.5">
            {relayActions.map((action) => (
              <Button
                key={action.key}
                size="sm"
                variant={action.variant}
                disabled={action.disabled}
                title={action.title}
                data-agent-worker-relay-action={action.key}
                onClick={action.onClick}
              >
                {action.label}
              </Button>
            ))}
          </div>
          {mergeError ? (
            <p role="alert" className="basis-full text-xs text-danger">
              {mergeError}
            </p>
          ) : null}
        </div>
      ) : null}
    </div>
  );
}

export { shortWorkerModel, workerWorktreeMergeLabel };
