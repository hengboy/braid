import type {
  Activity,
  Approval,
  ApprovalDecision,
  AttachmentInfo,
  CheckpointRestoreResult,
  RestoreMode,
  SubagentSummary,
  ToolCallProgress,
  Turn,
  TurnHotSnapshot,
  Workspace,
} from "@braid/protocol-ts";
import { useVirtualizer } from "@tanstack/react-virtual";
import { ChevronRight, GitFork, Lightbulb, Minimize2 } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import {
  ApprovalCard,
  approvalFailureMessage,
} from "@/components/agentic/approval-card";
import { BlobOutput } from "@/components/agentic/blob-output";
import { FilePreviewProvider } from "@/components/agentic/file-preview";
import { MarkdownText } from "@/components/agentic/markdown-text";
import { MessageBubble } from "@/components/agentic/message-bubble";
import {
  SubagentCompletionRow,
  SubagentGroup,
  SubagentRow,
} from "@/components/agentic/subagent-row";
import { WorkLog } from "@/components/agentic/work-log";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Dialog } from "@/components/ui/dialog";
import { cn } from "@/lib/utils";
import { UserInputHistoryRail } from "./UserInputHistoryRail";
import { WorktreeSetupCard } from "./WorktreeSetupCard";

export type VirtualTimelineProps = {
  turns: Turn[];
  /** Thread owning the timeline; selecting another one reveals its newest row. */
  threadId?: string;
  /** Bumped on each accepted send so the timeline reveals the newest row. */
  scrollToBottomRequest?: number;
  approvals?: Approval[];
  hot?: TurnHotSnapshot | null;
  /**
   * Reader's disclosure choice for this conversation's live `Working for`
   * fold, remembered by the workspace across thread switches.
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
  /** Workspace of the thread, which decides whether files can be restored. */
  workspace?: Workspace | null;
  /** Whether this thread solely owns an active isolated worktree. */
  workspaceExclusive?: boolean;
  /** Committed warning activities surfaced beside the turns. */
  activities?: Activity[];
  /** Child runs projected for this thread, linked to their parent turn. */
  subagents?: SubagentSummary[];
  /** Runs completed while the parent timeline was visible. */
  subagentCompletions?: SubagentSummary[];
  /** Opens the selected child run in a right-pane tab. */
  onOpenSubagent?: (subagentId: string, title?: string) => void;
  /** Opens the review tab focused on one changed path. */
  onOpenDiff?: (path: string) => void;
  /** Opens a workspace file in a dedicated file viewer tab. */
  onOpenFile?: (path: string) => void;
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
};

/** Estimated row height used before a row reports its measured size. */
const ROW_ESTIMATE = 120;
/** Rows painted before the scroll element reports a viewport height. */
const INITIAL_ROWS = 8;
/** Distance from the newest row still counted as "the reader is at the bottom". */
const FOLLOW_LATEST_SLACK = 4;

/**
 * Blob reader for a timeline rendered without a host blob client. Tool rows
 * still show their structured evidence; expanding spilled output then reports
 * that the blob is unavailable instead of hiding the whole work log.
 */
function unavailableBlob(): Promise<Blob> {
  return Promise.reject(new Error("Tool output is unavailable."));
}

type RolledBackGroup = { type: "rolled-back"; turns: Turn[] };
type TurnRow = {
  type: "turn";
  turn: Turn;
  /** Activities linked to this turn by `turn_id`. */
  activities: Activity[];
  /** Approvals linked to this turn by `turn_id`. */
  approvals: Approval[];
  /** Child runs this turn launched. */
  subagents: SubagentSummary[];
};
type TimelineRow =
  | TurnRow
  | { type: "activity"; activity: Activity }
  | { type: "approval"; approval: Approval }
  | { type: "subagent"; run: SubagentSummary; completion: boolean }
  | { type: "model-switch"; previous: Turn; next: Turn }
  | { type: "hot" }
  | RolledBackGroup;

