import type {
  Approval,
  AttachmentInfo,
  CheckpointRestoreResult,
  RestoreMode,
  Turn,
  TurnHotSnapshot,
  Workspace,
} from "@braid/protocol-ts";
import { useVirtualizer } from "@tanstack/react-virtual";
import { useEffect, useRef, useState } from "react";
import { ApprovalCard } from "@/components/agentic/approval-card";
import { MessageBubble } from "@/components/agentic/message-bubble";
import { BlobOutput, ToolTrace } from "@/components/agentic/tool-trace";
import { Button } from "@/components/ui/button";
import { Dialog } from "@/components/ui/dialog";

export type VirtualTimelineProps = {
  turns: Turn[];
  approvals?: Approval[];
  hot?: TurnHotSnapshot | null;
  onCommand?: (command: Record<string, unknown>) => unknown;
  onGetBlob?: (sha256: string) => Promise<Blob>;
  /** Attachment metadata hydrated for the thread. */
  attachments?: AttachmentInfo[];
  onGetAttachment?: (attachmentId: string) => Promise<Blob>;
  /** Workspace of the thread, which decides whether files can be restored. */
  workspace?: Workspace | null;
};

/** Estimated row height used before a row reports its measured size. */
const ROW_ESTIMATE = 120;
/** Rows painted before the scroll element reports a viewport height. */
const INITIAL_ROWS = 8;

type RolledBackGroup = { type: "rolled-back"; turns: Turn[] };
type TimelineRow =
  | { type: "turn"; turn: Turn }
  | { type: "approval"; approval: Approval }
  | { type: "hot" }
  | RolledBackGroup;

