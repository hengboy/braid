import { MAX_SUBAGENT_ITEMS_PER_RUN } from "@braid/client-runtime";
import type {
  Approval,
  ApprovalDecision,
  ApprovalOutcome,
  SubagentItem,
  SubagentSummary,
  Workspace,
} from "@braid/protocol-ts";
import { useVirtualizer } from "@tanstack/react-virtual";
import { ArrowLeft, ArrowUp, ChevronRight, Square } from "lucide-react";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { AgentLogo } from "@/components/agentic/agent-logo";
import { ApprovalCard } from "@/components/agentic/approval-card";
import { ChangedFilesSummaryCard } from "@/components/agentic/changed-files-summary";
import {
  FilePreviewProvider,
  useWorkspaceRoot,
} from "@/components/agentic/file-preview";
import {
  formatMessageTime,
  MessageBubble,
} from "@/components/agentic/message-bubble";
import type { OpenFileHandler } from "@/components/agentic/open-file";
import { PendingQuestionPanel } from "@/components/agentic/pending-question-panel";
import { readQuestionnaire } from "@/components/agentic/questionnaire-card";
import {
  formatElapsed,
  SubagentStatusDot,
  subagentStatusMeta,
} from "@/components/agentic/subagent-row";
import { ThoughtRow } from "@/components/agentic/thought-row";
import { ToolCallInspector } from "@/components/agentic/tool-call-inspector";
import {
  aggregateChangedFiles,
  attributeFileDiffs,
} from "@/components/agentic/tool-diff";
import {
  UserInputAnsweredRow,
  UserInputPendingRow,
} from "@/components/agentic/user-input-row";
import {
  entryDetail,
  entryTitle,
  fileDiffTotals,
  ToolCategoryIcon,
} from "@/components/agentic/work-log";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { describeError, failureOf } from "@/lib/errors";
import { type Translate, useI18n, useT } from "@/lib/i18n";
import { cn } from "@/lib/utils";
import {
  buildSubagentSegments,
  parseSubagentToolItem,
  type SubagentSegment,
} from "./subagent-segments";
import { TimelineScrollButtons } from "./TimelineScrollButtons";
import { useApprovalResponder } from "./use-approval-responder";

export type SubagentPanelProps = {
  threadId: string;
  subagentId: string;
  run?: SubagentSummary;
  items: SubagentItem[];
  approvals: Approval[];
  onClose?: () => void;
  /** When embedded inside a dynamic workbench tab, hides the back button and yields primary scroll. */
  embedded?: boolean;
  onCommand?: (command: Record<string, unknown>) => unknown;
  /** Reads the authoritative item history and applies it to the client store. */
  onLoadHistory?: (threadId: string, subagentId: string) => Promise<unknown>;
  /** Whether an authoritative history read already established completeness. */
  historyComplete?: boolean;
  /** Reads a blob the host spilled a long child item into. */
  onGetBlob?: (sha256: string) => Promise<Blob>;
  /** Optional launch prompt fallback extracted from the parent launcher tool call. */
  promptFallback?: string | null;
  /** Parent thread workspace used for relative paths and file previews. */
  workspace?: Workspace | null;
  /** Project checkout root, the fallback when the worktree path no longer exists. */
  projectRootPath?: string | null;
  /** Reads one file of the workspace for inline tool previews. */
  onGetWorkspaceFile?: (workspaceId: string, path: string) => Promise<Blob>;
  /** Opens a referenced file in a workbench tab. */
  onOpenFile?: OpenFileHandler;
  /** Opens the Review diff tab, optionally focused on one changed path. */
  onOpenDiff?: (path?: string | null) => void;
  /** Opens spilled output in a dedicated blob tab. */
  onOpenBlob?: (sha256: string, title: string) => void;
  /** Focuses the right-side browser tab on one isolated browser session. */
  onOpenBrowserSession?: (sessionId: string) => void;
};

/** Row height used before a child segment reports its measured size. */
const SEGMENT_ESTIMATE = 88;
/** Items painted before the scroll element reports a viewport height. */
const INITIAL_ITEMS = 8;
/** Distance from the newest segment still counted as "the reader is at the bottom". */
const FOLLOW_END_THRESHOLD = 4;

