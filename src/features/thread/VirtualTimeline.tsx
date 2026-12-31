import type { BraidStoreApi, BrowserClient } from "@braid/client-runtime";
import type {
  Activity,
  AgentTeamPlaybookDefinition,
  AgentTeamPlaybookRun,
  AgentTeamPolicy,
  AgentTeamWorkerDecision,
  AgentTeamWorkerEvent,
  AgentTeamWorkerReplyDecisionParams,
  AgentTeamWorkerSummary,
  Approval,
  ApprovalDecision,
  AttachmentInfo,
  SubagentItem,
  SubagentSummary,
  ToolCallProgress,
  Turn,
  TurnHotSnapshot,
  TurnItem,
  TurnWaitKind,
  TurnWaitSummary,
  Workspace,
} from "@braid/protocol-ts";
import { useVirtualizer } from "@tanstack/react-virtual";
import {
  CheckCircle2,
  GitFork,
  Hourglass,
  Minimize2,
  TriangleAlert,
  Users,
} from "lucide-react";
import type { ReactNode } from "react";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { ApprovalCard } from "@/components/agentic/approval-card";
import { AttachmentChip } from "@/components/agentic/attachment-chip";
import { BlobOutput } from "@/components/agentic/blob-output";
import { ChangedFilesSummaryCard } from "@/components/agentic/changed-files-summary";
import { splitCompletionReport } from "@/components/agentic/completion-report";
import { CopyButton } from "@/components/agentic/copy-button";
import { FilePreviewProvider } from "@/components/agentic/file-preview";
import {
  formatMessageTime,
  MessageBubble,
} from "@/components/agentic/message-bubble";
import type { OpenFileHandler } from "@/components/agentic/open-file";
import { SubagentDelegationRow } from "@/components/agentic/subagent-delegation-row";
import { formatElapsed } from "@/components/agentic/subagent-row";
import { ThoughtRow } from "@/components/agentic/thought-row";
import {
  UserInputAnsweredRow,
  UserInputPendingRow,
} from "@/components/agentic/user-input-row";
import {
  EMPTY_TOOLS,
  ToolGroupRow,
  WorkLog,
} from "@/components/agentic/work-log";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { type Translate, useI18n, useT } from "@/lib/i18n";
import { cn } from "@/lib/utils";
import { BrowserInlineNotice, type BrowserTimelineNotice } from "../browser";
import {
  AgentTeamAutoLog,
  AgentTeamBatchCard,
  AgentTeamDecisionCard,
  AgentTeamDeliveryCard,
  AgentTeamHandoffDivider,
  AgentTeamPlanCard,
  groupAgentTeamWorkers,
  leaderAutonomousEvents,
  playbookDeliveryRun,
  playbookPlanConfirmationRun,
  workerPendingDecision,
} from "./AgentTeamBatchCard";
import {
  type AgentTeamWorkerRelayRequest,
  workerDisplayHandle,
  workerWaitingDecision,
} from "./AgentTeamWorkerRow";
import { findAgentTeamWorker } from "./agent-team-runs";
import { currentPlaybookStage } from "./playbooks";
import {
  buildSessionChangedFilesIndex,
  latestImplementationTurn,
  turnChangedFiles,
  turnHasImplementationChanges,
} from "./session-changes";
import { TimelineScrollButtons } from "./TimelineScrollButtons";
import { TurnErrorCard } from "./TurnErrorCard";
import { shouldShowTurnError } from "./turn-error";
import {
  buildHotTurnSegments,
  buildPersistedTurnSegments,
  type RenderSegment,
} from "./turn-segments";
import { UserInputHistoryRail } from "./UserInputHistoryRail";
import { useApprovalResponder } from "./use-approval-responder";
import { WorktreeSetupCard } from "./WorktreeSetupCard";

export type VirtualTimelineProps = {
  turns: Turn[];
  /** Whether older turns remain beyond the loaded window. */
  hasOlderTurns?: boolean;
  /** Requests the previous page once the reader nears the top of the timeline. */
  onLoadOlderTurns?: () => void;
  /** Thread owning the timeline; selecting another one reveals its newest row. */
  threadId?: string;
  /** Bumped on each accepted send so the timeline reveals the newest row. */
  scrollToBottomRequest?: number;
  approvals?: Approval[];
  /** Agent Worker approvals rendered by the inline worker cards, not turns. */
  workerApprovals?: Approval[];
  hot?: TurnHotSnapshot | null;
  /**
   * Reader's disclosure choice for this conversation's live `Working for`
   * fold. Absent means the fold starts collapsed; `true` reopens it because
   * the reader expanded it when this conversation was last shown.
   */
  liveWorkFoldExpanded?: boolean;
  /** Records the reader's live `Working for` disclosure choice. */
  onLiveWorkFoldExpandedChange?: (expanded: boolean) => void;
  onCommand?: (command: Record<string, unknown>) => unknown;
  onGetBlob?: (sha256: string) => Promise<Blob>;
  /** Reads one file of the thread workspace as raw bytes. */
  onGetWorkspaceFile?: (workspaceId: string, path: string) => Promise<Blob>;
  /** Attachment metadata hydrated for the thread. */
  attachments?: AttachmentInfo[];
  onGetAttachment?: (attachmentId: string) => Promise<Blob>;
  workspace?: Workspace | null;
  /** Committed warning activities surfaced beside the turns. */
  activities?: Activity[];
  /** Child subagent runs launched by this thread. */
  subagents?: SubagentSummary[];
  /** Opens a child subagent run trace in the right-pane tab. */
  onOpenSubagent?: (subagentId: string) => void;
  /** Agent Workers attached to this thread. */
  agentTeamWorkers?: readonly AgentTeamWorkerSummary[];
  /** Opens an Agent Worker conversation in the right-pane tab. */
  onOpenAgentTeamWorker?: (workerId: string, title?: string) => void;
  /** Opens an Agent Worker's isolated worktree diff tab. */
  onOpenAgentTeamDiff?: (workerId: string, title?: string) => void;
  /** Prefills the composer from a one-click relay action. */
  onPrefillComposer?: (request: AgentTeamWorkerRelayRequest) => void;
  /** Pins or unpins a worker report artifact as handoff context. */
  onSetWorkerArtifactPinned?: (
    artifact: import("./session-artifacts").SessionArtifact,
    pinned: boolean,
  ) => void;
  /** Report artifacts keyed by worker id, used by the scout Pin relay. */
  workerArtifacts?: Readonly<
    Record<string, import("./session-artifacts").SessionArtifact | undefined>
  >;
  /** Progress, decision and leader-reply events keyed by worker id. */
  workerEvents?: Readonly<Record<string, readonly AgentTeamWorkerEvent[]>>;
  /** Escalation decisions keyed by worker id. */
  workerDecisions?: Readonly<
    Record<string, readonly AgentTeamWorkerDecision[]>
  >;
  /** Answers one worker escalation decision and resumes it. */
  onReplyWorkerDecision?: (
    params: AgentTeamWorkerReplyDecisionParams,
  ) => Promise<unknown> | unknown;
  /** Persisted playbook runs of this thread, used by the focus cards. */
  playbookRuns?: readonly AgentTeamPlaybookRun[];
  /** Host playbook definitions, used to resolve stage titles. */
  playbooks?: readonly AgentTeamPlaybookDefinition[];
  /** Effective Agent Team policy of this thread. */
  agentTeamPolicy?: AgentTeamPolicy | null;
  /** Filename of the plan artifact bound to a plan confirmation gate. */
  planArtifactName?: string | null;
  /** Path of the plan artifact bound to a plan confirmation gate. */
  planArtifactPath?: string | null;
  /** Reads one thread artifact's Markdown body for inline plan preview. */
  onReadThreadArtifact?: (
    threadId: string,
    artifactId: string,
  ) => Promise<string>;
  /** Requests the composer prefill for a plan revision; never advances. */
  onRequestPlanRevision?: (run: AgentTeamPlaybookRun) => unknown;
  /** In-place promotion handoff inserted after the last pre-promotion turn. */
  orchestratorHandoff?: {
    rounds: number;
    afterTurnId?: string | null;
  } | null;
  /** Focuses the sticky pending question panel above the composer. */
  onFocusPendingQuestion?: () => void;
  /** Opens the review tab, optionally focused on one changed path. */
  onOpenDiff?: (path?: string | null) => void;
  /** Opens a workspace file in a dedicated file viewer tab. */
  onOpenFile?: OpenFileHandler;
  /** Opens a tool call inspector in a dedicated right-pane tab. */
  onOpenToolCall?: (tool: ToolCallProgress, title?: string) => void;
  /** Opens spilled output in a dedicated blob viewer tab. */
  onOpenBlob?: (sha256: string, title: string) => void;
  /** Opens an attachment preview in a dedicated attachment tab. */
  onOpenAttachment?: (attachment: AttachmentInfo) => void;
  /** Closes the running worktree setup action's PTY session. */
  onCloseTerminal?: (sessionId: string) => void;
  /** Streams a retained setup PTY's tail; returns its cleanup. */
  onWatchTail?: (
    sessionId: string,
    onChunk: (text: string) => void,
  ) => () => void;
  /** Selects the target of a fork divider. */
  onOpenFork?: (threadId: string) => void;
  /** Thread title included in copied failed-turn reports. */
  threadTitle?: string;
  /** Ordered child evidence already read for each run, used to fill a live projection. */
  subagentItemsByRun?: Record<string, SubagentItem[]>;
  /** Project checkout root, the fallback when the worktree path no longer exists. */
  projectRootPath?: string | null;
  /** Resends the original prompt of a failed turn as a new turn. */
  onRetryTurn?: (turn: Turn) => void;
  /** Active browser notices owned by this thread, appended after the live row. */
  browserNotices?: readonly BrowserTimelineNotice[];
  /** Browser client used by inline notice approval and handoff actions. */
  browserClient?: BrowserClient | null;
  /** Store updated after inline notice actions succeed. */
  browserStore?: BraidStoreApi;
  /** Host id used by inline notice actions and store updates. */
  browserHostId?: string;
  /** Opens the built-in browser focused on one browser session. */
  onOpenBrowserSession?: (sessionId: string, agent?: boolean) => void;
};

/** Estimated row height used before a row reports its measured size. */
const ROW_ESTIMATE = 120;
/** Rows painted before the scroll element reports a viewport height. */
const INITIAL_ROWS = 8;
/**
 * Distance from the newest row still counted as "the reader is at the bottom".
 * The virtualizer's own end threshold uses it, so a reader who scrolled up past
 * this band is never dragged back down by a later render.
 */
const FOLLOW_END_THRESHOLD = 4;
/** Distance from the top of the timeline that requests the older page. */
const LOAD_OLDER_TOP_THRESHOLD = 120;

