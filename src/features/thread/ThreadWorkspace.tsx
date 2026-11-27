import type { FollowUpBehavior } from "@braid/client-runtime";
import type {
  Activity,
  Approval,
  AttachmentInfo,
  HostDescriptor,
  Thread,
  ThreadStatus,
  Turn,
  TurnHotSnapshot,
  Workspace,
} from "@braid/protocol-ts";
import { useState } from "react";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardHeader, CardTitle } from "@/components/ui/card";
import { Composer, type ComposerDraft, type ContextChip } from "./Composer";
import { QueueBar } from "./QueueBar";
import { VirtualTimeline } from "./VirtualTimeline";

export type ThreadWorkspaceProps = {
  descriptor?: HostDescriptor;
  thread?: Thread;
  turns: Turn[];
  queuedTurns: Turn[];
  approvals: Approval[];
  hot?: TurnHotSnapshot;
  activeTurn?: Turn;
  followUpBehavior: FollowUpBehavior;
  onFollowUpChange: (behavior: FollowUpBehavior) => void;
  onComposerSubmit: (draft: ComposerDraft) => void;
  onCommand: (command: Record<string, unknown>) => unknown;
  onGetBlob: (sha256: string) => Promise<Blob>;
  /** Workspace of the selected thread, when the host reported one. */
  workspace?: Workspace | null;
  /** Whether this thread solely owns an active isolated worktree. */
  workspaceExclusive?: boolean;
  /** Committed warning activities of the selected thread. */
  activities?: Activity[];
  attachments?: AttachmentInfo[];
  onUploadAttachment?: (file: File) => Promise<AttachmentInfo>;
  onGetAttachment?: (attachmentId: string) => Promise<Blob>;
  contextChips?: ContextChip[];
  reviewOpen: boolean;
  onToggleReview: () => void;
};

const THREAD_STATUS: Record<
  ThreadStatus,
  { label: string; tone: "neutral" | "info" | "success" | "warning" | "danger" }
> = {
  idle: { label: "Idle", tone: "neutral" },
  preparing: { label: "Preparing", tone: "info" },
  working: { label: "Working", tone: "info" },
  waiting_approval: { label: "Waiting approval", tone: "warning" },
  auth_required: { label: "Authentication required", tone: "danger" },
  interrupted: { label: "Interrupted", tone: "warning" },
  error: { label: "Error", tone: "danger" },
  unknown: { label: "Unknown", tone: "neutral" },
};

/** Thread status label shared by the thread column and the workspace header. */
export function ThreadStatusBadge({ status }: { status: ThreadStatus }) {
  const descriptor = THREAD_STATUS[status] ?? THREAD_STATUS.unknown;
  return <Badge tone={descriptor.tone}>{descriptor.label}</Badge>;
}

/**
 * Right-hand workbench pane for one thread: header controls, the virtualized
 * timeline, the queue bar and the composer. The review drawer is a sibling
 * pane, so this component only offers its toggle and stays the scroll owner of
 * exactly one scroll container.
 */
