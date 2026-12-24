import { ImageOff, MessageSquareText, Pencil, Trash2, X } from "lucide-react";
import { useEffect, useState } from "react";
import { ImageLightbox } from "@/components/agentic/image-lightbox";
import { useEscapeDismiss } from "@/components/ui/escape-layer";
import {
  type ComposerAnnotation,
  type ComposerContext,
  composerAnnotationSummary,
  groupComposerAnnotationsByPage,
} from "@/lib/composer-annotations";
import { useT } from "@/lib/i18n";
import { cn } from "@/lib/utils";

function pageHost(url: string): string {
  try {
    return new URL(url).hostname;
  } catch {
    return "";
  }
}

function pageLabel(title: string, url: string): string {
  const trimmedTitle = title.trim();
  if (trimmedTitle) {
    return trimmedTitle;
  }
  const host = pageHost(url);
  if (host) {
    return host;
  }
  return url.trim();
}

function pageInitial(label: string): string {
  const first = label.trim().charAt(0);
  return first ? first.toUpperCase() : "?";
}

export type ComposerPendingAnnotationsProps = {
  annotations: ComposerAnnotation[];
  onEditAnnotation?: (annotation: ComposerAnnotation) => void;
  onDeleteAnnotation: (annotationId: string) => void;
};

const ICON_BUTTON =
  "flex size-5 shrink-0 items-center justify-center rounded-sm text-muted-foreground transition-colors hover:bg-surface-muted hover:text-foreground focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus disabled:cursor-not-allowed disabled:opacity-45";

/**
 * Pending browser annotations waiting in the composer. The collapsed header
 * shows the comment count; expanding reveals the annotations grouped by page
 * with element previews, comments, edit and delete controls.
 */
export function ComposerPendingAnnotations({
  annotations,
  onEditAnnotation,
  onDeleteAnnotation,
}: ComposerPendingAnnotationsProps) {
  const t = useT();
  const [expanded, setExpanded] = useState(false);
  const [lightbox, setLightbox] = useState<{
    src: string;
    alt: string;
  } | null>(null);

  useEffect(() => {
    if (annotations.length === 0) {
      setExpanded(false);
    }
  }, [annotations.length]);

  useEscapeDismiss(expanded, () => setExpanded(false));

  if (annotations.length === 0) {
    return null;
  }

  const groups = groupComposerAnnotationsByPage(annotations);
  const count = annotations.length;

  return (
    <div
      className="relative inline-flex"
      data-testid="composer-comments-header"
    >
      <button
        type="button"
        data-testid="composer-comments-toggle"
        aria-expanded={expanded}
        className="inline-flex items-center gap-1.5 rounded-full border border-blue-500/50 bg-blue-500/10 px-2 py-0.5 text-xs font-medium text-blue-500 transition-colors hover:bg-blue-500/15 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus"
        onClick={() => setExpanded((current) => !current)}
      >
        <MessageSquareText aria-hidden="true" className="size-3.5 shrink-0" />
        <span>
          {count === 1
            ? t("{count} Comment", { count })
            : t("{count} Comments", { count })}
        </span>
      </button>
      {expanded ? (
        <div
          role="dialog"
          aria-label={t("Pending annotations")}
          data-testid="composer-comments-popover"
          className="absolute bottom-full left-0 z-30 mb-2 max-h-80 w-72 max-w-[calc(100vw-2rem)] overflow-y-auto rounded-xl border border-border-strong bg-surface-raised p-2 text-left shadow-2xl"
        >
          <div className="flex flex-col gap-2.5">
            {groups.map((group) => {
              const label = pageLabel(group.title, group.url);
              return (
                <div key={group.key} className="flex flex-col gap-1.5">
                  <div className="flex items-center gap-1.5 px-1 text-[11px] text-muted-foreground">
                    <span
                      aria-hidden="true"
                      className="flex size-4 shrink-0 items-center justify-center rounded-full bg-blue-500/15 text-[9px] font-semibold text-blue-500"
                    >
                      {pageInitial(label)}
                    </span>
                    <span className="min-w-0 flex-1 truncate font-medium text-foreground">
                      {label}
                    </span>
                    <span className="shrink-0 rounded-full bg-surface-muted px-1.5 text-[10px] font-medium">
                      {group.annotations.length}
                    </span>
                  </div>
                  <div className="flex flex-col gap-1.5">
                    {group.annotations.map((annotation) => {
                      const elementText =
                        annotation.textSnippet || annotation.selector;
                      const thumbnailSrc = annotation.thumbnailDataUrl;
                      return (
                        <div
                          key={annotation.id}
                          data-testid="composer-annotation-item"
                          className="flex items-start gap-2 rounded-lg border border-border bg-surface-muted/60 p-2"
                        >
                          {thumbnailSrc ? (
                            <button
                              type="button"
                              aria-label={t("Open image {name}", {
                                name: elementText,
                              })}
                              data-testid="composer-annotation-thumb-button"
                              className="shrink-0 cursor-zoom-in rounded-md focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus"
                              onClick={() =>
                                setLightbox({
                                  src: thumbnailSrc,
                                  alt: elementText,
                                })
                              }
                            >
                              <img
                                src={thumbnailSrc}
                                alt={elementText}
                                data-testid="composer-annotation-thumb"
                                className="block size-12 shrink-0 rounded-md border border-border object-cover"
                              />
                            </button>
                          ) : (
                            <div className="flex size-12 shrink-0 flex-col items-center justify-center gap-0.5 rounded-md border border-border bg-surface-muted px-1 text-center text-[9px] leading-tight text-muted-foreground">
                              <ImageOff
                                aria-hidden="true"
                                className="size-3.5"
                              />
                              <span>{t("No element preview")}</span>
                            </div>
                          )}
                          <div className="flex min-w-0 flex-1 flex-col gap-1">
                            <div className="flex items-start gap-1.5">
                              <span
                                aria-hidden="true"
                                className="mt-0.5 h-4 w-0.5 shrink-0 rounded-full bg-blue-500"
                              />
                              <span className="min-w-0 flex-1 text-xs leading-snug text-foreground">
                                {elementText}
                              </span>
                              <button
                                type="button"
                                data-testid="composer-annotation-edit"
                                aria-label={t("Edit annotation")}
                                title={
                                  onEditAnnotation
                                    ? t("Edit annotation")
                                    : t("Editing annotations is unavailable")
                                }
                                disabled={!onEditAnnotation}
                                className={ICON_BUTTON}
                                onClick={() => onEditAnnotation?.(annotation)}
                              >
                                <Pencil aria-hidden="true" className="size-3" />
                              </button>
                              <button
                                type="button"
                                data-testid="composer-annotation-remove"
                                aria-label={t("Delete annotation")}
                                title={t("Delete annotation")}
                                className={ICON_BUTTON}
                                onClick={() =>
                                  onDeleteAnnotation(annotation.id)
                                }
                              >
                                <Trash2 aria-hidden="true" className="size-3" />
                              </button>
                            </div>
                            <p className="text-[11px] leading-snug text-muted-foreground">
                              {composerAnnotationSummary(annotation)}
                            </p>
                          </div>
                        </div>
                      );
                    })}
                  </div>
                </div>
              );
            })}
          </div>
        </div>
      ) : null}
      <ImageLightbox
        src={lightbox?.src ?? null}
        alt={lightbox?.alt}
        onClose={() => setLightbox(null)}
      />
    </div>
  );
}