/**
 * Where the reader left one conversation: pinned to the newest output, or an
 * exact virtual-list offset they scrolled to.
 */
type TimelineScrollMemory =
  | { kind: "end" }
  | { kind: "offset"; offset: number };

/** Stable defaults so omitted slices keep referential identity across renders. */
const EMPTY_APPROVALS: Approval[] = [];
const EMPTY_ATTACHMENTS: AttachmentInfo[] = [];
const EMPTY_ACTIVITIES: Activity[] = [];
const EMPTY_SUBAGENTS: SubagentSummary[] = [];
const EMPTY_AGENT_TEAM_WORKERS: readonly AgentTeamWorkerSummary[] = [];
const EMPTY_PLAYBOOK_RUNS: readonly AgentTeamPlaybookRun[] = [];
const EMPTY_PLAYBOOKS: readonly AgentTeamPlaybookDefinition[] = [];
const EMPTY_BROWSER_NOTICES: readonly BrowserTimelineNotice[] = [];

type RolledBackGroup = { type: "rolled-back"; turns: Turn[] };
type TurnRow = {
  type: "turn";
  turn: Turn;
  /** Activities linked to this turn by `turn_id`. */
  activities: Activity[];
  /** Tool approvals linked to this turn by `turn_id`. */
  approvals: Approval[];
  /** Pending `user_input_question` approvals linked to this turn. */
  pendingQuestions: Approval[];
};
type TimelineRow =
  | {
      type: "agent_team_batch";
      batch: ReturnType<typeof groupAgentTeamWorkers>[number];
    }
  | { type: "agent_team_auto_log"; event: AgentTeamWorkerEvent; handle: string }
  | {
      type: "agent_team_plan";
      run: AgentTeamPlaybookRun;
      workers: readonly AgentTeamWorkerSummary[];
    }
  | {
      type: "agent_team_decision";
      worker: AgentTeamWorkerSummary;
      decision: AgentTeamWorkerDecision | null;
    }
  | {
      type: "agent_team_delivery";
      run: AgentTeamPlaybookRun;
      workers: readonly AgentTeamWorkerSummary[];
    }
  | { type: "orchestrator_handoff"; rounds: number }
  | TurnRow
  | { type: "activity"; activity: Activity }
  | { type: "approval"; approval: Approval }
  | { type: "pending-question"; approval: Approval }
  | { type: "model-switch"; previous: Turn; next: Turn }
  | {
      type: "hot";
      questionActivities: Activity[];
      pendingQuestions: Approval[];
    }
  | { type: "browser_notice"; notice: BrowserTimelineNotice }
  | RolledBackGroup;

function turnKey(row: TimelineRow): string {
  if (row.type === "agent_team_batch") {
    return `agent-team-batch-${row.batch.id}`;
  }
  if (row.type === "agent_team_auto_log") {
    return `agent-team-auto-log-${row.event.event_id}`;
  }
  if (row.type === "agent_team_plan") {
    return `agent-team-plan-${row.run.playbook_run_id}`;
  }
  if (row.type === "agent_team_decision") {
    return `agent-team-decision-${row.worker.worker_id}-${row.decision?.decision_id ?? "pending"}`;
  }
  if (row.type === "agent_team_delivery") {
    return `agent-team-delivery-${row.run.playbook_run_id}`;
  }
  if (row.type === "orchestrator_handoff") {
    return "orchestrator-handoff";
  }
  if (row.type === "turn") {
    return `turn-${row.turn.turn_id}`;
  }
  if (row.type === "activity") {
    return `activity-${row.activity.activity_id}`;
  }
  if (row.type === "approval") {
    return `approval-${row.approval.approval_id}`;
  }
  if (row.type === "pending-question") {
    return `pending-question-${row.approval.approval_id}`;
  }
  if (row.type === "model-switch") {
    return `model-switch-${row.previous.turn_id}-${row.next.turn_id}`;
  }
  if (row.type === "hot") {
    return "hot";
  }
  if (row.type === "browser_notice") {
    return row.notice.kind === "approval"
      ? `browser-notice-approval-${row.notice.approval.approval_id}`
      : `browser-notice-handoff-${row.notice.sessionId}`;
  }
  return `rolled-${row.turns[0]?.turn_id ?? "empty"}`;
}

/** Activity kinds the timeline surfaces as warnings rather than tool traces. */
function isWarningActivity(activity: Activity): boolean {
  return (
    activity.kind === "checkpoint_skipped_files_warning" ||
    activity.kind === "system" ||
    activity.kind === "error"
  );
}

/**
 * Activity kinds the timeline renders as their own row: the warning notices,
 * the provider handoff card, the resolved question history and the session
 * boundary records. Every other kind stays out of the timeline.
 */
function surfacesActivity(activity: Activity): boolean {
  return (
    activity.kind === "handoff" ||
    activity.kind === "user_question" ||
    activity.kind === "worktree_setup" ||
    activity.kind === "context_compaction" ||
    activity.kind === "fork" ||
    isWarningActivity(activity)
  );
}

/** Structured fields of a handoff activity payload. */
type HandoffPayload = {
  previousProvider: string | null;
  nextProvider: string | null;
  source: string | null;
  summary: string | null;
};

/**
 * Reads a handoff payload without trusting its shape: the host persists it as
 * an opaque JSON value, so every field is optional and non-strings are ignored.
 */
function asHandoffPayload(payload: unknown): HandoffPayload {
  const record =
    typeof payload === "object" && payload !== null
      ? (payload as Record<string, unknown>)
      : {};
  const text = (value: unknown): string | null =>
    typeof value === "string" && value.trim() ? value : null;
  return {
    previousProvider: text(record.previous_provider),
    nextProvider: text(record.next_provider),
    source: text(record.source),
    summary: text(record.summary),
  };
}

const ACTIVE_TURN_STATUSES: ReadonlySet<Turn["status"]> = new Set([
  "preparing",
  "running",
  "waiting_approval",
  "unknown",
]);

function isTurnLive(
  turn: Turn,
  hot: TurnHotSnapshot | null | undefined,
): boolean {
  if (
    !hot ||
    hot.turn_id !== turn.turn_id ||
    !ACTIVE_TURN_STATUSES.has(turn.status)
  ) {
    return false;
  }
  // Preparing and waiting turns only inherit the live row once the buffer has
  // content; a stale empty snapshot must not hide their committed state.
  return (
    turn.status === "running" ||
    turn.status === "unknown" ||
    Boolean(
      hot.text ||
        hot.reasoning ||
        hot.active_tools.length > 0 ||
        (hot.items && hot.items.length > 0) ||
        hot.overflow_blob_sha256,
    )
  );
}

function hasHotContent(hot: TurnHotSnapshot): boolean {
  return Boolean(
    hot.text ||
      hot.reasoning ||
      hot.active_tools.length > 0 ||
      (hot.items && hot.items.length > 0) ||
      hot.overflow_blob_sha256,
  );
}
function hasAssistantOutput(turn: Turn): boolean {
  return Boolean(
    turn.assistant_message ||
      turn.reasoning_summary ||
      turn.tool_calls.length > 0 ||
      turn.assistant_blob_sha256,
  );
}

/** Selection a turn ran with, used to compare consecutive turns. */
function turnSelection(turn: Turn): {
  provider: string;
  model: string;
  effort: string | null;
} {
  return {
    provider: turn.provider,
    model: turn.model,
    effort: turn.reasoning_effort ?? null,
  };
}

/**
 * Whether two consecutive turns ran on a different agent selection. A model or
 * effort change alone counts, so the divider appears even when the provider
 * stayed the same.
 */
function selectionChanged(previous: Turn, next: Turn): boolean {
  const left = turnSelection(previous);
  const right = turnSelection(next);
  return (
    left.provider !== right.provider ||
    left.model !== right.model ||
    left.effort !== right.effort
  );
}

/** Label of one side of a model-switch divider. */
function selectionLabel(turn: Turn, t: Translate): string {
  const model = turn.model || turn.provider || t("unknown");
  return turn.reasoning_effort ? `${model} (${turn.reasoning_effort})` : model;
}

/**
 * Builds the stable history row list. Rolled-back turns are folded into one
 * collapsed group per contiguous run, so a rollback never floods the timeline
 * while the rolled-back prompts stay one click away. A turn-linked activity or
 * approval renders inside its turn row, while every unassigned row joins the
 * turns in `created_at` order. Live-turn questions are excluded here because
 * the streaming hot row owns them; the history list therefore stays memoized
 * across every text delta.
 */
export function buildHistoryRows(
  turns: Turn[],
  approvals: Approval[],
  activities: Activity[],
  hotTurnId: string | null,
): TimelineRow[] {
  type PendingRow = { createdAt: number; row: TimelineRow };
  const pending: PendingRow[] = [];
  const byTurn = new Map<string, TurnRow>();
  /** Activities are upserted by id, but a repeated row must never double up. */
  const seenActivityIds = new Set<string>();
  let rolled: Turn[] = [];
  /** Last committed turn, whose selection the next turn is compared against. */
  let previousTurn: Turn | null = null;
  const flush = () => {
    if (rolled.length > 0) {
      pending.push({
        createdAt: rolled[0]?.created_at ?? 0,
        row: { type: "rolled-back", turns: rolled },
      });
      rolled = [];
    }
  };
  for (const turn of turns) {
    // Queue entries render in the queue bar; the timeline only shows committed
    // conversation turns.
    if (turn.status === "queued") {
      continue;
    }
    if (turn.rolled_back_at != null) {
      rolled.push(turn);
      continue;
    }
    flush();
    if (previousTurn && selectionChanged(previousTurn, turn)) {
      pending.push({
        createdAt: turn.created_at,
        row: { type: "model-switch", previous: previousTurn, next: turn },
      });
    }
    const row: TurnRow = {
      type: "turn",
      turn,
      activities: [],
      approvals: [],
      pendingQuestions: [],
    };
    previousTurn = turn;
    byTurn.set(turn.turn_id, row);
    pending.push({ createdAt: turn.created_at, row });
  }
  flush();
  for (const activity of activities) {
    if (
      !surfacesActivity(activity) ||
      seenActivityIds.has(activity.activity_id)
    ) {
      continue;
    }
    seenActivityIds.add(activity.activity_id);
    if (
      hotTurnId !== null &&
      activity.kind === "user_question" &&
      activity.turn_id === hotTurnId
    ) {
      continue;
    }
    const target = activity.turn_id ? byTurn.get(activity.turn_id) : undefined;
    if (target) {
      target.activities.push(activity);
      continue;
    }
    pending.push({
      createdAt: activity.created_at,
      row: { type: "activity", activity },
    });
  }
  for (const approval of approvals) {
    if (approval.kind === "user_input_question") {
      if (approval.status !== "pending") {
        continue;
      }
      if (hotTurnId !== null && approval.turn_id === hotTurnId) {
        continue;
      }
      const target = byTurn.get(approval.turn_id);
      if (target) {
        target.pendingQuestions.push(approval);
        continue;
      }
      pending.push({
        createdAt: approval.created_at,
        row: { type: "pending-question", approval },
      });
      continue;
    }
    const target = byTurn.get(approval.turn_id);
    if (target) {
      target.approvals.push(approval);
      continue;
    }
    pending.push({
      createdAt: approval.created_at,
      row: { type: "approval", approval },
    });
  }
  pending.sort((left, right) => left.createdAt - right.createdAt);
  return pending.map((entry) => entry.row);
}

