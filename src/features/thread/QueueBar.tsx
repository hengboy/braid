import type { AttachmentInfo, Thread, Turn } from "@braid/protocol-ts";
import {
  ArrowDown,
  ArrowUp,
  Check,
  CornerUpRight,
  Paperclip,
  Pencil,
  Trash2,
  X,
} from "lucide-react";
import { useRef, useState } from "react";
import { AttachmentChip } from "@/components/agentic/attachment-chip";
import { CopyButton } from "@/components/agentic/copy-button";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { describeError, failureOf } from "@/lib/errors";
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
 * The queue of a thread: every queued turn can be edited, cancelled, reordered
 * and promoted to a steer, and a held queue can be resumed. Attachments are
 * carried through inline edits by id and rendered as previewable chips.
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
  const [editingTurnId, setEditingTurnId] = useState<string | null>(null);
  const [draft, setDraft] = useState<Draft>({ text: "", attachments: [] });
  const [uploadError, setUploadError] = useState<string | null>(null);
  /** Failure of the pending inline edit; the draft stays until it succeeds. */
  const [saveError, setSaveError] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);
  const fileInput = useRef<HTMLInputElement | null>(null);

  if (queuedTurns.length === 0) {
    return null;
  }

  const known = new Map(
    (attachments ?? []).map(
      (attachment) => [attachment.attachment_id, attachment] as const,
    ),
  );
  const interruptAndRun = supportsActiveSteering === false;
  const promoteLabel = interruptAndRun
    ? "Interrupt & run now"
    : "Promote to steer";
  const promoteTitle = interruptAndRun
    ? runningSubagents > 0
      ? `Interrupt & run now: stops the current turn and ${runningSubagents} running ${runningSubagents === 1 ? "subagent" : "subagents"}`
      : "Interrupt & run now: stops the current turn"
    : "Promote to steer";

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
      setSaveError("Enter a message before saving the queued turn.");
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
      const failure = failureOf(result);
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
        setUploadError("Could not upload the attachment.");
      });
  };

  const reorder = (ordered: Turn[]) => {
    onCommand({
      method: "queued_turn_reorder",
      thread_id: thread.thread_id,
      ordered_turn_ids: ordered.map((turn) => turn.turn_id),
    });
  };

  const move = (from: number, to: number) => {
    if (to < 0 || to >= queuedTurns.length) {
      return;
    }
    const ordered = queuedTurns.slice();
    const [moved] = ordered.splice(from, 1);
    if (!moved) {
      return;
    }
    ordered.splice(to, 0, moved);
    reorder(ordered);
  };

  /** Drops a dragged turn onto the position of the item it was released over. */
  const drop = (targetIndex: number, dataTransfer: DataTransfer) => {
    const draggedId = dataTransfer.getData("text/plain");
    const from = queuedTurns.findIndex((turn) => turn.turn_id === draggedId);
    if (from < 0 || from === targetIndex) {
      return;
    }
    const ordered = queuedTurns.slice();
    const [moved] = ordered.splice(from, 1);
    if (!moved) {
      return;
    }
    ordered.splice(targetIndex, 0, moved);
    reorder(ordered);
  };

  return (
    <section
      aria-label="Queued turns"
      className="mx-auto mb-1 flex w-full max-w-3xl flex-col rounded-xl border border-border/70 bg-surface-muted/40 px-2 py-1.5"
    >
      <div className="flex items-center gap-1.5 px-1 pb-1">
        <span className="text-[0.7rem] font-medium tracking-wide text-muted-foreground uppercase">
          Queued
        </span>
        <Badge tone="info">{queuedTurns.length}</Badge>
        {thread.queue_held ? (
          <Button
            size="sm"
            variant="ghost"
            className={cn(ROW_ACTION, "ml-auto")}
            aria-label="Resume queue"
            title="Resume queue"
            onClick={() =>
              onCommand({
                method: "queue_resume",
                thread_id: thread.thread_id,
              })
            }
          >
            <CornerUpRight aria-hidden="true" className="size-3.5" />
          </Button>
        ) : null}
      </div>

      <ul className="flex flex-col">
        {queuedTurns.map((turn, index) => {
          const editing = editingTurnId === turn.turn_id;
          return (
            <li
              key={turn.turn_id}
              draggable={!editing}
              onDragStart={(event) => {
                event.dataTransfer.setData("text/plain", turn.turn_id);
                event.dataTransfer.effectAllowed = "move";
              }}
              onDragOver={(event) => {
                event.preventDefault();
                event.dataTransfer.dropEffect = "move";
              }}
              onDrop={(event) => {
                event.preventDefault();
                drop(index, event.dataTransfer);
              }}
              className="flex flex-col gap-1 rounded-lg px-1 py-1 transition-colors hover:bg-surface-muted/60"
            >
              {editing ? (
                <div className="flex flex-col gap-1.5 py-0.5">
                  <textarea
                    aria-label="Queued message"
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
                          aria-label="Attach file to queued message"
                          className="sr-only"
                          onChange={(event) => void upload(event.target.files)}
                        />
                        <Button
                          size="sm"
                          variant="ghost"
                          className={ROW_ACTION}
                          aria-label="Add attachment"
                          title="Attach file"
                          onClick={() => fileInput.current?.click()}
                        >
                          <Paperclip aria-hidden="true" className="size-3.5" />
                        </Button>
                      </>
                    ) : null}
                    <div className="ml-auto flex items-center gap-1">
                      <Button
                        size="sm"
                        variant="ghost"
                        className={ROW_ACTION}
                        disabled={saving}
                        aria-label="Save"
                        title="Save"
                        onClick={() => void save(turn)}
                      >
                        <Check aria-hidden="true" className="size-3.5" />
                      </Button>
                      <Button
                        size="sm"
                        variant="ghost"
                        className={ROW_ACTION}
                        aria-label="Cancel editing"
                        title="Cancel editing"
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
                        label="Copy queued message"
                        iconOnly
                        className={ROW_ACTION}
                      />
                    ) : null}
                    <Button
                      size="sm"
                      variant="ghost"
                      className={ROW_ACTION}
                      aria-label="Edit"
                      title="Edit"
                      onClick={() => startEditing(turn)}
                    >
                      <Pencil aria-hidden="true" className="size-3.5" />
                    </Button>
                    {index > 0 ? (
                      <Button
                        size="sm"
                        variant="ghost"
                        className={ROW_ACTION}
                        aria-label="Move up"
                        title="Move up"
                        onClick={() => move(index, index - 1)}
                      >
                        <ArrowUp aria-hidden="true" className="size-3.5" />
                      </Button>
                    ) : null}
                    {index < queuedTurns.length - 1 ? (
                      <Button
                        size="sm"
                        variant="ghost"
                        className={ROW_ACTION}
                        aria-label="Move down"
                        title="Move down"
                        onClick={() => move(index, index + 1)}
                      >
                        <ArrowDown aria-hidden="true" className="size-3.5" />
                      </Button>
                    ) : null}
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
                      <CornerUpRight aria-hidden="true" className="size-3.5" />
                    </Button>
                    <Button
                      size="sm"
                      variant="ghost"
                      className={cn(ROW_ACTION, "hover:text-danger")}
                      aria-label="Delete"
                      title="Delete queued message"
                      onClick={() =>
                        onCommand({
                          method: "queued_turn_cancel",
                          thread_id: thread.thread_id,
                          turn_id: turn.turn_id,
                        })
                      }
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
  );
}
