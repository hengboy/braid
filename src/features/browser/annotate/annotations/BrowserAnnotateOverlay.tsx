import { MessageSquarePlus, Send, Trash2, X } from "lucide-react";
import { useCallback } from "react";
import { Button } from "@/components/ui/button";
import { useEscapeDismiss } from "@/components/ui/escape-layer";
import { requestComposerInsert } from "@/lib/composer-insert";
import { useT } from "@/lib/i18n";
import { cn } from "@/lib/utils";
import {
  type BrowserAnnotation,
  type BrowserAnnotationIntent,
  formatBrowserAnnotationsAsMarkdown,
  MAX_BROWSER_ANNOTATIONS,
} from "./annotation-model";

export type BrowserAnnotateOverlayProps = {
  mode: "grab" | "annotate";
  annotations: readonly BrowserAnnotation[];
  selectedAnnotationId?: string | null;
  threadId?: string | null;
  onSelectAnnotation?: (id: string | null) => void;
  onUpdateAnnotation?: (
    id: string,
    patch: Partial<Pick<BrowserAnnotation, "intent" | "comment">>,
  ) => void;
  onDeleteAnnotation?: (id: string) => void;
  onAnnotationsSent?: (ids: string[]) => void;
  onExit: () => void;
};

const INTENTS: readonly {
  id: BrowserAnnotationIntent;
  label: string;
}[] = [
  { id: "change", label: "Change" },
  { id: "question", label: "Question" },
];

/**
 * Element-anchored annotation layer over the browser canvas. Renders numbered
 * markers for the active page draft, a side editor for the selected marker and
 * the bottom floating Palette that explains the active AI mode, sends the
 * structured Markdown to the thread composer and exits the mode.
 */