function finiteTimestamp(value: number | null | undefined): number | null {
  return typeof value === "number" && Number.isFinite(value) ? value : null;
}

function planRowTimestamp(
  run: AgentTeamPlaybookRun,
  workers: readonly AgentTeamWorkerSummary[],
): number {
  const stage =
    run.stages.find((entry) => entry.stage_id === "plan_confirm") ??
    currentPlaybookStage(run);
  const stageTs =
    finiteTimestamp(stage?.started_at) ?? finiteTimestamp(stage?.completed_at);
  if (stageTs !== null) {
    return stageTs;
  }
  let researchMax: number | null = null;
  for (const worker of workers) {
    if (worker.stage_id !== "research") {
      continue;
    }
    const ts =
      finiteTimestamp(worker.finished_at) ??
      finiteTimestamp(worker.progress_updated_at) ??
      finiteTimestamp(worker.started_at) ??
      finiteTimestamp(worker.created_at);
    if (ts !== null && (researchMax === null || ts > researchMax)) {
      researchMax = ts;
    }
  }
  if (researchMax !== null) {
    return researchMax + 1;
  }
  return finiteTimestamp(run.updated_at) ?? 0;
}

function deliveryRowTimestamp(
  run: AgentTeamPlaybookRun,
  workers: readonly AgentTeamWorkerSummary[],
): number {
  const deliver = run.stages.find((entry) => entry.stage_id === "deliver");
  let latest = 0;
  const consider = (value: number | null | undefined) => {
    const ts = finiteTimestamp(value);
    if (ts !== null && ts > latest) {
      latest = ts;
    }
  };
  consider(deliver?.completed_at);
  consider(run.completed_at);
  consider(run.updated_at);
  for (const worker of workers) {
    consider(worker.finished_at);
    consider(worker.created_at);
  }
  return latest;
}

/**
 * Chronological anchor of one timeline row, used to interleave Agent Team
 * focus cards with historical conversation rows by their persisted evidence.
 */
function timelineRowTimestamp(row: TimelineRow): number {
  switch (row.type) {
    case "turn":
      return finiteTimestamp(row.turn.created_at) ?? 0;
    case "model-switch":
      return finiteTimestamp(row.next.created_at) ?? 0;
    case "activity":
      return finiteTimestamp(row.activity.created_at) ?? 0;
    case "approval":
    case "pending-question":
      return finiteTimestamp(row.approval.created_at) ?? 0;
    case "rolled-back":
      return finiteTimestamp(row.turns[0]?.created_at) ?? 0;
    case "agent_team_batch": {
      let earliest: number | null = null;
      for (const worker of row.batch.workers) {
        const ts = finiteTimestamp(worker.created_at);
        if (ts !== null && (earliest === null || ts < earliest)) {
          earliest = ts;
        }
      }
      return earliest ?? 0;
    }
    case "agent_team_auto_log":
      return finiteTimestamp(row.event.created_at) ?? 0;
    case "agent_team_plan":
      return planRowTimestamp(row.run, row.workers);
    case "agent_team_decision":
      return (
        finiteTimestamp(row.decision?.created_at) ??
        finiteTimestamp(row.worker.pending_decision?.created_at) ??
        finiteTimestamp(row.worker.progress_updated_at) ??
        finiteTimestamp(row.worker.started_at) ??
        finiteTimestamp(row.worker.created_at) ??
        0
      );
    case "agent_team_delivery":
      return deliveryRowTimestamp(row.run, row.workers);
    case "orchestrator_handoff":
    case "hot":
    case "browser_notice":
      return 0;
  }
}

/**
 * Builds the single live row for the streaming turn, or null when a stale
 * empty snapshot has nothing to show. Deltas only recompute this row, never the
 * history list above it.
 */
export function buildHotRow(
  hot: TurnHotSnapshot | null | undefined,
  matchedTurn: Turn | undefined,
  questionActivities: Activity[],
  pendingQuestions: Approval[],
): TimelineRow | null {
  if (!hot) {
    return null;
  }
  const staleEmptyHot =
    matchedTurn &&
    matchedTurn.status !== "running" &&
    matchedTurn.status !== "unknown" &&
    !hasHotContent(hot) &&
    questionActivities.length === 0 &&
    pendingQuestions.length === 0;
  if (staleEmptyHot) {
    return null;
  }
  return {
    type: "hot",
    questionActivities,
    pendingQuestions,
  };
}

/**
 * Provider handoff record. The providers and the generation source stay
 * visible, while the payload summary stays collapsed behind its own control so
 * a long prior-work summary never floods the timeline.
 */
function HandoffCard({
  activity,
  expanded,
  onToggle,
}: {
  activity: Activity;
  expanded: boolean;
  onToggle: () => void;
}) {
  const t = useT();
  const handoff = asHandoffPayload(activity.payload);
  const details = handoff.summary;
  return (
    <div className="rounded-md border border-border bg-surface-muted px-2 py-1 text-xs">
      <div className="flex flex-wrap items-center gap-2">
        <span className="font-semibold text-foreground">
          {t("Provider handoff")}
        </span>
        <span className="flex items-center gap-1 text-muted-foreground">
          <span>{t("From")}</span>
          <span className="font-mono text-foreground">
            {handoff.previousProvider ?? t("unknown")}
          </span>
          <span aria-hidden="true">→</span>
          <span className="font-mono text-foreground">
            {handoff.nextProvider ?? t("unknown")}
          </span>
        </span>
        {handoff.source ? (
          <Badge
            tone={handoff.source === "local_fallback" ? "warning" : "info"}
          >
            {handoff.source}
          </Badge>
        ) : null}
        {details ? (
          <Button
            size="sm"
            variant="ghost"
            aria-expanded={expanded}
            onClick={onToggle}
          >
            {t(expanded ? "Hide summary" : "Show summary")}
          </Button>
        ) : null}
      </div>
      <p className="mt-1 text-muted-foreground">{activity.summary}</p>
      {expanded && details ? (
        <p className="mt-1 whitespace-pre-wrap text-foreground">{details}</p>
      ) : null}
    </div>
  );
}

/** Centered model-switch record between two turns on a different selection. */
function ModelSwitchDivider({
  previous,
  next,
}: {
  previous: Turn;
  next: Turn;
}) {
  const t = useT();
  return (
    <div className="flex items-center justify-center gap-2 py-1 text-center text-xs text-muted-foreground">
      <span className="font-mono break-all text-foreground">
        {selectionLabel(previous, t)}
      </span>
      <span aria-hidden="true">→</span>
      <span className="font-mono break-all text-foreground">
        {selectionLabel(next, t)}
      </span>
    </div>
  );
}

/** Structured fields of a context-compaction activity payload. */
type CompactionPayload = {
  before: number | null;
  after: number | null;
  failed: boolean;
  reason: string | null;
};

/**
 * Reads a compaction payload without trusting its shape: token counts are only
 * shown when the provider supplied numbers, and a failure keeps its reason.
 */
function asCompactionPayload(payload: unknown): CompactionPayload {
  const record =
    typeof payload === "object" && payload !== null
      ? (payload as Record<string, unknown>)
      : {};
  const count = (value: unknown): number | null =>
    typeof value === "number" && Number.isFinite(value) ? value : null;
  return {
    before: count(record.before_tokens),
    after: count(record.after_tokens),
    failed: record.failed === true,
    reason:
      typeof record.reason === "string" && record.reason.trim()
        ? record.reason
        : null,
  };
}

/**
 * Centered divider for a provider-reported compaction. It carries no expand
 * action and never joins the work category counts, because compaction reports
 * a session boundary rather than a tool invocation.
 */
function CompactionDivider({ activity }: { activity: Activity }) {
  const compaction = asCompactionPayload(activity.payload);
  return (
    <div
      className={cn(
        "flex flex-col items-center justify-center gap-0.5 rounded-md border px-2 py-1 text-center text-xs",
        compaction.failed
          ? "border-danger/60 bg-danger-surface text-danger"
          : "border-border bg-surface-muted text-muted-foreground",
      )}
    >
      <span className="flex items-center gap-1 font-medium">
        <Minimize2 aria-hidden="true" className="size-3.5 shrink-0" />
        {activity.summary}
      </span>
      {compaction.before !== null && compaction.after !== null ? (
        <span className="font-mono">
          {compaction.before} → {compaction.after}
        </span>
      ) : null}
      {compaction.failed && compaction.reason ? (
        <span className="break-words">{compaction.reason}</span>
      ) : null}
    </div>
  );
}

/** Target thread id of a fork activity payload. */
function asForkTarget(payload: unknown): string | null {
  if (typeof payload !== "object" || payload === null) {
    return null;
  }
  const value = (payload as Record<string, unknown>).target_thread_id;
  return typeof value === "string" && value.trim() ? value : null;
}

/**
 * Centered source-side record of a fork. It links to the new thread, whose own
 * conversation the source stream never carries.
 */
function ForkDivider({
  activity,
  onOpenFork,
}: {
  activity: Activity;
  onOpenFork?: (threadId: string) => void;
}) {
  const t = useT();
  const targetThreadId = asForkTarget(activity.payload);
  return (
    <div className="flex flex-wrap items-center justify-center gap-2 rounded-md border border-border bg-surface-muted px-2 py-1 text-center text-xs text-muted-foreground">
      <GitFork aria-hidden="true" className="size-3.5 shrink-0" />
      <span className="min-w-0 break-words text-foreground">
        {activity.summary}
      </span>
      {targetThreadId && onOpenFork ? (
        <Button
          size="sm"
          variant="outline"
          onClick={() => onOpenFork(targetThreadId)}
        >
          {t("Open fork")}
        </Button>
      ) : null}
    </div>
  );
}

/** English source label for a live background wait, keyed by its kind. */
function waitKindLabel(kind: TurnWaitKind): string {
  switch (kind) {
    case "subagent":
    case "awaited_subagent":
      return "Waiting for subagent";
    case "background_command":
      return "Waiting for background command";
    default:
      return "Waiting for background work";
  }
}