function turnKey(row: TimelineRow): string {
  if (row.type === "turn") {
    return `turn-${row.turn.turn_id}`;
  }
  if (row.type === "approval") {
    return `approval-${row.approval.approval_id}`;
  }
  if (row.type === "hot") {
    return "hot";
  }
  return `rolled-${row.turns[0]?.turn_id ?? "empty"}`;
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

/**
 * Builds the rendered row list. Rolled-back turns are folded into one
 * collapsed group per contiguous run, so a rollback never floods the timeline
 * while the rolled-back prompts stay one click away.
 */
function buildRows(
  turns: Turn[],
  approvals: Approval[],
  hot: TurnHotSnapshot | null | undefined,
): TimelineRow[] {
  const rows: TimelineRow[] = [];
  let rolled: Turn[] = [];
  const flush = () => {
    if (rolled.length > 0) {
      rows.push({ type: "rolled-back", turns: rolled });
      rolled = [];
    }
  };
  for (const turn of turns) {
    if (turn.rolled_back_at != null) {
      rolled.push(turn);
      continue;
    }
    flush();
    rows.push({ type: "turn", turn });
  }
  flush();
  for (const approval of approvals) {
    rows.push({ type: "approval", approval });
  }
  if (hot) {
    rows.push({ type: "hot" });
  }
  return rows;
}

/**
 * Virtualized conversation timeline. It declares `use no memo` so the React
 * compiler never caches the virtualizer component, and it owns the only scroll
 * container of the thread workspace: no ancestor stacks a second scroller.
 * The timeline sticks to the bottom while the reader is already there.
 */
export function VirtualTimeline({
  turns,
  approvals = [],
  hot,
  onCommand,
  onGetBlob,
  attachments = [],
  onGetAttachment,
  workspace,
}: VirtualTimelineProps) {
  "use no memo";
  const scrollRef = useRef<HTMLDivElement | null>(null);
  const [expandedGroups, setExpandedGroups] = useState<Record<string, boolean>>(
    {},
  );
  const [pendingRestore, setPendingRestore] = useState<{
    mode: RestoreMode;
    threadId: string;
    targetTurnId: string;
    checkpointId: string | null;
    skippedFiles: string[];
  } | null>(null);

  const workspaceStatus = workspace?.status ?? "active";
  const fileRestoreAvailable =
    workspace?.kind === "worktree" && workspaceStatus === "active";
  const conversationRestoreAvailable = workspaceStatus !== "cleaned";

  const rows = buildRows(turns, approvals, hot);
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

  const totalRows = rows.length;
  useEffect(() => {
    const element = scrollRef.current;
    if (!element) {
      return;
    }
    const distance =
      element.scrollHeight - element.scrollTop - element.clientHeight;
    // Only follow new output when the reader is already at the bottom.
    if (Number.isNaN(distance) || distance < 120) {
      element.scrollTop = element.scrollHeight;
    }
  }, [totalRows]);

  /**
   * Restores one turn: a files-and-conversation restore names that turn's own
   * checkpoint, while a conversation-only restore must carry no checkpoint id.
   * A skipped-files confirmation repeats the same target with confirmation on.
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
    const data = (
      typeof result === "object" && result !== null
        ? (result as { data?: CheckpointRestoreResult | null }).data
        : null
    ) as CheckpointRestoreResult | null;
    if (data?.confirmation_required) {
      setPendingRestore({
        mode,
        threadId: turn.thread_id,
        targetTurnId: turn.turn_id,
        checkpointId,
        skippedFiles: data.affected_skipped_files,
      });
    }
  };

  const renderTurn = (turn: Turn) => {
    const turnAttachments = turn.user_message.attachments
      .map((id) => knownAttachments.get(id))
      .filter(
        (attachment): attachment is AttachmentInfo => attachment !== undefined,
      );
    const restoreEntry =
      turn.checkpoint_id && conversationRestoreAvailable ? (
        <Button
          size="sm"
          variant="outline"
          onClick={() => void restore("conversation_only", turn)}
        >
          Restore conversation to this turn
        </Button>
      ) : null;
    return (
      <div className="flex flex-col gap-2 py-1">
        <MessageBubble
          author="user"
          text={turn.user_message.text}
          attachments={turnAttachments}
          getAttachment={onGetAttachment}
          checkpointId={
            turn.checkpoint_id && fileRestoreAvailable
              ? turn.checkpoint_id
              : null
          }
          onRestoreCheckpoint={() =>
            void restore("files_and_conversation", turn)
          }
        />
        {hasAssistantOutput(turn) ? (
          <MessageBubble
            author="assistant"
            text={turn.assistant_message ?? ""}
            reasoning={turn.reasoning_summary}
            tools={turn.tool_calls}
            blobSha256={turn.assistant_blob_sha256}
            getBlob={onGetBlob}
          />
        ) : null}
        {restoreEntry}
      </div>
    );
  };

  const renderRow = (row: TimelineRow) => {
    if (row.type === "turn") {
      return renderTurn(row.turn);
    }
    if (row.type === "approval") {
      return (
        <div className="py-1">
          <ApprovalCard
            approval={row.approval}
            onRespond={(outcome) =>
              void onCommand?.({
                method: "approval_respond",
                thread_id: row.approval.thread_id,
                approval_id: row.approval.approval_id,
                decision: { outcome, modified_input: null, answer: null },
              })
            }
          />
        </div>
      );
    }
    if (row.type === "hot") {
      if (!hot) {
        return null;
      }
      return (
        <div className="flex flex-col gap-2 py-1">
          {hot.text || hot.reasoning ? (
            <MessageBubble
              author="assistant"
              text={hot.text}
              reasoning={hot.reasoning}
            />
          ) : null}
          {hot.active_tools.length > 0 && onGetBlob ? (
            <ToolTrace tools={hot.active_tools} getBlob={onGetBlob} />
          ) : null}
          {hot.overflow_blob_sha256 && onGetBlob ? (
            <BlobOutput
              sha256={hot.overflow_blob_sha256}
              label="Show overflow output"
              getBlob={onGetBlob}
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
                {renderTurn(turn)}
              </div>
            ))
          : null}
      </div>
    );
  };

  return (
    <div
      ref={scrollRef}
      data-testid="virtual-timeline-scroll"
      className="min-h-0 flex-1 overflow-y-auto px-4"
    >
      <div className="relative w-full" style={{ height: `${totalSize}px` }}>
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
        description="This checkpoint left some files out. Confirming restores the checkpoint and reports the skipped files."
      >
        <div className="flex flex-col gap-2">
          <ul className="max-h-40 overflow-auto font-mono text-xs text-foreground">
            {(pendingRestore?.skippedFiles ?? []).map((file) => (
              <li key={file}>{file}</li>
            ))}
          </ul>
          <div className="flex justify-end gap-2">
            <Button variant="outline" onClick={() => setPendingRestore(null)}>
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
  );
}
