import type { BrowserGrabPayload } from "@braid/protocol-ts";
import { X } from "lucide-react";
import { type CSSProperties, useEffect, useRef, useState } from "react";
import { useEscapeDismiss } from "@/components/ui/escape-layer";
import { Spinner } from "@/components/ui/spinner";
import { useT } from "@/lib/i18n";
import { cn } from "@/lib/utils";
import type {
  BrowserAnnotation,
  BrowserAnnotationRect,
} from "./annotation-model";

export type BrowserPageAnnotationPhase = "actions" | "comment";

export type BrowserPageAnnotationSelection = {
  payload: BrowserGrabPayload;
  phase: BrowserPageAnnotationPhase;
  comment?: string;
  busy?: boolean;
  screenshotReady?: boolean;
};

export type BrowserAnnotationEditTarget = {
  id: string;
  rect: BrowserAnnotationRect;
  selector: string;
  comment: string;
};

export type BrowserPageAnnotationOverlayProps = {
  annotations?: readonly BrowserAnnotation[];
  selection?: BrowserPageAnnotationSelection | null;
  selectionBoxStyle?: CSSProperties | null;
  selectionAnchorStyle?: CSSProperties | null;
  editAnnotation?: BrowserAnnotationEditTarget | null;
  onComment?: () => void;
  onCancelComment?: () => void;
  onSaveComment?: (comment: string) => void;
  onAddToChat?: () => void;
  onDismiss?: () => void;
  onExit?: () => void;
  onDeleteAnnotation?: (id: string) => void;
  onSaveEditComment?: (comment: string) => void;
  onDismissEdit?: () => void;
  active?: boolean;
  canAddToChat?: boolean;
  busy?: boolean;
};

const keycapClass =
  "inline-flex h-4 min-w-4 items-center justify-center rounded border border-border bg-surface px-1 font-mono text-[9px] leading-none text-muted-foreground";

const actionButtonClass =
  "inline-flex h-6 shrink-0 items-center gap-1 rounded-full px-2 text-[11px] font-medium transition-colors focus-visible:outline-2 focus-visible:outline-offset-1 focus-visible:outline-focus disabled:pointer-events-none disabled:opacity-40";

/**
 * Page-annotation layer over the browser canvas: persisted blue comment boxes
 * with numbered badges and notes, plus the active Antigravity-style element
 * selection box and Comment / Add to Chat action bar.
 */