const ACTIVE_STATUSES: ReadonlySet<SubagentSummary["status"]> = new Set([
  "running",
]);
const ENDED_STATUSES: ReadonlySet<SubagentSummary["status"]> = new Set([
  "completed",
  "failed",
  "cancelled",
]);

/**
 * Whether the items already in the store are authoritative for the run. A
 * stream delta can arrive before the pane opens, so a partially applied list
 * still needs the history read unless an authoritative history read marked the
 * run complete. Without that marker, the highest sequence must reach the run's
 * last sequence and the list must reach the expected row count, where expected
 * count is `item_count` bounded by the client's per-run cap so a client-capped
 * list is accepted while a genuinely partial list below either threshold is not.
 */
function isFullyLoaded(
  run: SubagentSummary | undefined,
  items: SubagentItem[],
  historyComplete: boolean,
): boolean {
  if (!run || run.last_sequence <= 0) {
    return false;
  }
  if (historyComplete) {
    return true;
  }
  if (items.length === 0) {
    return false;
  }
  const highest = items.reduce(
    (sequence, item) => Math.max(sequence, item.sequence),
    0,
  );
  const requiredCount = Math.min(run.item_count, MAX_SUBAGENT_ITEMS_PER_RUN);
  return highest >= run.last_sequence && items.length >= requiredCount;
}

function readPromptFromHistoryResult(value: unknown): string | null {
  if (typeof value !== "object" || value === null) {
    return null;
  }
  const record = value as Record<string, unknown>;
  const run =
    typeof record.run === "object" && record.run !== null
      ? (record.run as Record<string, unknown>)
      : null;
  return typeof run?.prompt === "string" && run.prompt.trim()
    ? run.prompt.trim()
    : null;
}

function buildResolvedQuestionPayload(
  approval: Approval,
  t: Translate,
): unknown | null {
  const { fields } = readQuestionnaire(approval, t);
  const decision = approval.decision;
  const answers =
    decision?.answers && decision.answers.length > 0
      ? decision.answers
      : decision?.answer?.trim()
        ? [decision.answer.trim()]
        : [];
  if (fields.length === 0 && answers.length === 0) {
    return null;
  }
  return {
    approval_id: approval.approval_id,
    questions: fields.map((field, index) => ({
      id: field.id ?? `q${index}`,
      text: field.text,
      answer: answers[index] ?? null,
    })),
    answers,
  };
}

/** One item's host-blob read, keyed by `item_id`. */
type Expansion = { text?: string; loading?: boolean; error?: string };

type LoadError =
  | { kind: "source"; source: string }
  | { kind: "raw"; text: string };

/** The blob-expand affordance a host-truncated segment keeps until its text arrives. */
function TruncationControl({
  truncated,
  digest,
  expansion,
  onExpand,
}: {
  truncated: boolean;
  digest: string | null | undefined;
  expansion: Expansion | undefined;
  onExpand: () => void;
}) {
  const t = useT();
  if (!truncated || expansion?.text !== undefined) {
    return null;
  }
  if (expansion?.error) {
    return (
      <p role="alert" className="mt-0.5 text-[0.7rem] text-danger">
        {expansion.error}
      </p>
    );
  }
  if (!digest) {
    return <span className="text-[0.7rem] text-warning">{t("Truncated")}</span>;
  }
  return (
    <Button
      size="sm"
      variant="ghost"
      className="mt-0.5 h-5 px-1 text-[0.7rem]"
      disabled={expansion?.loading}
      onClick={onExpand}
    >
      {t("Show full text")}
    </Button>
  );
}

/**
 * One child tool item aligned on the main timeline's 30px work-row axis:
 * category icon, workspace-relative semantic title/detail, diff stats when
 * applicable, and the shared `ToolCallInspector` when expanded.
 */
