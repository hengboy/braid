import type { AttachmentInfo, BrowserGrabPayload } from "@braid/protocol-ts";
import { Check, Copy, Image, Paperclip, X } from "lucide-react";
import { useCallback, useState } from "react";
import { Button } from "@/components/ui/button";
import { useEscapeDismiss } from "@/components/ui/escape-layer";
import { requestComposerInsert } from "@/lib/composer-insert";
import { useT } from "@/lib/i18n";
import { cn } from "@/lib/utils";

export type GrabConfirmationSheetProps = {
  payload: BrowserGrabPayload;
  /** Object URL for the element screenshot fetched through the browser client. */
  screenshotUrl?: string | null;
  onClose: () => void;
  onCopyContext?: () => void | Promise<void>;
  onCopyScreenshot?: () => void | Promise<void>;
  onAttachToThread?: () => void | Promise<void>;
  canAttachToThread?: boolean;
  /** Optional fallbacks so the sheet can also attach directly when embedded. */
  screenshotBlob?: Blob | null;
  threadId?: string | null;
  onUploadAttachment?: (
    threadId: string,
    file: File,
  ) => Promise<AttachmentInfo>;
};

export type AttachGrabPayloadToComposerOptions = {
  threadId: string;
  payload: BrowserGrabPayload;
  screenshotBlob?: Blob | null;
  screenshotFileName?: string;
  onUploadAttachment?: (
    threadId: string,
    file: File,
  ) => Promise<AttachmentInfo>;
};

function roundDimension(value: number): string {
  return Number.isFinite(value) ? String(Math.round(value)) : "0";
}

function safeFileName(payload: BrowserGrabPayload): string {
  const raw = `${payload.tag_name || "element"}-screenshot.png`;
  return raw.replace(/[^a-zA-Z0-9._-]+/g, "-");
}

/** Renders one grabbed element as a structured Markdown context block. */
export function formatGrabPayloadAsMarkdown(
  payload: BrowserGrabPayload,
): string {
  const components =
    payload.react_components && payload.react_components.length > 0
      ? payload.react_components.join(" > ")
      : "-";
  const lines: string[] = [
    "## Element context",
    "",
    `- URL: ${payload.url}`,
    `- Title: ${payload.title}`,
    `- Tag: \`<${payload.tag_name}>\``,
    `- Role: ${payload.role?.trim() || "-"}`,
    `- Accessible name: ${payload.accessible_name?.trim() || "-"}`,
    `- Selector: \`${payload.selector}\``,
    `- Source file: ${payload.source_file?.trim() || "-"}`,
    `- React components: ${components}`,
    `- Element path: ${payload.element_path || "-"}`,
    `- Bounds: x=${roundDimension(payload.rect.x)}, y=${roundDimension(payload.rect.y)}, width=${roundDimension(payload.rect.width)}, height=${roundDimension(payload.rect.height)}`,
  ];
  if (payload.text_snippet?.trim()) {
    lines.push(`- Text snippet: ${payload.text_snippet.trim()}`);
  }
  if (payload.nearby_text?.trim()) {
    lines.push(`- Nearby text: ${payload.nearby_text.trim()}`);
  }
  if (payload.css_classes.length > 0) {
    lines.push(`- CSS classes: ${payload.css_classes.join(" ")}`);
  }
  const styleEntries = Object.entries(payload.computed_styles ?? {});
  if (styleEntries.length > 0) {
    lines.push("", "### Computed styles", "```css");
    for (const [key, value] of styleEntries) {
      lines.push(`${key}: ${value};`);
    }
    lines.push("```");
  }
  if (payload.html_snippet?.trim()) {
    lines.push("", "### HTML snippet", "```html", payload.html_snippet, "```");
  }
  return lines.join("\n");
}

/**
 * Inserts a grabbed element into the thread composer. When a screenshot blob
 * and an uploader are available the screenshot becomes a thread attachment and
 * the Markdown context is inserted alongside it; otherwise only text is sent.
 */
export async function attachGrabPayloadToComposer(
  options: AttachGrabPayloadToComposerOptions,
): Promise<void> {
  const markdown = formatGrabPayloadAsMarkdown(options.payload);
  if (options.screenshotBlob && options.onUploadAttachment) {
    const file = new File(
      [options.screenshotBlob],
      safeFileName(options.payload),
      {
        type: options.screenshotBlob.type || "image/png",
      },
    );
    const attachment = await options.onUploadAttachment(options.threadId, file);
    requestComposerInsert(options.threadId, markdown, [attachment]);
    return;
  }
  requestComposerInsert(options.threadId, markdown);
}

