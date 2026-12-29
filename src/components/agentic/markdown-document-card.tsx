import { ChevronDown, ChevronUp, FileText } from "lucide-react";
import { type ReactNode, useState } from "react";
import { useT } from "../../lib/i18n";
import { cn } from "../../lib/utils";
import type { CompletionReportMeta } from "./completion-report";
import { CopyButton } from "./copy-button";
import type { MarkdownDocumentModel } from "./markdown-document";
import { MarkdownText } from "./markdown-text";
import type { OpenFileHandler } from "./open-file";

export type MarkdownDocumentCardProps = {
  document: MarkdownDocumentModel;
  enhanceCompletionReport?: boolean;
  summarizeChangedFiles?: boolean;
  completionMeta?: CompletionReportMeta;
  completionFooter?: ReactNode;
  onFocusChangedFiles?: () => void;
  onOpenFile?: OpenFileHandler;
  onOpenDiff?: (path?: string | null) => void;
};

type DocumentView = "preview" | "raw";

const TOGGLE_BUTTON_CLASS =
  "pointer-events-auto inline-flex items-center gap-1 rounded-full border border-border bg-surface px-3 py-1 text-xs font-medium text-foreground shadow-sm transition-colors hover:bg-surface-muted focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-focus/70";

/**
 * Inline document card for a completed Markdown assistant reply. The header
 * names the document, toggles Preview (first heading removed) against Raw and
 * always copies the full raw Markdown; the body collapses by default behind a
 * hazy fade with a `View all` control and expands to the full content with a
 * `Collapse` control. View and expanded state are component-local.
 */
export function MarkdownDocumentCard({
  document,
  enhanceCompletionReport,
  summarizeChangedFiles,
  completionMeta,
  completionFooter,
  onFocusChangedFiles,
  onOpenFile,
  onOpenDiff,
}: MarkdownDocumentCardProps) {
  const t = useT();
  const [view, setView] = useState<DocumentView>("preview");
  const [expanded, setExpanded] = useState(false);

  const tabs: Array<{ id: DocumentView; label: string }> = [
    { id: "preview", label: t("Preview") },
    { id: "raw", label: t("Raw") },
  ];

  return (
    <section
      data-markdown-document-card
      className="overflow-hidden rounded-xl border border-border bg-surface"
    >
      <div className="flex flex-wrap items-center gap-3 border-b border-border/60 px-3.5 py-2.5">
        <span className="inline-flex size-8 shrink-0 items-center justify-center rounded-lg border border-border/60 bg-surface-muted text-muted-foreground">
          <FileText className="size-4" aria-hidden="true" />
        </span>
        <div className="flex min-w-0 flex-1 flex-col">
          <span
            data-markdown-document-title
            className="truncate text-sm font-semibold text-foreground"
          >
            {document.title}
          </span>
          <span
            data-markdown-document-meta
            className="truncate text-3xs text-muted-foreground"
          >
            {t("Markdown · {chars} chars · {lines} lines", {
              chars: document.charCount,
              lines: document.lineCount,
            })}
          </span>
        </div>
        <div className="flex items-center gap-2">
          <div
            role="tablist"
            aria-label={t("Markdown view")}
            className="inline-flex items-center rounded-md border border-border/60 bg-surface-muted/60 p-0.5"
          >
            {tabs.map((tab) => (
              <button
                key={tab.id}
                type="button"
                role="tab"
                aria-selected={view === tab.id}
                data-markdown-document-view={tab.id}
                onClick={() => setView(tab.id)}
                className={cn(
                  "rounded px-2 py-0.5 text-2xs font-medium transition-colors focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-focus/70",
                  view === tab.id
                    ? "bg-surface text-foreground shadow-sm"
                    : "text-muted-foreground hover:text-foreground",
                )}
              >
                {tab.label}
              </button>
            ))}
          </div>
          <CopyButton
            text={document.rawMarkdown}
            label={t("Copy all Markdown")}
            iconOnly
          />
        </div>
      </div>
      <div className="relative">
        <div
          data-markdown-document-content
          data-expanded={expanded ? "true" : "false"}
          className={cn(
            "px-3.5 py-3",
            !expanded && "max-h-[300px] overflow-hidden",
          )}
        >
          {view === "preview" ? (
            <div data-markdown-document-preview>
              <MarkdownText
                text={document.previewMarkdown}
                streaming={false}
                enhanceCompletionReport={enhanceCompletionReport}
                summarizeChangedFiles={summarizeChangedFiles}
                completionMeta={completionMeta}
                completionFooter={completionFooter}
                onFocusChangedFiles={onFocusChangedFiles}
                onOpenFile={onOpenFile}
                onOpenDiff={onOpenDiff}
              />
            </div>
          ) : (
            <pre
              data-markdown-document-raw
              className="whitespace-pre-wrap break-words font-mono text-xs leading-relaxed text-foreground/90"
            >
              {document.rawMarkdown}
            </pre>
          )}
        </div>
        {expanded ? (
          <div className="flex justify-center border-t border-border/60 py-2">
            <button
              type="button"
              data-markdown-document-toggle
              aria-expanded={true}
              onClick={() => setExpanded(false)}
              className={TOGGLE_BUTTON_CLASS}
            >
              <ChevronUp className="size-3.5" aria-hidden="true" />
              {t("Collapse")}
            </button>
          </div>
        ) : (
          <>
            <div
              data-markdown-document-fade
              aria-hidden="true"
              className="pointer-events-none absolute inset-x-0 bottom-0 z-[1] h-32 bg-gradient-to-t from-surface via-surface/70 to-transparent backdrop-blur-[2px] [mask-image:linear-gradient(to_bottom,transparent,black_48%)]"
            />
            <div className="pointer-events-none absolute inset-x-0 bottom-0 z-[2] flex justify-center pb-2">
              <button
                type="button"
                data-markdown-document-toggle
                aria-expanded={false}
                onClick={() => setExpanded(true)}
                className={TOGGLE_BUTTON_CLASS}
              >
                <ChevronDown className="size-3.5" aria-hidden="true" />
                {t("View all")}
              </button>
            </div>
          </>
        )}
      </div>
    </section>
  );
}

export default MarkdownDocumentCard;