export function ThreadWorkspace({
  descriptor,
  thread,
  turns,
  queuedTurns,
  approvals,
  hot,
  activeTurn,
  followUpBehavior,
  onFollowUpChange,
  onComposerSubmit,
  onCommand,
  onGetBlob,
  workspace,
  workspaceExclusive,
  activities,
  attachments,
  onUploadAttachment,
  onGetAttachment,
  contextChips,
  reviewOpen,
  onToggleReview,
}: ThreadWorkspaceProps) {
  /** Turn whose stop was already requested from the primary cancel action. */
  const [stoppingTurnId, setStoppingTurnId] = useState<string | null>(null);

  if (!thread) {
    return (
      <section
        aria-label="Thread workspace"
        className="flex h-full min-h-0 min-w-0 flex-1 items-center justify-center p-6"
      >
        <p className="text-sm text-muted-foreground">
          Select or create a thread to begin.
        </p>
      </section>
    );
  }

  const running = Boolean(
    activeTurn ||
      thread.status === "working" ||
      thread.status === "preparing" ||
      thread.status === "waiting_approval",
  );
  const cleaned = workspace?.status === "cleaned";

  const cancelCommand = (holdQueue: boolean) => {
    if (!activeTurn) {
      return;
    }
    onCommand({
      method: "turn_cancel",
      thread_id: thread.thread_id,
      turn_id: activeTurn.turn_id,
      hold_queue: holdQueue,
    });
  };

  return (
    <section
      aria-label="Thread workspace"
      className="flex h-full min-h-0 min-w-0 flex-1 flex-col"
    >
      <div className="flex items-center justify-between gap-2 border-b border-border px-4 py-2">
        <div className="flex min-w-0 items-center gap-2">
          <h1 className="truncate text-sm font-semibold">
            {thread.title.trim() || "New thread"}
          </h1>
          <ThreadStatusBadge status={thread.status} />
        </div>
        <div className="flex items-center gap-2 text-xs text-muted-foreground">
          <span>{thread.provider}</span>
          <span>{thread.model}</span>
          <Button
            size="sm"
            variant={reviewOpen ? "secondary" : "outline"}
            aria-expanded={reviewOpen}
            onClick={onToggleReview}
          >
            Review
          </Button>
          {/* Holding the queue is offered once a stop is in flight. */}
          {activeTurn ? (
            stoppingTurnId === activeTurn.turn_id ? (
              <Button
                size="sm"
                variant="outline"
                onClick={() => cancelCommand(true)}
              >
                Stop &amp; hold queue
              </Button>
            ) : (
              <Button
                size="sm"
                variant="danger"
                onClick={() => {
                  setStoppingTurnId(activeTurn.turn_id);
                  cancelCommand(false);
                }}
              >
                Cancel
              </Button>
            )
          ) : null}
        </div>
      </div>

      {thread.status === "interrupted" ? (
        <Card className="mx-4 mt-2 border-warning/60 bg-warning-surface">
          <CardHeader>
            <CardTitle>Turn interrupted</CardTitle>
          </CardHeader>
          <CardContent>
            The host restarted while this turn was running. Send a new message
            to continue the thread.
          </CardContent>
        </Card>
      ) : null}
      {thread.status === "auth_required" ? (
        <Card className="mx-4 mt-2 border-danger/60 bg-danger-surface">
          <CardHeader>
            <CardTitle>Provider sign-in required</CardTitle>
          </CardHeader>
          <CardContent>
            Sign in to {thread.provider} on the host, then retry the message.
          </CardContent>
        </Card>
      ) : null}
      {cleaned ? (
        <p className="mx-4 mt-2 rounded-md border border-border bg-surface-muted px-2 py-1 text-xs text-muted-foreground">
          This cleaned workspace is read-only. Its history and conversation-only
          rollback stay available.
        </p>
      ) : null}

      {turns.length === 0 && !hot ? (
        <p className="px-4 pt-4 text-sm text-muted-foreground">
          No messages yet. Start the conversation below.
        </p>
      ) : null}

      <VirtualTimeline
        turns={turns}
        approvals={approvals}
        hot={hot}
        onCommand={onCommand}
        onGetBlob={onGetBlob}
        attachments={attachments}
        onGetAttachment={onGetAttachment}
        workspace={workspace}
        workspaceExclusive={workspaceExclusive}
        activities={activities}
      />

      <div className="border-t border-border">
        {/* A queue only exists behind a running turn or a held queue; once the
            thread is idle and unheld the host dispatches queued rows at once. */}
        {queuedTurns.length > 0 && (thread.queue_held || running) ? (
          <QueueBar
            thread={thread}
            queuedTurns={queuedTurns}
            onCommand={onCommand}
            onUploadAttachment={onUploadAttachment}
            onGetAttachment={onGetAttachment}
            attachments={attachments}
          />
        ) : null}
        <Composer
          key={thread.thread_id}
          thread={thread}
          descriptor={descriptor}
          running={running}
          followUpBehavior={followUpBehavior}
          onFollowUpChange={onFollowUpChange}
          onSubmit={onComposerSubmit}
          workspace={workspace}
          onUploadAttachment={onUploadAttachment}
          onGetAttachment={onGetAttachment}
          contextChips={contextChips}
        />
      </div>
    </section>
  );
}
