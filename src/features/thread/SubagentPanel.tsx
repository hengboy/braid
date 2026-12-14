import type {
  Approval,
  ApprovalDecision,
  ApprovalOutcome,
  SubagentItem,
  SubagentSummary,
} from "@braid/protocol-ts";
import { useVirtualizer } from "@tanstack/react-virtual";
import { ArrowLeft, ChevronRight, Wrench } from "lucide-react";
import { useEffect, useMemo, useRef, useState } from "react";
import { AgentLogo } from "@/components/agentic/agent-logo";
import {
  ApprovalCard,
  approvalFailureMessage,
} from "@/components/agentic/approval-card";
import { MarkdownText } from "@/components/agentic/markdown-text";
import { QuestionnaireCard } from "@/components/agentic/questionnaire-card";
import {
  formatElapsed,
  SubagentStatusDot,
} from "@/components/agentic/subagent-row";
import { ThoughtRow } from "@/components/agentic/thought-row";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { useFollowLatest } from "@/lib/use-follow-latest";
import { cn } from "@/lib/utils";
import {
  buildSubagentSegments,
  type SubagentSegment,
} from "./subagent-segments";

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
  /** Reads a blob the host spilled a long child item into. */
  onGetBlob?: (sha256: string) => Promise<Blob>;
};

/** Row height used before a child segment reports its measured size. */
const SEGMENT_ESTIMATE = 88;
/** Items painted before the scroll element reports a viewport height. */
const INITIAL_ITEMS = 8;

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
 * still needs the history read; only a list that reaches the run's own sequence
 * and item count skips it.
 */
function isFullyLoaded(
  run: SubagentSummary | undefined,
  items: SubagentItem[],
): boolean {
  if (!run || run.last_sequence <= 0 || items.length < run.item_count) {
    return false;
  }
  const highest = items.reduce(
    (sequence, item) => Math.max(sequence, item.sequence),
    0,
  );
  return highest >= run.last_sequence;
}

/** One item's host-blob read, keyed by `item_id`. */
type Expansion = { text?: string; loading?: boolean; error?: string };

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
    return <span className="text-[0.7rem] text-warning">Truncated</span>;
  }
  return (
    <Button
      size="sm"
      variant="ghost"
      className="mt-0.5 h-5 px-1 text-[0.7rem]"
      disabled={expansion?.loading}
      onClick={onExpand}
    >
      Show full text
    </Button>
  );
}

/**
 * Splits one tool item's text into its leading name and the remaining detail:
 * the name is the text before the first whitespace, and the detail is whatever
 * follows it.
 */
function splitToolText(text: string): { name: string; detail: string } {
  const trimmed = text.trim();
  const match = /^(\S+)([\s\S]*)$/.exec(trimmed);
  if (!match) {
    return { name: "tool", detail: "" };
  }
  return { name: match[1], detail: match[2].trim() };
}

/**
 * One tool item as a single icon-led row, matching the main work log entries:
 * the leading name is visible, and opening the row reveals the raw text.
 */
function ToolSegmentRow({
  segment,
  expansion,
  onExpand,
}: {
  segment: Extract<SubagentSegment, { kind: "tool" }>;
  expansion: Expansion | undefined;
  onExpand: () => void;
}) {
  const [open, setOpen] = useState(false);
  const { name, detail } = splitToolText(segment.item.text);
  return (
    <div className="min-w-0">
      <button
        type="button"
        aria-expanded={open}
        className="flex min-h-7 w-full min-w-0 items-center gap-1.5 rounded-md px-1 py-0.5 text-left transition-colors hover:bg-surface-muted/45"
        onClick={() => setOpen((current) => !current)}
      >
        <span className="flex w-6 shrink-0 items-center justify-center">
          <Wrench
            aria-hidden="true"
            className="size-3.5 shrink-0 text-muted-foreground/75"
          />
        </span>
        <span className="min-w-0 flex-1 truncate text-[13px] text-muted-foreground">
          {name}
        </span>
        {detail ? (
          <span className="max-w-[45%] min-w-0 shrink-0 truncate text-xs text-muted-foreground/60">
            · {detail}
          </span>
        ) : null}
        <ChevronRight
          aria-hidden="true"
          className={cn(
            "size-3.5 shrink-0 text-muted-foreground/60 transition-transform",
            open && "rotate-90 text-muted-foreground",
          )}
        />
      </button>
      {segment.item.text_truncated ? (
        <div className="ms-7">
          <TruncationControl
            truncated
            digest={segment.item.blob_sha256}
            expansion={expansion}
            onExpand={onExpand}
          />
        </div>
      ) : null}
      {open ? (
        <pre className="chat-code-scroll ms-7 mt-1 max-h-40 overflow-auto break-all whitespace-pre-wrap border-l border-border/50 py-1 pl-3 font-mono text-xs text-muted-foreground">
          {expansion?.text ?? segment.item.text}
        </pre>
      ) : null}
    </div>
  );
}