function ToolSegmentRow({
  segment,
  expansion,
  onExpand,
  getBlob,
  onOpenDiff,
  onOpenFile,
  onOpenBlob,
}: {
  segment: Extract<SubagentSegment, { kind: "tool" }>;
  expansion: Expansion | undefined;
  onExpand: () => void;
  getBlob?: (sha256: string) => Promise<Blob>;
  onOpenDiff?: (path: string) => void;
  onOpenFile?: OpenFileHandler;
  onOpenBlob?: (sha256: string, label: string) => void;
}) {
  const t = useT();
  const [open, setOpen] = useState(false);
  const workspaceRoot = useWorkspaceRoot();
  const tool = useMemo(
    () => parseSubagentToolItem(segment.item, expansion?.text),
    [segment.item, expansion?.text],
  );
  const category = tool.category ?? "unknown";
  const title = entryTitle(tool, workspaceRoot, t);
  const detail = entryDetail(tool, workspaceRoot, t);
  const diffTotals =
    category === "file_change" ? fileDiffTotals(tool, workspaceRoot) : null;
  const timeLabel = formatMessageTime(segment.item.created_at);

  return (
    <div className="group/sub-tool min-w-0 px-0.5 py-0.5">
      <button
        type="button"
        aria-expanded={open}
        className="flex min-h-6 w-full min-w-0 items-center gap-1.5 rounded-md py-0.5 text-left text-sm leading-relaxed text-muted-foreground transition-colors hover:text-foreground focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-focus/70"
        onClick={() => setOpen((current) => !current)}
      >
        <span className="flex w-6 shrink-0 items-center justify-center">
          <ToolCategoryIcon category={category} status={tool.status} />
        </span>
        <span className="min-w-0 flex-1 truncate text-[13px] leading-relaxed text-muted-foreground group-hover/sub-tool:text-foreground">
          {title}
        </span>
        {detail ? (
          <span className="max-w-[45%] min-w-0 shrink-0 truncate text-xs text-muted-foreground/60">
            · {detail}
          </span>
        ) : null}
        {diffTotals ? (
          <span className="inline-flex shrink-0 items-center gap-1 font-mono text-2xs tabular-nums">
            <span className="text-success">+{diffTotals.additions}</span>
            <span className="text-danger">-{diffTotals.deletions}</span>
          </span>
        ) : null}
        <span className="flex shrink-0 items-center gap-2 pl-1">
          {timeLabel ? (
            <time className="text-xs tabular-nums whitespace-nowrap text-muted-foreground/70 opacity-0 transition-opacity duration-150 group-hover/sub-tool:opacity-100 group-focus-within/sub-tool:opacity-100">
              {timeLabel}
            </time>
          ) : null}
          <ChevronRight
            aria-hidden="true"
            className={cn(
              "size-3 shrink-0 text-muted-foreground/55 transition-transform duration-200",
              open && "rotate-90 text-muted-foreground",
            )}
          />
        </span>
      </button>
      {segment.item.text_truncated ? (
        <div className="ms-7.5">
          <TruncationControl
            truncated
            digest={segment.item.blob_sha256}
            expansion={expansion}
            onExpand={onExpand}
          />
        </div>
      ) : null}
      {open ? (
        <div className="ms-7.5 mt-1.5 mb-1 max-h-80 overflow-auto border-l border-border/50 py-1.5 pl-3">
          <ToolCallInspector
            tool={tool}
            getBlob={getBlob}
            onOpenDiff={onOpenDiff}
            onOpenFile={onOpenFile}
            onOpenBlob={onOpenBlob}
          />
        </div>
      ) : null}
    </div>
  );
}

