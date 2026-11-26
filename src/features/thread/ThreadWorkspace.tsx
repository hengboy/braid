import type { FollowUpBehavior } from "@braid/client-runtime";
import type {
  Approval,
  ApprovalOutcome,
  HostDescriptor,
  Thread,
  ThreadStatus,
  Turn,
  TurnHotSnapshot,
} from "@braid/protocol-ts";
import { useState } from "react";
import { ApprovalCard } from "@/components/agentic/approval-card";
import { MessageBubble } from "@/components/agentic/message-bubble";
import { BlobOutput, ToolTrace } from "@/components/agentic/tool-trace";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardHeader, CardTitle } from "@/components/ui/card";
import { cn } from "@/lib/utils";
import { Composer, type ComposerDraft } from "./Composer";

export type ThreadWorkspaceProps = {
  descriptor?: HostDescriptor;
  threads: Thread[];
  selectedThreadId: string | null;
  onSelectThread: (threadId: string) => void;
  selectedProjectId: string | null;
  onNewThread: () => void;
  thread?: Thread;
  turns: Turn[];
  queuedTurns: Turn[];
  approvals: Approval[];
  hot?: TurnHotSnapshot;
  activeTurn?: Turn;
  followUpBehavior: FollowUpBehavior;
  onFollowUpChange: (behavior: FollowUpBehavior) => void;
  onComposerSubmit: (draft: ComposerDraft) => void;
  onCommand: (command: Record<string, unknown>) => void;
  onGetBlob: (sha256: string) => Promise<Blob>;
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

function StatusBadge({ status }: { status: ThreadStatus }) {
  const descriptor = THREAD_STATUS[status] ?? THREAD_STATUS.unknown;
  return <Badge tone={descriptor.tone}>{descriptor.label}</Badge>;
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
 * Thread control column plus the interactive timeline, queue bar, approval
 * cards and Composer for the selected thread. Persisted turns render their
 * assistant text, reasoning summary and tool trace, while the hot snapshot
 * covers the turn that is still streaming.
 */
export function ThreadWorkspace(props: ThreadWorkspaceProps) {
  const {
    descriptor,
    threads,
    selectedThreadId,
    onSelectThread,
    selectedProjectId,
    onNewThread,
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
  } = props;

  const visibleThreads = selectedProjectId
    ? threads.filter((candidate) => candidate.project_id === selectedProjectId)
    : threads;

  /** Turn whose stop was already requested from the primary cancel action. */
  const [stoppingTurnId, setStoppingTurnId] = useState<string | null>(null);

  const running = Boolean(
    activeTurn ||
      (thread &&
        (thread.status === "working" ||
          thread.status === "preparing" ||
          thread.status === "waiting_approval")),
  );

  const cancelCommand = (holdQueue: boolean) => {
    if (!thread || !activeTurn) {
      return;
    }
    onCommand({
      method: "turn_cancel",
      thread_id: thread.thread_id,
      turn_id: activeTurn.turn_id,
      hold_queue: holdQueue,
    });
  };

  const cancelQueued = (queued: Turn) => {
    if (!thread) {
      return;
    }
    onCommand({
      method: "queued_turn_cancel",
      thread_id: thread.thread_id,
      turn_id: queued.turn_id,
    });
  };

  const resumeQueue = () => {
    if (!thread) {
      return;
    }
    onCommand({ method: "queue_resume", thread_id: thread.thread_id });
  };

  const respond = (approval: Approval, outcome: ApprovalOutcome) => {
    onCommand({
      method: "approval_respond",
      thread_id: approval.thread_id,
      approval_id: approval.approval_id,
      decision: { outcome, modified_input: null, answer: null },
    });
  };

  return (
    <section className="flex min-h-0 flex-1">
      <aside
        aria-label="Threads"
        className="flex w-60 shrink-0 flex-col gap-2 border-r border-border p-3"
      >
        <div className="flex items-center justify-between gap-2">
          <h2 className="text-xs font-semibold tracking-wide text-muted-foreground uppercase">
            Threads
          </h2>
          {selectedProjectId ? (
            <Button size="sm" onClick={onNewThread}>
              New Thread
            </Button>
          ) : null}
        </div>
        {visibleThreads.length === 0 ? (
          <p className="text-xs text-muted-foreground">No threads yet.</p>
        ) : (
          <ul className="flex flex-col gap-1">
            {visibleThreads.map((candidate) => (
              <li key={candidate.thread_id} className="flex flex-col gap-1">
                <button
                  type="button"
                  onClick={() => onSelectThread(candidate.thread_id)}
                  aria-current={
                    candidate.thread_id === selectedThreadId
                      ? "true"
                      : undefined
                  }
                  className={cn(
                    "w-full truncate rounded-md px-2 py-1 text-left text-sm",
                    "focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-accent",
                    candidate.thread_id === selectedThreadId
                      ? "bg-accent/10 font-medium text-foreground"
                      : "text-foreground hover:bg-surface-muted",
                  )}
                >
                  {candidate.title}
                </button>
                <div className="flex items-center gap-1 px-2">
                  <StatusBadge status={candidate.status} />
                  {candidate.queue_held ? (
                    <Badge tone="warning">Queue held</Badge>
                  ) : null}
                </div>
              </li>
            ))}
          </ul>
        )}
      </aside>

      <div className="flex min-h-0 min-w-0 flex-1 flex-col">
        {thread ? (
          <>
            <div className="flex items-center justify-between gap-2 border-b border-border px-4 py-2">
              <div className="flex items-center gap-2">
                <h1 className="text-sm font-semibold">{thread.title}</h1>
                <StatusBadge status={thread.status} />
              </div>
              <div className="flex items-center gap-2 text-xs text-muted-foreground">
                <span>{thread.provider}</span>
                <span>{thread.model}</span>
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

            <div className="flex min-h-0 flex-1 flex-col gap-2 overflow-y-auto p-4">
              {thread.status === "interrupted" ? (
                <Card className="border-warning/60 bg-warning-surface">
                  <CardHeader>
                    <CardTitle>Turn interrupted</CardTitle>
                  </CardHeader>
                  <CardContent>
                    The host restarted while this turn was running. Send a new
                    message to continue the thread.
                  </CardContent>
                </Card>
              ) : null}
              {thread.status === "auth_required" ? (
                <Card className="border-danger/60 bg-danger-surface">
                  <CardHeader>
                    <CardTitle>Provider sign-in required</CardTitle>
                  </CardHeader>
                  <CardContent>
                    Sign in to {thread.provider} on the host, then retry the
                    message.
                  </CardContent>
                </Card>
              ) : null}

              {turns.length === 0 && !hot ? (
                <p className="text-sm text-muted-foreground">
                  No messages yet. Start the conversation below.
                </p>
              ) : null}

              {turns.map((turn) => (
                <div key={turn.turn_id} className="flex flex-col gap-2">
                  <MessageBubble author="user" text={turn.user_message.text} />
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
                </div>
              ))}

              {hot ? (
                <div className="flex flex-col gap-2">
                  {hot.text || hot.reasoning ? (
                    <MessageBubble
                      author="assistant"
                      text={hot.text}
                      reasoning={hot.reasoning}
                    />
                  ) : null}
                  {hot.active_tools.length > 0 ? (
                    <ToolTrace tools={hot.active_tools} getBlob={onGetBlob} />
                  ) : null}
                  {hot.overflow_blob_sha256 ? (
                    <BlobOutput
                      sha256={hot.overflow_blob_sha256}
                      label="Show overflow output"
                      getBlob={onGetBlob}
                    />
                  ) : null}
                </div>
              ) : null}

              {approvals.map((approval) => (
                <ApprovalCard
                  key={approval.approval_id}
                  approval={approval}
                  onRespond={(outcome) => respond(approval, outcome)}
                />
              ))}
            </div>

            <div className="border-t border-border">
              {queuedTurns.length > 0 ? (
                <section aria-label="Queued turns" className="px-3 py-2">
                  <div className="flex items-center gap-2">
                    <span className="text-xs font-semibold text-foreground">
                      Queued
                    </span>
                    <Badge tone="info">{queuedTurns.length}</Badge>
                    {thread.queue_held ? (
                      <Button size="sm" variant="outline" onClick={resumeQueue}>
                        Resume queue
                      </Button>
                    ) : null}
                  </div>
                  <ul className="mt-1 flex flex-col gap-1">
                    {queuedTurns.map((queued) => (
                      <li
                        key={queued.turn_id}
                        className="flex items-center justify-between gap-2 rounded-md bg-surface-muted px-2 py-1"
                      >
                        <span className="truncate text-xs text-foreground">
                          {queued.user_message.text}
                        </span>
                        <Button
                          size="sm"
                          variant="ghost"
                          onClick={() => cancelQueued(queued)}
                        >
                          Cancel
                        </Button>
                      </li>
                    ))}
                  </ul>
                </section>
              ) : null}

              <Composer
                key={thread.thread_id}
                thread={thread}
                descriptor={descriptor}
                running={running}
                followUpBehavior={followUpBehavior}
                onFollowUpChange={onFollowUpChange}
                onSubmit={onComposerSubmit}
              />
            </div>
          </>
        ) : (
          <div className="flex flex-1 items-center justify-center p-6">
            <p className="text-sm text-muted-foreground">
              Select or create a thread to begin.
            </p>
          </div>
        )}
      </div>
    </section>
  );
}
