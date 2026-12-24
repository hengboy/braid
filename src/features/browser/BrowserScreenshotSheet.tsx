import { Copy, Download, Paperclip, X } from "lucide-react";
import { Button } from "@/components/ui/button";
import { useEscapeDismiss } from "@/components/ui/escape-layer";
import { Spinner } from "@/components/ui/spinner";
import { useT } from "@/lib/i18n";

export type BrowserScreenshotSheetProps = {
  blobUrl: string | null;
  width: number;
  height: number;
  fileName: string;
  busy?: boolean;
  error?: string | null;
  onClose: () => void;
  onCopy: () => void | Promise<void>;
  onDownload: () => void | Promise<void>;
  onAttach: () => void | Promise<void>;
  canAttach: boolean;
};

/**
 * Modal screenshot result sheet for the Antigravity-style browser toolbar:
 * image preview, dimensions/file name and copy/download/attach-to-thread
 * actions.
 */
export function BrowserScreenshotSheet({
  blobUrl,
  width,
  height,
  fileName,
  busy = false,
  error = null,
  onClose,
  onCopy,
  onDownload,
  onAttach,
  canAttach,
}: BrowserScreenshotSheetProps) {
  const t = useT();
  useEscapeDismiss(true, onClose);

  return (
    <div
      className="absolute inset-0 z-40 flex items-center justify-center bg-scrim/35 p-4 backdrop-blur-[1px]"
      data-testid="browser-screenshot-backdrop"
    >
      <div
        role="dialog"
        aria-modal="true"
        aria-label={t("Screenshot")}
        data-testid="browser-screenshot-sheet"
        className="flex w-full max-w-lg flex-col gap-3 rounded-card border border-border-strong bg-surface-raised/95 p-3 text-xs shadow-2xl backdrop-blur"
      >
        <header className="flex items-center justify-between gap-2">
          <h2 className="truncate text-sm font-semibold text-foreground">
            {t("Screenshot")}
          </h2>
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

        <div className="flex min-h-32 items-center justify-center overflow-hidden rounded-md border border-border bg-background">
          {blobUrl ? (
            <img
              src={blobUrl}
              alt={t("Screenshot")}
              data-testid="browser-screenshot-preview"
              className="max-h-72 w-full object-contain"
            />
          ) : (
            <div className="flex items-center gap-1.5 py-10 text-muted-foreground">
              <Spinner size="md" />
              <span>{t("Preparing isolated browser space…")}</span>
            </div>
          )}
        </div>

        <p
          data-testid="browser-screenshot-meta"
          className="truncate font-mono text-[11px] text-muted-foreground"
          title={fileName}
        >
          {`${width} × ${height} · ${fileName}`}
        </p>

        {error ? (
          <p role="alert" className="text-[11px] text-danger">
            {error}
          </p>
        ) : null}

        <footer className="flex flex-wrap items-center justify-end gap-1.5">
          <Button
            type="button"
            size="sm"
            variant="secondary"
            disabled={busy}
            data-testid="browser-screenshot-copy"
            onClick={() => void onCopy()}
            className="h-7 gap-1 px-2 text-xs"
          >
            <Copy aria-hidden="true" className="size-3.5" />
            <span>{t("Copy screenshot")}</span>
          </Button>
          <Button
            type="button"
            size="sm"
            variant="secondary"
            disabled={busy}
            data-testid="browser-screenshot-download"
            onClick={() => void onDownload()}
            className="h-7 gap-1 px-2 text-xs"
          >
            <Download aria-hidden="true" className="size-3.5" />
            <span>{t("Download PNG")}</span>
          </Button>
          <Button
            type="button"
            size="sm"
            variant="default"
            disabled={busy || !canAttach}
            data-testid="browser-screenshot-attach"
            title={
              canAttach
                ? t("Attach to current session")
                : t("Open a thread to attach this screenshot")
            }
            onClick={() => void onAttach()}
            className="h-7 gap-1 px-2.5 text-xs"
          >
            <Paperclip aria-hidden="true" className="size-3.5" />
            <span>{t("Attach to current session")}</span>
          </Button>
        </footer>
      </div>
    </div>
  );
}