/** Bounded status notice for a live turn blocked on background work. */
function TurnWaitNotice({ wait }: { wait: TurnWaitSummary }) {
  const t = useT();
  const showSummary =
    wait.summary.length > 0 && !wait.summary.startsWith("Waiting for ");
  return (
    <div
      role="status"
      title={wait.summary || undefined}
      data-turn-wait={wait.kind}
      className="flex flex-wrap items-center gap-2 rounded-md border border-border bg-surface-muted px-2 py-1 text-xs"
    >
      <span className="flex items-center gap-1 font-medium text-foreground">
        <Hourglass aria-hidden="true" className="size-3.5 shrink-0" />
        {t(waitKindLabel(wait.kind))}
      </span>
      {showSummary ? (
        <span className="min-w-0 break-words text-muted-foreground">
          {wait.summary}
        </span>
      ) : null}
    </div>
  );
}

const DELEGATION_RECORD_PREFIX = "[Agent Team delegation]";

/** One `@agent goal` entry written into a delegation record prompt. */
export type DelegationRecordPromptEntry = {
  /** Agent id without its leading `@`; null when the line names no target. */
  agent: string | null;
  goal: string;
};

/**
 * Parses the host-written delegation record prompt (`[Agent Team delegation]
 * @agent goal | @agent2 goal2`) into display entries, dropping the raw
 * bracketed prefix and splitting the ` | ` separated targets.
 */
export function parseDelegationRecordPrompt(
  text: string,
): DelegationRecordPromptEntry[] {
  const trimmed = text.trim();
  const body = trimmed.startsWith(DELEGATION_RECORD_PREFIX)
    ? trimmed.slice(DELEGATION_RECORD_PREFIX.length).trim()
    : trimmed;
  const entries = body
    .split(" | ")
    .map((item) => item.trim())
    .filter(Boolean)
    .map((item): DelegationRecordPromptEntry => {
      const match = /^@(\S+)(?:\s+([\s\S]*))?$/.exec(item);
      if (!match) {
        return { agent: null, goal: item };
      }
      return {
        agent: match[1] ?? null,
        goal: (match[2] ?? "").trim(),
      };
    });
  if (entries.length === 0) {
    return [{ agent: null, goal: body }];
  }
  return entries;
}

/** Pill-formatted prompt bubble for a host-written delegation record turn. */
function DelegationRecordPrompt({
  text,
  attachments,
  getAttachment,
  onOpenAttachment,
  timestamp,
}: {
  text: string;
  attachments: readonly AttachmentInfo[];
  getAttachment?: (attachmentId: string) => Promise<Blob>;
  onOpenAttachment?: (attachment: AttachmentInfo) => void;
  timestamp?: number | null;
}) {
  const t = useT();
  const entries = parseDelegationRecordPrompt(text);
  const timeLabel = formatMessageTime(timestamp);
  return (
    <article
      data-message-author="user"
      data-testid="delegation-record-prompt"
      className="group/user relative ml-auto flex max-w-[80%] flex-col gap-1.5 rounded-2xl rounded-tr-md border border-border/50 bg-surface-muted/90 px-3.5 py-2.5"
    >
      <span className="sr-only">{t("You")}</span>
      <div className="flex flex-wrap items-center gap-1.5">
        <span className="inline-flex items-center gap-1 rounded-full border border-accent/30 bg-accent/10 py-0.5 pr-2 pl-1.5 text-xs font-medium text-accent">
          <Users aria-hidden="true" className="size-3 shrink-0" />
          {t("Agent Team delegation")}
        </span>
      </div>
      <div className="flex flex-col gap-1.5">
        {entries.map((entry, index) => (
          <div
            key={`${entry.agent ?? "goal"}-${index}`}
            className="flex flex-col gap-1"
          >
            {entry.agent ? (
              <div className="flex flex-wrap items-center gap-1.5">
                <span className="inline-flex max-w-full items-center rounded-full border border-accent/30 bg-accent/10 px-2 py-0.5 text-xs font-medium text-foreground">
                  <span className="max-w-40 truncate">@{entry.agent}</span>
                </span>
              </div>
            ) : null}
            {entry.goal ? (
              <p className="whitespace-pre-wrap break-words text-sm leading-relaxed text-foreground">
                {entry.goal}
              </p>
            ) : null}
          </div>
        ))}
      </div>
      {attachments.length > 0 ? (
        <div className="flex flex-wrap gap-2">
          {attachments.map((attachment) => (
            <AttachmentChip
              key={attachment.attachment_id}
              attachment={attachment}
              getBlob={getAttachment}
              onOpenAttachment={onOpenAttachment}
            />
          ))}
        </div>
      ) : null}
      {text ? (
        <div className="absolute top-1/2 right-full flex -translate-y-1/2 items-center gap-1 pr-1.5 opacity-0 transition-opacity duration-150 group-hover/user:opacity-100 focus-within:opacity-100">
          <CopyButton text={text} label={t("Copy your message")} iconOnly />
          {timeLabel ? (
            <time className="text-2xs whitespace-nowrap text-muted-foreground">
              {timeLabel}
            </time>
          ) : null}
        </div>
      ) : null}
    </article>
  );
}

/** One `- @worker:<short_id> <title> (<agent_id>)` line of a delegation receipt. */
export type DelegationReceiptEntry = {
  shortId: string;
  title: string;
  agentId: string;
};

const DELEGATION_RECEIPT_LINE = /^-\s+@worker:(\S+)\s+(.*?)\s+\(([^()]*)\)\s*$/;

/** Parses the host-written delegation receipt lines into worker entries. */
export function parseDelegationReceipt(text: string): DelegationReceiptEntry[] {
  const entries: DelegationReceiptEntry[] = [];
  for (const line of text.split("\n")) {
    const match = DELEGATION_RECEIPT_LINE.exec(line.trim());
    if (!match) {
      continue;
    }
    entries.push({
      shortId: match[1] ?? "",
      title: match[2] ?? "",
      agentId: match[3] ?? "",
    });
  }
  return entries;
}

/** Lightweight structured receipt shown instead of raw delegation assistant text. */
function DelegationRecordReceipt({
  text,
  workers,
  onOpenWorker,
}: {
  text: string;
  workers: readonly AgentTeamWorkerSummary[];
  onOpenWorker?: (workerId: string, title?: string) => void;
}) {
  const t = useT();
  const entries = parseDelegationReceipt(text);
  if (entries.length === 0) {
    if (!text.trim()) {
      return null;
    }
    return (
      <p
        data-testid="delegation-record-receipt"
        className="whitespace-pre-wrap break-words px-1.5 py-0.5 text-xs text-muted-foreground"
      >
        {text}
      </p>
    );
  }
  return (
    <div
      data-testid="delegation-record-receipt"
      className="flex flex-col gap-1 rounded-card border border-border bg-surface px-3 py-2"
    >
      <div className="flex items-center gap-1.5 text-xs text-muted-foreground">
        <CheckCircle2
          aria-hidden="true"
          className="size-3.5 shrink-0 text-success"
        />
        <span className="min-w-0 truncate font-medium">
          {t("Delegated to Agent Workers")}
        </span>
      </div>
      <div className="flex flex-col gap-0.5">
        {entries.map((entry, index) => {
          const matched = findAgentTeamWorker(entry.shortId, workers);
          const agentPill = (
            <span className="inline-flex max-w-full items-center rounded-full border border-accent/30 bg-accent/10 px-2 py-0.5 text-xs font-medium text-foreground">
              <span className="max-w-40 truncate">
                @{entry.agentId || "direct"}
              </span>
            </span>
          );
          const shortIdPill = (
            <span className="inline-flex max-w-full items-center rounded-full border border-border/70 bg-surface-muted px-1.5 py-0.5 font-mono text-[11px] text-muted-foreground">
              <span className="max-w-32 truncate">#{entry.shortId}</span>
            </span>
          );
          const title = (
            <span className="min-w-0 flex-1 truncate text-xs text-foreground">
              {entry.title}
            </span>
          );
          if (matched && onOpenWorker) {
            const workerId = matched.worker_id;
            return (
              <button
                key={`${entry.shortId}-${index}`}
                type="button"
                data-testid={`delegation-receipt-worker-${entry.shortId}`}
                title={t("Details")}
                onClick={() =>
                  onOpenWorker(workerId, entry.title || matched.title)
                }
                className="flex w-full cursor-pointer items-center gap-1.5 rounded-md px-1 py-1 text-left transition-colors hover:bg-surface-muted/70 focus-visible:outline-2 focus-visible:outline-offset-[-2px] focus-visible:outline-focus"
              >
                {agentPill}
                {shortIdPill}
                {title}
              </button>
            );
          }
          return (
            <div
              key={`${entry.shortId}-${index}`}
              data-testid={`delegation-receipt-worker-${entry.shortId}`}
              className="flex items-center gap-1.5 px-1 py-1"
            >
              {agentPill}
              {shortIdPill}
              {title}
            </div>
          );
        })}
      </div>
    </div>
  );
}

/**
 * Separator shown instead of a user bubble for a host-directed wake turn.
 * Agent Team auto-feedback carries its own identity instead of being mislabelled
 * as a background task completion.
 */
function DirectedWakeNotice({
  source,
}: {
  source?: import("@braid/protocol-ts").DirectedWakeSource | null;
}) {
  const t = useT();
  if (source === "agent_team_feedback") {
    return (
      <div
        role="status"
        data-directed-wake="agent_team_feedback"
        data-wake-source="agent_team_feedback"
        className="flex items-center gap-1.5 border-t border-border/50 px-1.5 py-1 text-xs text-muted-foreground"
      >
        <CheckCircle2
          aria-hidden="true"
          className="size-3.5 shrink-0 text-success"
        />
        <span className="min-w-0 break-words">
          {t(
            "Agent Worker finished · results were returned to the main session automatically",
          )}
        </span>
      </div>
    );
  }
  return (
    <div
      role="status"
      data-directed-wake="true"
      data-wake-source={source ?? "background_task"}
      className="flex flex-wrap items-center gap-2 rounded-md border border-warning/60 bg-warning-surface px-2 py-1 text-xs text-warning"
    >
      <span className="flex items-center gap-1 font-medium">
        <TriangleAlert aria-hidden="true" className="size-3.5 shrink-0" />
        {t("Background task finished · continued automatically")}
      </span>
    </div>
  );
}

/** Warning that a checkpoint left files out of its snapshot. */
function CheckpointSkippedFilesWarning({ summary }: { summary: string }) {
  return (
    <div
      role="status"
      className="rounded-md border border-warning/60 bg-warning-surface px-2 py-1 text-xs text-warning"
    >
      {summary}
    </div>
  );
}