export function BrowserAnnotateOverlay({
  mode,
  annotations,
  selectedAnnotationId = null,
  threadId = null,
  onSelectAnnotation,
  onUpdateAnnotation,
  onDeleteAnnotation,
  onAnnotationsSent,
  onExit,
}: BrowserAnnotateOverlayProps) {
  const t = useT();
  const selectedIndex = annotations.findIndex(
    (annotation) => annotation.id === selectedAnnotationId,
  );
  const selectedAnnotation =
    selectedIndex >= 0 ? (annotations[selectedIndex] ?? null) : null;

  const handleEscape = useCallback(() => {
    if (selectedAnnotation) {
      onSelectAnnotation?.(null);
      return;
    }
    onExit();
  }, [onExit, onSelectAnnotation, selectedAnnotation]);

  useEscapeDismiss(true, handleEscape);

  const handleSend = useCallback(() => {
    if (!threadId || annotations.length === 0) {
      return;
    }
    const markdown = formatBrowserAnnotationsAsMarkdown(annotations);
    const sentIds = annotations.map((annotation) => annotation.id);
    requestComposerInsert(threadId, markdown);
    onSelectAnnotation?.(null);
    onAnnotationsSent?.(sentIds);
  }, [annotations, onAnnotationsSent, onSelectAnnotation, threadId]);

  const hint =
    mode === "grab"
      ? t("Click an element to grab its context")
      : t("Click an element to add an annotation");
  const sendDisabled = !threadId || annotations.length === 0;

  return (
    <div
      data-testid="browser-annotate-overlay"
      className="pointer-events-none absolute inset-0 z-30"
    >
      {annotations.map((annotation, index) => {
        const selected = annotation.id === selectedAnnotationId;
        const label = t("Annotation {index}", { index: index + 1 });
        return (
          <div key={annotation.id}>
            <div
              aria-hidden="true"
              className={cn(
                "absolute rounded-sm border transition-colors",
                selected
                  ? "border-accent bg-accent/15"
                  : "border-accent/50 bg-accent/5",
              )}
              style={{
                left: `${annotation.rect.x}%`,
                top: `${annotation.rect.y}%`,
                width: `${annotation.rect.width}%`,
                height: `${annotation.rect.height}%`,
              }}
            />
            <button
              type="button"
              data-testid="browser-annotation-marker"
              data-annotation-id={annotation.id}
              aria-label={label}
              aria-pressed={selected}
              title={`${label}${annotation.selector ? ` · ${annotation.selector}` : ""}`}
              onClick={() => onSelectAnnotation?.(annotation.id)}
              style={{
                left: `${annotation.rect.x}%`,
                top: `${annotation.rect.y}%`,
              }}
              className={cn(
                "pointer-events-auto absolute z-10 inline-flex size-5 -translate-x-1/2 -translate-y-1/2 items-center justify-center rounded-full border text-[10px] font-semibold shadow-md transition-transform hover:scale-110 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus",
                selected
                  ? "border-accent-foreground bg-accent text-accent-foreground ring-2 ring-accent/40"
                  : "border-white/80 bg-accent text-accent-foreground",
              )}
            >
              {index + 1}
            </button>
          </div>
        );
      })}

      {selectedAnnotation ? (
        <aside
          aria-label={t("Edit annotation")}
          data-testid="browser-annotation-editor"
          className="pointer-events-auto absolute top-3 right-3 z-40 flex w-72 max-w-[calc(100%-1.5rem)] flex-col gap-2.5 rounded-card border border-border-strong bg-surface-raised/95 p-3 text-xs shadow-2xl backdrop-blur"
        >
          <header className="flex items-center justify-between gap-2">
            <h3 className="truncate text-sm font-semibold text-foreground">
              {t("Annotation {index}", { index: selectedIndex + 1 })}
            </h3>
            <button
              type="button"
              aria-label={t("Close editor")}
              title={t("Close editor")}
              onClick={() => onSelectAnnotation?.(null)}
              className="inline-flex size-6 shrink-0 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-surface-muted hover:text-foreground focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus"
            >
              <X aria-hidden="true" className="size-3.5" />
            </button>
          </header>

          <p
            className="truncate font-mono text-[11px] text-muted-foreground"
            title={selectedAnnotation.selector}
          >
            {selectedAnnotation.selector || "-"}
          </p>

          <fieldset
            aria-label={t("Intent")}
            className="m-0 flex min-w-0 items-center gap-1 rounded-md border border-border bg-surface/70 p-0.5"
          >
            {INTENTS.map((intent) => {
              const active = selectedAnnotation.intent === intent.id;
              return (
                <button
                  key={intent.id}
                  type="button"
                  aria-pressed={active}
                  onClick={() =>
                    onUpdateAnnotation?.(selectedAnnotation.id, {
                      intent: intent.id,
                    })
                  }
                  className={cn(
                    "inline-flex h-6 flex-1 items-center justify-center gap-1 rounded-sm px-2 text-[11px] font-medium transition-colors focus-visible:outline-2 focus-visible:outline-offset-1 focus-visible:outline-focus",
                    active
                      ? "bg-accent/15 text-accent"
                      : "text-muted-foreground hover:bg-surface-muted hover:text-foreground",
                  )}
                >
                  <MessageSquarePlus aria-hidden="true" className="size-3" />
                  {t(intent.label)}
                </button>
              );
            })}
          </fieldset>

          <textarea
            aria-label={t("Comment")}
            placeholder={t("Add a comment for this element")}
            value={selectedAnnotation.comment}
            rows={3}
            onChange={(event) =>
              onUpdateAnnotation?.(selectedAnnotation.id, {
                comment: event.target.value,
              })
            }
            className="min-h-16 w-full resize-y rounded-md border border-border bg-surface px-2 py-1.5 text-xs text-foreground outline-none placeholder:text-muted-foreground focus-visible:border-accent focus-visible:outline-2 focus-visible:outline-offset-1 focus-visible:outline-focus"
          />

          <footer className="flex items-center justify-between gap-2">
            <Button
              type="button"
              size="sm"
              variant="ghost"
              onClick={() => {
                onDeleteAnnotation?.(selectedAnnotation.id);
                onSelectAnnotation?.(null);
              }}
              className="h-7 gap-1 px-2 text-xs text-danger hover:bg-danger-surface hover:text-danger"
            >
              <Trash2 aria-hidden="true" className="size-3.5" />
              <span>{t("Delete annotation")}</span>
            </Button>
          </footer>
        </aside>
      ) : null}

      <div
        role="toolbar"
        aria-label={t("Annotation palette")}
        data-testid="browser-annotate-palette"
        className="pointer-events-auto absolute bottom-4 left-1/2 z-30 flex max-w-[calc(100%-1.5rem)] -translate-x-1/2 flex-wrap items-center justify-center gap-2 rounded-full border border-border-strong bg-surface-raised/95 px-3 py-1.5 text-xs shadow-2xl backdrop-blur"
      >
        <span
          data-testid="browser-annotate-mode"
          className="inline-flex h-6 shrink-0 items-center gap-1 rounded-full border border-accent/40 bg-accent/10 px-2 font-medium text-accent"
        >
          {mode === "grab" ? t("Grab") : t("Annotate")}
        </span>
        <span className="hidden max-w-56 truncate text-[11px] text-muted-foreground @min-[520px]:inline">
          {hint}
        </span>
        <span
          data-testid="browser-annotation-count"
          className="shrink-0 font-mono text-[11px] text-muted-foreground"
        >
          {t("{count} / {max} annotations", {
            count: annotations.length,
            max: MAX_BROWSER_ANNOTATIONS,
          })}
        </span>
        <Button
          type="button"
          size="sm"
          variant="default"
          disabled={sendDisabled}
          title={
            threadId
              ? t("Send annotations to thread")
              : t("Open a thread to send annotations")
          }
          onClick={handleSend}
          className="h-7 gap-1 px-2.5 text-xs"
        >
          <Send aria-hidden="true" className="size-3.5" />
          <span>{t("Send annotations to thread")}</span>
        </Button>
        <button
          type="button"
          aria-label={t("Exit")}
          title={t("Exit")}
          onClick={onExit}
          className="inline-flex size-7 shrink-0 items-center justify-center rounded-full text-muted-foreground transition-colors hover:bg-surface-muted hover:text-foreground focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus"
        >
          <X aria-hidden="true" className="size-3.5" />
        </button>
      </div>
    </div>
  );
}