export function BrowserPageAnnotationOverlay({
  annotations = [],
  selection = null,
  selectionBoxStyle = null,
  selectionAnchorStyle = null,
  editAnnotation = null,
  onComment,
  onCancelComment,
  onSaveComment,
  onAddToChat,
  onDismiss,
  onExit,
  onDeleteAnnotation,
  onSaveEditComment,
  onDismissEdit,
  active = false,
  canAddToChat = false,
  busy = false,
}: BrowserPageAnnotationOverlayProps) {
  const t = useT();
  const [commentDraft, setCommentDraft] = useState("");
  const [editDraft, setEditDraft] = useState("");
  const textareaRef = useRef<HTMLTextAreaElement | null>(null);
  const editTextareaRef = useRef<HTMLTextAreaElement | null>(null);
  const selectionActive = selection !== null;
  const selectionPayload = selection?.payload ?? null;
  const selectionPhase = selection?.phase ?? null;
  const editActive = editAnnotation !== null;

  useEscapeDismiss(selectionActive, () => onDismiss?.());
  useEscapeDismiss(active && !selectionActive, () => onExit?.());
  useEscapeDismiss(editActive, () => onDismissEdit?.());

  useEffect(() => {
    if (selectionPhase === "comment") {
      setCommentDraft(selection?.comment ?? "");
      const node = textareaRef.current;
      if (node) {
        node.focus();
      }
      return;
    }
    setCommentDraft("");
  }, [selection?.comment, selectionPhase, selectionPayload]);

  useEffect(() => {
    if (!editAnnotation) {
      setEditDraft("");
      return;
    }
    setEditDraft(editAnnotation.comment);
    const node = editTextareaRef.current;
    if (node) {
      node.focus();
    }
  }, [editAnnotation?.comment, editAnnotation?.id]);

  if (annotations.length === 0 && !selection && !editAnnotation) {
    return null;
  }

  const selectionBusy = busy || Boolean(selection?.busy);

  return (
    <div
      data-testid="browser-page-annotation-overlay"
      className="pointer-events-none absolute inset-0 z-30 overflow-hidden"
    >
      {annotations.map((annotation, index) => {
        const comment = annotation.comment.trim();
        return (
          <div
            key={annotation.id}
            data-testid="browser-page-annotation-saved"
            data-annotation-id={annotation.id}
            className="pointer-events-none absolute"
            style={{
              left: `${annotation.rect.x}%`,
              top: `${annotation.rect.y}%`,
              width: `${annotation.rect.width}%`,
              height: `${annotation.rect.height}%`,
            }}
          >
            <div
              data-testid="browser-page-annotation-box"
              aria-hidden="true"
              className="pointer-events-none absolute inset-0 rounded-sm border-2 border-blue-500 bg-blue-500/15"
            />
            <span
              data-testid="browser-page-annotation-badge"
              aria-hidden="true"
              className="pointer-events-none absolute top-0 left-0 z-10 inline-flex size-5 -translate-x-1/2 -translate-y-1/2 items-center justify-center rounded-full border border-white/80 bg-blue-600 text-[10px] font-semibold text-white shadow-md"
            >
              {index + 1}
            </span>
            <div
              data-testid="browser-page-annotation-note"
              className="pointer-events-auto absolute top-full left-0 z-10 mt-1 flex max-w-56 items-start gap-1.5 rounded-md border border-blue-500/40 bg-surface-raised/95 px-2 py-1 text-[11px] text-foreground shadow-lg backdrop-blur"
            >
              <span className="min-w-0 flex-1 break-words">
                {comment.length > 0 ? annotation.comment : annotation.selector}
              </span>
              <button
                type="button"
                data-testid="remove-annotation"
                aria-label={t("Remove annotation")}
                title={t("Remove annotation")}
                className="inline-flex size-4 shrink-0 items-center justify-center rounded-sm text-muted-foreground transition-colors hover:bg-surface-muted hover:text-foreground focus-visible:outline-2 focus-visible:outline-offset-1 focus-visible:outline-focus"
                onClick={(event) => {
                  event.stopPropagation();
                  onDeleteAnnotation?.(annotation.id);
                }}
              >
                <X aria-hidden="true" className="size-3" />
              </button>
            </div>
          </div>
        );
      })}

      {editAnnotation ? (
        <>
          <div
            data-testid="browser-page-annotation-edit-box"
            aria-hidden="true"
            className="pointer-events-none absolute z-10 rounded-sm border-2 border-blue-500 border-dashed bg-blue-500/15"
            style={{
              left: `${editAnnotation.rect.x}%`,
              top: `${editAnnotation.rect.y}%`,
              width: `${editAnnotation.rect.width}%`,
              height: `${editAnnotation.rect.height}%`,
            }}
          />
          <div
            role="dialog"
            aria-label={t("Edit annotation")}
            data-testid="browser-page-annotation-edit"
            className="pointer-events-auto absolute z-40 flex w-64 max-w-[calc(100%-1rem)] flex-col gap-2 rounded-card border border-border-strong bg-surface-raised/95 p-2.5 text-xs shadow-2xl backdrop-blur"
            style={{
              left: `clamp(8px, ${editAnnotation.rect.x}%, calc(100% - 264px))`,
              top: `clamp(8px, ${Math.min(100, editAnnotation.rect.y + editAnnotation.rect.height)}%, calc(100% - 196px))`,
            }}
          >
            <textarea
              ref={editTextareaRef}
              aria-label={t("Comment on element")}
              placeholder={t("Comment on element")}
              value={editDraft}
              rows={3}
              className="min-h-16 w-full resize-y rounded-md border border-border bg-surface px-2 py-1.5 text-xs text-foreground outline-none placeholder:text-muted-foreground focus-visible:border-accent focus-visible:outline-2 focus-visible:outline-offset-1 focus-visible:outline-focus"
              onChange={(event) => setEditDraft(event.target.value)}
              onKeyDown={(event) => {
                if (
                  (event.metaKey || event.ctrlKey) &&
                  !event.altKey &&
                  event.key === "Enter"
                ) {
                  event.preventDefault();
                  event.stopPropagation();
                  onSaveEditComment?.(editDraft);
                }
              }}
            />
            <div className="flex items-center justify-end gap-1.5">
              <button
                type="button"
                data-testid="annotate-cancel-edit-comment"
                className="inline-flex h-6 shrink-0 items-center rounded-md px-2 text-[11px] font-medium text-muted-foreground transition-colors hover:bg-surface-muted hover:text-foreground focus-visible:outline-2 focus-visible:outline-offset-1 focus-visible:outline-focus"
                onClick={() => onDismissEdit?.()}
              >
                {t("Cancel")}
              </button>
              <button
                type="button"
                data-testid="annotate-save-edit-comment"
                className="inline-flex h-6 shrink-0 items-center gap-1 rounded-md bg-accent px-2.5 text-[11px] font-medium text-accent-foreground transition-colors hover:bg-accent/90 focus-visible:outline-2 focus-visible:outline-offset-1 focus-visible:outline-focus"
                onClick={() => onSaveEditComment?.(editDraft)}
              >
                {t("Save comment")}
              </button>
            </div>
          </div>
        </>
      ) : null}

      {selection ? (
        <>
          <div
            data-testid="browser-page-annotation-box"
            data-selection="true"
            aria-hidden="true"
            className="pointer-events-none absolute z-10 rounded-sm border-2 border-blue-500 bg-blue-500/15"
            style={selectionBoxStyle ?? undefined}
          />
          {selection.phase === "comment" ? (
            <div
              role="dialog"
              aria-label={t("Page comment")}
              data-testid="browser-page-annotation-comment"
              className="pointer-events-auto absolute z-40 flex w-64 max-w-[calc(100%-1rem)] flex-col gap-2 rounded-card border border-border-strong bg-surface-raised/95 p-2.5 text-xs shadow-2xl backdrop-blur"
              style={selectionAnchorStyle ?? undefined}
            >
              <textarea
                ref={textareaRef}
                aria-label={t("Comment on element")}
                placeholder={t("Comment on element")}
                value={commentDraft}
                rows={3}
                className="min-h-16 w-full resize-y rounded-md border border-border bg-surface px-2 py-1.5 text-xs text-foreground outline-none placeholder:text-muted-foreground focus-visible:border-accent focus-visible:outline-2 focus-visible:outline-offset-1 focus-visible:outline-focus"
                onChange={(event) => setCommentDraft(event.target.value)}
                onKeyDown={(event) => {
                  if (
                    (event.metaKey || event.ctrlKey) &&
                    !event.altKey &&
                    event.key === "Enter"
                  ) {
                    event.preventDefault();
                    event.stopPropagation();
                    onSaveComment?.(commentDraft);
                  }
                }}
              />
              <div className="flex items-center justify-end gap-1.5">
                <button
                  type="button"
                  data-testid="annotate-cancel-comment"
                  title={t("Cancel comment")}
                  disabled={selectionBusy}
                  className="inline-flex h-6 shrink-0 items-center rounded-md px-2 text-[11px] font-medium text-muted-foreground transition-colors hover:bg-surface-muted hover:text-foreground focus-visible:outline-2 focus-visible:outline-offset-1 focus-visible:outline-focus disabled:pointer-events-none disabled:opacity-40"
                  onClick={() => onCancelComment?.()}
                >
                  {t("Cancel")}
                </button>
                <button
                  type="button"
                  data-testid="annotate-save-comment"
                  disabled={selectionBusy}
                  className="inline-flex h-6 shrink-0 items-center gap-1 rounded-md bg-accent px-2.5 text-[11px] font-medium text-accent-foreground transition-colors hover:bg-accent/90 focus-visible:outline-2 focus-visible:outline-offset-1 focus-visible:outline-focus disabled:pointer-events-none disabled:opacity-40"
                  onClick={() => onSaveComment?.(commentDraft)}
                >
                  {t("Save comment")}
                </button>
              </div>
            </div>
          ) : (
            <div
              data-testid="browser-page-annotation-actions"
              className="pointer-events-auto absolute z-40 flex items-center gap-1 rounded-full border border-border-strong bg-surface-raised/95 px-1.5 py-1 text-xs shadow-2xl backdrop-blur"
              style={selectionAnchorStyle ?? undefined}
            >
              <button
                type="button"
                data-testid="annotate-comment"
                className={cn(
                  actionButtonClass,
                  "text-foreground hover:bg-surface-muted focus-visible:bg-surface-muted",
                )}
                onClick={() => onComment?.()}
              >
                <span>Comment</span>
                <kbd className={keycapClass}>C</kbd>
              </button>
              <button
                type="button"
                data-testid="annotate-add-chat"
                disabled={!canAddToChat || selectionBusy}
                title={
                  canAddToChat
                    ? undefined
                    : t("Open a thread to attach this screenshot")
                }
                className={cn(
                  actionButtonClass,
                  "bg-accent text-accent-foreground hover:bg-accent/90",
                )}
                onClick={() => onAddToChat?.()}
              >
                {selectionBusy ? (
                  <Spinner size="sm" className="shrink-0" />
                ) : null}
                <span>Add to Chat</span>
                <kbd className={keycapClass}>⌘L</kbd>
              </button>
            </div>
          )}
        </>
      ) : null}
    </div>
  );
}
