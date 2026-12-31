import type {
  AgentTeamWorkerDecision,
  AgentTeamWorkerEvent,
  AgentTeamWorkerHotSnapshot,
  AgentTeamWorkerReplyDecisionParams,
  AgentTeamWorkerSummary,
  AgentTeamWorkerTurn,
  Approval,
  ApprovalOutcome,
  ToolCallProgress,
  TurnItem,
  TurnStatus,
  TurnUsage,
} from "@braid/protocol-ts";
import { ArrowLeft, ArrowUp, ChevronRight, Square } from "lucide-react";
import { useEffect, useMemo, useRef, useState } from "react";
import { AgentLogo } from "@/components/agentic/agent-logo";
import { ApprovalCard } from "@/components/agentic/approval-card";
import { ChangedFilesSummaryCard } from "@/components/agentic/changed-files-summary";
import {
  FilePreviewProvider,
  type WorkspaceFileFetcher,
} from "@/components/agentic/file-preview";
import {
  formatMessageTime,
  MessageBubble,
} from "@/components/agentic/message-bubble";
import type { OpenFileHandler } from "@/components/agentic/open-file";
import { StatusIcon } from "@/components/agentic/status-icon";
import { ThoughtRow } from "@/components/agentic/thought-row";
import {
  attributeFileDiffs,
  type FileDiffEntry,
  toolFileChangeEntry,
} from "@/components/agentic/tool-diff";
import { WorkLog } from "@/components/agentic/work-log";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { describeError, failureOf } from "@/lib/errors";
import { type Translate, useT } from "@/lib/i18n";
import { cn } from "@/lib/utils";
import {
  agentWorkerActive,
  agentWorkerStatusMeta,
  agentWorkerTerminal,
  agentWorkerTitle,
  agentWorkerVerdictTone,
  finiteCost,
  formatCompactTokens,
  formatUsd,
  shortWorkerModel,
  usageTokens,
  workerAtHandle,
  workerDurationLabel,
  workerTotalUsage,
  workerWaitingDecision,
  workerWorktreeMergeLabel,
} from "./AgentTeamWorkerRow";
import { TimelineScrollButtons } from "./TimelineScrollButtons";
import { useApprovalResponder } from "./use-approval-responder";
import { WorkerVerificationGate } from "./WorkerVerificationGate";

export type AgentTeamWorkerPanelProps = {
  threadId: string;
  workerId: string;
  worker?: AgentTeamWorkerSummary;
  /** Structured turns from the store, ordered by ordinal. */
  turns?: AgentTeamWorkerTurn[];
  /** Live merged hot snapshot of the streaming turn, when any. */
  hot?: AgentTeamWorkerHotSnapshot | null;
  approvals?: readonly Approval[];
  embedded?: boolean;
  onClose?: () => void;
  onCommand: (command: Record<string, unknown>) => unknown;
  /** Reads the structured turns and live snapshot of this worker. */
  onLoadTurns?: (threadId: string, workerId: string) => Promise<unknown>;
  /** Progress, decision and leader-reply events of this worker. */
  events?: readonly AgentTeamWorkerEvent[];
  /** Escalation decisions of this worker. */
  decisions?: readonly AgentTeamWorkerDecision[];
  /** Reads this worker's progress and decision events. */
  onLoadEvents?: (threadId: string, workerId: string) => Promise<unknown>;
  /** Answers this worker's pending escalation decision and resumes it. */
  onReplyDecision?: (
    params: AgentTeamWorkerReplyDecisionParams,
  ) => Promise<unknown> | unknown;
  /** Opens this worker's isolated worktree diff tab. */
  onOpenWorkerDiff?: (
    threadId: string,
    workerId: string,
    title?: string,
  ) => void;
  /** Reads spilled tool output blobs. */
  getBlob?: (sha256: string) => Promise<Blob>;
  /** Reads one file of the workspace for inline previews. */
  workspaceFileFetcher?: WorkspaceFileFetcher;
  /** Parent checkout root used to relativize workspace paths. */
  workspaceRoot?: string | null;
  onOpenFile?: OpenFileHandler;
  onOpenDiff?: (path?: string | null) => void;
  onOpenToolCall?: (tool: ToolCallProgress, title?: string) => void;
  onOpenBlob?: (sha256: string, title: string) => void;
};

type WorkerTurnView = {
  turnId: string;
  ordinal: number;
  status: TurnStatus;
  userText: string;
  userTimestamp: number | null;
  items: TurnItem[];
  tools: ToolCallProgress[];
  reasoningText: string;
  assistantText: string;
  usage: TurnUsage | null;
  firstTokenAt: number | null;
  startedAt: number | null;
  finishedAt: number | null;
  streaming: boolean;
  errorMessage: string | null;
};

function workerEventKindLabel(kind: AgentTeamWorkerEvent["kind"]): string {
  switch (kind) {
    case "progress":
      return "Progress";
    case "decision_requested":
      return "Decision requested";
    case "decision_answered":
      return "Decision answered";
    case "leader_reply":
      return "Leader reply";
    default:
      return "Event";
  }
}

function workerDecisionStatusLabel(
  status: AgentTeamWorkerDecision["status"],
  t: Translate,
): string {
  switch (status) {
    case "pending":
      return t("Pending");
    case "answered_by_leader":
      return t("Answered by Leader");
    case "answered_by_user":
      return t("Answered by user");
    case "cancelled":
      return t("Cancelled");
    default:
      return t("Unknown");
  }
}

function mergeTools(
  persisted: readonly ToolCallProgress[],
  live: readonly ToolCallProgress[],
): ToolCallProgress[] {
  const byId = new Map<string, ToolCallProgress>();
  for (const tool of persisted) {
    byId.set(tool.tool_call_id, tool);
  }
  for (const tool of live) {
    byId.set(tool.tool_call_id, tool);
  }
  return Array.from(byId.values());
}

