import type { AttachmentInfo, Thread, Turn } from "@braid/protocol-ts";
import {
  ArrowDown,
  ArrowUp,
  Check,
  CornerRightUp,
  GripVertical,
  LoaderCircle,
  Paperclip,
  Pencil,
  Play,
  Trash2,
  X,
} from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { AttachmentChip } from "@/components/agentic/attachment-chip";
import { CopyButton } from "@/components/agentic/copy-button";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Dialog } from "@/components/ui/dialog";
import { describeError, failureOf } from "@/lib/errors";
import { useT } from "@/lib/i18n";
import { cn } from "@/lib/utils";

export type QueueBarProps = {
  thread: Thread;
  queuedTurns: Turn[];
  onCommand: (command: Record<string, unknown>) => unknown;
  /** Uploads one file and returns the persisted attachment metadata. */
  onUploadAttachment?: (file: File) => Promise<AttachmentInfo>;
  /** Downloads one attachment for preview and download chips. */
  onGetAttachment?: (attachmentId: string) => Promise<Blob>;
  /** Opens one attachment preview in a right-pane tab. */
  onOpenAttachment?: (attachment: AttachmentInfo) => void;
  /** Attachment metadata already known for the queued turns. */
  attachments?: AttachmentInfo[];
  /**
   * Whether the active provider merges a queued message into the running turn.
   * When false the promote action interrupts and restarts the current turn.
   */
  supportsActiveSteering?: boolean;
  /** Live child runs an interrupt-and-run action also stops. */
  runningSubagents?: number;
};

type Draft = { text: string; attachments: AttachmentInfo[] };

function placeholderAttachment(id: string): AttachmentInfo {
  return {
    attachment_id: id,
    thread_id: "",
    name: id,
    mime_type: "application/octet-stream",
    size_bytes: 0,
    sha256: "",
    created_at: 0,
  };
}

/**
 * Compact muted styling shared by the queue row actions so every affordance
 * reads as secondary metadata rather than another bordered control. Actions are
 * icon-only, sized to one row height and keep an accessible label and title.
 */
const ROW_ACTION =
  "size-6 shrink-0 px-0 text-muted-foreground hover:bg-surface-raised hover:text-foreground";

/**
 * The queue of a thread: every queued turn can be edited, reordered and
 * promoted to a steer, confirmed before deletion, and a held queue can be
 * resumed. Reordering is optimistic: rows move immediately, the host reorder is
 * saved with a visible saving/saved status, and a failure rolls the order back
 * with a retryable error. Rows reorder by dragging the left handle, by the
 * hover/focus move buttons, or with Alt+Arrow keys. Attachments are carried
 * through inline edits by id and rendered as previewable chips.
 */
