import type { AttachmentInfo, Thread, Turn } from "@braid/protocol-ts";
import { useRef, useState } from "react";
import { AttachmentChip } from "@/components/agentic/attachment-chip";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { cn } from "@/lib/utils";

export type QueueBarProps = {
  thread: Thread;
  queuedTurns: Turn[];
  onCommand: (command: Record<string, unknown>) => unknown;
  /** Uploads one file and returns the persisted attachment metadata. */
  onUploadAttachment?: (file: File) => Promise<AttachmentInfo>;
  /** Downloads one attachment for preview and download chips. */
  onGetAttachment?: (attachmentId: string) => Promise<Blob>;
  /** Attachment metadata already known for the queued turns. */
  attachments?: AttachmentInfo[];
};

type Draft = { text: string; attachments: AttachmentInfo[] };

function asRecord(value: unknown): Record<string, unknown> | null {
  return typeof value === "object" && value !== null && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : null;
}

function messageOf(error: unknown): string {
  if (error instanceof Error && error.message) {
    return error.message;
  }
  const message = asRecord(error)?.message;
  return typeof message === "string" && message.length > 0
    ? message
    : String(error);
}

/** Reads the structured failure a command result carries, if any. */
function failureOf(value: unknown): string | null {
  const record = asRecord(value);
  if (!record) {
    return null;
  }
  const nested = asRecord(record.error);
  const message = typeof nested?.message === "string" ? nested.message : null;
  const code = typeof nested?.code === "string" ? nested.code : null;
  const rejected = record.ok === false || record.status === "failed";
  if (!message && !code && !rejected) {
    return null;
  }
  return message ?? code ?? "The host rejected the command.";
}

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
 * reads as secondary metadata rather than another bordered control.
 */
const ROW_ACTION =
  "h-6 px-1.5 text-xs font-normal text-muted-foreground hover:text-foreground";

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
  attachments,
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
      setSaveError(messageOf(error));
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
      className="flex flex-col gap-2 rounded-card border border-border/70 bg-surface-muted/40 px-3 py-2"
    >
      <div className="flex items-center gap-2">
        <span className="text-[0.7rem] font-medium tracking-wide text-muted-foreground uppercase">
          Queued
        </span>
        <Badge tone="info">{queuedTurns.length}</Badge>
        {thread.queue_held ? (
          <Button
            size="sm"
            variant="ghost"
            className={ROW_ACTION}
            onClick={() =>
              onCommand({
                method: "queue_resume",
                thread_id: thread.thread_id,
              })
            }
          >
            Resume queue
          </Button>
        ) : null}
      </div>

      <ul className="flex flex-col gap-1">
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
              className="flex flex-col gap-1 rounded-lg px-2 py-1.5 transition-colors hover:bg-surface-muted/60"
            >
              {editing ? (
                <div className="flex flex-col gap-1.5">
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
                  <div className="flex flex-wrap items-center gap-2">
                    {onUploadAttachment ? (
                      <input
                        ref={fileInput}
                        type="file"
                        aria-label="Attach file to queued message"
                        className="text-xs"
                        onChange={(event) => void upload(event.target.files)}
                      />
                    ) : null}
                    <Button
                      size="sm"
                      disabled={saving}
                      onClick={() => void save(turn)}
                    >
                      Save
                    </Button>
                    <Button
                      size="sm"
                      variant="ghost"
                      className={ROW_ACTION}
                      onClick={stopEditing}
                    >
                      Cancel editing
                    </Button>
                  </div>
                  {draft.attachments.length > 0 && onGetAttachment ? (
                    <div className="flex flex-col gap-1">
                      {draft.attachments.map((attachment) => (
                        <span
                          key={attachment.attachment_id}
                          className="flex items-center gap-2"
                        >
                          <AttachmentChip
                            attachment={attachment}
                            getBlob={onGetAttachment}
                          />
                          <Button
                            size="sm"
                            variant="ghost"
                            className={ROW_ACTION}
                            onClick={() =>
                              setDraft((current) => ({
                                ...current,
                                attachments: current.attachments.filter(
                                  (candidate) =>
                                    candidate.attachment_id !==
                                    attachment.attachment_id,
                                ),
                              }))
                            }
                          >
                            Remove
                          </Button>
                        </span>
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
                <div className="flex items-center justify-between gap-2">
                  <span className="truncate text-xs text-foreground">
                    {turn.user_message.text}
                  </span>
                  <div className="flex items-center gap-1">
                    {onGetAttachment
                      ? turn.user_message.attachments.map((id) => (
                          <AttachmentChip
                            key={id}
                            attachment={
                              known.get(id) ?? placeholderAttachment(id)
                            }
                            getBlob={onGetAttachment}
                          />
                        ))
                      : null}
                    <Button
                      size="sm"
                      variant="ghost"
                      className={ROW_ACTION}
                      onClick={() => startEditing(turn)}
                    >
                      Edit
                    </Button>
                    <Button
                      size="sm"
                      variant="ghost"
                      className={ROW_ACTION}
                      onClick={() =>
                        onCommand({
                          method: "queued_turn_cancel",
                          thread_id: thread.thread_id,
                          turn_id: turn.turn_id,
                        })
                      }
                    >
                      Cancel
                    </Button>
                    {index > 0 ? (
                      <Button
                        size="sm"
                        variant="ghost"
                        className={ROW_ACTION}
                        onClick={() => move(index, index - 1)}
                      >
                        Move up
                      </Button>
                    ) : null}
                    {index < queuedTurns.length - 1 ? (
                      <Button
                        size="sm"
                        variant="ghost"
                        className={ROW_ACTION}
                        onClick={() => move(index, index + 1)}
                      >
                        Move down
                      </Button>
                    ) : null}
                    <Button
                      size="sm"
                      variant="ghost"
                      className={ROW_ACTION}
                      onClick={() =>
                        onCommand({
                          method: "queued_turn_promote_to_steer",
                          thread_id: thread.thread_id,
                          turn_id: turn.turn_id,
                        })
                      }
                    >
                      Promote to steer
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