function buildWorkerTurnViews(
  turns: readonly AgentTeamWorkerTurn[],
  hot: AgentTeamWorkerHotSnapshot | null | undefined,
): WorkerTurnView[] {
  const ordered = [...turns].sort(
    (left, right) =>
      left.ordinal - right.ordinal || left.created_at - right.created_at,
  );
  const views: WorkerTurnView[] = ordered.map((turn) => {
    const live = hot?.turn_id === turn.turn_id ? hot : null;
    const items =
      live?.items && live.items.length > 0 ? live.items : (turn.items ?? []);
    const reasoningText =
      (live?.reasoning?.trim() ? live.reasoning : null) ??
      turn.reasoning_summary?.trim() ??
      "";
    const assistantText =
      (live?.text?.trim() ? live.text : null) ??
      turn.assistant_message?.trim() ??
      "";
    return {
      turnId: turn.turn_id,
      ordinal: turn.ordinal,
      status: live ? "running" : turn.status,
      userText: turn.user_message.text,
      userTimestamp: turn.created_at,
      items,
      tools: mergeTools(turn.tool_calls ?? [], live?.active_tools ?? []),
      reasoningText,
      assistantText,
      usage: turn.usage ?? null,
      firstTokenAt: live?.first_token_at ?? turn.first_token_at ?? null,
      startedAt: turn.started_at ?? null,
      finishedAt: live ? null : (turn.finished_at ?? null),
      streaming: live !== null,
      errorMessage:
        turn.error_message?.trim() ||
        (turn.error_code ? turn.error_code : null),
    };
  });
  if (hot && !views.some((view) => view.turnId === hot.turn_id)) {
    views.push({
      turnId: hot.turn_id,
      ordinal: views.length + 1,
      status: "running",
      userText: "",
      userTimestamp: null,
      items: hot.items ?? [],
      tools: hot.active_tools,
      reasoningText: hot.reasoning,
      assistantText: hot.text,
      usage: null,
      firstTokenAt: hot.first_token_at ?? null,
      startedAt: null,
      finishedAt: null,
      streaming: true,
      errorMessage: null,
    });
  }
  return views;
}

function fallbackToolForItem(item: TurnItem): ToolCallProgress {
  return {
    tool_call_id: item.tool_call_id ?? item.item_id,
    name: item.text?.trim() || "tool",
    status: "unknown",
    output_preview: null,
    blob_sha256: null,
  };
}