function turnKey(row: TimelineRow): string {
  if (row.type === "turn") {
    return `turn-${row.turn.turn_id}`;
  }
  if (row.type === "activity") {
    return `activity-${row.activity.activity_id}`;
  }
  if (row.type === "approval") {
    return `approval-${row.approval.approval_id}`;
  }
  if (row.type === "subagent") {
    return `${row.completion ? "completion" : "subagent"}-${row.run.subagent_id}`;
  }
  if (row.type === "model-switch") {
    return `model-switch-${row.previous.turn_id}-${row.next.turn_id}`;
  }
  if (row.type === "hot") {
    return "hot";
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

/** Whether a persisted turn carries anything beyond the user prompt. */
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
function selectionLabel(turn: Turn): string {
  const model = turn.model || turn.provider || "unknown";
  return turn.reasoning_effort ? `${model} (${turn.reasoning_effort})` : model;
}

/**
 * Reads a restore answer. The host returns the domain DTO bare; a receipt
 * envelope carrying it under `data` is accepted for older clients.
 */
function asCheckpointRestoreResult(
  value: unknown,
): CheckpointRestoreResult | null {
  if (typeof value !== "object" || value === null) {
    return null;
  }
  const record = value as Record<string, unknown>;
  const candidate =
    typeof record.confirmation_required === "boolean"
      ? record
      : (record.data as Record<string, unknown> | null | undefined);
  return candidate && typeof candidate.confirmation_required === "boolean"
    ? (candidate as unknown as CheckpointRestoreResult)
    : null;
}

/**
 * Builds the rendered row list. Rolled-back turns are folded into one
 * collapsed group per contiguous run, so a rollback never floods the timeline
 * while the rolled-back prompts stay one click away. A turn-linked activity or
 * approval renders inside its turn row, while every unassigned row joins the
 * turns in `created_at` order.
 */
function buildRows(
  turns: Turn[],
  approvals: Approval[],
  hot: TurnHotSnapshot | null | undefined,
  activities: Activity[],
  subagents: SubagentSummary[],
  subagentCompletions: SubagentSummary[],
): TimelineRow[] {
  type PendingRow = { createdAt: number; row: TimelineRow };
  const pending: PendingRow[] = [];
  const byTurn = new Map<string, TurnRow>();
  /** Activities are upserted by id, but a repeated row must never double up. */
  const seenActivityIds = new Set<string>();
  const runsByTurn = new Map<string, SubagentSummary[]>();
  const linkedRuns = new Set<string>();
  for (const run of subagents) {
    if (!run.parent_turn_id) {
      continue;
    }
    const runs = runsByTurn.get(run.parent_turn_id) ?? [];
    runs.push(run);
    runsByTurn.set(run.parent_turn_id, runs);
  }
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
      subagents: runsByTurn.get(turn.turn_id) ?? [],
    };
    previousTurn = turn;
    for (const run of row.subagents) {
      linkedRuns.add(run.subagent_id);
    }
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
    // A user-input question is answered from the sticky panel above the
    // composer and leaves a question-history activity; only tool approvals
    // belong to the inline timeline.
    if (approval.kind === "user_input_question") {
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
  for (const run of subagents) {
    if (linkedRuns.has(run.subagent_id)) {
      continue;
    }
    pending.push({
      createdAt: run.started_at,
      row: { type: "subagent", run, completion: false },
    });
  }
  pending.sort((left, right) => left.createdAt - right.createdAt);
  const rows = pending.map((entry) => entry.row);
  for (const run of subagentCompletions) {
    rows.push({ type: "subagent", run, completion: true });
  }
  if (hot) {
    rows.push({ type: "hot" });
  }
  return rows;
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
  const handoff = asHandoffPayload(activity.payload);
  const details = handoff.summary;
  return (
    <div className="rounded-md border border-border bg-surface-muted px-2 py-1 text-xs">
      <div className="flex flex-wrap items-center gap-2">
        <span className="font-semibold text-foreground">Provider handoff</span>
        <span className="flex items-center gap-1 text-muted-foreground">
          <span>From</span>
          <span className="font-mono text-foreground">
            {handoff.previousProvider ?? "unknown"}
          </span>
          <span aria-hidden="true">→</span>
          <span className="font-mono text-foreground">
            {handoff.nextProvider ?? "unknown"}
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
            {expanded ? "Hide summary" : "Show summary"}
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

/** One resolved question and the answer the reader submitted for it. */
type QuestionAnswer = { text: string; answer: string | null };

/**
 * Reads a resolved question payload. The host persists the question list with
 * each submitted answer, plus the ordered answer list; an entry's own answer
 * wins and a positional fallback covers a host that only wrote the flat list.
 */
function asQuestionHistory(payload: unknown): QuestionAnswer[] {
  if (typeof payload !== "object" || payload === null) {
    return [];
  }
  const record = payload as Record<string, unknown>;
  const listed = Array.isArray(record.answers) ? record.answers : [];
  const entries = Array.isArray(record.questions) ? record.questions : [];
  const rows: QuestionAnswer[] = [];
  entries.forEach((entry, index) => {
    const item =
      typeof entry === "object" && entry !== null
        ? (entry as Record<string, unknown>)
        : null;
    const questionText =
      item && typeof item.text === "string" && item.text.trim()
        ? item.text
        : item && typeof item.question === "string" && item.question.trim()
          ? item.question
          : null;
    const inlineAnswer =
      item && typeof item.answer === "string" && item.answer.trim()
        ? item.answer
        : null;
    const fallback = listed[index];
    const answer =
      inlineAnswer ??
      (typeof fallback === "string" && fallback.trim() ? fallback : null);
    if (!questionText && !answer) {
      return;
    }
    rows.push({ text: questionText ?? `Question ${index + 1}`, answer });
  });
  return rows;
}

/**
 * One answered question rendered on the reader's own side of the
 * conversation. The answer is the reader's reply, so it is a user bubble in
 * the timeline; the question it answers stays as a muted line above the reply,
 * because the pending panel is gone by the time the answer arrives.
 */
function QuestionReply({ activity }: { activity: Activity }) {
  const rows = asQuestionHistory(activity.payload);
  if (rows.length === 0) {
    return null;
  }
  return (
    <article
      data-message-author="user"
      data-question-reply
      aria-label="Answer to the agent's question"
      className="ml-auto flex max-w-[80%] flex-col gap-1.5 rounded-2xl rounded-tr-md border border-border/50 bg-surface-muted/90 px-3.5 py-2.5"
    >
      <span className="sr-only">You answered the agent</span>
      {rows.map((row, index) => (
        <div key={`${row.text}:${index}`} className="flex flex-col gap-0.5">
          <span className="text-2xs text-muted-foreground">{row.text}</span>
          <span className="text-sm leading-relaxed whitespace-pre-wrap text-foreground">
            {row.answer ?? "No answer"}
          </span>
        </div>
      ))}
    </article>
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
  return (
    <div className="flex items-center justify-center gap-2 py-1 text-center text-xs text-muted-foreground">
      <span className="font-mono break-all text-foreground">
        {selectionLabel(previous)}
      </span>
      <span aria-hidden="true">→</span>
      <span className="font-mono break-all text-foreground">
        {selectionLabel(next)}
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
          Open fork
        </Button>
      ) : null}
    </div>
  );
}

/**
 * Streaming reasoning of the active turn. Collapsed by default into a single
 * subtle t3code-style "Thinking" row with a shimmer sweep; clicking expands
 * the full live reasoning rendered as Markdown without duplicating content.
 */
function LiveThinking({ reasoning }: { reasoning: string }) {
  const [expanded, setExpanded] = useState(false);
  return (
    <div data-live-thinking className="flex flex-col gap-1 px-1">
      <button
        type="button"
        aria-expanded={expanded}
        aria-label={expanded ? "Hide full reasoning" : "Show full reasoning"}
        onClick={() => setExpanded((current) => !current)}
        className="group/thinking flex min-h-7 w-full items-center gap-1.5 rounded-md px-1 py-0.5 text-left text-sm leading-relaxed text-muted-foreground transition-colors hover:bg-surface-muted/45 hover:text-foreground"
      >
        <span className="flex w-6 shrink-0 items-center justify-center">
          <Lightbulb
            aria-hidden="true"
            className="size-3.5 text-muted-foreground/80"
          />
        </span>
        <span className="braid-thinking-shimmer font-normal">Thinking</span>
        <span className="sr-only">Live</span>
        <ChevronRight
          aria-hidden="true"
          className={cn(
            "ml-auto size-3.5 shrink-0 text-muted-foreground/60 transition-transform",
            expanded && "rotate-90 text-muted-foreground",
          )}
        />
      </button>
      {expanded ? (
        <div className="ms-7 max-h-80 overflow-auto border-l border-border/50 py-1 pl-3 select-text">
          <MarkdownText
            text={reasoning}
            className="text-xs leading-relaxed text-muted-foreground"
          />
        </div>
      ) : null}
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
  threadId,
  scrollToBottomRequest = 0,
  approvals = [],
  hot,
  liveWorkFoldExpanded,
  onLiveWorkFoldExpandedChange,
  onCommand,
  onGetBlob,
  onGetWorkspaceFile,
  attachments = [],
  onGetAttachment,
  workspace,
  workspaceExclusive = false,
  activities = [],
  subagents = [],
  subagentCompletions = [],
  onOpenSubagent,
  onOpenDiff,
  onOpenFile,
  onOpenToolCall,
  onOpenBlob,
  onOpenAttachment,
  onCloseTerminal,
  onWatchTail,
  onOpenFork,
}: VirtualTimelineProps) {
  "use no memo";
  const scrollRef = useRef<HTMLDivElement | null>(null);
  const [expandedGroups, setExpandedGroups] = useState<Record<string, boolean>>(
    {},
  );
  /** Handoff cards whose payload summary the reader opened. */
  const [expandedHandoffs, setExpandedHandoffs] = useState<
    Record<string, boolean>
  >({});
  /** Parent turns whose child-run group the reader expanded. */
  const [expandedSubagentGroups, setExpandedSubagentGroups] = useState<
    Record<string, boolean>
  >({});
  const [pendingRestore, setPendingRestore] = useState<{
    mode: RestoreMode;
    threadId: string;
    targetTurnId: string;
    checkpointId: string | null;
    skippedFiles: string[];
  } | null>(null);
  /** Host error reported for a tool approval whose decision was rejected. */
  const [approvalErrors, setApprovalErrors] = useState<Record<string, string>>(
    {},
  );

  const workspaceStatus = workspace?.status ?? "active";
  // Restoring files rewrites the checkout, so it needs an exclusive active
  // worktree: a shared, main, inactive or non-Git workspace stays read-only for
  // file restores while its conversation rollback remains usable.
  const fileRestoreAvailable =
    workspaceExclusive &&
    workspace?.kind === "worktree" &&
    workspaceStatus === "active";

  const rows = buildRows(
    turns,
    approvals,
    hot,
    activities,
    subagents,
    subagentCompletions,
  );
  const watchedAttachmentIds = new Set(
    turns.flatMap((turn) => turn.user_message.attachments),
  );
  const knownAttachments = new Map(
    attachments
      .filter((attachment) =>
        watchedAttachmentIds.has(attachment.attachment_id),
      )
      .map((attachment) => [attachment.attachment_id, attachment] as const),
  );

  const virtualizer = useVirtualizer({
    count: rows.length,
    getScrollElement: () => scrollRef.current,
    estimateSize: () => ROW_ESTIMATE,
    overscan: 6,
    initialRect: { width: 800, height: 600 },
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

  /** Whether the viewport should keep the newest row in view. */
  const followLatestRef = useRef(true);
  // Selecting another thread or submitting a message reveals the newest row,
  // so the timeline re-pins before the next commit's scroll effect runs.
  useEffect(() => {
    followLatestRef.current = true;
  }, [threadId, scrollToBottomRequest]);

  // Keep the newest row in view while the reader follows it. The effect runs
  // after every render because measurement of a corrected row also moves the
  // true bottom; a reader who scrolled up stays where they are.
  useEffect(() => {
    const element = scrollRef.current;
    if (!element || !followLatestRef.current) {
      return;
    }
    const distance =
      element.scrollHeight - element.scrollTop - element.clientHeight;
    // A render can arrive after a gesture settles (the virtualizer reports its
    // scroll state has stopped); only land on the newest row when it moved.
    if (Number.isNaN(distance) || distance > 1) {
      element.scrollTop = element.scrollHeight;
    }
  });

  /**
   * Re-pins the viewport only when the reader is truly at the bottom. A wider
   * "near the bottom" band let a short upward scroll be undone by the next
   * render, which read as the timeline jumping back down.
   */
  const followLatestOnScroll = () => {
    const element = scrollRef.current;
    if (!element) {
      return;
    }
    const distance =
      element.scrollHeight - element.scrollTop - element.clientHeight;
    followLatestRef.current =
      Number.isNaN(distance) || distance <= FOLLOW_LATEST_SLACK;
  };

  /**
   * Restores one turn: a files-and-conversation restore names that turn's own
   * checkpoint, while a conversation-only restore must carry no checkpoint id.
   * A skipped-files confirmation repeats the same target with confirmation on.
   * The host answers `checkpoint_restore` with a bare result DTO.
   */
  const restore = async (mode: RestoreMode, turn: Turn) => {
    if (!onCommand) {
      return;
    }
    const checkpointId =
      mode === "files_and_conversation" ? (turn.checkpoint_id ?? null) : null;
    const result = await onCommand({
      method: "checkpoint_restore",
      thread_id: turn.thread_id,
      target_turn_id: turn.turn_id,
      restore_mode: mode,
      checkpoint_id: checkpointId,
      confirm_skipped_files: false,
    });
    const restored = asCheckpointRestoreResult(result);
    if (restored?.confirmation_required) {
      setPendingRestore({
        mode,
        threadId: turn.thread_id,
        targetTurnId: turn.turn_id,
        checkpointId,
        skippedFiles: restored.affected_skipped_files,
      });
    }
  };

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
      return <QuestionReply activity={activity} />;
    }
    if (activity.kind === "worktree_setup") {
      return (
        <WorktreeSetupCard
          activity={activity}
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

  /**
   * Sends one approval decision on the thread's command channel. A rejected
   * answer keeps the request actionable and is reported on its own card, so a
   * failed send can never read as a resolution.
   */
  const respondToApproval = (
    approval: Approval,
    decision: ApprovalDecision,
  ) => {
    void (async () => {
      try {
        const result = await onCommand?.({
          method: "approval_respond",
          thread_id: approval.thread_id,
          approval_id: approval.approval_id,
          decision,
        });
        const message = approvalFailureMessage(result);
        if (message !== null) {
          setApprovalErrors((current) => ({
            ...current,
            [approval.approval_id]: message,
          }));
          return;
        }
        setApprovalErrors((current) => {
          if (!(approval.approval_id in current)) {
            return current;
          }
          const next = { ...current };
          delete next[approval.approval_id];
          return next;
        });
      } catch (error) {
        const message =
          error instanceof Error && error.message
            ? error.message
            : "The decision could not be sent.";
        setApprovalErrors((current) => ({
          ...current,
          [approval.approval_id]: message,
        }));
      }
    })();
  };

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

  const renderTurn = (row: TurnRow) => {
    const turn = row.turn;
    const turnAttachments = turn.user_message.attachments
      .map((id) => knownAttachments.get(id))
      .filter(
        (attachment): attachment is AttachmentInfo => attachment !== undefined,
      );
    // The checkpoint restore entry stays in one muted action row instead of
    // adding another card to the turn.
    const checkpointEntry =
      turn.checkpoint_id && fileRestoreAvailable ? (
        <Button
          size="sm"
          variant="ghost"
          className="h-6 px-1 text-xs font-normal text-muted-foreground hover:text-foreground"
          onClick={() => void restore("files_and_conversation", turn)}
        >
          Restore checkpoint
        </Button>
      ) : null;
    return (
      <div data-turn-id={turn.turn_id} className="flex flex-col gap-3 py-3">
        <MessageBubble
          author="user"
          text={turn.user_message.text}
          attachments={turnAttachments}
          getAttachment={onGetAttachment}
          onOpenAttachment={onOpenAttachment}
        />
        {hasAssistantOutput(turn) ? (
          <MessageBubble
            author="assistant"
            text={turn.assistant_message ?? ""}
            reasoning={turn.reasoning_summary}
            tools={turn.tool_calls}
            startedAt={turn.started_at}
            finishedAt={turn.finished_at}
            status={turn.status}
            blobSha256={turn.assistant_blob_sha256}
            getBlob={onGetBlob ?? unavailableBlob}
            onOpenDiff={onOpenDiff}
            onOpenFile={onOpenFile}
            onOpenToolCall={onOpenToolCall}
            onOpenBlob={onOpenBlob}
          />
        ) : null}
        {row.subagents.length > 0 ? (
          <div className="flex flex-col gap-1.5">
            {row.subagents.length === 1 ? (
              <SubagentRow
                run={row.subagents[0] as SubagentSummary}
                onOpen={() => {
                  const run = row.subagents[0];
                  if (run) {
                    onOpenSubagent?.(run.subagent_id, run.title);
                  }
                }}
              />
            ) : (
              <SubagentGroup
                runs={row.subagents}
                expanded={expandedSubagentGroups[turn.turn_id] ?? false}
                onToggle={() =>
                  setExpandedSubagentGroups((current) => ({
                    ...current,
                    [turn.turn_id]: !(current[turn.turn_id] ?? false),
                  }))
                }
                onOpen={(subagentId) => {
                  const matched = row.subagents.find(
                    (candidate) => candidate.subagent_id === subagentId,
                  );
                  onOpenSubagent?.(subagentId, matched?.title);
                }}
              />
            )}
          </div>
        ) : null}
        {row.activities.length > 0 ? (
          <div className="flex flex-col gap-1.5">
            {row.activities.map((activity) => (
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
        {turn.checkpoint_id ? (
          <div
            data-turn-actions
            className="mt-0.5 flex flex-wrap items-center gap-x-3 gap-y-1 border-t border-border/40 pt-2"
          >
            {checkpointEntry}
            {fileRestoreAvailable ? null : (
              <p className="text-xs text-muted-foreground/80">
                File restore needs an exclusive active worktree.
              </p>
            )}
          </div>
        ) : null}
      </div>
    );
  };

  const renderRow = (row: TimelineRow) => {
    if (row.type === "turn") {
      return renderTurn(row);
    }
    if (row.type === "activity") {
      return <div className="py-1">{renderActivity(row.activity)}</div>;
    }
    if (row.type === "approval") {
      return <div className="py-1">{renderApproval(row.approval)}</div>;
    }
    if (row.type === "subagent") {
      return (
        <div className="py-1">
          {row.completion ? (
            <SubagentCompletionRow
              run={row.run}
              onOpen={() =>
                onOpenSubagent?.(row.run.subagent_id, row.run.title)
              }
            />
          ) : (
            <SubagentRow
              run={row.run}
              onOpen={() =>
                onOpenSubagent?.(row.run.subagent_id, row.run.title)
              }
            />
          )}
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
    if (row.type === "hot") {
      if (!hot) {
        return null;
      }
      const runningTurn = turns.find((turn) => turn.turn_id === hot.turn_id);
      return (
        <div className="flex flex-col gap-2 py-2">
          {hot.reasoning ? <LiveThinking reasoning={hot.reasoning} /> : null}
          <WorkLog
            key={hot.turn_id}
            tools={hot.active_tools}
            getBlob={onGetBlob}
            onOpenDiff={onOpenDiff}
            onOpenFile={onOpenFile}
            onOpenToolCall={onOpenToolCall}
            onOpenBlob={onOpenBlob}
            startedAt={runningTurn?.started_at ?? null}
            defaultExpanded={
              liveWorkFoldExpanded ?? hot.active_tools.length > 0
            }
            onExpandedChange={onLiveWorkFoldExpandedChange}
            live
          />
          {hot.text ? (
            <MessageBubble author="assistant" text={hot.text} />
          ) : null}
          {hot.overflow_blob_sha256 && onGetBlob ? (
            <BlobOutput
              sha256={hot.overflow_blob_sha256}
              label="Show overflow output"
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
          {row.turns.length} rolled back{" "}
          {row.turns.length === 1 ? "turn" : "turns"}
        </button>
        {open
          ? row.turns.map((turn) => (
              <div key={turn.turn_id} className="opacity-70">
                {renderTurn({
                  type: "turn",
                  turn,
                  activities: [],
                  approvals: [],
                  subagents: [],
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
        <UserInputHistoryRail turns={turns} onSelect={scrollToTurn} />
        <div
          ref={scrollRef}
          data-testid="virtual-timeline-scroll"
          onScroll={followLatestOnScroll}
          className="min-h-0 flex-1 overflow-y-auto overscroll-y-none px-3 sm:px-4"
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
                  {renderRow(row)}
                </div>
              );
            })}
          </div>
          <Dialog
            open={pendingRestore !== null}
            onOpenChange={(open) => {
              if (!open) {
                setPendingRestore(null);
              }
            }}
            title="Restore skipped files"
            description="This checkpoint left some files out. Skipped paths that were never captured stay untouched on disk, while any of them that also exist in the target tree are overwritten and cannot be undone."
          >
            <div className="flex flex-col gap-2">
              <ul className="max-h-40 overflow-auto font-mono text-xs text-foreground">
                {(pendingRestore?.skippedFiles ?? []).map((file) => (
                  <li key={file}>{file}</li>
                ))}
              </ul>
              <div className="flex justify-end gap-2">
                <Button
                  variant="outline"
                  onClick={() => setPendingRestore(null)}
                >
                  Cancel
                </Button>
                <Button
                  onClick={() => {
                    const pending = pendingRestore;
                    setPendingRestore(null);
                    if (!pending || !onCommand) {
                      return;
                    }
                    void onCommand({
                      method: "checkpoint_restore",
                      thread_id: pending.threadId,
                      target_turn_id: pending.targetTurnId,
                      restore_mode: pending.mode,
                      checkpoint_id: pending.checkpointId,
                      confirm_skipped_files: true,
                    });
                  }}
                >
                  Confirm restore
                </Button>
              </div>
            </div>
          </Dialog>
        </div>
      </div>
    </FilePreviewProvider>
  );
}