/**
 * Child run pane. It replaces the thread's timeline while keeping the parent
 * subscription untouched, renders the run's own bounded evidence list, its
 * child approvals and only the controls the adapter advertises.
 */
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
  onGetBlob,
}: SubagentPanelProps) {
  "use no memo";
  const scrollRef = useRef<HTMLDivElement | null>(null);
  const satisfied = isFullyLoaded(run, items);
  const [loadedFor, setLoadedFor] = useState<string | null>(
    satisfied ? subagentId : null,
  );
  const [loadError, setLoadError] = useState<string | null>(null);
  const [expanded, setExpanded] = useState<Record<string, Expansion>>({});
  const [draft, setDraft] = useState("");
  const [approvalErrors, setApprovalErrors] = useState<Record<string, string>>(
    {},
  );

  // Fetch once per selected child unless the store already holds its complete
  // authoritative history, then reuse whatever it has.
  useEffect(() => {
    if (loadedFor === subagentId) {
      return;
    }
    if (isFullyLoaded(run, items)) {
      setLoadedFor(subagentId);
      return;
    }
    let active = true;
    const request = onLoadHistory?.(threadId, subagentId) ?? Promise.resolve();
    void request
      .catch((error: unknown) => {
        if (active) {
          setLoadError(
            error instanceof Error && error.message
              ? error.message
              : "The child history could not be read.",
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
  const followLatestOnScroll = useFollowLatest(
    scrollRef,
    `${subagentId}:${run?.status ?? ""}`,
  );
  const virtualizer = useVirtualizer({
    count: segments.length,
    getScrollElement: () => scrollRef.current,
    estimateSize: () => SEGMENT_ESTIMATE,
    overscan: 6,
    initialRect: { width: 800, height: 600 },
  });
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

  if (!satisfied && loadedFor !== subagentId) {
    return (
      <div className="flex min-h-0 flex-1 items-center justify-center px-6 text-sm text-muted-foreground">
        Loading child run…
      </div>
    );
  }

  const nativeEvents = run?.capabilities.native_child_events !== false;
  const active = run ? ACTIVE_STATUSES.has(run.status) : false;
  const actionable = Boolean(run) && nativeEvents && active;
  const childApproval = Boolean(run?.capabilities.child_approval);
  const childApprovals = approvals.filter(
    (approval) => approval.subagent_id === subagentId,
  );
  const ended = run ? ENDED_STATUSES.has(run.status) : false;

  const respondToApproval = (
    approval: Approval,
    decision: ApprovalDecision,
  ) => {
    void (async () => {
      const result = await onCommand?.({
        method: "approval_respond",
        thread_id: approval.thread_id,
        approval_id: approval.approval_id,
        decision,
      });
      const message = approvalFailureMessage(result);
      setApprovalErrors((current) => {
        if (message === null) {
          if (!(approval.approval_id in current)) {
            return current;
          }
          const next = { ...current };
          delete next[approval.approval_id];
          return next;
        }
        return { ...current, [approval.approval_id]: message };
      });
    })();
  };

  const sendSteer = () => {
    const text = draft.trim();
    if (!text) {
      return;
    }
    setDraft("");
    void onCommand?.({
      method: "subagent_steer",
      thread_id: threadId,
      subagent_id: subagentId,
      text,
    });
  };

  const cancelRun = () => {
    void onCommand?.({
      method: "subagent_cancel",
      thread_id: threadId,
      subagent_id: subagentId,
    });
  };

  /** Expands a truncated item through the host's blob reader. */
  const expandItem = (item: SubagentItem) => {
    const sha256 = item.blob_sha256;
    if (!sha256 || expanded[item.item_id]?.text !== undefined) {
      return;
    }
    setExpanded((current) => ({
      ...current,
      [item.item_id]: { loading: true },
    }));
    void (async () => {
      try {
        if (!onGetBlob) {
          throw new Error("The full child text is unavailable here.");
        }
        const blob = await onGetBlob(sha256);
        const text = await blob.text();
        setExpanded((current) => ({
          ...current,
          [item.item_id]: { text },
        }));
      } catch (error) {
        setExpanded((current) => ({
          ...current,
          [item.item_id]: {
            error:
              error instanceof Error && error.message
                ? error.message
                : "The full child text could not be read.",
          },
        }));
      }
    })();
  };

  return (
    <div
      data-subagent-view={subagentId}
      className="flex min-h-0 min-w-0 flex-1 flex-col"
    >
      <div className="flex min-w-0 flex-wrap items-center gap-2 border-b border-border px-4 py-2">
        {!embedded && onClose ? (
          <Button
            size="sm"
            variant="ghost"
            aria-label="Back to thread timeline"
            onClick={onClose}
          >
            <ArrowLeft aria-hidden="true" className="size-3.5" />
            Back
          </Button>
        ) : null}
        <AgentLogo
          providerId={run?.provider ?? ""}
          className="size-4 shrink-0 text-muted-foreground"
        />
        <span className="min-w-0 flex-1 truncate text-sm font-semibold">
          {run?.title.trim() || subagentId}
        </span>
        {run ? <SubagentStatusDot run={run} /> : null}
        {run ? (
          <Badge tone={active ? "info" : "neutral"}>
            {run.status === "running"
              ? "Running"
              : run.status === "completed"
                ? "Completed"
                : run.status === "failed"
                  ? "Failed"
                  : run.status === "cancelled"
                    ? "Stopped"
                    : "Unknown"}
          </Badge>
        ) : null}
        <span data-subagent-elapsed className="text-xs text-muted-foreground">
          {run ? formatElapsed(run.started_at, run.finished_at) : "0s"}
        </span>
      </div>

      {loadError ? (
        <p role="alert" className="mx-4 mt-2 text-xs text-danger">
          {loadError}
        </p>
      ) : null}
      {!nativeEvents ? (
        <p className="mx-4 mt-2 rounded-md border border-border bg-surface-muted px-2 py-1 text-xs text-muted-foreground">
          Read-only run: this provider does not stream child events, so only the
          launch record and final result are available.
        </p>
      ) : ended ? (
        <p className="mx-4 mt-2 rounded-md border border-border bg-surface-muted px-2 py-1 text-xs text-muted-foreground">
          This run has ended and is no longer actionable.
        </p>
      ) : !childApproval ? (
        <p className="mx-4 mt-2 rounded-md border border-border bg-surface-muted px-2 py-1 text-xs text-muted-foreground">
          No child approval is available for this run.
        </p>
      ) : null}

      {childApprovals.length > 0 ? (
        <div className="mx-4 mt-2 flex flex-col gap-1.5">
          {childApprovals
            .filter((approval) => approval.status !== "pending" || actionable)
            .map((approval) =>
              approval.status === "pending" ? (
                approval.kind === "user_input_question" ? (
                  <QuestionnaireCard
                    key={approval.approval_id}
                    approval={approval}
                    onRespond={(decision) =>
                      respondToApproval(approval, decision)
                    }
                  />
                ) : (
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
                )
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

      <div
        ref={scrollRef}
        data-testid={
          embedded ? "subagent-tab-scroll" : "virtual-timeline-scroll"
        }
        data-primary-scroll={embedded ? undefined : "true"}
        className="min-h-0 flex-1 overflow-y-auto overscroll-y-none px-4 py-2"
        onScroll={followLatestOnScroll}
      >
        {segments.length === 0 ? (
          <p className="py-4 text-xs text-muted-foreground">
            No child evidence yet.
          </p>
        ) : (
          <div className="relative w-full" style={{ height: `${totalSize}px` }}>
            {mountedItems.map((row) => {
              const segment = segments[row.index];
              if (!segment) {
                return null;
              }
              const expansion = expanded[segment.key];
              const expand = () => expandItem(segment.item);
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
                  {segment.kind === "message" ? (
                    <div className="min-w-0">
                      <MarkdownText
                        text={expansion?.text ?? segment.text}
                        enhanceCompletionReport
                        className="text-[13px] leading-relaxed text-foreground"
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
                      <ThoughtRow reasoning={expansion?.text ?? segment.text} />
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
      </div>

      {actionable && (run?.capabilities.steer || run?.capabilities.cancel) ? (
        <div className="flex shrink-0 flex-wrap items-center gap-2 border-t border-border px-4 py-2">
          {run?.capabilities.steer ? (
            <form
              className="flex min-w-0 flex-1 items-center gap-2"
              onSubmit={(event) => {
                event.preventDefault();
                sendSteer();
              }}
            >
              <input
                aria-label="Steer subagent"
                placeholder="Steer this subagent"
                value={draft}
                onChange={(event) => setDraft(event.target.value)}
                className="h-8 min-w-0 flex-1 rounded-md border border-border bg-surface px-2 text-xs text-foreground focus-visible:border-accent focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus"
              />
              <Button size="sm" type="submit" aria-label="Send steer">
                Steer
              </Button>
            </form>
          ) : null}
          {run?.capabilities.cancel ? (
            <Button
              size="sm"
              variant="outline"
              aria-label="Cancel subagent"
              onClick={cancelRun}
            >
              Cancel
            </Button>
          ) : null}
        </div>
      ) : null}
    </div>
  );
}