function WorkerTurnBlock({
  view,
  getBlob,
  onOpenFile,
  onOpenDiff,
  onOpenToolCall,
  onOpenBlob,
  onLoadBlobText,
  streamingHot,
}: {
  view: WorkerTurnView;
  getBlob?: (sha256: string) => Promise<Blob>;
  onOpenFile?: OpenFileHandler;
  onOpenDiff?: (path?: string | null) => void;
  onOpenToolCall?: (tool: ToolCallProgress, title?: string) => void;
  onOpenBlob?: (sha256: string, title: string) => void;
  onLoadBlobText: (sha256: string) => void;
  streamingHot?: AgentTeamWorkerHotSnapshot | null;
}) {
  const t = useT();
  const toolsById = new Map(
    view.tools.map((tool) => [tool.tool_call_id, tool] as const),
  );
  const segments: Array<
    | {
        kind: "reasoning";
        id: string;
        text: string;
        timestamp: number | null;
        live: boolean;
      }
    | {
        kind: "assistant";
        id: string;
        text: string;
        timestamp: number | null;
        live: boolean;
      }
    | { kind: "tools"; id: string; tools: ToolCallProgress[]; live: boolean }
  > = [];
  let pendingTools: ToolCallProgress[] = [];
  let lastLiveKind: "reasoning" | "assistant" | null = null;
  const flushTools = () => {
    if (pendingTools.length === 0) {
      return;
    }
    segments.push({
      kind: "tools",
      id: `${view.turnId}:tools:${segments.length}`,
      tools: pendingTools,
      live:
        view.streaming &&
        pendingTools.some((tool) => tool.status === "running"),
    });
    pendingTools = [];
  };
  if (view.items.length > 0) {
    for (const item of view.items) {
      if (item.kind === "tool_call") {
        const tool = toolsById.get(item.tool_call_id ?? item.item_id);
        if (tool) {
          pendingTools.push(tool);
        } else {
          pendingTools.push(fallbackToolForItem(item));
        }
        continue;
      }
      flushTools();
      if (item.kind === "reasoning") {
        segments.push({
          kind: "reasoning",
          id: item.item_id,
          text: item.text ?? "",
          timestamp: item.created_at,
          live: view.streaming && item === view.items[view.items.length - 1],
        });
        lastLiveKind = "reasoning";
      } else if (item.kind === "assistant_text") {
        segments.push({
          kind: "assistant",
          id: item.item_id,
          text: item.text ?? "",
          timestamp: item.created_at,
          live: view.streaming && item === view.items[view.items.length - 1],
        });
        lastLiveKind = "assistant";
      }
    }
    flushTools();
  } else {
    if (view.reasoningText) {
      segments.push({
        kind: "reasoning",
        id: `${view.turnId}:reasoning`,
        text: view.reasoningText,
        timestamp: view.startedAt,
        live: view.streaming,
      });
      lastLiveKind = "reasoning";
    }
    if (view.tools.length > 0) {
      segments.push({
        kind: "tools",
        id: `${view.turnId}:tools`,
        tools: view.tools,
        live:
          view.streaming &&
          view.tools.some((tool) => tool.status === "running"),
      });
    }
    if (view.assistantText) {
      segments.push({
        kind: "assistant",
        id: `${view.turnId}:assistant`,
        text: view.assistantText,
        timestamp: view.finishedAt ?? view.startedAt,
        live: view.streaming,
      });
      lastLiveKind = "assistant";
    }
  }
  const lastSegment = segments[segments.length - 1];
  const showStreamingTools =
    view.streaming &&
    lastSegment &&
    lastSegment.kind !== "tools" &&
    view.tools.length > 0 &&
    !view.items.some((item) => item.kind === "tool_call");
  if (showStreamingTools) {
    segments.push({
      kind: "tools",
      id: `${view.turnId}:live-tools`,
      tools: view.tools,
      live: true,
    });
  }
  const hasAnyContent =
    segments.length > 0 || view.userText || view.errorMessage;
  if (!hasAnyContent) {
    return null;
  }
  const tokenSpeed = {
    firstTokenAt: streamingHot?.first_token_at ?? view.firstTokenAt,
    outputTokens: view.usage?.output_tokens ?? null,
    generationMs: view.usage?.generation_ms ?? null,
    items: streamingHot?.items ?? view.items,
  };
  const promptText = view.userText.trim() || null;
  return (
    <section
      data-agent-worker-turn={view.turnId}
      data-agent-worker-turn-ordinal={view.ordinal}
      data-agent-worker-turn-status={view.status}
      className="flex min-w-0 flex-col gap-2.5"
    >
      <div className="flex items-center gap-2 text-[10.5px] text-muted-foreground">
        <span className="h-px flex-1 bg-border/75" />
        <span className="shrink-0 font-medium">
          {view.ordinal <= 1
            ? t("Turn #{ordinal} · Initial dispatch", {
                ordinal: view.ordinal,
              })
            : t("Turn #{ordinal} · Follow-up", { ordinal: view.ordinal })}
        </span>
        {view.usage ? (
          <span data-agent-worker-turn-usage className="shrink-0 tabular-nums">
            {`${formatCompactTokens(usageTokens(view.usage))} tok`}
            {finiteCost(view.usage) === null
              ? ` · ${t("Partial cost")}`
              : ` · ${formatUsd(finiteCost(view.usage) ?? 0)}`}
          </span>
        ) : null}
        <span className="h-px flex-1 bg-border/75" />
      </div>
      {view.userText ? (
        <div data-agent-worker-turn-prompt className="flex flex-col">
          <MessageBubble
            author="user"
            text={view.userText}
            timestamp={view.userTimestamp}
          />
        </div>
      ) : null}
      {segments.map((segment) => {
        if (segment.kind === "reasoning") {
          return (
            <ThoughtRow
              key={segment.id}
              reasoning={segment.text}
              live={segment.live}
              timestamp={segment.timestamp}
              variant="timeline"
            />
          );
        }
        if (segment.kind === "tools") {
          const hasLive =
            segment.live &&
            segment.tools.some((tool) => tool.status === "running");
          return (
            <div key={segment.id} className="min-w-0">
              <WorkLog
                tools={segment.tools}
                getBlob={getBlob}
                onOpenDiff={onOpenDiff}
                onOpenFile={onOpenFile}
                onOpenToolCall={onOpenToolCall}
                onOpenBlob={onOpenBlob}
                startedAt={view.startedAt}
                finishedAt={view.finishedAt}
                status={view.status}
                defaultExpanded={false}
                live={segment.live && hasLive}
              />
            </div>
          );
        }
        const showSpeed =
          lastLiveKind === "assistant" ||
          segment.live ||
          tokenSpeed.outputTokens !== null ||
          tokenSpeed.firstTokenAt !== null;
        return (
          <MessageBubble
            key={segment.id}
            author="assistant"
            text={segment.text}
            timestamp={segment.timestamp}
            startedAt={view.startedAt}
            finishedAt={view.finishedAt}
            status={view.status}
            streaming={segment.live}
            promptText={promptText}
            firstTokenAt={tokenSpeed.firstTokenAt}
            outputTokens={tokenSpeed.outputTokens}
            generationMs={tokenSpeed.generationMs}
            items={tokenSpeed.items}
            showTokenSpeed={showSpeed}
            getBlob={getBlob}
            onOpenFile={onOpenFile}
            onOpenDiff={onOpenDiff ?? undefined}
            onOpenToolCall={onOpenToolCall}
            onOpenBlob={onOpenBlob}
          />
        );
      })}
      {segments.length === 0 && view.assistantText ? (
        <MessageBubble
          author="assistant"
          text={view.assistantText}
          timestamp={view.finishedAt ?? view.startedAt}
          startedAt={view.startedAt}
          finishedAt={view.finishedAt}
          status={view.status}
          streaming={view.streaming}
          promptText={promptText}
          firstTokenAt={tokenSpeed.firstTokenAt}
          outputTokens={tokenSpeed.outputTokens}
          generationMs={tokenSpeed.generationMs}
          items={tokenSpeed.items}
          showTokenSpeed
          getBlob={getBlob}
          onOpenFile={onOpenFile}
          onOpenDiff={onOpenDiff ?? undefined}
          onOpenToolCall={onOpenToolCall}
          onOpenBlob={onOpenBlob}
        />
      ) : null}
      {streamingHot?.overflow_blob_sha256 ? (
        <div className="text-[11px] text-warning">
          <span>{t("Streaming output was truncated.")}</span>
          <Button
            size="sm"
            variant="ghost"
            className="h-5 px-1 text-[11px]"
            onClick={() => {
              const sha = streamingHot.overflow_blob_sha256;
              if (sha) {
                onLoadBlobText(sha);
              }
            }}
          >
            {t("Show overflow output")}
          </Button>
        </div>
      ) : null}
      {view.errorMessage ? (
        <p role="alert" className="text-xs text-danger">
          {view.errorMessage}
        </p>
      ) : null}
      <span className="sr-only">{lastLiveKind ?? ""}</span>
    </section>
  );
}

/**
 * Route-B Agent Worker conversation panel: a compact metadata header with
 * cumulative usage, verdict, collapsible Task Packet and routing note, followed
 * by structured multi-turn conversation rendered with the Main Session atomic
 * components and a bottom Steer/Follow-up input.
 */