export function SubagentPanel({
  threadId,
  subagentId,
  run,
  items,
  approvals,
  onClose,
  embedded = false,
  onCommand,
  onLoadHistory,
  historyComplete = false,
  onGetBlob,
  promptFallback,
  workspace,
  projectRootPath,
  onGetWorkspaceFile,
  onOpenFile,
  onOpenDiff,
  onOpenBlob,
  onOpenBrowserSession,
}: SubagentPanelProps) {
  "use no memo";
  const { language, t } = useI18n();
  const scrollRef = useRef<HTMLDivElement | null>(null);
  const pendingQuestionContainerRef = useRef<HTMLDivElement | null>(null);
  const textareaRef = useRef<HTMLTextAreaElement | null>(null);
  const satisfied = isFullyLoaded(run, items, historyComplete);
  const [loadedFor, setLoadedFor] = useState<string | null>(
    satisfied ? subagentId : null,
  );
  const [loadedPrompt, setLoadedPrompt] = useState<string | null>(null);
  const [loadError, setLoadError] = useState<LoadError | null>(null);
  const [expanded, setExpanded] = useState<Record<string, Expansion>>({});
  const [draft, setDraft] = useState("");
  const [steerSending, setSteerSending] = useState(false);
  const [steerError, setSteerError] = useState<string | null>(null);
  const previousHistoryCompleteRef = useRef(historyComplete);

  // Losing authoritative completion while this run is open (for example an
  // advanced cursor or reset snapshot) must re-run the history read instead of
  // trusting the previously loaded list.
  useEffect(() => {
    const wasComplete = previousHistoryCompleteRef.current;
    previousHistoryCompleteRef.current = historyComplete;
    if (wasComplete && !historyComplete) {
      setLoadedFor((current) => (current === subagentId ? null : current));
    }
  }, [historyComplete, subagentId]);

  // Fetch once per selected child unless the store already holds its complete
  // authoritative history, then reuse whatever it has.
  useEffect(() => {
    if (loadedFor === subagentId) {
      return;
    }
    if (isFullyLoaded(run, items, historyComplete)) {
      setLoadedFor(subagentId);
      return;
    }
    let active = true;
    const request = onLoadHistory?.(threadId, subagentId) ?? Promise.resolve();
    void request
      .then((result) => {
        if (active) {
          const prompt = readPromptFromHistoryResult(result);
          if (prompt) {
            setLoadedPrompt(prompt);
          }
        }
      })
      .catch((error: unknown) => {
        if (active) {
          setLoadError(
            error instanceof Error && error.message
              ? { kind: "raw", text: error.message }
              : {
                  kind: "source",
                  source: "The child history could not be read.",
                },
          );
        }
      })
      .finally(() => {
        if (active) {
          setLoadedFor(subagentId);
        }
      });
    return () => {
      active = false;
    };
  }, [loadedFor, onLoadHistory, subagentId, threadId]);

  const segments = useMemo(() => buildSubagentSegments(items), [items]);
  const virtualizer = useVirtualizer({
    count: segments.length,
    getScrollElement: () => scrollRef.current,
    estimateSize: () => SEGMENT_ESTIMATE,
    getItemKey: (index) => segments[index]?.key ?? index,
    overscan: 6,
    initialRect: { width: 800, height: 600 },
    // The virtualizer owns following, so a render that arrives while the
    // reader scrolled up cannot write the scroll position back to the bottom.
    anchorTo: "end",
    followOnAppend: "auto",
    scrollEndThreshold: FOLLOW_END_THRESHOLD,
    useAnimationFrameWithResizeObserver: true,
  });

  // Reveal the newest segment once per selected run and status, mirroring the
  // parent timeline's reveal; later growth is the virtualizer's job.
  const revealKey = `${subagentId}:${run?.status ?? ""}`;
  const lastRevealKeyRef = useRef<string | null>(null);
  useEffect(() => {
    if (segments.length === 0 || lastRevealKeyRef.current === revealKey) {
      return;
    }
    lastRevealKeyRef.current = revealKey;
    virtualizer.scrollToEnd();
  }, [virtualizer, revealKey, segments.length]);

  const measured = virtualizer.getVirtualItems();
  const mountedItems =
    measured.length > 0
      ? measured
      : segments.slice(0, INITIAL_ITEMS).map((_, index) => ({
          index,
          start: index * SEGMENT_ESTIMATE,
          end: (index + 1) * SEGMENT_ESTIMATE,
        }));
  const totalSize =
    virtualizer.getTotalSize() || segments.length * SEGMENT_ESTIMATE;

  const isRunning = run ? ACTIVE_STATUSES.has(run.status) : false;
  const ended = run ? ENDED_STATUSES.has(run.status) : false;
  const nativeEvents = run?.capabilities.native_child_events !== false;
  const actionable = isRunning && nativeEvents;
  const { errors: approvalErrors, respond: respondToApproval } =
    useApprovalResponder(onCommand, {
      canRespond: actionable,
      fallback: "The decision could not be sent.",
    });
  const childApproval = run?.capabilities.child_approval === true;
  const childApprovals = approvals.filter(
    (approval) => approval.subagent_id === subagentId,
  );
  const pendingChildQuestions = actionable
    ? childApprovals.filter(
        (approval) =>
          approval.kind === "user_input_question" &&
          approval.status === "pending",
      )
    : [];
  const resolvedChildQuestions = childApprovals.filter(
    (approval) =>
      approval.kind === "user_input_question" && approval.status !== "pending",
  );
  const childToolApprovals = childApprovals.filter(
    (approval) =>
      approval.kind !== "user_input_question" &&
      (approval.status !== "pending" || actionable),
  );

  const promptText =
    run?.prompt?.trim() || loadedPrompt?.trim() || promptFallback?.trim() || "";
  const lastMessageIndex = useMemo(() => {
    for (let index = segments.length - 1; index >= 0; index -= 1) {
      if (segments[index]?.kind === "message") {
        return index;
      }
    }
    return -1;
  }, [segments]);

  const parsedTools = useMemo(
    () =>
      segments
        .filter(
          (segment): segment is Extract<SubagentSegment, { kind: "tool" }> =>
            segment.kind === "tool",
        )
        .map((segment) =>
          parseSubagentToolItem(
            segment.item,
            expanded[segment.item.item_id]?.text,
          ),
        ),
    [segments, expanded],
  );
  const changedFiles = useMemo(
    () =>
      ended
        ? aggregateChangedFiles(parsedTools, [
            workspace?.worktree_path,
            projectRootPath,
          ])
        : [],
    [ended, parsedTools, workspace?.worktree_path, projectRootPath],
  );
  const attributedChangedFiles = useMemo(
    () =>
      attributeFileDiffs(changedFiles, {
        kind: "subagent",
        subagentId,
        label: run?.title.trim() || t("Subagent"),
      }),
    [changedFiles, run?.title, subagentId, t, language],
  );
  const subagentHasChanges =
    (run?.changed_files?.length ?? 0) > 0 || attributedChangedFiles.length > 0;

  const focusPendingQuestion = useCallback(() => {
    const container = pendingQuestionContainerRef.current;
    if (!container) {
      return;
    }
    container.scrollIntoView?.({ behavior: "smooth", block: "nearest" });
    const focusable =
      Array.from(
        container.querySelectorAll<HTMLElement>(
          "[data-questionnaire] textarea, [data-questionnaire] input, [data-questionnaire] button:not([disabled])",
        ),
      ).find((candidate) => !candidate.closest("[hidden]")) ??
      container.querySelector<HTMLElement>(
        '[data-question-panel-toggle][aria-expanded="false"]',
      ) ??
      container.querySelector<HTMLElement>(
        "textarea, input, button:not([disabled])",
      );
    focusable?.focus();
  }, []);

  const expandItem = (item: SubagentItem) => {
    if (!item.blob_sha256 || !onGetBlob) {
      return;
    }
    setExpanded((current) => ({
      ...current,
      [item.item_id]: { loading: true },
    }));
    void onGetBlob(item.blob_sha256)
      .then((blob) => blob.text())
      .then((text) => {
        setExpanded((current) => ({
          ...current,
          [item.item_id]: { text },
        }));
      })
      .catch((error: unknown) => {
        setExpanded((current) => ({
          ...current,
          [item.item_id]: {
            error:
              error instanceof Error && error.message
                ? error.message
                : t("Could not load the full item."),
          },
        }));
      });
  };

  const sendSteer = async () => {
    const text = draft.trim();
    if (!text || !actionable || !run?.capabilities.steer || steerSending) {
      return;
    }
    setSteerSending(true);
    setSteerError(null);
    try {
      const result = await onCommand?.({
        method: "subagent_steer",
        thread_id: threadId,
        subagent_id: subagentId,
        text,
      });
      const failure =
        failureOf(result, t) ??
        (typeof result === "object" &&
        result !== null &&
        (result as Record<string, unknown>).status === "rejected"
          ? t("The host rejected the steer.")
          : null);
      if (failure) {
        setSteerError(failure);
        return;
      }
      setDraft("");
      if (textareaRef.current) {
        textareaRef.current.style.height = "auto";
      }
    } catch (error) {
      setSteerError(describeError(error, t("The steer could not be sent.")));
    } finally {
      setSteerSending(false);
    }
  };

  const cancelRun = () => {
    if (!actionable || !run?.capabilities.cancel) {
      return;
    }
    void onCommand?.({
      method: "subagent_cancel",
      thread_id: threadId,
      subagent_id: subagentId,
    });
  };

  const workspaceFileFetcher =
    onGetWorkspaceFile && workspace?.workspace_id
      ? (path: string) => onGetWorkspaceFile(workspace.workspace_id, path)
      : undefined;
  const openDiffPath = onOpenDiff
    ? (path: string) => onOpenDiff(path)
    : undefined;
  const canSendSteer = Boolean(draft.trim()) && !steerSending;
  const isolatedBrowserSessionId =
    run && typeof run.browser_session_id === "string" && run.browser_session_id
      ? run.browser_session_id
      : null;
  const showsBrowserIsolation = Boolean(
    run && (run.browser_session_id || run.isolated_browser_only),
  );

  return (
    <FilePreviewProvider
      fetcher={workspaceFileFetcher}
      workspaceRoot={workspace?.worktree_path ?? null}
      onOpenFile={onOpenFile}
    >
      <div
        data-subagent-view={subagentId}
        className="flex min-h-0 min-w-0 flex-1 flex-col"
      >
        <div className="flex min-w-0 flex-wrap items-center gap-2 border-b border-border px-4 py-2">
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
          {run?.provider ? (
            <AgentLogo providerId={run.provider} className="size-4 shrink-0" />
          ) : null}
          <h2 className="min-w-0 flex-1 truncate text-sm font-semibold text-foreground">
            {run?.title || subagentId}
          </h2>
          {run?.model ? (
            <span
              data-subagent-model
              title={run.model}
              className="max-w-full min-w-0 shrink-0 font-mono text-2xs break-all text-muted-foreground"
            >
              {run.model}
            </span>
          ) : null}
          {run ? <SubagentStatusDot run={run} decorative /> : null}
          {run ? (
            <Badge tone={subagentStatusMeta(run.status).tone}>
              {t(subagentStatusMeta(run.status).label)}
            </Badge>
          ) : null}
          {showsBrowserIsolation ? (
            <Badge
              tone="info"
              data-testid="subagent-browser-isolation-badge"
              className="shrink-0"
            >
              隔离浏览器沙箱
            </Badge>
          ) : null}
          {isolatedBrowserSessionId && onOpenBrowserSession ? (
            <Button
              size="sm"
              variant="secondary"
              aria-label="打开独占浏览器标签"
              data-testid="subagent-open-browser-btn"
              className="shrink-0"
              onClick={() => onOpenBrowserSession(isolatedBrowserSessionId)}
            >
              打开独占浏览器标签
            </Button>
          ) : null}
          <span data-subagent-elapsed className="text-xs text-muted-foreground">
            {run
              ? formatElapsed(run.started_at, run.finished_at, undefined, t)
              : "0s"}
          </span>
        </div>

        {loadError ? (
          <p role="alert" className="mx-4 mt-2 text-xs text-danger">
            {loadError.kind === "raw" ? loadError.text : t(loadError.source)}
          </p>
        ) : null}
        {!nativeEvents ? (
          <p className="mx-4 mt-2 rounded-md border border-border bg-surface-muted px-2 py-1 text-xs text-muted-foreground">
            {t(
              "Read-only run: this provider does not stream child events, so only the launch record and final result are available.",
            )}
          </p>
        ) : ended ? (
          <p className="mx-4 mt-2 rounded-md border border-border bg-surface-muted px-2 py-1 text-xs text-muted-foreground">
            {t("This run has ended and is no longer actionable.")}
          </p>
        ) : !childApproval ? (
          <p className="mx-4 mt-2 rounded-md border border-border bg-surface-muted px-2 py-1 text-xs text-muted-foreground">
            {t("No child approval is available for this run.")}
          </p>
        ) : null}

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
            data-testid={
              embedded ? "subagent-tab-scroll" : "virtual-timeline-scroll"
            }
            data-primary-scroll={embedded ? undefined : "true"}
            className="min-h-0 flex-1 overflow-y-auto overscroll-y-none px-3 py-3 sm:px-4 [overflow-anchor:none]"
          >
            <div className="mx-auto flex w-full max-w-3xl flex-col gap-3">
              {promptText ? (
                <div data-subagent-prompt className="flex flex-col">
                  <MessageBubble
                    author="user"
                    text={promptText}
                    timestamp={run?.started_at ?? null}
                  />
                </div>
              ) : null}

              {segments.length === 0 ? (
                run?.result_preview && ended ? (
                  <MessageBubble
                    author="assistant"
                    text={run.result_preview}
                    enhanceCompletionReport={subagentHasChanges}
                    summarizeChangedFiles={subagentHasChanges}
                    timestamp={run.finished_at ?? run.started_at}
                    getBlob={onGetBlob}
                    onOpenFile={onOpenFile}
                    onOpenDiff={openDiffPath}
                    onOpenBlob={onOpenBlob}
                  />
                ) : !promptText ? (
                  <p className="py-4 text-xs text-muted-foreground">
                    {t("No child evidence yet.")}
                  </p>
                ) : null
              ) : (
                <div
                  className="relative w-full"
                  style={{ height: `${totalSize}px` }}
                >
                  {mountedItems.map((row) => {
                    const segment = segments[row.index];
                    if (!segment) {
                      return null;
                    }
                    const expansion = expanded[segment.item.item_id];
                    const expand = () => expandItem(segment.item);
                    const isLiveLastReasoning =
                      isRunning &&
                      segment.kind === "reasoning" &&
                      row.index === segments.length - 1;
                    return (
                      <div
                        key={segment.key}
                        data-subagent-item
                        data-subagent-segment={segment.kind}
                        data-index={row.index}
                        ref={virtualizer.measureElement}
                        className="absolute top-0 left-0 w-full py-1"
                        style={{ transform: `translateY(${row.start}px)` }}
                      >
                        {segment.kind === "user" ? (
                          <div className="flex flex-col py-1">
                            <MessageBubble
                              author="user"
                              text={expansion?.text ?? segment.text}
                              timestamp={segment.item.created_at}
                            />
                          </div>
                        ) : segment.kind === "message" ? (
                          <div className="min-w-0">
                            <MessageBubble
                              author="assistant"
                              text={expansion?.text ?? segment.text}
                              enhanceCompletionReport={
                                row.index === lastMessageIndex &&
                                subagentHasChanges
                              }
                              summarizeChangedFiles={
                                row.index === lastMessageIndex &&
                                subagentHasChanges
                              }
                              timestamp={segment.item.created_at}
                              getBlob={onGetBlob}
                              onOpenFile={onOpenFile}
                              onOpenDiff={openDiffPath}
                              onOpenBlob={onOpenBlob}
                            />
                            <TruncationControl
                              truncated={segment.item.text_truncated}
                              digest={segment.item.blob_sha256}
                              expansion={expansion}
                              onExpand={expand}
                            />
                          </div>
                        ) : segment.kind === "reasoning" ? (
                          <div className="min-w-0">
                            <ThoughtRow
                              variant="timeline"
                              live={isLiveLastReasoning}
                              timestamp={segment.item.created_at}
                              reasoning={expansion?.text ?? segment.text}
                            />
                            <TruncationControl
                              truncated={segment.item.text_truncated}
                              digest={segment.item.blob_sha256}
                              expansion={expansion}
                              onExpand={expand}
                            />
                          </div>
                        ) : segment.kind === "tool" ? (
                          <ToolSegmentRow
                            segment={segment}
                            expansion={expansion}
                            onExpand={expand}
                            getBlob={onGetBlob}
                            onOpenDiff={openDiffPath}
                            onOpenFile={onOpenFile}
                            onOpenBlob={onOpenBlob}
                          />
                        ) : (
                          <div className="rounded-md border border-border bg-surface-muted px-2 py-1">
                            <span className="text-[0.7rem] font-medium tracking-wide text-muted-foreground uppercase">
                              {segment.item.kind}
                            </span>
                            <p className="mt-0.5 text-xs whitespace-pre-wrap break-words text-foreground">
                              {expansion?.text ?? segment.item.text}
                            </p>
                            <TruncationControl
                              truncated={segment.item.text_truncated}
                              digest={segment.item.blob_sha256}
                              expansion={expansion}
                              onExpand={expand}
                            />
                          </div>
                        )}
                      </div>
                    );
                  })}
                </div>
              )}

              {resolvedChildQuestions.length > 0 ? (
                <div className="flex flex-col gap-1.5">
                  {resolvedChildQuestions.map((approval) => {
                    const payload = buildResolvedQuestionPayload(approval, t);
                    return payload ? (
                      <UserInputAnsweredRow
                        key={approval.approval_id}
                        payload={payload}
                        timestamp={approval.resolved_at ?? approval.created_at}
                      />
                    ) : (
                      <p
                        key={approval.approval_id}
                        className="rounded-md border border-border bg-surface-muted px-2 py-1 text-xs text-muted-foreground"
                      >
                        {approval.approval_id} · {approval.status}
                      </p>
                    );
                  })}
                </div>
              ) : null}

              {pendingChildQuestions.length > 0 ? (
                <div className="flex flex-col gap-1.5">
                  {pendingChildQuestions.map((approval) => (
                    <UserInputPendingRow
                      key={approval.approval_id}
                      approval={approval}
                      onFocusPanel={focusPendingQuestion}
                    />
                  ))}
                </div>
              ) : null}

              {childToolApprovals.length > 0 ? (
                <div className="flex flex-col gap-1.5">
                  {childToolApprovals.map((approval) =>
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

              {attributedChangedFiles.length > 0 ? (
                <ChangedFilesSummaryCard
                  files={attributedChangedFiles}
                  onOpenFile={onOpenFile}
                  onOpenDiff={onOpenDiff}
                />
              ) : null}
            </div>
          </div>
        </div>

        {actionable &&
        (pendingChildQuestions.length > 0 ||
          run?.capabilities.steer ||
          run?.capabilities.cancel) ? (
          <div className="shrink-0 px-3 pt-2 pb-3 sm:px-4">
            {pendingChildQuestions.length > 0 ? (
              <div ref={pendingQuestionContainerRef}>
                {pendingChildQuestions.map((approval) => (
                  <PendingQuestionPanel
                    key={approval.approval_id}
                    approval={approval}
                    error={approvalErrors[approval.approval_id] ?? null}
                    onRespond={(decision) =>
                      respondToApproval(approval, decision)
                    }
                  />
                ))}
              </div>
            ) : null}

            {run?.capabilities.steer || run?.capabilities.cancel ? (
              <form
                className="mx-auto flex w-full max-w-3xl flex-col rounded-2xl border border-border/80 bg-surface-raised/95 px-3 py-2 shadow-sm transition-colors focus-within:border-border-strong"
                onSubmit={(event) => {
                  event.preventDefault();
                  void sendSteer();
                }}
              >
                {run?.capabilities.steer ? (
                  <textarea
                    ref={textareaRef}
                    rows={1}
                    aria-label={t("Steer subagent")}
                    placeholder={t("Add guidance to this running subagent…")}
                    value={draft}
                    disabled={steerSending}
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
                ) : null}
                {steerError ? (
                  <p role="alert" className="pt-1 text-xs text-danger">
                    {steerError}
                  </p>
                ) : null}
                <div className="flex items-center justify-between gap-2 pt-1">
                  <span className="truncate text-2xs text-muted-foreground/75">
                    {run?.capabilities.steer
                      ? t(
                          "Current run only · Enter to steer · Shift+Enter for newline",
                        )
                      : t("Subagent is running")}
                  </span>
                  <div className="flex shrink-0 items-center gap-1.5">
                    {run?.capabilities.cancel ? (
                      <button
                        type="button"
                        aria-label={t("Cancel subagent")}
                        title={t("Stop subagent")}
                        onClick={cancelRun}
                        className="inline-flex size-7 items-center justify-center rounded-full bg-danger/90 text-white transition-colors hover:bg-danger focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus"
                      >
                        <Square
                          aria-hidden="true"
                          className="size-3 fill-current"
                        />
                      </button>
                    ) : null}
                    {run?.capabilities.steer ? (
                      <button
                        type="submit"
                        aria-label={t("Send steer")}
                        title={t("Send steer")}
                        disabled={!canSendSteer}
                        className={cn(
                          "inline-flex size-7 items-center justify-center rounded-full transition-colors focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus",
                          canSendSteer
                            ? "bg-foreground text-background hover:bg-foreground/90"
                            : "bg-surface-muted text-muted-foreground/60",
                        )}
                      >
                        <ArrowUp aria-hidden="true" className="size-3.5" />
                      </button>
                    ) : null}
                  </div>
                </div>
              </form>
            ) : null}
          </div>
        ) : null}
      </div>
    </FilePreviewProvider>
  );
}