/**
 * Non-modal confirmation sheet for a grabbed element. Shows the element
 * screenshot, DOM identity, framework source context, computed styles and
 * sanitized HTML before the operator copies or attaches it to the composer.
 */
export function GrabConfirmationSheet({
  payload,
  screenshotUrl = null,
  onClose,
  onCopyContext,
  onCopyScreenshot,
  onAttachToThread,
  canAttachToThread = true,
  screenshotBlob = null,
  threadId = null,
  onUploadAttachment,
}: GrabConfirmationSheetProps) {
  const t = useT();
  const [busy, setBusy] = useState<"copy" | "attach" | null>(null);
  const [copied, setCopied] = useState<"context" | "screenshot" | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEscapeDismiss(true, onClose);

  const handleCopyContext = useCallback(async () => {
    if (busy !== null) {
      return;
    }
    setBusy("copy");
    setError(null);
    try {
      if (onCopyContext) {
        await onCopyContext();
      } else if (
        typeof navigator !== "undefined" &&
        navigator.clipboard &&
        typeof navigator.clipboard.writeText === "function"
      ) {
        await navigator.clipboard.writeText(
          formatGrabPayloadAsMarkdown(payload),
        );
      }
      setCopied("context");
    } catch {
      setError(t("Could not copy context to clipboard."));
    } finally {
      setBusy(null);
    }
  }, [busy, onCopyContext, payload, t]);

  const handleCopyScreenshot = useCallback(async () => {
    if (busy !== null) {
      return;
    }
    setBusy("copy");
    setError(null);
    try {
      if (onCopyScreenshot) {
        await onCopyScreenshot();
      }
      setCopied("screenshot");
    } catch {
      setError(t("Could not copy image to clipboard."));
    } finally {
      setBusy(null);
    }
  }, [busy, onCopyScreenshot, t]);

  const handleAttach = useCallback(async () => {
    if (busy !== null || !canAttachToThread) {
      return;
    }
    setBusy("attach");
    setError(null);
    try {
      if (onAttachToThread) {
        await onAttachToThread();
      } else if (threadId) {
        await attachGrabPayloadToComposer({
          threadId,
          payload,
          screenshotBlob,
          onUploadAttachment,
        });
      }
    } catch {
      setError(t("Could not attach to thread."));
    } finally {
      setBusy(null);
    }
  }, [
    busy,
    canAttachToThread,
    onAttachToThread,
    onUploadAttachment,
    payload,
    screenshotBlob,
    t,
    threadId,
  ]);

  const components = payload.react_components ?? [];
  const styleEntries = Object.entries(payload.computed_styles ?? {});
  const accessibleName = payload.accessible_name?.trim();
  const role = payload.role?.trim();
  const sourceFile = payload.source_file?.trim();
  const screenshotAvailable = Boolean(
    screenshotUrl || screenshotBlob || onCopyScreenshot,
  );
  const attachEnabled = canAttachToThread && busy === null;

  return (
    <aside
      aria-label={t("Element context")}
      data-testid="browser-grab-sheet"
      className="absolute inset-y-0 right-0 z-40 flex w-[min(24rem,100%)] flex-col border-l border-border-strong bg-surface-raised/95 shadow-2xl backdrop-blur"
    >
      <header className="flex shrink-0 items-center justify-between gap-2 border-b border-border px-3 py-2">
        <div className="min-w-0">
          <h2 className="truncate text-sm font-semibold text-foreground">
            {t("Element context")}
          </h2>
          <p className="truncate text-[11px] text-muted-foreground">
            {payload.title || payload.url}
          </p>
        </div>
        <button
          type="button"
          aria-label={t("Close")}
          title={t("Close")}
          onClick={onClose}
          className="inline-flex size-7 shrink-0 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-surface-muted hover:text-foreground focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus"
        >
          <X aria-hidden="true" className="size-4" />
        </button>
      </header>

      <div className="chat-code-scroll flex min-h-0 flex-1 flex-col gap-3 overflow-y-auto p-3 text-xs">
        {screenshotUrl ? (
          <img
            src={screenshotUrl}
            alt={t("Element preview")}
            data-testid="browser-grab-preview"
            className="max-h-48 w-full rounded-md border border-border bg-background object-contain"
          />
        ) : (
          <div className="flex h-24 items-center justify-center gap-1.5 rounded-md border border-dashed border-border text-muted-foreground">
            <Image aria-hidden="true" className="size-4" />
            <span>{t("No element preview")}</span>
          </div>
        )}

        <section className="flex flex-col gap-1.5 rounded-md border border-border bg-surface/70 p-2.5">
          <div className="flex flex-wrap items-center gap-1.5">
            <code className="rounded bg-accent/10 px-1.5 py-0.5 font-mono text-[11px] font-semibold text-accent">
              {`<${payload.tag_name}>`}
            </code>
            {role ? (
              <span className="rounded-full border border-border px-1.5 py-0.5 font-mono text-[10px] text-muted-foreground">
                {t("Role")}: {role}
              </span>
            ) : null}
            {accessibleName ? (
              <span className="min-w-0 truncate rounded-full border border-border px-1.5 py-0.5 text-[10px] text-foreground">
                {t("Accessible name")}: {accessibleName}
              </span>
            ) : null}
          </div>
          <dl className="grid grid-cols-[auto_minmax(0,1fr)] gap-x-2 gap-y-1 text-[11px]">
            <dt className="text-muted-foreground">{t("Selector")}</dt>
            <dd className="break-all font-mono text-foreground">
              {payload.selector}
            </dd>
            <dt className="text-muted-foreground">{t("Source file")}</dt>
            <dd className="break-all font-mono text-foreground">
              {sourceFile || "-"}
            </dd>
            <dt className="text-muted-foreground">{t("Dimensions")}</dt>
            <dd className="font-mono text-foreground">
              {`${roundDimension(payload.rect.width)} × ${roundDimension(payload.rect.height)} px`}
            </dd>
            <dt className="text-muted-foreground">{t("Position")}</dt>
            <dd className="font-mono text-foreground">
              {`x=${roundDimension(payload.rect.x)}, y=${roundDimension(payload.rect.y)}`}
            </dd>
          </dl>
        </section>

        <section className="flex flex-col gap-1">
          <h3 className="text-[11px] font-medium text-muted-foreground">
            {t("React components")}
          </h3>
          <p
            data-testid="browser-grab-components"
            className="break-words font-mono text-[11px] text-foreground"
          >
            {components.length > 0 ? components.join(" > ") : "-"}
          </p>
        </section>

        {styleEntries.length > 0 ? (
          <section className="flex flex-col gap-1">
            <h3 className="text-[11px] font-medium text-muted-foreground">
              {t("Computed styles")}
            </h3>
            <dl
              data-testid="browser-grab-styles"
              className="grid grid-cols-[auto_minmax(0,1fr)] gap-x-2 gap-y-0.5 rounded-md border border-border bg-surface/70 p-2 font-mono text-[10px]"
            >
              {styleEntries.map(([key, value]) => (
                <div key={key} className="contents">
                  <dt className="text-muted-foreground">{key}</dt>
                  <dd className="break-all text-foreground">{value}</dd>
                </div>
              ))}
            </dl>
          </section>
        ) : null}

        <section className="flex flex-col gap-1">
          <h3 className="text-[11px] font-medium text-muted-foreground">
            {t("HTML snippet")}
          </h3>
          <pre
            data-testid="browser-grab-html"
            className="chat-code-scroll max-h-48 overflow-auto rounded-md border border-border bg-surface/70 p-2 font-mono text-[10px] whitespace-pre-wrap text-foreground"
          >
            {payload.html_snippet || "-"}
          </pre>
        </section>

        {error ? (
          <p role="alert" className="text-[11px] text-danger">
            {error}
          </p>
        ) : null}
      </div>

      <footer className="flex shrink-0 flex-wrap items-center gap-1.5 border-t border-border p-2.5">
        <Button
          type="button"
          size="sm"
          variant="secondary"
          disabled={busy !== null}
          onClick={() => void handleCopyContext()}
          className="h-7 gap-1 px-2 text-xs"
        >
          {copied === "context" ? (
            <Check aria-hidden="true" className="size-3.5" />
          ) : (
            <Copy aria-hidden="true" className="size-3.5" />
          )}
          <span>{t("Copy context")}</span>
        </Button>
        <Button
          type="button"
          size="sm"
          variant="secondary"
          disabled={busy !== null || !screenshotAvailable}
          onClick={() => void handleCopyScreenshot()}
          className="h-7 gap-1 px-2 text-xs"
        >
          {copied === "screenshot" ? (
            <Check aria-hidden="true" className="size-3.5" />
          ) : (
            <Image aria-hidden="true" className="size-3.5" />
          )}
          <span>{t("Copy screenshot")}</span>
        </Button>
        <Button
          type="button"
          size="sm"
          variant="default"
          disabled={!attachEnabled}
          title={
            canAttachToThread
              ? t("Attach to thread")
              : t("Open a thread to attach this screenshot")
          }
          onClick={() => void handleAttach()}
          className={cn("ml-auto h-7 gap-1 px-2.5 text-xs")}
        >
          <Paperclip aria-hidden="true" className="size-3.5" />
          <span>{t("Attach to thread")}</span>
        </Button>
      </footer>
    </aside>
  );
}