export type ComposerPendingContextsProps = {
  contexts: ComposerContext[];
  onRemoveContext: (contextId: string) => void;
};

/** Pending page-context screenshot tiles shown beside normal attachments. */
export function ComposerPendingContextTiles({
  contexts,
  onRemoveContext,
}: ComposerPendingContextsProps) {
  const t = useT();
  return (
    <>
      {contexts.map((context) => (
        <span
          key={context.id}
          data-testid="composer-context-attachment"
          title={context.formatted || context.title}
          className="relative inline-flex size-11 shrink-0 items-center justify-center overflow-hidden rounded-lg border border-border bg-surface-muted"
        >
          {context.thumbnailDataUrl ? (
            <img
              src={context.thumbnailDataUrl}
              alt={context.title || context.formatted}
              className="size-full object-cover"
            />
          ) : (
            <ImageOff
              aria-hidden="true"
              className="size-4 text-muted-foreground"
            />
          )}
          <button
            type="button"
            data-testid="composer-context-remove"
            aria-label={t("Remove context")}
            title={t("Remove context")}
            className="absolute top-0.5 right-0.5 flex size-4 items-center justify-center rounded-full border border-border bg-surface-raised text-muted-foreground transition-colors hover:text-foreground focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus"
            onClick={() => onRemoveContext(context.id)}
          >
            <X aria-hidden="true" className="size-2.5" />
          </button>
        </span>
      ))}
    </>
  );
}

/** Pending page-context quote lines shown above the composer input. */
export function ComposerPendingContextQuotes({
  contexts,
  onRemoveContext,
}: ComposerPendingContextsProps) {
  const t = useT();
  return (
    <div className="relative flex flex-col gap-1">
      {contexts.map((context) => (
        <div
          key={context.id}
          data-testid="composer-context-quote"
          className={cn(
            "flex items-start gap-1.5 rounded-md border-l-2 border-blue-500/70 bg-blue-500/5 py-1 pr-1 pl-2",
            "font-mono text-[11px] leading-snug",
          )}
        >
          <span aria-hidden="true" className="shrink-0 text-blue-500">
            “
          </span>
          <span className="min-w-0 flex-1 break-words text-foreground">
            {context.formatted}
          </span>
          <button
            type="button"
            data-testid="composer-context-line-remove"
            aria-label={t("Remove context")}
            title={t("Remove context")}
            className={ICON_BUTTON}
            onClick={() => onRemoveContext(context.id)}
          >
            <X aria-hidden="true" className="size-3" />
          </button>
        </div>
      ))}
    </div>
  );
}