/** Neutral host notice, promoted to a danger tone for reported errors. */
function SystemNotice({
  summary,
  tone,
}: {
  summary: string;
  tone: "neutral" | "danger";
}) {
  return (
    <p
      className={cn(
        "rounded-md border px-2 py-1 text-xs",
        tone === "danger"
          ? "border-danger/60 bg-danger-surface text-danger"
          : "border-border bg-surface-muted text-muted-foreground",
      )}
    >
      {summary}
    </p>
  );
}

/**
 * Virtualized conversation timeline. It declares `use no memo` so the React
 * compiler never caches the virtualizer component, and it owns the only scroll
 * container of the thread workspace: no ancestor stacks a second scroller.
 * The timeline sticks to the bottom while the reader is already there.
 */
export function VirtualTimeline({
  turns,
  hasOlderTurns = false,
  onLoadOlderTurns,
  threadId,
  scrollToBottomRequest = 0,
  approvals = EMPTY_APPROVALS,
  workerApprovals = EMPTY_APPROVALS,
  hot,
  liveWorkFoldExpanded,
  onLiveWorkFoldExpandedChange,
  onCommand,
  onGetBlob,
  onGetWorkspaceFile,
  attachments = EMPTY_ATTACHMENTS,
  onGetAttachment,
  workspace,
  activities = EMPTY_ACTIVITIES,
  subagents = EMPTY_SUBAGENTS,
  subagentItemsByRun = {},
  agentTeamWorkers = EMPTY_AGENT_TEAM_WORKERS,
  onOpenAgentTeamWorker,
  onOpenAgentTeamDiff,
  onPrefillComposer,
  onSetWorkerArtifactPinned,
  workerArtifacts,
  workerEvents,
  workerDecisions,
  onReplyWorkerDecision,
  playbookRuns = EMPTY_PLAYBOOK_RUNS,
  playbooks = EMPTY_PLAYBOOKS,
  agentTeamPolicy = null,
  planArtifactName = null,
  planArtifactPath = null,
  onReadThreadArtifact,
  onRequestPlanRevision,
  orchestratorHandoff = null,
  projectRootPath = null,
  threadTitle,
  onOpenSubagent,
  onFocusPendingQuestion,
  onOpenDiff,
  onOpenFile,
  onOpenToolCall,
  onOpenBlob,
  onOpenAttachment,
  onCloseTerminal,
  onWatchTail,
  onOpenFork,
  onRetryTurn,
  browserNotices = EMPTY_BROWSER_NOTICES,
  browserClient = null,
  browserStore,
  browserHostId,
  onOpenBrowserSession,
}: VirtualTimelineProps) {
  "use no memo";
  const { language, t } = useI18n();
  const unavailableBlob = useCallback(
    () => Promise.reject(new Error(t("Tool output is unavailable."))),
    [t],
  );
  const readPlanArtifact = useCallback(
    (artifactId: string) =>
      onReadThreadArtifact && threadId
        ? onReadThreadArtifact(threadId, artifactId)
        : Promise.reject(new Error(t("The plan content could not be loaded."))),
    [onReadThreadArtifact, threadId, t],
  );
  const scrollRef = useRef<HTMLDivElement | null>(null);
  const [expandedGroups, setExpandedGroups] = useState<Record<string, boolean>>(
    {},
  );
  /** Handoff cards whose payload summary the reader opened. */
  const [expandedHandoffs, setExpandedHandoffs] = useState<
    Record<string, boolean>
  >({});
  /** Host error reported for a tool approval whose decision was rejected. */
  const { errors: approvalErrors, respond: respondToApproval } =
    useApprovalResponder(onCommand, {
      fallback: "The decision could not be sent.",
    });
  /** The changed-files card's subagent filter, focused from the delivery header. */
  const [changedFilesFocus, setChangedFilesFocus] = useState<{
    turnId: string;
    seq: number;
  }>({ turnId: "", seq: 0 });
  const workspaceRoots = useMemo(
    () =>
      [workspace?.worktree_path, projectRootPath].filter(
        (root): root is string =>
          typeof root === "string" && root.trim() !== "",
      ),
    [workspace?.worktree_path, projectRootPath],
  );
  const changedFilesIndex = useMemo(
    () =>
      buildSessionChangedFilesIndex({
        turns,
        subagents,
        subagentItemsByRun,
        workspaceRoots,
        t,
      }),
    [turns, subagents, subagentItemsByRun, workspaceRoots, t, language],
  );
  const latestImplementation = useMemo(
    () => latestImplementationTurn(turns, changedFilesIndex),
    [turns, changedFilesIndex],
  );
  const rolledBackTurnIds = useMemo(
    () =>
      new Set(
        turns
          .filter((turn) => turn.rolled_back_at != null)
          .map((turn) => turn.turn_id),
      ),
    [turns],
  );
  /** Whether the session index attributes any changed file to one child run. */
  const runHasAttributedChanges = (run: SubagentSummary) => {
    if (run.parent_turn_id && rolledBackTurnIds.has(run.parent_turn_id)) {
      return false;
    }
    return (
      (run.changed_files?.length ?? 0) > 0 ||
      changedFilesIndex.session.some((file) =>
        file.contributors.some(
          (contributor) => contributor.subagentId === run.subagent_id,
        ),
      )
    );
  };

  const hotTurnId = hot?.turn_id ?? null;
  // The history list depends only on committed turns, approvals, activities
  // and the hot turn id, so a streaming delta never rebuilds it.
  const historyRows = useMemo(
    () => buildHistoryRows(turns, approvals, activities, hotTurnId),
    [turns, approvals, activities, hotTurnId],
  );
  const liveQuestionActivities = useMemo(
    () =>
      hotTurnId === null
        ? EMPTY_ACTIVITIES
        : activities.filter(
            (activity) =>
              surfacesActivity(activity) &&
              activity.kind === "user_question" &&
              activity.turn_id === hotTurnId,
          ),
    [activities, hotTurnId],
  );
  const livePendingQuestions = useMemo(
    () =>
      hotTurnId === null
        ? EMPTY_APPROVALS
        : approvals.filter(
            (approval) =>
              approval.kind === "user_input_question" &&
              approval.status === "pending" &&
              approval.turn_id === hotTurnId,
          ),
    [approvals, hotTurnId],
  );
  const runningTurn = hot
    ? turns.find((turn) => turn.turn_id === hot.turn_id)
    : undefined;
  // Only the hot row is re-derived for a streaming delta; the history array
  // keeps its identity so untouched timeline rows and measurements survive.
  const reviewRoundsLimit = agentTeamPolicy?.review_rounds_limit ?? 2;
  const agentTeamRows = useMemo<TimelineRow[]>(() => {
    const rowsOut: TimelineRow[] = [];
    for (const batch of groupAgentTeamWorkers(agentTeamWorkers, playbooks, t)) {
      rowsOut.push({ type: "agent_team_batch", batch });
    }
    const workerById = new Map(
      agentTeamWorkers.map((worker) => [worker.worker_id, worker] as const),
    );
    for (const event of leaderAutonomousEvents(workerEvents)) {
      const worker = workerById.get(event.worker_id);
      rowsOut.push({
        type: "agent_team_auto_log",
        event,
        handle: worker ? workerDisplayHandle(worker) : event.worker_id,
      });
    }
    const planRun = playbookPlanConfirmationRun(playbookRuns);
    if (planRun) {
      rowsOut.push({
        type: "agent_team_plan",
        run: planRun,
        workers: [...agentTeamWorkers],
      });
    }
    const orderedWorkers = [...agentTeamWorkers].sort(
      (left, right) =>
        left.created_at - right.created_at ||
        left.worker_id.localeCompare(right.worker_id),
    );
    for (const worker of orderedWorkers) {
      if (!workerWaitingDecision(worker)) {
        continue;
      }
      rowsOut.push({
        type: "agent_team_decision",
        worker,
        decision: workerPendingDecision(
          worker,
          workerDecisions?.[worker.worker_id],
        ),
      });
    }
    const deliveryRun = playbookDeliveryRun(playbookRuns);
    if (deliveryRun) {
      rowsOut.push({
        type: "agent_team_delivery",
        run: deliveryRun,
        workers: [...agentTeamWorkers],
      });
    }
    return rowsOut;
  }, [
    agentTeamWorkers,
    playbooks,
    playbookRuns,
    t,
    workerDecisions,
    workerEvents,
  ]);
  const browserNoticeRows = useMemo<TimelineRow[]>(
    () =>
      browserNotices.map((notice) => ({
        type: "browser_notice" as const,
        notice,
      })),
    [browserNotices],
  );
  const rows = useMemo(() => {
    const hotRow = buildHotRow(
      hot,
      runningTurn,
      liveQuestionActivities,
      livePendingQuestions,
    );
    type TimelineEntry = {
      createdAt: number;
      sequence: number;
      row: TimelineRow;
    };
    const entries: TimelineEntry[] = [];
    let sequence = 0;
    for (const row of historyRows) {
      entries.push({ createdAt: timelineRowTimestamp(row), sequence, row });
      sequence += 1;
    }
    for (const row of agentTeamRows) {
      entries.push({ createdAt: timelineRowTimestamp(row), sequence, row });
      sequence += 1;
    }
    entries.sort(
      (left, right) =>
        left.createdAt - right.createdAt || left.sequence - right.sequence,
    );
    const merged = entries.map((entry) => entry.row);
    if (
      orchestratorHandoff &&
      orchestratorHandoff.rounds > 0 &&
      orchestratorHandoff.afterTurnId
    ) {
      const afterTurnId = orchestratorHandoff.afterTurnId;
      const index = merged.findIndex(
        (row) => row.type === "turn" && row.turn.turn_id === afterTurnId,
      );
      if (index >= 0) {
        merged.splice(index + 1, 0, {
          type: "orchestrator_handoff",
          rounds: orchestratorHandoff.rounds,
        });
      }
    }
    if (hotRow) {
      merged.push(hotRow);
    }
    merged.push(...browserNoticeRows);
    return merged;
  }, [
    historyRows,
    agentTeamRows,
    browserNoticeRows,
    hot,
    runningTurn,
    liveQuestionActivities,
    livePendingQuestions,
    orchestratorHandoff,
  ]);
  const firstTurnRowIndex = useMemo(
    () => rows.findIndex((row) => row.type === "turn"),
    [rows],
  );
  const hotRow = useMemo(
    () =>
      buildHotRow(
        hot,
        runningTurn,
        liveQuestionActivities,
        livePendingQuestions,
      ),
    [hot, runningTurn, liveQuestionActivities, livePendingQuestions],
  );
  const memoizedHotSegments = useMemo(() => {
    if (!hot || !hotRow || hotRow.type !== "hot") {
      return [];
    }
    return buildHotTurnSegments({
      threadId: threadId ?? runningTurn?.thread_id ?? "",
      hot,
      activities: hotRow.questionActivities,
      pendingQuestions: hotRow.pendingQuestions,
      subagents,
      t,
    });
  }, [hot, hotRow, runningTurn, subagents, threadId, t, language]);
  // Persisted turn segments depend only on the memoized history rows, the
  // subagent list and the translator, so scroll range changes, rerenders and
  // live hot text deltas reuse the built segments instead of rebuilding every
  // visible turn. Rolled-back turns and any missing key fall back to a direct
  // build, and the live hot row keeps using `memoizedHotSegments`.
  const persistedSegmentsByTurnId = useMemo(() => {
    const segmentsByTurn = new Map<string, RenderSegment[]>();
    for (const row of historyRows) {
      if (row.type !== "turn") {
        continue;
      }
      segmentsByTurn.set(
        row.turn.turn_id,
        buildPersistedTurnSegments({
          turn: row.turn,
          activities: row.activities,
          pendingQuestions: row.pendingQuestions,
          subagents,
          t,
        }),
      );
    }
    return segmentsByTurn;
  }, [historyRows, subagents, t, language]);
  const watchedAttachmentIds = useMemo(
    () => new Set(turns.flatMap((turn) => turn.user_message.attachments)),
    [turns],
  );
  const knownAttachments = useMemo(
    () =>
      new Map(
        attachments
          .filter((attachment) =>
            watchedAttachmentIds.has(attachment.attachment_id),
          )
          .map((attachment) => [attachment.attachment_id, attachment] as const),
      ),
    [attachments, watchedAttachmentIds],
  );

  // Measurements belong to the row they were taken from, so switching to
  // another thread never replays the previous thread's row heights into the
  // new scroll range. The thread id keeps the single live row (and any other
  // repeated key) distinct per conversation. The callback is stable while the
  // row list is unchanged, so a render that does not change content keeps the
  // virtualizer's measurement cache valid instead of rebuilding it.
  const getItemKey = useCallback(
    (index: number) => {
      const row = rows[index];
      return row ? `${threadId ?? ""}:${turnKey(row)}` : index;
    },
    [rows, threadId],
  );

  const virtualizer = useVirtualizer({
    count: rows.length,
    getScrollElement: () => scrollRef.current,
    estimateSize: () => ROW_ESTIMATE,
    getItemKey,
    // Three rows of overscan keeps fast flings covered without mounting a
    // dozen offscreen Markdown rows; each heavy row is expensive to build and
    // measure while scrolling.
    overscan: 3,
    initialRect: { width: 800, height: 600 },
    // The virtualizer is the only scroll authority. While the reader is within
    // the end threshold, a growing last row or an appended turn keeps the
    // viewport pinned through its own scroll machine; once the reader scrolls
    // farther up, no render can write the position back. A second scroll writer
    // (the old per-render `scrollTop = scrollHeight`) raced these measurement
    // corrections and read as the timeline shaking while output streamed.
    anchorTo: "end",
    followOnAppend: "auto",
    scrollEndThreshold: FOLLOW_END_THRESHOLD,
    useAnimationFrameWithResizeObserver: true,
    // Keep scroll events non-blocking: a synchronous flushSync render while
    // mounting a large Markdown row stalls the main thread for 100ms+ and
    // freezes every animation in the webview. React still renders the new
    // range immediately, just outside the scroll event callback.
    useFlushSync: false,
  });

  // Before the scroll element reports a height (first paint and test
  // environments), render the first viewport of rows so the conversation is
  // never empty while measurements settle.
  const measured = virtualizer.getVirtualItems();
  const items =
    measured.length > 0
      ? measured
      : rows.slice(0, INITIAL_ROWS).map((_, index) => ({
          index,
          start: index * ROW_ESTIMATE,
          end: (index + 1) * ROW_ESTIMATE,
        }));
  const totalSize = virtualizer.getTotalSize() || rows.length * ROW_ESTIMATE;

  /** Brings one user turn's row to the top of the timeline. */
  const scrollToTurn = (turnId: string) => {
    const index = rows.findIndex(
      (row) => row.type === "turn" && row.turn.turn_id === turnId,
    );
    if (index < 0) {
      return;
    }
    virtualizer.scrollToIndex(index, { align: "start" });
  };

  /**
   * Reveals the newest row on a first visit to a thread or an accepted send,
   * and restores where the reader left a thread they already visited. Each
   * conversation keeps its own anchor because the reveal would otherwise
   * replay — and throw the reader back to the bottom — every time A→B→A
   * changes the reveal target. A restore lands instantly, without the smooth
   * glide, since the reader already knows what that conversation looks like.
   * The reveal ref deduplicates the effect when rows hydrate or a new turn
   * lands on a target that was already revealed.
   */
  const revealKey = `${threadId ?? ""}:${scrollToBottomRequest}`;
  const lastRevealKeyRef = useRef<string | null>(null);
  const activeThreadRef = useRef<string | null>(null);
  const restoredThreadRef = useRef<string | null>(null);
  const scrollMemoriesRef = useRef(new Map<string, TimelineScrollMemory>());
  useEffect(() => {
    const key = threadId ?? "";
    if (activeThreadRef.current !== key) {
      activeThreadRef.current = key;
      // A thread with no rows yet still counts as a switch, so returning to a
      // visited thread before it hydrates must restore it instead of skipping.
      restoredThreadRef.current = null;
    }
    if (rows.length === 0) {
      return;
    }
    if (restoredThreadRef.current !== key) {
      restoredThreadRef.current = key;
      // A glide the previous conversation started can still be animating; it
      // would fight the restore below and drag the new conversation to an end
      // its reader never asked for. `cancelScroll` drops the virtualizer's
      // reconcile loop, but the browser's native smooth animation keeps running
      // until another write supersedes it, so re-issue the tracked offset with
      // instant behavior before restoring or revealing the new thread.
      virtualizer.cancelScroll();
      virtualizer.scrollToOffset(virtualizer.scrollOffset ?? 0, {
        behavior: "auto",
      });
      const memory = scrollMemoriesRef.current.get(key);
      if (memory) {
        lastRevealKeyRef.current = revealKey;
        if (memory.kind === "end") {
          virtualizer.scrollToEnd({ behavior: "auto" });
        } else {
          virtualizer.scrollToOffset(memory.offset);
        }
        return;
      }
    }
    if (lastRevealKeyRef.current === revealKey) {
      return;
    }
    lastRevealKeyRef.current = revealKey;
    scrollMemoriesRef.current.set(key, { kind: "end" });
    virtualizer.scrollToEnd({ behavior: "smooth" });
  }, [virtualizer, threadId, revealKey, rows.length]);

  /**
   * Records where the reader leaves each thread so the restore above can put
   * them back. Reading the scroller's own heights on its scroll events keeps
   * the capture cheap (no measurement-backed `isAtEnd` call per frame) and
   * bound to the thread that owned those heights, before the next thread's
   * rows replace them; a leave-time read would see the next thread's content.
   */
  useEffect(() => {
    const element = scrollRef.current;
    if (!element) {
      return;
    }
    const key = threadId ?? "";
    const remember = () => {
      if (restoredThreadRef.current !== key) {
        return;
      }
      const offset = element.scrollTop;
      const distanceFromEnd =
        element.scrollHeight - element.clientHeight - offset;
      scrollMemoriesRef.current.set(
        key,
        distanceFromEnd <= FOLLOW_END_THRESHOLD
          ? { kind: "end" }
          : { kind: "offset", offset },
      );
    };
    element.addEventListener("scroll", remember, { passive: true });
    return () => {
      element.removeEventListener("scroll", remember);
    };
  }, [threadId]);

  /**
   * Requests the previous page as the reader approaches the top. The
   * virtualizer stays the only scroll writer: this only observes the scroll
   * offset and the first rendered row, and the store deduplicates in-flight
   * page reads.
   */
  useEffect(() => {
    if (!hasOlderTurns || !onLoadOlderTurns) {
      return;
    }
    const element = scrollRef.current;
    if (!element) {
      return;
    }
    const requestOlderTurns = () => {
      const firstIndex = virtualizer.getVirtualItems()[0]?.index ?? 0;
      if (element.scrollTop <= LOAD_OLDER_TOP_THRESHOLD || firstIndex <= 1) {
        onLoadOlderTurns();
      }
    };
    element.addEventListener("scroll", requestOlderTurns, { passive: true });
    return () => {
      element.removeEventListener("scroll", requestOlderTurns);
    };
  }, [hasOlderTurns, onLoadOlderTurns, virtualizer]);

  /** One activity row, either inside a turn or unassigned in the timeline. */
  const renderActivity = (activity: Activity) => {
    if (activity.kind === "handoff") {
      const key = `activity-${activity.activity_id}`;
      const expanded = expandedHandoffs[key] ?? false;
      return (
        <HandoffCard
          activity={activity}
          expanded={expanded}
          onToggle={() =>
            setExpandedHandoffs((current) => ({
              ...current,
              [key]: !expanded,
            }))
          }
        />
      );
    }
    if (activity.kind === "user_question") {
      return (
        <UserInputAnsweredRow
          payload={activity.payload}
          timestamp={activity.created_at}
        />
      );
    }
    if (activity.kind === "worktree_setup") {
      return (
        <WorktreeSetupCard
          activity={activity}
          projectId={workspace?.project_id ?? null}
          workspaceId={workspace?.workspace_id ?? null}
          onCommand={onCommand}
          onCloseTerminal={onCloseTerminal}
          onWatchTail={onWatchTail}
        />
      );
    }
    if (activity.kind === "context_compaction") {
      return <CompactionDivider activity={activity} />;
    }
    if (activity.kind === "fork") {
      return <ForkDivider activity={activity} onOpenFork={onOpenFork} />;
    }
    return activity.kind === "checkpoint_skipped_files_warning" ? (
      <CheckpointSkippedFilesWarning summary={activity.summary} />
    ) : (
      <SystemNotice
        summary={activity.summary}
        tone={activity.kind === "error" ? "danger" : "neutral"}
      />
    );
  };

  /** Stable wrapper so MessageBubble and WorkLog memos survive unrelated renders. */
  const openDiffPath = useMemo(
    () => (onOpenDiff ? (path: string) => onOpenDiff(path) : undefined),
    [onOpenDiff],
  );

  /** One tool approval card on the same command channel as its thread. */
  const renderApproval = (approval: Approval) => (
    <ApprovalCard
      approval={approval}
      error={approvalErrors[approval.approval_id] ?? null}
      onRespond={(outcome) =>
        respondToApproval(approval, {
          outcome,
          modified_input: null,
          answer: null,
        })
      }
    />
  );

  /** Renders one timeline segment shared by persisted and streaming turns. */
  const renderSegment = (
    segment: RenderSegment,
    options: {
      startedAt?: number | null;
      finishedAt?: number | null;
      finalTimestamp?: number | null;
      finalBlobSha256?: string | null;
      bindLiveFold?: boolean;
      liveKey?: string;
      /** The turn's user prompt, used to name a saved reply. */
      promptText?: string | null;
      /** True while the segment belongs to the live hot snapshot. */
      streaming?: boolean;
      /** Turn-level TTFT / TPS inputs shown on this bubble's action bar. */
      tokenSpeed?: {
        firstTokenAt?: number | null;
        outputTokens?: number | null;
        generationMs?: number | null;
        items?: readonly TurnItem[] | null;
      };
      /** Whether this turn performed implementation work that shows delivery chrome. */
      implementationTurn?: boolean;
      /** Unified delivery card facts for the turn's final answer. */
      completionMeta?: {
        durationLabel: string | null;
        finishedLabel: string | null;
        subagentCount: number;
        editedSubagentCount: number;
        changedFileCount: number;
      };
      /** Content pinned under the final answer's completion report. */
      completionFooter?: ReactNode;
      /** Focuses the changed-files card's subagent filter. */
      onFocusChangedFiles?: () => void;
    },
  ) => {
    switch (segment.kind) {
      case "thinking":
        return (
          <ThoughtRow
            key={segment.id}
            reasoning={segment.text}
            live={segment.live}
            timestamp={segment.timestamp}
            variant="timeline"
          />
        );
      case "assistant_text": {
        const isDeliveryFinal =
          segment.isFinal && options.implementationTurn === true;
        return (
          <MessageBubble
            key={segment.id}
            author="assistant"
            text={segment.text}
            startedAt={options.startedAt}
            finishedAt={options.finishedAt}
            enhanceCompletionReport={isDeliveryFinal}
            summarizeChangedFiles={isDeliveryFinal}
            promptText={options.promptText}
            timestamp={
              segment.isFinal
                ? (options.finalTimestamp ?? segment.timestamp)
                : segment.timestamp
            }
            blobSha256={segment.isFinal ? options.finalBlobSha256 : null}
            streaming={options.streaming === true && !segment.isFinal}
            firstTokenAt={options.tokenSpeed?.firstTokenAt ?? null}
            outputTokens={options.tokenSpeed?.outputTokens ?? null}
            generationMs={options.tokenSpeed?.generationMs ?? null}
            items={options.tokenSpeed?.items ?? null}
            showTokenSpeed={options.tokenSpeed !== undefined}
            completionMeta={
              isDeliveryFinal ? options.completionMeta : undefined
            }
            completionFooter={
              isDeliveryFinal ? options.completionFooter : undefined
            }
            onFocusChangedFiles={
              isDeliveryFinal ? options.onFocusChangedFiles : undefined
            }
            getBlob={onGetBlob ?? unavailableBlob}
            onOpenDiff={openDiffPath}
            onOpenFile={onOpenFile}
            onOpenToolCall={onOpenToolCall}
            onOpenBlob={onOpenBlob}
          />
        );
      }
      case "tool_group":
        return (
          <ToolGroupRow
            key={
              options.bindLiveFold && options.liveKey
                ? options.liveKey
                : segment.id
            }
            tools={segment.tools}
            editOnly={segment.editOnly}
            live={segment.live}
            startedAt={options.startedAt}
            finishedAt={options.finishedAt}
            timestamp={segment.timestamp}
            defaultExpanded={
              options.bindLiveFold ? (liveWorkFoldExpanded ?? false) : false
            }
            onExpandedChange={
              options.bindLiveFold ? onLiveWorkFoldExpandedChange : undefined
            }
            getBlob={onGetBlob ?? unavailableBlob}
            onOpenDiff={openDiffPath}
            onOpenFile={onOpenFile}
            onOpenToolCall={onOpenToolCall}
            onOpenBlob={onOpenBlob}
          />
        );
      case "user_input_pending":
        return (
          <UserInputPendingRow
            key={segment.id}
            approval={segment.approval}
            onFocusPanel={onFocusPendingQuestion}
          />
        );
      case "user_input_answered":
        return (
          <UserInputAnsweredRow
            key={segment.id}
            payload={segment.payload}
            timestamp={segment.timestamp}
          />
        );
      case "subagent":
        return (
          <SubagentDelegationRow
            key={segment.id}
            run={segment.run}
            roleHint={segment.roleHint}
            promptFallback={segment.promptFallback}
            implementationChanges={runHasAttributedChanges(segment.run)}
            onOpenSubagent={onOpenSubagent}
          />
        );
    }
  };

  const renderTurn = (row: TurnRow, isFirstTurn = false) => {
    const turn = row.turn;
    const isLiveTurn = isTurnLive(turn, hot);
    const turnAttachments = turn.user_message.attachments
      .map((id) => knownAttachments.get(id))
      .filter(
        (attachment): attachment is AttachmentInfo => attachment !== undefined,
      );
    const segments = isLiveTurn
      ? []
      : (persistedSegmentsByTurnId.get(turn.turn_id) ??
        buildPersistedTurnSegments({
          turn,
          activities: row.activities,
          pendingQuestions: row.pendingQuestions,
          subagents,
          t,
        }));
    const otherActivities = row.activities.filter(
      (activity) => activity.kind !== "user_question",
    );
    const hasAssistantTextSegment = segments.some(
      (segment) => segment.kind === "assistant_text",
    );
    const turnFiles = isLiveTurn
      ? []
      : turnChangedFiles(changedFilesIndex, turn.turn_id);
    const isImplementationTurn =
      !isLiveTurn &&
      turnHasImplementationChanges(turn, changedFilesIndex, subagents);
    const isLatestImplementationTurn =
      !isLiveTurn && latestImplementation?.turn_id === turn.turn_id;
    const turnPaths = new Set(turnFiles.map((file) => file.path));
    const sessionFiles =
      isLatestImplementationTurn &&
      turnFiles.length > 0 &&
      changedFilesIndex.session.some((file) => !turnPaths.has(file.path))
        ? changedFilesIndex.session
        : null;
    const turnChildren = subagents.filter(
      (run) => run.parent_turn_id === turn.turn_id,
    );
    const editedChildren = turnChildren.filter(
      (run) => (run.changed_files?.length ?? 0) > 0,
    );
    const finalTextSegment = segments.find(
      (segment) => segment.kind === "assistant_text" && segment.isFinal,
    );
    const hasReport =
      isImplementationTurn &&
      finalTextSegment?.kind === "assistant_text" &&
      splitCompletionReport(finalTextSegment.text).report !== null;
    const showChangedFiles = isImplementationTurn && turnFiles.length > 0;
    const embedChangedFiles =
      showChangedFiles && isImplementationTurn && hasReport;
    const changedFilesCard = showChangedFiles ? (
      <ChangedFilesSummaryCard
        files={turnFiles}
        sessionFiles={sessionFiles}
        subagents={turnChildren}
        defaultScope="turn"
        embed={embedChangedFiles}
        onOpenFile={onOpenFile}
        onOpenDiff={onOpenDiff}
        onOpenSubagent={onOpenSubagent}
        focusRequest={
          changedFilesFocus.turnId === turn.turn_id
            ? changedFilesFocus.seq
            : undefined
        }
      />
    ) : null;
    const completionFooter = embedChangedFiles ? changedFilesCard : undefined;
    const completionMeta = {
      durationLabel:
        turn.started_at != null
          ? formatElapsed(turn.started_at, turn.finished_at, undefined, t)
          : null,
      finishedLabel: formatMessageTime(turn.finished_at ?? turn.started_at),
      subagentCount: turnChildren.length,
      editedSubagentCount: editedChildren.length,
      changedFileCount: turnFiles.length,
    };
    const focusChangedFiles = () =>
      setChangedFilesFocus((current) => ({
        turnId: turn.turn_id,
        seq: current.seq + 1,
      }));
    const isDelegationRecord = turn.origin === "delegation_record";
    // Delegation records carry a structured receipt instead of raw assistant
    // Markdown, so drop the assistant_text segment (and its TTFT/TPS chrome).
    const visibleSegments = isDelegationRecord
      ? segments.filter((segment) => segment.kind !== "assistant_text")
      : segments;
    let delegationReceiptText = "";
    if (isDelegationRecord) {
      const textSegment = segments.find(
        (segment) => segment.kind === "assistant_text",
      );
      delegationReceiptText =
        turn.assistant_message ??
        (textSegment?.kind === "assistant_text" ? textSegment.text : "");
    }
    return (
      <div
        data-turn-id={turn.turn_id}
        className={cn(
          "flex flex-col gap-3 py-3",
          // Keep the first prompt off the top bar while preserving the 24px
          // inter-turn rhythm (12px bottom + 12px top below).
          isFirstTurn && "pt-6",
        )}
      >
        {turn.origin === "background_wake" ? null : (
          <div data-prompt-turn-id={turn.turn_id} className="flex flex-col">
            {turn.origin === "delegation_record" ? (
              <DelegationRecordPrompt
                text={turn.user_message.text}
                attachments={turnAttachments}
                getAttachment={onGetAttachment}
                onOpenAttachment={onOpenAttachment}
                timestamp={turn.created_at}
              />
            ) : turn.origin === "directed_wake" ||
              turn.wake_source === "agent_team_feedback" ? (
              <DirectedWakeNotice source={turn.wake_source} />
            ) : (
              <MessageBubble
                author="user"
                text={turn.user_message.text}
                attachments={turnAttachments}
                getAttachment={onGetAttachment}
                onOpenAttachment={onOpenAttachment}
                timestamp={turn.created_at}
              />
            )}
          </div>
        )}
        {turn.wait && ACTIVE_TURN_STATUSES.has(turn.status) ? (
          <TurnWaitNotice wait={turn.wait} />
        ) : null}
        {visibleSegments.length > 0 ? (
          <div className="flex min-w-0 flex-col gap-2">
            {visibleSegments.map((segment) =>
              renderSegment(segment, {
                startedAt: turn.started_at,
                finishedAt: turn.finished_at,
                finalTimestamp: turn.finished_at ?? turn.started_at,
                finalBlobSha256: turn.assistant_blob_sha256,
                promptText: turn.user_message.text,
                tokenSpeed:
                  segment.kind === "assistant_text" && segment.isFinal
                    ? {
                        firstTokenAt: turn.first_token_at ?? null,
                        outputTokens: turn.usage?.output_tokens ?? null,
                        generationMs: turn.usage?.generation_ms ?? null,
                        items: turn.items ?? null,
                      }
                    : undefined,
                implementationTurn: isImplementationTurn,
                completionMeta:
                  segment.kind === "assistant_text" &&
                  segment.isFinal &&
                  isImplementationTurn
                    ? completionMeta
                    : undefined,
                completionFooter:
                  segment.kind === "assistant_text" &&
                  segment.isFinal &&
                  isImplementationTurn
                    ? completionFooter
                    : undefined,
                onFocusChangedFiles:
                  segment.kind === "assistant_text" &&
                  segment.isFinal &&
                  isImplementationTurn
                    ? focusChangedFiles
                    : undefined,
              }),
            )}
          </div>
        ) : !isDelegationRecord &&
          !isLiveTurn &&
          hasAssistantOutput(turn) &&
          turn.assistant_blob_sha256 ? (
          <BlobOutput
            sha256={turn.assistant_blob_sha256}
            label={t("Show full output")}
            getBlob={onGetBlob ?? unavailableBlob}
            onOpenBlob={onOpenBlob}
          />
        ) : null}
        {isDelegationRecord ? (
          <DelegationRecordReceipt
            text={delegationReceiptText}
            workers={agentTeamWorkers}
            onOpenWorker={onOpenAgentTeamWorker}
          />
        ) : null}
        {!hasAssistantTextSegment &&
        !isLiveTurn &&
        segments.length > 0 &&
        turn.assistant_blob_sha256 ? (
          <BlobOutput
            sha256={turn.assistant_blob_sha256}
            label={t("Show full output")}
            getBlob={onGetBlob ?? unavailableBlob}
            onOpenBlob={onOpenBlob}
          />
        ) : null}
        {changedFilesCard && !embedChangedFiles ? changedFilesCard : null}
        {shouldShowTurnError(turn) ? (
          <TurnErrorCard
            turn={turn}
            threadTitle={threadTitle}
            onRetry={onRetryTurn}
          />
        ) : null}
        {otherActivities.length > 0 ? (
          <div className="flex flex-col gap-1.5">
            {otherActivities.map((activity) => (
              <div key={activity.activity_id}>{renderActivity(activity)}</div>
            ))}
          </div>
        ) : null}
        {row.approvals.length > 0 ? (
          <div className="flex flex-col gap-1.5">
            {row.approvals.map((approval) => (
              <div key={approval.approval_id}>{renderApproval(approval)}</div>
            ))}
          </div>
        ) : null}
      </div>
    );
  };

  const renderRow = (row: TimelineRow, isFirstTurn: boolean) => {
    if (row.type === "agent_team_batch") {
      return (
        <div className="py-1">
          <AgentTeamBatchCard
            batch={row.batch}
            reviewRoundsLimit={reviewRoundsLimit}
            approvals={workerApprovals}
            relatedWorkers={agentTeamWorkers}
            workerArtifacts={workerArtifacts}
            onOpenWorker={onOpenAgentTeamWorker}
            onOpenDiff={onOpenAgentTeamDiff}
            onPrefillComposer={onPrefillComposer}
            onSetArtifactPinned={onSetWorkerArtifactPinned}
            onCommand={onCommand}
          />
        </div>
      );
    }
    if (row.type === "agent_team_auto_log") {
      return (
        <div className="py-0.5">
          <AgentTeamAutoLog event={row.event} handle={row.handle} />
        </div>
      );
    }
    if (row.type === "agent_team_plan") {
      return (
        <div className="py-1">
          <AgentTeamPlanCard
            run={row.run}
            planArtifactName={planArtifactName}
            planArtifactPath={planArtifactPath}
            onReadPlanArtifact={
              onReadThreadArtifact && threadId ? readPlanArtifact : undefined
            }
            onOpenArtifact={onOpenFile}
            onRequestPlanRevision={onRequestPlanRevision}
            onCommand={onCommand}
          />
        </div>
      );
    }
    if (row.type === "agent_team_decision") {
      return (
        <div className="py-1">
          <AgentTeamDecisionCard
            worker={row.worker}
            decision={row.decision}
            threadId={threadId}
            onReplyDecision={onReplyWorkerDecision}
            onCommand={onCommand}
            onOpenWorker={onOpenAgentTeamWorker}
          />
        </div>
      );
    }
    if (row.type === "agent_team_delivery") {
      return (
        <div className="py-1">
          <AgentTeamDeliveryCard run={row.run} workers={row.workers} />
        </div>
      );
    }
    if (row.type === "orchestrator_handoff") {
      return (
        <div className="py-1.5">
          <AgentTeamHandoffDivider rounds={row.rounds} />
        </div>
      );
    }
    if (row.type === "turn") {
      return renderTurn(row, isFirstTurn);
    }
    if (row.type === "activity") {
      return <div className="py-1">{renderActivity(row.activity)}</div>;
    }
    if (row.type === "approval") {
      return <div className="py-1">{renderApproval(row.approval)}</div>;
    }
    if (row.type === "pending-question") {
      return (
        <div className="py-1">
          <UserInputPendingRow
            approval={row.approval}
            onFocusPanel={onFocusPendingQuestion}
          />
        </div>
      );
    }
    if (row.type === "model-switch") {
      return (
        <div className="py-1">
          <ModelSwitchDivider previous={row.previous} next={row.next} />
        </div>
      );
    }
    if (row.type === "browser_notice") {
      if (!browserStore || !browserHostId) {
        return null;
      }
      return (
        <div className="py-1">
          <BrowserInlineNotice
            notice={row.notice}
            browserClient={browserClient}
            hostId={browserHostId}
            store={browserStore}
            onOpenBrowser={
              onOpenBrowserSession
                ? () =>
                    onOpenBrowserSession(
                      row.notice.sessionId,
                      row.notice.kind !== "approval",
                    )
                : undefined
            }
          />
        </div>
      );
    }
    if (row.type === "hot") {
      if (!hot) {
        return null;
      }
      const hotSegments = memoizedHotSegments;
      const lastToolGroupIndex = hotSegments.reduce(
        (lastIndex, segment, index) =>
          segment.kind === "tool_group" ? index : lastIndex,
        -1,
      );
      const lastAssistantTextIndex = hotSegments.reduce(
        (lastIndex, segment, index) =>
          segment.kind === "assistant_text" ? index : lastIndex,
        -1,
      );
      return (
        <div className="flex flex-col gap-2 py-2">
          {hotSegments.map((segment, index) =>
            renderSegment(
              index === lastToolGroupIndex && segment.kind === "tool_group"
                ? { ...segment, live: true }
                : segment,
              {
                startedAt: runningTurn?.started_at ?? null,
                finishedAt: null,
                bindLiveFold: index === lastToolGroupIndex,
                liveKey: `${hot.turn_id}:live-tools`,
                promptText: runningTurn?.user_message.text ?? null,
                streaming: true,
                tokenSpeed:
                  index === lastAssistantTextIndex
                    ? {
                        firstTokenAt: hot.first_token_at ?? null,
                        outputTokens: null,
                        generationMs: null,
                        items: hot.items ?? null,
                      }
                    : undefined,
              },
            ),
          )}
          {lastToolGroupIndex < 0 ? (
            <WorkLog
              key={hot.turn_id}
              tools={EMPTY_TOOLS}
              getBlob={onGetBlob}
              onOpenDiff={openDiffPath}
              onOpenFile={onOpenFile}
              onOpenToolCall={onOpenToolCall}
              onOpenBlob={onOpenBlob}
              startedAt={runningTurn?.started_at ?? null}
              defaultExpanded={liveWorkFoldExpanded ?? false}
              onExpandedChange={onLiveWorkFoldExpandedChange}
              live
            />
          ) : null}
          {hot.overflow_blob_sha256 && onGetBlob ? (
            <BlobOutput
              sha256={hot.overflow_blob_sha256}
              label={t("Show overflow output")}
              getBlob={onGetBlob}
              onOpenBlob={onOpenBlob}
            />
          ) : null}
        </div>
      );
    }
    const key = turnKey(row);
    const open = expandedGroups[key] ?? false;
    return (
      <div className="flex flex-col gap-2 py-1">
        <button
          type="button"
          aria-expanded={open}
          className="self-start text-xs text-muted-foreground underline"
          onClick={() =>
            setExpandedGroups((current) => ({ ...current, [key]: !open }))
          }
        >
          {row.turns.length === 1
            ? t("{count} rolled back turn", { count: row.turns.length })
            : t("{count} rolled back turns", { count: row.turns.length })}
        </button>
        {open
          ? row.turns.map((turn) => (
              <div key={turn.turn_id} className="opacity-70">
                {renderTurn({
                  type: "turn",
                  turn,
                  activities: [],
                  approvals: [],
                  pendingQuestions: [],
                })}
              </div>
            ))
          : null}
      </div>
    );
  };

  // The timeline binds the selected thread's workspace, so a tool preview can
  // only read a file from the workspace shown here.
  const workspaceFileFetcher =
    onGetWorkspaceFile && workspace?.workspace_id
      ? (path: string) => onGetWorkspaceFile(workspace.workspace_id, path)
      : undefined;

  return (
    <FilePreviewProvider
      fetcher={workspaceFileFetcher}
      workspaceRoot={workspace?.worktree_path ?? null}
      onOpenFile={onOpenFile}
    >
      <div className="flex min-h-0 flex-1">
        <UserInputHistoryRail
          turns={turns}
          scrollRef={scrollRef}
          resetKey={threadId}
          onSelect={scrollToTurn}
        />
        <div className="relative flex min-h-0 min-w-0 flex-1">
          <TimelineScrollButtons
            scrollRef={scrollRef}
            onScrollToTop={() =>
              virtualizer.scrollToIndex(0, {
                align: "start",
                behavior: "smooth",
              })
            }
            onScrollToBottom={() =>
              virtualizer.scrollToEnd({ behavior: "smooth" })
            }
          />
          <div
            ref={scrollRef}
            data-testid="virtual-timeline-scroll"
            className="min-h-0 flex-1 overflow-y-auto overscroll-y-none px-3 sm:px-4 [overflow-anchor:none]"
          >
            <div
              className="relative mx-auto w-full max-w-3xl"
              style={{ height: `${totalSize}px` }}
            >
              {items.map((item) => {
                const row = rows[item.index];
                if (!row) {
                  return null;
                }
                return (
                  <div
                    key={turnKey(row)}
                    data-index={item.index}
                    ref={virtualizer.measureElement}
                    className="absolute top-0 left-0 w-full"
                    style={{ transform: `translateY(${item.start}px)` }}
                  >
                    {renderRow(row, item.index === firstTurnRowIndex)}
                  </div>
                );
              })}
            </div>
          </div>
        </div>
      </div>
    </FilePreviewProvider>
  );
}