export function AgentTeamWorkerPanel({
  threadId,
  workerId,
  worker,
  turns = [],
  hot = null,
  approvals = [],
  embedded = true,
  onClose,
  onCommand,
  onLoadTurns,
  events,
  decisions,
  onLoadEvents,
  onReplyDecision,
  onOpenWorkerDiff,
  getBlob,
  workspaceFileFetcher,
  workspaceRoot = null,
  onOpenFile,
  onOpenDiff,
  onOpenToolCall,
  onOpenBlob,
}: AgentTeamWorkerPanelProps) {
  "use no memo";
  const t = useT();
  const scrollRef = useRef<HTMLDivElement | null>(null);
  const [packetOpen, setPacketOpen] = useState(false);
  const [loadedWorker, setLoadedWorker] = useState<string | null>(null);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [draft, setDraft] = useState("");
  const [busy, setBusy] = useState(false);
  const [actionError, setActionError] = useState<string | null>(null);
  const [blobText, setBlobText] = useState<Record<string, string>>({});
  const loadedEventsRef = useRef<string | null>(null);
  const [localEvents, setLocalEvents] = useState<AgentTeamWorkerEvent[]>([]);
  const [localDecisions, setLocalDecisions] = useState<
    AgentTeamWorkerDecision[]
  >([]);
  const [decisionSent, setDecisionSent] = useState(false);
  const textareaRef = useRef<HTMLTextAreaElement | null>(null);
  const decisionSignature = `${worker?.status ?? ""}|${worker?.pending_decision?.decision_id ?? ""}`;
  const eventsRefreshKey = `${workerId}|${decisionSignature}|${worker?.progress_updated_at ?? ""}`;

  useEffect(() => {
    setPacketOpen(false);
    setDraft("");
    setActionError(null);
    setLoadError(null);
    setLoadedWorker(null);
    loadedEventsRef.current = null;
    setLocalEvents([]);
    setLocalDecisions([]);
    setDecisionSent(false);
  }, [workerId]);

  useEffect(() => {
    // A new waiting_decision cycle or status change re-enables the reply box.
    setDecisionSent(false);
  }, [decisionSignature]);

  useEffect(() => {
    if (loadedWorker === workerId || !onLoadTurns) {
      return;
    }
    let active = true;
    setLoadedWorker(workerId);
    void onLoadTurns(threadId, workerId).catch((cause: unknown) => {
      if (active) {
        setLoadError(
          describeError(cause, t("The worker conversation could not be read.")),
        );
      }
    });
    return () => {
      active = false;
    };
  }, [loadedWorker, onLoadTurns, t, threadId, workerId]);

  useEffect(() => {
    if (loadedEventsRef.current === eventsRefreshKey || !onLoadEvents) {
      return;
    }
    loadedEventsRef.current = eventsRefreshKey;
    let active = true;
    void onLoadEvents(threadId, workerId)
      .then((result) => {
        if (!active || !result || typeof result !== "object") {
          return;
        }
        const record = result as {
          events?: unknown;
          decisions?: unknown;
        };
        if (Array.isArray(record.events)) {
          setLocalEvents(record.events as AgentTeamWorkerEvent[]);
        }
        if (Array.isArray(record.decisions)) {
          setLocalDecisions(record.decisions as AgentTeamWorkerDecision[]);
        }
      })
      .catch(() => {
        // Events stay optional; the panel falls back to turns without them.
      });
    return () => {
      active = false;
    };
  }, [eventsRefreshKey, onLoadEvents, threadId, workerId]);

  const views = useMemo(() => buildWorkerTurnViews(turns, hot), [turns, hot]);
  const status = worker ? agentWorkerStatusMeta(worker.status) : null;
  const active = worker ? agentWorkerActive(worker) : false;
  const terminal = worker ? agentWorkerTerminal(worker) : false;
  const waitingDecision = worker ? workerWaitingDecision(worker) : false;
  const usage = worker ? workerTotalUsage(worker) : null;
  const title = worker ? agentWorkerTitle(worker) : workerId;
  const handle = worker ? workerAtHandle(worker) : workerId;
  const pendingDecision = worker?.pending_decision ?? null;
  const displayEvents = events && events.length > 0 ? events : localEvents;
  const displayDecisions =
    decisions && decisions.length > 0 ? decisions : localDecisions;
  const modelLabel = worker
    ? [shortWorkerModel(worker.model), worker.reasoning_effort?.trim()]
        .filter(Boolean)
        .join(" · ")
    : "";
  const packet = worker?.task_packet;
  const hasPacketDetails = Boolean(
    packet &&
      (packet.goal ||
        packet.read_scope.length > 0 ||
        packet.write_scope.length > 0 ||
        packet.anchor_refs.length > 0 ||
        packet.verify_commands.length > 0 ||
        packet.upstream_worker_ids.length > 0 ||
        packet.artifact_refs.length > 0 ||
        packet.parent_context_mode !== "none" ||
        packet.workspace_from_worker_id ||
        worker?.routing_note?.trim()),
  );
  const workerApprovals = approvals.filter(
    (approval) => approval.agent_team_worker_id === workerId,
  );
  const { errors: approvalErrors, respond: respondToApproval } =
    useApprovalResponder(onCommand, {
      canRespond: true,
      fallback: "The decision could not be sent.",
      includePayload: true,
      resetKey: workerId,
    });
  const changedFiles = useMemo(() => {
    if (!worker || (worker.changed_files?.length ?? 0) === 0) {
      return [];
    }
    const entries = worker.changed_files
      .map((change) =>
        toolFileChangeEntry(
          change,
          workspaceRoot ? [workspaceRoot] : undefined,
        ),
      )
      .filter((entry): entry is FileDiffEntry => entry !== null);
    if (entries.length === 0) {
      return [];
    }
    return attributeFileDiffs(entries, {
      kind: "subagent",
      subagentId: worker.worker_id,
      label: title,
    });
  }, [title, worker, workspaceRoot]);

  const sendCommand = async (
    command: Record<string, unknown>,
    fallback: string,
  ): Promise<boolean> => {
    if (busy) {
      return false;
    }
    setBusy(true);
    setActionError(null);
    try {
      const result = await onCommand(command);
      const failure = failureOf(result, t);
      if (failure) {
        setActionError(failure);
        return false;
      }
      return true;
    } catch (cause) {
      setActionError(describeError(cause, fallback));
      return false;
    } finally {
      setBusy(false);
    }
  };

  const sendSteer = async () => {
    const text = draft.trim();
    if (!active || !text) {
      return;
    }
    const ok = await sendCommand(
      {
        method: "agent_team_worker_steer",
        thread_id: threadId,
        worker_id: workerId,
        text,
      },
      t("The steer could not be sent."),
    );
    if (ok) {
      setDraft("");
      if (textareaRef.current) {
        textareaRef.current.style.height = "auto";
      }
    }
  };

  const sendFollowup = async () => {
    const text = draft.trim();
    if (!terminal || !text) {
      return;
    }
    const ok = await sendCommand(
      {
        method: "agent_team_worker_followup",
        thread_id: threadId,
        worker_id: workerId,
        text,
      },
      t("The follow-up could not be sent."),
    );
    if (ok) {
      setDraft("");
      if (textareaRef.current) {
        textareaRef.current.style.height = "auto";
      }
    }
  };

  const sendDecisionReply = async () => {
    const text = draft.trim();
    if (!waitingDecision || !text) {
      return;
    }
    const params: AgentTeamWorkerReplyDecisionParams = {
      thread_id: threadId,
      worker_id: workerId,
      decision_id: pendingDecision?.decision_id ?? null,
      text,
    };
    if (busy) {
      return;
    }
    setBusy(true);
    setActionError(null);
    try {
      const result = onReplyDecision
        ? await onReplyDecision(params)
        : await onCommand({
            method: "agent_team_worker_reply_decision",
            ...params,
          });
      const failure = failureOf(result, t);
      if (failure) {
        setActionError(failure);
        return;
      }
      setDraft("");
      setDecisionSent(true);
      if (textareaRef.current) {
        textareaRef.current.style.height = "auto";
      }
    } catch (cause) {
      setActionError(
        describeError(cause, t("The decision reply could not be sent.")),
      );
    } finally {
      setBusy(false);
    }
  };

  const loadBlobText = (sha256: string) => {
    if (!getBlob || blobText[sha256]) {
      return;
    }
    void getBlob(sha256)
      .then((blob) => blob.text())
      .then((text) => {
        setBlobText((current) => ({ ...current, [sha256]: text }));
      })
      .catch(() => {
        // Keep the existing preview when the blob read fails.
      });
  };

  return (
    <FilePreviewProvider
      fetcher={workspaceFileFetcher}
      workspaceRoot={workspaceRoot}
      onOpenFile={onOpenFile}
    >
      <div
        data-agent-team-view={workerId}
        data-testid="agent-team-worker-panel"
        className="flex min-h-0 min-w-0 flex-1 flex-col"
      >
        <div className="flex shrink-0 flex-col gap-1.5 border-b border-border bg-surface/75 px-3 py-2">
          <div className="flex min-w-0 flex-wrap items-center gap-1.5">
            {!embedded && onClose ? (
              <Button
                size="sm"
                variant="ghost"
                aria-label={t("Back to thread")}
                onClick={onClose}
              >
                <ArrowLeft aria-hidden="true" className="size-3.5" />
                {t("Back")}
              </Button>
            ) : null}
            {worker ? (
              <AgentLogo
                providerId={worker.provider}
                className="size-4 shrink-0 text-foreground/80"
              />
            ) : null}
            <strong
              data-agent-worker-panel-agent
              className="min-w-0 shrink truncate font-mono text-xs font-semibold text-foreground"
            >
              {handle}
            </strong>
            {status ? (
              <>
                <StatusIcon
                  kind={status.kind}
                  size="sm"
                  label={t(status.label)}
                  data-running-marker={active ? "" : undefined}
                />
                <Badge tone={status.tone} className="px-1.5 py-0 text-[10px]">
                  {t(status.label)}
                </Badge>
              </>
            ) : null}
            {worker?.verdict ? (
              <Badge
                tone={agentWorkerVerdictTone(worker.verdict)}
                data-testid="agent-worker-panel-verdict"
                data-agent-worker-panel-verdict={worker.verdict}
                className="px-1.5 py-0 text-[10px]"
              >
                {worker.verdict}
              </Badge>
            ) : null}
            {modelLabel ? (
              <span
                title={worker?.model}
                className="min-w-0 shrink font-mono text-[10px] break-all text-muted-foreground"
              >
                {`${worker?.provider ?? ""}${modelLabel ? ` / ${modelLabel}` : ""}`}
              </span>
            ) : null}
            <Badge
              tone="neutral"
              data-testid="agent-worker-panel-usage"
              className="ml-auto shrink-0 px-1.5 py-0 text-[10px] tabular-nums"
            >
              {`${worker ? workerDurationLabel(worker, t) : "0s"} · ${formatCompactTokens(
                usageTokens(usage),
              )} tok · ${
                finiteCost(usage) === null
                  ? t("Partial cost")
                  : formatUsd(finiteCost(usage) ?? 0)
              }`}
            </Badge>
          </div>
          <div className="flex flex-wrap items-center justify-between gap-1.5">
            <button
              type="button"
              aria-expanded={packetOpen}
              data-testid="agent-worker-packet-toggle"
              disabled={!hasPacketDetails}
              onClick={() => setPacketOpen((open) => !open)}
              className="inline-flex cursor-pointer items-center gap-1 rounded-sm py-0.5 text-[11px] font-medium text-accent transition-colors hover:bg-surface-muted focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus disabled:cursor-default disabled:text-muted-foreground"
            >
              <ChevronRight
                aria-hidden="true"
                className={cn(
                  "size-3 shrink-0 transition-transform",
                  packetOpen && "rotate-90",
                )}
              />
              {t("Task Packet & routing")}
            </button>
            <div className="flex flex-wrap items-center gap-1">
              {worker && onOpenWorkerDiff ? (
                <Button
                  size="sm"
                  variant="ghost"
                  className="h-6 px-1.5 text-[11px]"
                  onClick={() => onOpenWorkerDiff(threadId, workerId, title)}
                >
                  {t("View diff")}
                </Button>
              ) : null}
              {worker?.status === "failed" ? (
                <Button
                  size="sm"
                  variant="outline"
                  className="h-6 px-1.5 text-[11px]"
                  disabled={busy}
                  onClick={() =>
                    void sendCommand(
                      {
                        method: "agent_team_worker_retry",
                        thread_id: threadId,
                        worker_id: workerId,
                      },
                      t("The retry could not be sent."),
                    )
                  }
                >
                  {t("Retry")}
                </Button>
              ) : null}
              {worker && terminal && !worker.summarized_to_lead ? (
                <Button
                  size="sm"
                  variant="ghost"
                  className="h-6 px-1.5 text-[11px]"
                  disabled={busy}
                  onClick={() =>
                    void sendCommand(
                      {
                        method: "agent_team_worker_handoff",
                        thread_id: threadId,
                        worker_id: workerId,
                        note: null,
                      },
                      t("The handoff could not be sent."),
                    )
                  }
                >
                  {t("Send summary to lead")}
                </Button>
              ) : null}
            </div>
          </div>
          {packetOpen && packet ? (
            <div
              data-testid="agent-worker-task-packet"
              className="flex flex-col gap-1 rounded-md border border-border bg-surface-muted px-2.5 py-1.5 text-[11px] leading-relaxed"
            >
              <p className="whitespace-pre-wrap text-foreground/90">
                {packet.goal || t("No task goal was recorded.")}
              </p>
              <dl className="flex flex-col gap-0.5 text-muted-foreground">
                {packet.read_scope.length > 0 ? (
                  <div>
                    <dt className="inline font-medium">{t("Read scope")}: </dt>
                    <dd className="inline">{packet.read_scope.join(", ")}</dd>
                  </div>
                ) : null}
                {packet.write_scope.length > 0 ? (
                  <div data-agent-worker-write-scope>
                    <dt className="inline font-medium">{t("Write scope")}: </dt>
                    <dd className="inline">{packet.write_scope.join(", ")}</dd>
                  </div>
                ) : null}
                {packet.anchor_refs.length > 0 ? (
                  <div>
                    <dt className="inline font-medium">{t("Anchors")}: </dt>
                    <dd className="inline">{packet.anchor_refs.join(", ")}</dd>
                  </div>
                ) : null}
                {packet.verify_commands.length > 0 ? (
                  <div>
                    <dt className="inline font-medium">{t("Verify")}: </dt>
                    <dd className="inline font-mono">
                      {packet.verify_commands.join(" · ")}
                    </dd>
                  </div>
                ) : null}
                {packet.upstream_worker_ids.length > 0 ? (
                  <div>
                    <dt className="inline font-medium">
                      {t("Upstream workers")}:{" "}
                    </dt>
                    <dd className="inline font-mono">
                      {packet.upstream_worker_ids.join(", ")}
                    </dd>
                  </div>
                ) : null}
                {packet.workspace_from_worker_id ? (
                  <div>
                    <dt className="inline font-medium">
                      {t("Mounts worker")}:{" "}
                    </dt>
                    <dd className="inline font-mono">
                      {packet.workspace_from_worker_id}
                    </dd>
                  </div>
                ) : null}
                {packet.artifact_refs.length > 0 ? (
                  <div>
                    <dt className="inline font-medium">
                      {t("Pinned artifacts")}:{" "}
                    </dt>
                    <dd className="inline font-mono">
                      {packet.artifact_refs.join(", ")}
                    </dd>
                  </div>
                ) : null}
                {packet.parent_context_mode !== "none" ? (
                  <div>
                    <dt className="inline font-medium">
                      {t("Parent context")}:{" "}
                    </dt>
                    <dd className="inline">{packet.parent_context_mode}</dd>
                  </div>
                ) : null}
              </dl>
              {worker?.routing_note?.trim() ? (
                <div
                  data-testid="agent-worker-panel-routing-note"
                  className="rounded border border-border bg-surface px-2 py-1 text-[11px]"
                >
                  <span className="font-semibold text-accent">
                    {t("Cross-harness heterogeneous routing")}:{" "}
                  </span>
                  <span className="text-muted-foreground">
                    {worker.routing_note.trim()}
                  </span>
                </div>
              ) : null}
            </div>
          ) : null}
          {worker ? (
            <div className="flex flex-wrap items-center gap-1.5 text-[10px] text-muted-foreground">
              <Badge tone="info" className="px-1.5 py-0 text-[10px]">
                {t(
                  worker.isolation_mode === "isolated_worktree"
                    ? "Isolated worktree"
                    : worker.isolation_mode === "shared_write"
                      ? "Shared write"
                      : "Shared read",
                )}
              </Badge>
              {worker.worktree_branch ? (
                <span className="font-mono">{worker.worktree_branch}</span>
              ) : null}
              {worker.worktree_merge_state !== "none" ? (
                <span>
                  {t(workerWorktreeMergeLabel(worker.worktree_merge_state))}
                </span>
              ) : null}
              {worker.parent_worker_id ? (
                <span className="font-mono">
                  {t("Parent worker: {id}", { id: worker.parent_worker_id })}
                </span>
              ) : null}
            </div>
          ) : null}
        </div>

        {loadError ? (
          <p role="alert" className="mx-3 mt-2 text-xs text-danger">
            {loadError}
          </p>
        ) : null}

        <div className="relative flex min-h-0 flex-1">
          <TimelineScrollButtons
            scrollRef={scrollRef}
            onScrollToTop={() => scrollRef.current?.scrollTo({ top: 0 })}
            onScrollToBottom={() =>
              scrollRef.current?.scrollTo({
                top: scrollRef.current.scrollHeight,
              })
            }
          />
          <div
            ref={scrollRef}
            data-testid={
              embedded ? "agent-team-worker-tab-scroll" : "worker-panel-scroll"
            }
            className="min-h-0 flex-1 overflow-y-auto overscroll-y-none px-3 py-3 sm:px-4"
          >
            <div className="mx-auto flex w-full max-w-3xl flex-col gap-4">
              {displayEvents.length > 0 || displayDecisions.length > 0 ? (
                <section
                  data-testid="agent-worker-progress-log"
                  className="flex flex-col gap-1 rounded-card border border-border bg-surface px-3 py-2"
                >
                  <div className="flex items-center justify-between text-[11px] font-medium text-muted-foreground">
                    <span>{t("Progress & decisions")}</span>
                    <span className="tabular-nums">
                      {displayEvents.length + displayDecisions.length}
                    </span>
                  </div>
                  {displayEvents.length > 0 ? (
                    <ul
                      aria-label={t("Worker events")}
                      className="flex flex-col gap-1"
                    >
                      {[...displayEvents]
                        .sort(
                          (left, right) =>
                            left.created_at - right.created_at ||
                            left.event_id.localeCompare(right.event_id),
                        )
                        .map((event) => (
                          <li
                            key={event.event_id}
                            data-agent-worker-event={event.kind}
                            className="flex min-w-0 items-center gap-2 text-[11px]"
                          >
                            <span className="shrink-0 text-muted-foreground">
                              {t(workerEventKindLabel(event.kind))}
                            </span>
                            <span
                              title={event.summary}
                              className="min-w-0 flex-1 truncate text-foreground/90"
                            >
                              {event.summary}
                            </span>
                            {typeof event.percent === "number" ? (
                              <span className="shrink-0 font-medium text-accent tabular-nums">
                                {`${event.percent}%`}
                              </span>
                            ) : null}
                            <span className="shrink-0 font-mono text-[10.5px] text-muted-foreground tabular-nums">
                              {formatMessageTime(event.created_at)}
                            </span>
                          </li>
                        ))}
                    </ul>
                  ) : null}
                  {displayDecisions.length > 0 ? (
                    <ul
                      aria-label={t("Worker decisions")}
                      className="flex flex-col gap-1"
                    >
                      {displayDecisions.map((decision) => (
                        <li
                          key={decision.decision_id}
                          data-agent-worker-decision={decision.status}
                          className="flex min-w-0 flex-col gap-0.5 text-[11px]"
                        >
                          <div className="flex min-w-0 items-center gap-2">
                            <span className="shrink-0 text-muted-foreground">
                              {t("Decision")}
                            </span>
                            <span
                              title={decision.question}
                              className="min-w-0 flex-1 truncate text-foreground/90"
                            >
                              {decision.question}
                            </span>
                            <span className="shrink-0 text-muted-foreground">
                              {workerDecisionStatusLabel(decision.status, t)}
                            </span>
                          </div>
                          {decision.answer_text?.trim() ? (
                            <div className="truncate text-muted-foreground">
                              {`↳ ${decision.answer_text.trim()}`}
                            </div>
                          ) : null}
                        </li>
                      ))}
                    </ul>
                  ) : null}
                </section>
              ) : null}
              {views.length === 0 ? (
                <div className="flex flex-col gap-2 py-2">
                  {worker?.result_summary?.trim() ? (
                    <div
                      data-testid="agent-worker-panel-result-summary"
                      className="rounded-lg border border-border bg-surface-raised px-3 py-2 text-xs leading-relaxed whitespace-pre-wrap text-foreground/90"
                    >
                      {worker.result_summary.trim()}
                    </div>
                  ) : null}
                  <p className="text-xs text-muted-foreground">
                    {t("No worker conversation yet.")}
                  </p>
                </div>
              ) : (
                views.map((view) => (
                  <WorkerTurnBlock
                    key={view.turnId}
                    view={view}
                    getBlob={getBlob}
                    onOpenFile={onOpenFile}
                    onOpenDiff={onOpenDiff}
                    onOpenToolCall={onOpenToolCall}
                    onOpenBlob={onOpenBlob}
                    onLoadBlobText={loadBlobText}
                    streamingHot={
                      hot && hot.turn_id === view.turnId ? hot : null
                    }
                  />
                ))
              )}
              {Object.entries(blobText).map(([sha256, text]) => (
                <pre
                  key={sha256}
                  data-worker-blob-text={sha256}
                  className="max-h-60 overflow-auto rounded-md border border-border bg-surface px-2 py-1.5 font-mono text-[11px] whitespace-pre-wrap"
                >
                  {text}
                </pre>
              ))}
              {workerApprovals.length > 0 ? (
                <div
                  data-testid="agent-worker-approvals"
                  className="flex flex-col gap-1.5"
                >
                  {workerApprovals.map((approval) =>
                    approval.status === "pending" ? (
                      <ApprovalCard
                        key={approval.approval_id}
                        approval={approval}
                        error={approvalErrors[approval.approval_id] ?? null}
                        onRespond={(outcome: ApprovalOutcome) =>
                          respondToApproval(approval, {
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
              ) : null}
              {changedFiles.length > 0 ? (
                <ChangedFilesSummaryCard
                  files={changedFiles}
                  onOpenFile={onOpenFile}
                  onOpenDiff={onOpenDiff}
                  defaultExpanded={false}
                />
              ) : null}
              {worker ? (
                <WorkerVerificationGate
                  results={worker.verification_results ?? []}
                />
              ) : null}
              {actionError ? (
                <p role="alert" className="text-xs text-danger">
                  {actionError}
                </p>
              ) : null}
            </div>
          </div>
        </div>

        {worker && waitingDecision ? (
          <div className="shrink-0 px-3 pt-2 pb-3 sm:px-4">
            {pendingDecision ? (
              <div
                data-testid="agent-worker-pending-decision"
                className="mx-auto mb-2 flex w-full max-w-3xl flex-col gap-1 rounded-md border border-warning/35 border-l-2 border-l-warning bg-surface px-3 py-2 text-xs"
              >
                <div className="font-medium text-foreground">
                  {pendingDecision.question}
                </div>
                {pendingDecision.options.length > 0 ? (
                  <ul className="flex flex-col gap-0.5 text-[11px] text-muted-foreground">
                    {pendingDecision.options.map((option) => (
                      <li key={option}>
                        {`· ${option}`}
                        {option === pendingDecision.recommended_option?.trim()
                          ? ` · ${t("Recommended")}`
                          : ""}
                      </li>
                    ))}
                  </ul>
                ) : null}
              </div>
            ) : null}
            <form
              data-testid="agent-worker-decision-composer"
              className="mx-auto flex w-full max-w-3xl flex-col rounded-2xl border border-border/80 bg-surface-raised/95 px-3 py-2 shadow-sm focus-within:border-border-strong"
              onSubmit={(event) => {
                event.preventDefault();
                void sendDecisionReply();
              }}
            >
              <textarea
                ref={textareaRef}
                rows={2}
                aria-label={t("Reply to worker decision")}
                placeholder={t("Type a decision reply to resume {handle}…", {
                  handle,
                })}
                value={draft}
                disabled={busy || decisionSent}
                onChange={(event) => {
                  setDraft(event.target.value);
                  event.currentTarget.style.height = "auto";
                  event.currentTarget.style.height = `${Math.min(
                    event.currentTarget.scrollHeight,
                    160,
                  )}px`;
                }}
                onKeyDown={(event) => {
                  if (
                    event.key === "Enter" &&
                    !event.shiftKey &&
                    !event.nativeEvent.isComposing
                  ) {
                    event.preventDefault();
                    void sendDecisionReply();
                  }
                }}
                className="max-h-40 min-h-7 w-full resize-none bg-transparent py-1 text-sm leading-relaxed text-foreground placeholder:text-muted-foreground/75 focus:outline-none disabled:opacity-60"
              />
              <div className="flex items-center justify-between gap-2 pt-1">
                <span className="truncate text-2xs text-muted-foreground/75">
                  {decisionSent
                    ? t("Decision sent · the worker resumes automatically")
                    : t(
                        "Replying reuses the original session and starts the next turn",
                      )}
                </span>
                <button
                  type="submit"
                  aria-label={t("Send decision reply")}
                  title={t("Send decision reply")}
                  disabled={!draft.trim() || busy || decisionSent}
                  className={cn(
                    "inline-flex size-7 shrink-0 items-center justify-center rounded-full transition-colors focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus",
                    draft.trim() && !busy && !decisionSent
                      ? "bg-foreground text-background hover:bg-foreground/90"
                      : "bg-surface-muted text-muted-foreground/60",
                  )}
                >
                  <ArrowUp aria-hidden="true" className="size-3.5" />
                </button>
              </div>
            </form>
          </div>
        ) : worker && active ? (
          <div className="shrink-0 px-3 pt-2 pb-3 sm:px-4">
            <form
              className="mx-auto flex w-full max-w-3xl flex-col rounded-2xl border border-border/80 bg-surface-raised/95 px-3 py-2 shadow-sm focus-within:border-border-strong"
              onSubmit={(event) => {
                event.preventDefault();
                void sendSteer();
              }}
            >
              <textarea
                ref={textareaRef}
                rows={1}
                aria-label={t("Steer Agent Worker")}
                placeholder={t("Send guidance to this running worker…")}
                value={draft}
                disabled={busy}
                onChange={(event) => {
                  setDraft(event.target.value);
                  event.currentTarget.style.height = "auto";
                  event.currentTarget.style.height = `${Math.min(
                    event.currentTarget.scrollHeight,
                    160,
                  )}px`;
                }}
                onKeyDown={(event) => {
                  if (
                    event.key === "Enter" &&
                    !event.shiftKey &&
                    !event.nativeEvent.isComposing
                  ) {
                    event.preventDefault();
                    void sendSteer();
                  }
                }}
                className="max-h-40 min-h-7 w-full resize-none bg-transparent py-1 text-sm leading-relaxed text-foreground placeholder:text-muted-foreground/75 focus:outline-none disabled:opacity-60"
              />
              <div className="flex items-center justify-between gap-2 pt-1">
                <span className="truncate text-2xs text-muted-foreground/75">
                  {t("Steer running worker · Enter to send")}
                </span>
                <div className="flex shrink-0 items-center gap-1.5">
                  <button
                    type="button"
                    aria-label={t("Cancel Agent Worker")}
                    title={t("Cancel worker")}
                    disabled={busy}
                    onClick={() =>
                      void sendCommand(
                        {
                          method: "agent_team_worker_cancel",
                          thread_id: threadId,
                          worker_id: workerId,
                        },
                        t("The cancel request could not be sent."),
                      )
                    }
                    className="inline-flex size-7 items-center justify-center rounded-full bg-danger/90 text-white transition-colors hover:bg-danger focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus disabled:cursor-not-allowed disabled:opacity-50"
                  >
                    <Square
                      aria-hidden="true"
                      className="size-3 fill-current"
                    />
                  </button>
                  <button
                    type="submit"
                    aria-label={t("Send steer")}
                    title={t("Send steer")}
                    disabled={!draft.trim() || busy}
                    className={cn(
                      "inline-flex size-7 items-center justify-center rounded-full transition-colors focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus",
                      draft.trim() && !busy
                        ? "bg-foreground text-background hover:bg-foreground/90"
                        : "bg-surface-muted text-muted-foreground/60",
                    )}
                  >
                    <ArrowUp aria-hidden="true" className="size-3.5" />
                  </button>
                </div>
              </div>
            </form>
          </div>
        ) : worker && terminal ? (
          <div className="shrink-0 px-3 pt-2 pb-3 sm:px-4">
            <form
              className="mx-auto flex w-full max-w-3xl flex-col rounded-2xl border border-border/80 bg-surface-raised/95 px-3 py-2 shadow-sm focus-within:border-border-strong"
              onSubmit={(event) => {
                event.preventDefault();
                void sendFollowup();
              }}
            >
              <textarea
                ref={textareaRef}
                rows={1}
                aria-label={t("Follow up with Agent Worker")}
                placeholder={t("Send a follow-up to this Agent Worker…")}
                value={draft}
                disabled={busy}
                onChange={(event) => {
                  setDraft(event.target.value);
                  event.currentTarget.style.height = "auto";
                  event.currentTarget.style.height = `${Math.min(
                    event.currentTarget.scrollHeight,
                    160,
                  )}px`;
                }}
                onKeyDown={(event) => {
                  if (
                    event.key === "Enter" &&
                    !event.shiftKey &&
                    !event.nativeEvent.isComposing
                  ) {
                    event.preventDefault();
                    void sendFollowup();
                  }
                }}
                className="max-h-40 min-h-7 w-full resize-none bg-transparent py-1 text-sm leading-relaxed text-foreground placeholder:text-muted-foreground/75 focus:outline-none disabled:opacity-60"
              />
              <div className="flex items-center justify-between gap-2 pt-1">
                <span className="truncate text-2xs text-muted-foreground/75">
                  {t("Follow up reuses this worker session and worktree")}
                </span>
                <button
                  type="submit"
                  aria-label={t("Send follow-up")}
                  title={t("Send follow-up")}
                  disabled={!draft.trim() || busy}
                  className={cn(
                    "inline-flex size-7 shrink-0 items-center justify-center rounded-full transition-colors focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus",
                    draft.trim() && !busy
                      ? "bg-foreground text-background hover:bg-foreground/90"
                      : "bg-surface-muted text-muted-foreground/60",
                  )}
                >
                  <ArrowUp aria-hidden="true" className="size-3.5" />
                </button>
              </div>
            </form>
          </div>
        ) : null}
      </div>
    </FilePreviewProvider>
  );
}
