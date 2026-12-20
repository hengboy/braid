import { useState } from "react";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { useT } from "@/lib/i18n";
import type { ReviewNoteDisplay } from "./review-notes";

export type ReviewNoteCardProps = {
  note: ReviewNoteDisplay;
  busy?: boolean;
  readOnly?: boolean;
  onResolve?: (note: ReviewNoteDisplay) => void;
  onReopen?: (note: ReviewNoteDisplay) => void;
  onDelete?: (note: ReviewNoteDisplay) => void;
  onRelocate?: (note: ReviewNoteDisplay) => void;
};

export function ReviewNoteCard({
  note,
  busy = false,
  readOnly = false,
  onResolve,
  onReopen,
  onDelete,
  onRelocate,
}: ReviewNoteCardProps) {
  const t = useT();
  const resolved = note.status === "resolved";
  const range =
    note.start_line === note.end_line
      ? `L${note.start_line}`
      : `L${note.start_line}-L${note.end_line}`;
  return (
    <div
      data-testid="review-note-card"
      data-note-id={note.note_id}
      className={
        note.outdated
          ? "mx-2 mb-1.5 rounded-md border border-danger/40 border-l-[3px] border-l-danger bg-surface-raised p-2 text-xs"
          : resolved
            ? "mx-2 mb-1.5 rounded-md border border-border border-l-[3px] border-l-success bg-surface-muted/50 p-2 text-xs opacity-80"
            : "mx-2 mb-1.5 rounded-md border border-border border-l-[3px] border-l-accent bg-surface-raised p-2 text-xs"
      }
    >
      <div className="mb-1 flex flex-wrap items-center gap-1.5">
        {resolved ? (
          <Badge tone="success">{t("Resolved")}</Badge>
        ) : note.outdated ? (
          <Badge tone="danger">{t("Anchor outdated")}</Badge>
        ) : (
          <Badge tone="warning">{t("Open")}</Badge>
        )}
        <span className="font-mono text-[0.65rem] text-muted-foreground">
          {range}
        </span>
        {note.snippet ? (
          <span className="min-w-0 flex-1 truncate font-mono text-[0.65rem] text-muted-foreground">
            {note.snippet}
          </span>
        ) : null}
      </div>
      <p className="whitespace-pre-wrap break-words text-foreground">
        {note.body}
      </p>
      {readOnly ? null : (
        <div className="mt-1.5 flex flex-wrap items-center gap-1">
          {note.outdated && onRelocate ? (
            <Button
              size="sm"
              variant="outline"
              disabled={busy}
              onClick={() => onRelocate(note)}
            >
              {t("Relocate")}
            </Button>
          ) : null}
          {resolved ? (
            <Button
              size="sm"
              variant="ghost"
              disabled={busy}
              onClick={() => onReopen?.(note)}
            >
              {t("Reopen")}
            </Button>
          ) : (
            <Button
              size="sm"
              variant="ghost"
              disabled={busy}
              onClick={() => onResolve?.(note)}
            >
              {t("Resolve")}
            </Button>
          )}
          <Button
            size="sm"
            variant="ghost"
            disabled={busy}
            onClick={() => onDelete?.(note)}
          >
            {t("Delete")}
          </Button>
        </div>
      )}
    </div>
  );
}

export function ReviewNoteEditor({
  range,
  onSave,
  onCancel,
}: {
  range: string;
  onSave: (text: string) => Promise<boolean>;
  onCancel: () => void;
}) {
  const t = useT();
  const [text, setText] = useState("");
  const [saving, setSaving] = useState(false);
  const submit = async () => {
    const trimmed = text.trim();
    if (!trimmed || saving) {
      return;
    }
    setSaving(true);
    const accepted = await onSave(trimmed);
    setSaving(false);
    if (accepted) {
      setText("");
    }
  };
  return (
    <div
      data-testid="review-note-editor"
      className="mx-2 mb-1.5 rounded-md border border-accent/50 bg-surface-raised p-2"
    >
      <div className="mb-1 flex items-center justify-between gap-2 text-xs">
        <strong>{t("Add review note")}</strong>
        <span className="font-mono text-[0.65rem] text-muted-foreground">
          {range}
        </span>
      </div>
      <textarea
        aria-label={t("Review note")}
        rows={3}
        value={text}
        disabled={saving}
        onChange={(event) => setText(event.target.value)}
        onKeyDown={(event) => {
          if (event.key === "Enter" && !event.shiftKey) {
            event.preventDefault();
            void submit();
          }
          if (event.key === "Escape") {
            event.preventDefault();
            onCancel();
          }
        }}
        placeholder={t("Describe what should change on these lines…")}
        className="w-full resize-y rounded-md border border-border bg-surface px-2 py-1.5 font-mono text-xs text-foreground outline-none focus-visible:border-accent"
      />
      <div className="mt-1.5 flex items-center gap-1.5">
        <Button
          size="sm"
          disabled={!text.trim() || saving}
          onClick={() => void submit()}
        >
          {t("Add note")}
        </Button>
        <Button size="sm" variant="ghost" disabled={saving} onClick={onCancel}>
          {t("Cancel")}
        </Button>
        <span className="text-[0.65rem] text-muted-foreground">
          {t("Enter to save · Shift+Enter for a new line")}
        </span>
      </div>
    </div>
  );
}