export function QueueBar({
  thread,
  queuedTurns,
  onCommand,
  onUploadAttachment,
  onGetAttachment,
  onOpenAttachment,
  attachments,
  supportsActiveSteering = true,
  runningSubagents = 0,
}: QueueBarProps) {
  const t = useT();
  const [editingTurnId, setEditingTurnId] = useState<string | null>(null);
  const [draft, setDraft] = useState<Draft>({ text: "", attachments: [] });
  const [uploadError, setUploadError] = useState<string | null>(null);
  /** Failure of the pending inline edit; the draft stays until it succeeds. */
  const [saveError, setSaveError] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);
  const fileInput = useRef<HTMLInputElement | null>(null);
  const sectionRef = useRef<HTMLElement | null>(null);
  const pendingFocusId = useRef<string | null>(null);
  const savedTimer = useRef<ReturnType<typeof setTimeout> | null>(null);
  const [optimisticOrder, setOptimisticOrder] = useState<string[] | null>(null);
  const [syncing, setSyncing] = useState(false);
  const [saved, setSaved] = useState(false);
  const [orderError, setOrderError] = useState<string | null>(null);
  const [lastAttempt, setLastAttempt] = useState<string[] | null>(null);
  const [draggingId, setDraggingId] = useState<string | null>(null);
  const [dropTarget, setDropTarget] = useState<{
    turnId: string;
    after: boolean;
  } | null>(null);
  const [deleteTurnId, setDeleteTurnId] = useState<string | null>(null);

  const turnsById = new Map(
    queuedTurns.map((turn) => [turn.turn_id, turn] as const),
  );
  const displayedTurns = optimisticOrder
    ? [
        ...optimisticOrder
          .map((id) => turnsById.get(id))
          .filter((turn): turn is Turn => Boolean(turn)),
        ...queuedTurns.filter(
          (turn) => !optimisticOrder.includes(turn.turn_id),
        ),
      ]
    : queuedTurns;
  const displayedOrderKey = displayedTurns
    .map((turn) => turn.turn_id)
    .join("|");
  const deleteTarget = deleteTurnId
    ? (turnsById.get(deleteTurnId) ?? null)
    : null;

  useEffect(() => {
    if (!optimisticOrder) {
      return;
    }
    const currentIds = queuedTurns.map((turn) => turn.turn_id);
    const present = optimisticOrder.filter((id) => currentIds.includes(id));
    if (present.length < 2) {
      setOptimisticOrder(null);
      return;
    }
    // The host has applied the reorder once the rows still in the queue appear
    // in the optimistic relative order, even if the queue gained or lost other
    // rows while the command was in flight.
    const currentRelevant = currentIds.filter((id) => present.includes(id));
    const matched = present.every((id, index) => currentRelevant[index] === id);
    if (matched) {
      setOptimisticOrder(null);
    }
  }, [optimisticOrder, queuedTurns]);

  useEffect(() => {
    if (queuedTurns.length < 2 && (orderError || lastAttempt)) {
      setOrderError(null);
      setLastAttempt(null);
    }
  }, [queuedTurns.length, orderError, lastAttempt]);

  useEffect(() => {
    if (
      deleteTurnId &&
      !queuedTurns.some((turn) => turn.turn_id === deleteTurnId)
    ) {
      setDeleteTurnId(null);
    }
  }, [deleteTurnId, queuedTurns]);

  useEffect(() => {
    const id = pendingFocusId.current;
    if (!id) {
      return;
    }
    pendingFocusId.current = null;
    const section = sectionRef.current;
    if (!section) {
      return;
    }
    const row = Array.from(
      section.querySelectorAll<HTMLElement>("[data-queue-turn-id]"),
    ).find((candidate) => candidate.dataset.queueTurnId === id);
    row?.focus();
  }, [displayedOrderKey]);

  useEffect(
    () => () => {
      if (savedTimer.current) {
        clearTimeout(savedTimer.current);
      }
    },
    [],
  );

  if (queuedTurns.length === 0) {
    return null;
  }

  const known = new Map(
    (attachments ?? []).map(
      (attachment) => [attachment.attachment_id, attachment] as const,
    ),
  );
  const interruptAndRun = supportsActiveSteering === false;
  const promoteLabel = t(
    interruptAndRun ? "Interrupt & run now" : "Promote to steer",
  );
  const promoteTitle = interruptAndRun
    ? runningSubagents > 0
      ? runningSubagents === 1
        ? t(
            "Interrupt & run now: stops the current turn and {count} running subagent",
            { count: runningSubagents },
          )
        : t(
            "Interrupt & run now: stops the current turn and {count} running subagents",
            { count: runningSubagents },
          )
      : t("Interrupt & run now: stops the current turn")
    : t("Promote to steer");

  const startEditing = (turn: Turn) => {
    setUploadError(null);
    setSaveError(null);
    setSaving(false);
    setEditingTurnId(turn.turn_id);
    setDraft({
      text: turn.user_message.text,
      attachments: turn.user_message.attachments.map(
        (id) => known.get(id) ?? placeholderAttachment(id),
      ),
    });
  };

  const stopEditing = () => {
    setEditingTurnId(null);
    setUploadError(null);
    setSaveError(null);
    setSaving(false);
  };

  /**
   * Saves one inline edit. A blank draft is refused locally, and edit mode only
   * closes once the host accepted the command; a failure keeps the draft and
   * reports the host message so the operator can retry it.
   */
  const save = async (turn: Turn) => {
    const text = draft.text.trim();
    if (!text) {
      setSaveError(t("Enter a message before saving the queued turn."));
      return;
    }
    setSaving(true);
    setSaveError(null);
    try {
      const result = await onCommand({
        method: "queued_turn_edit",
        thread_id: thread.thread_id,
        turn_id: turn.turn_id,
        message: {
          text,
          attachments: draft.attachments.map(
            (attachment) => attachment.attachment_id,
          ),
        },
      });
      const failure = failureOf(result, t);
      if (failure) {
        setSaveError(failure);
        return;
      }
      stopEditing();
    } catch (error: unknown) {
      setSaveError(describeError(error));
    } finally {
      setSaving(false);
    }
  };

  const upload = (files: FileList | null) => {
    const input = fileInput.current;
    // Clear the input before the upload settles so picking the same file twice
    // still fires a change event; the picker is never left with a stale value.
    if (input) {
      input.value = "";
    }
    const file = files?.[0];
    if (!file || !onUploadAttachment) {
      return;
    }
    setUploadError(null);
    void onUploadAttachment(file)
      .then((uploaded) => {
        setDraft((current) => ({
          ...current,
          attachments: [...current.attachments, uploaded],
        }));
      })
      .catch(() => {
        setUploadError(t("Could not upload the attachment."));
      });
  };

  const clearSavedTimer = () => {
    if (savedTimer.current) {
      clearTimeout(savedTimer.current);
      savedTimer.current = null;
    }
  };

  /**
   * Applies an order immediately and saves it. A failure rolls the displayed
   * order back to the host order and keeps the attempt for retrying.
   */
  const submitOrder = async (orderedIds: string[]) => {
    if (syncing || orderedIds.length < 2) {
      return;
    }
    setOptimisticOrder(orderedIds);
    setLastAttempt(orderedIds);
    setOrderError(null);
    clearSavedTimer();
    setSaved(false);
    setSyncing(true);
    try {
      const result = await onCommand({
        method: "queued_turn_reorder",
        thread_id: thread.thread_id,
        ordered_turn_ids: orderedIds,
      });
      const failure = failureOf(result, t);
      if (failure) {
        setOptimisticOrder(null);
        setOrderError(failure);
        return;
      }
      setSaved(true);
      clearSavedTimer();
      savedTimer.current = setTimeout(() => {
        savedTimer.current = null;
        setSaved(false);
      }, 2000);
    } catch (error: unknown) {
      setOptimisticOrder(null);
      setOrderError(describeError(error));
    } finally {
      setSyncing(false);
    }
  };

  /** Moves one displayed row to another position and submits the new order. */
  const move = (from: number, to: number) => {
    if (syncing || to < 0 || to >= displayedTurns.length) {
      return;
    }
    const ordered = displayedTurns.slice();
    const [moved] = ordered.splice(from, 1);
    if (!moved) {
      return;
    }
    ordered.splice(to, 0, moved);
    void submitOrder(ordered.map((turn) => turn.turn_id));
  };

  /** Drops a dragged turn before or after the row it was released over. */
  const drop = (targetId: string, after: boolean) => {
    if (!draggingId || syncing || draggingId === targetId) {
      return;
    }
    const ordered = displayedTurns
      .map((turn) => turn.turn_id)
      .filter((id) => id !== draggingId);
    const targetIndex = ordered.indexOf(targetId);
    const dragged = turnsById.get(draggingId);
    if (targetIndex < 0 || !dragged) {
      return;
    }
    ordered.splice(after ? targetIndex + 1 : targetIndex, 0, draggingId);
    const currentIds = displayedTurns.map((turn) => turn.turn_id);
    if (ordered.every((id, index) => id === currentIds[index])) {
      return;
    }
    void submitOrder(ordered);
  };

  /** Retries the last failed order against the current queued turns. */
  const retryOrder = () => {
    if (!lastAttempt) {
      return;
    }
    const attempted = new Set(lastAttempt);
    const orderedIds = [
      ...lastAttempt.filter((id) => turnsById.has(id)),
      ...queuedTurns
        .filter((turn) => !attempted.has(turn.turn_id))
        .map((turn) => turn.turn_id),
    ];
    void submitOrder(orderedIds);
  };

  return (
    <>
      <section
        ref={sectionRef}
        aria-label={t("Queued turns")}
        aria-busy={syncing}
        className="mx-auto mb-1 flex w-full max-w-3xl flex-col rounded-xl border border-border/70 bg-surface-muted/40 px-2 py-1.5"
      >
        <div className="flex items-center gap-1.5 px-1 pb-1">
          <span className="text-[0.7rem] font-medium tracking-wide text-muted-foreground uppercase">
            {t("Queued")}
          </span>
          <Badge tone="info">{queuedTurns.length}</Badge>
          {syncing || saved ? (
            <span
              role="status"
              className="flex items-center gap-1 text-xs text-muted-foreground"
            >
              {syncing ? (
                <>
                  <LoaderCircle
                    aria-hidden="true"
                    className="size-3.5 animate-spin"
                  />
                  {t("Saving order…")}
                </>
              ) : (
                t("Order saved")
              )}
            </span>
          ) : null}
          {thread.queue_held ? (
            <Button
              size="sm"
              variant="ghost"
              className={cn(ROW_ACTION, "ml-auto")}
              aria-label={t("Resume queue")}
              title={t("Resume queue")}
              onClick={() =>
                onCommand({
                  method: "queue_resume",
                  thread_id: thread.thread_id,
                })
              }
            >
              <Play aria-hidden="true" className="size-3.5" />
            </Button>
          ) : null}
        </div>

        {orderError ? (
          <div
            role="alert"
            className="mx-1 mb-1 flex items-center gap-2 rounded-md border border-danger/40 bg-danger/10 px-2 py-1 text-xs text-danger"
          >
            <span className="min-w-0 flex-1 truncate">
              {t("Order not saved: {error}", { error: orderError })}
            </span>
            {lastAttempt ? (
              <Button size="sm" variant="outline" onClick={retryOrder}>
                {t("Retry")}
              </Button>
            ) : null}
          </div>
        ) : null}

        <ul className={cn("flex flex-col", syncing && "opacity-60")}>
          {displayedTurns.map((turn, index) => {
            const editing = editingTurnId === turn.turn_id;
            return (
              <li
                key={turn.turn_id}
                tabIndex={editing ? -1 : 0}
                data-queue-turn-id={turn.turn_id}
                onKeyDown={(event) => {
                  if (editing || syncing || !event.altKey) {
                    return;
                  }
                  if (event.key !== "ArrowUp" && event.key !== "ArrowDown") {
                    return;
                  }
                  const to = index + (event.key === "ArrowUp" ? -1 : 1);
                  if (to < 0 || to >= displayedTurns.length) {
                    return;
                  }
                  event.preventDefault();
                  pendingFocusId.current = turn.turn_id;
                  move(index, to);
                }}
                onDragOver={(event) => {
                  if (!draggingId || syncing) {
                    return;
                  }
                  event.preventDefault();
                  event.dataTransfer.dropEffect = "move";
                  if (draggingId === turn.turn_id) {
                    setDropTarget(null);
                    return;
                  }
                  const rect = event.currentTarget.getBoundingClientRect();
                  const after = event.clientY > rect.top + rect.height / 2;
                  setDropTarget((current) =>
                    current?.turnId === turn.turn_id && current.after === after
                      ? current
                      : { turnId: turn.turn_id, after },
                  );
                }}
                onDrop={(event) => {
                  if (!draggingId || syncing) {
                    return;
                  }
                  event.preventDefault();
                  const rect = event.currentTarget.getBoundingClientRect();
                  const after =
                    dropTarget?.turnId === turn.turn_id
                      ? dropTarget.after
                      : event.clientY > rect.top + rect.height / 2;
                  drop(turn.turn_id, after);
                  setDraggingId(null);
                  setDropTarget(null);
                }}
                className={cn(
                  "group/queue-row relative flex flex-col gap-1 rounded-lg px-1 py-1 transition-colors hover:bg-surface-muted/60",
                  "focus-visible:outline-2 focus-visible:outline-offset-[-2px] focus-visible:outline-focus",
                  draggingId === turn.turn_id && "opacity-50",
                  dropTarget?.turnId === turn.turn_id &&
                    (dropTarget.after
                      ? "after:absolute after:inset-x-1 after:-bottom-px after:h-0.5 after:rounded-full after:bg-accent"
                      : "before:absolute before:inset-x-1 before:-top-px before:h-0.5 before:rounded-full before:bg-accent"),
                )}
              >
                {editing ? (
                  <div className="flex flex-col gap-1.5 py-0.5">
                    <textarea
                      aria-label={t("Queued message")}
                      className={cn(
                        "min-h-16 w-full resize-y rounded-lg border border-border/70 bg-surface/60 px-2.5 py-1.5 text-sm text-foreground transition-colors",
                        "hover:border-border-strong",
                        "focus-visible:border-accent focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus",
                        "aria-invalid:border-danger aria-invalid:focus-visible:outline-danger",
                        "disabled:cursor-not-allowed disabled:opacity-45",
                      )}
                      value={draft.text}
                      onChange={(event) =>
                        setDraft((current) => ({
                          ...current,
                          text: event.target.value,
                        }))
                      }
                    />
                    <div className="flex items-center gap-1">
                      {onUploadAttachment ? (
                        <>
                          <input
                            ref={fileInput}
                            type="file"
                            aria-label={t("Attach file to queued message")}
                            className="sr-only"
                            onChange={(event) =>
                              void upload(event.target.files)
                            }
                          />
                          <Button
                            size="sm"
                            variant="ghost"
                            className={ROW_ACTION}
                            aria-label={t("Add attachment")}
                            title={t("Attach file")}
                            onClick={() => fileInput.current?.click()}
                          >
                            <Paperclip
                              aria-hidden="true"
                              className="size-3.5"
                            />
                          </Button>
                        </>
                      ) : null}
                      <div className="ml-auto flex items-center gap-1">
                        <Button
                          size="sm"
                          variant="ghost"
                          className={ROW_ACTION}
                          disabled={saving}
                          aria-label={t("Save")}
                          title={t("Save")}
                          onClick={() => void save(turn)}
                        >
                          <Check aria-hidden="true" className="size-3.5" />
                        </Button>
                        <Button
                          size="sm"
                          variant="ghost"
                          className={ROW_ACTION}
                          aria-label={t("Cancel editing")}
                          title={t("Cancel editing")}
                          onClick={stopEditing}
                        >
                          <X aria-hidden="true" className="size-3.5" />
                        </Button>
                      </div>
                    </div>
                    {draft.attachments.length > 0 && onGetAttachment ? (
                      <div className="flex flex-wrap items-center gap-1">
                        {draft.attachments.map((attachment) => (
                          <AttachmentChip
                            key={attachment.attachment_id}
                            attachment={attachment}
                            getBlob={onGetAttachment}
                            onOpenAttachment={onOpenAttachment}
                            onRemove={(target) =>
                              setDraft((current) => ({
                                ...current,
                                attachments: current.attachments.filter(
                                  (candidate) =>
                                    candidate.attachment_id !==
                                    target.attachment_id,
                                ),
                              }))
                            }
                          />
                        ))}
                      </div>
                    ) : null}
                    {saveError ? (
                      <p className="text-xs text-danger" role="alert">
                        {saveError}
                      </p>
                    ) : null}
                    {uploadError ? (
                      <p className="text-xs text-danger" role="alert">
                        {uploadError}
                      </p>
                    ) : null}
                  </div>
                ) : (
                  <div className="flex items-center gap-1.5">
                    <span
                      draggable={!editing && !syncing}
                      onDragStart={(event) => {
                        if (syncing) {
                          event.preventDefault();
                          return;
                        }
                        event.dataTransfer.setData("text/plain", turn.turn_id);
                        event.dataTransfer.effectAllowed = "move";
                        setDraggingId(turn.turn_id);
                        setDropTarget(null);
                      }}
                      onDragEnd={() => {
                        setDraggingId(null);
                        setDropTarget(null);
                      }}
                      title={t("Drag to reorder")}
                      aria-hidden="true"
                      className="flex shrink-0 cursor-grab items-center text-muted-foreground active:cursor-grabbing"
                    >
                      <GripVertical aria-hidden="true" className="size-3.5" />
                    </span>
                    <span className="min-w-0 flex-1 truncate text-xs text-foreground">
                      {turn.user_message.text}
                    </span>
                    {onGetAttachment
                      ? turn.user_message.attachments.map((id) => (
                          <AttachmentChip
                            key={id}
                            attachment={
                              known.get(id) ?? placeholderAttachment(id)
                            }
                            getBlob={onGetAttachment}
                            onOpenAttachment={onOpenAttachment}
                          />
                        ))
                      : null}
                    <div className="flex shrink-0 items-center gap-0.5">
                      {turn.user_message.text ? (
                        <CopyButton
                          text={turn.user_message.text}
                          label={t("Copy queued message")}
                          iconOnly
                          className={ROW_ACTION}
                        />
                      ) : null}
                      <Button
                        size="sm"
                        variant="ghost"
                        className={ROW_ACTION}
                        aria-label={t("Edit")}
                        title={t("Edit")}
                        onClick={() => startEditing(turn)}
                      >
                        <Pencil aria-hidden="true" className="size-3.5" />
                      </Button>
                      <div className="flex shrink-0 items-center gap-0.5 opacity-0 transition-opacity group-hover/queue-row:opacity-100 group-focus-within:opacity-100">
                        {index > 0 ? (
                          <Button
                            size="sm"
                            variant="ghost"
                            className={ROW_ACTION}
                            disabled={syncing}
                            aria-label={t("Move up")}
                            title={t("Move up")}
                            onClick={() => move(index, index - 1)}
                          >
                            <ArrowUp aria-hidden="true" className="size-3.5" />
                          </Button>
                        ) : null}
                        {index < displayedTurns.length - 1 ? (
                          <Button
                            size="sm"
                            variant="ghost"
                            className={ROW_ACTION}
                            disabled={syncing}
                            aria-label={t("Move down")}
                            title={t("Move down")}
                            onClick={() => move(index, index + 1)}
                          >
                            <ArrowDown
                              aria-hidden="true"
                              className="size-3.5"
                            />
                          </Button>
                        ) : null}
                      </div>
                      <Button
                        size="sm"
                        variant="ghost"
                        className={ROW_ACTION}
                        aria-label={promoteLabel}
                        title={promoteTitle}
                        onClick={() =>
                          onCommand({
                            method: "queued_turn_promote_to_steer",
                            thread_id: thread.thread_id,
                            turn_id: turn.turn_id,
                          })
                        }
                      >
                        <CornerRightUp
                          aria-hidden="true"
                          className="size-3.5"
                        />
                      </Button>
                      <Button
                        size="sm"
                        variant="ghost"
                        className={cn(ROW_ACTION, "hover:text-danger")}
                        aria-label={t("Delete")}
                        title={t("Delete queued message")}
                        onClick={() => setDeleteTurnId(turn.turn_id)}
                      >
                        <Trash2 aria-hidden="true" className="size-3.5" />
                      </Button>
                    </div>
                  </div>
                )}
              </li>
            );
          })}
        </ul>
      </section>
      <Dialog
        open={deleteTarget !== null}
        onOpenChange={(open) => {
          if (!open) {
            setDeleteTurnId(null);
          }
        }}
        title={t("Delete queued message")}
        description={t(
          "This message is still waiting in the queue. Deleting it will not send it, and this cannot be undone.",
        )}
      >
        {deleteTarget ? (
          <>
            <p className="max-h-24 overflow-y-auto break-words whitespace-pre-wrap rounded-md border border-border bg-surface/60 px-2 py-1.5 text-xs text-foreground">
              {deleteTarget.user_message.text}
            </p>
            <div className="mt-3 flex justify-end gap-1.5">
              <Button
                size="sm"
                variant="outline"
                onClick={() => setDeleteTurnId(null)}
              >
                {t("Cancel")}
              </Button>
              <Button
                size="sm"
                variant="danger"
                onClick={() => {
                  setDeleteTurnId(null);
                  void onCommand({
                    method: "queued_turn_cancel",
                    thread_id: thread.thread_id,
                    turn_id: deleteTarget.turn_id,
                  });
                }}
              >
                {t("Delete message")}
              </Button>
            </div>
          </>
        ) : null}
      </Dialog>
    </>
  );
}
