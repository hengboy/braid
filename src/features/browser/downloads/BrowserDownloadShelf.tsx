import type {
  BrowserDownload,
  BrowserUploadStagedFile,
} from "@braid/protocol-ts";
import {
  CheckCircle2,
  Download,
  FolderOpen,
  Paperclip,
  ShieldAlert,
  Upload,
  X,
} from "lucide-react";
import { type FormEvent, useState } from "react";
import { Spinner } from "@/components/ui/spinner";
import { useT } from "@/lib/i18n";
import { cn } from "@/lib/utils";

export function formatByteSize(
  value: number | null | undefined,
  emptyLabel = "0 B",
): string {
  if (typeof value !== "number" || !Number.isFinite(value) || value < 0) {
    return emptyLabel;
  }
  if (value === 0 && emptyLabel !== "0 B") {
    return emptyLabel;
  }
  if (value >= 1024 * 1024 * 1024) {
    return `${(value / (1024 * 1024 * 1024)).toFixed(2)} GB`;
  }
  if (value >= 1024 * 1024) {
    return `${(value / (1024 * 1024)).toFixed(1)} MB`;
  }
  if (value >= 1024) {
    return `${(value / 1024).toFixed(0)} KB`;
  }
  return `${Math.round(value)} B`;
}

export type BrowserDownloadShelfProps = {
  downloads: BrowserDownload[];
  stagedUploads: BrowserUploadStagedFile[];
  cancellingIds?: ReadonlySet<string>;
  uploadBusy?: boolean;
  uploadError?: string | null;
  canPickUploadFile?: boolean;
  onCancelDownload: (downloadId: string) => void;
  onReveal: (path: string) => void;
  onDismissItem: (download: BrowserDownload) => void;
  onCloseShelf: () => void;
  onOpenDrawer: () => void;
  onStageUpload: (sourcePath: string) => Promise<void> | void;
  onPickUploadFile?: () => Promise<void> | void;
};

function isInProgress(status: BrowserDownload["status"]): boolean {
  return (
    status === "downloading" ||
    status === "pending" ||
    status === "pending_approval"
  );
}

function isBlocked(status: BrowserDownload["status"]): boolean {
  return status === "denied" || status === "failed";
}

function computeDownloadPercent(download: BrowserDownload): number | null {
  const total =
    typeof download.total_bytes === "number" && download.total_bytes > 0
      ? download.total_bytes
      : download.size_bytes > 0
        ? download.size_bytes
        : null;
  const received =
    typeof download.received_bytes === "number" && download.received_bytes >= 0
      ? download.received_bytes
      : null;
  if (total === null || received === null) {
    return null;
  }
  return Math.max(0, Math.min(100, Math.round((received / total) * 100)));
}

/**
 * Compact collapsible download shelf directly beneath the browser toolbar,
 * paired with a quick staged-upload entry for the active session.
 */
export function BrowserDownloadShelf({
  downloads,
  stagedUploads,
  cancellingIds,
  uploadBusy = false,
  uploadError = null,
  canPickUploadFile = false,
  onCancelDownload,
  onReveal,
  onDismissItem,
  onCloseShelf,
  onOpenDrawer,
  onStageUpload,
  onPickUploadFile,
}: BrowserDownloadShelfProps) {
  const t = useT();
  const [uploadComposerOpen, setUploadComposerOpen] = useState(false);
  const [uploadPath, setUploadPath] = useState("");

  const handleStageSubmit = async (event: FormEvent) => {
    event.preventDefault();
    const trimmed = uploadPath.trim();
    if (!trimmed || uploadBusy) {
      return;
    }
    try {
      await onStageUpload(trimmed);
      setUploadPath("");
    } catch {
      // Error surfaced via uploadError.
    }
  };

  return (
    <section
      data-testid="browser-download-shelf"
      aria-label={t("Download shelf")}
      className="flex shrink-0 flex-col gap-1.5 border-b border-border bg-surface-raised/90 px-2.5 py-1.5 text-xs backdrop-blur"
    >
      <div className="flex items-start gap-2">
        <div className="chat-code-scroll flex max-h-36 min-w-0 flex-1 flex-col gap-1 overflow-y-auto pr-0.5">
          {downloads.map((download) => {
            const active = isInProgress(download.status);
            const blocked = isBlocked(download.status);
            const completed = download.status === "completed";
            const cancelled = download.status === "cancelled";
            const percent = computeDownloadPercent(download);
            const cancelling =
              cancellingIds?.has(download.download_id) ?? false;
            const totalBytes =
              typeof download.total_bytes === "number" &&
              download.total_bytes > 0
                ? download.total_bytes
                : download.size_bytes > 0
                  ? download.size_bytes
                  : null;
            const receivedBytes =
              typeof download.received_bytes === "number" &&
              download.received_bytes >= 0
                ? download.received_bytes
                : null;

            return (
              <div
                key={download.download_id}
                data-testid={`browser-download-item-${download.download_id}`}
                data-download-status={download.status}
                className={cn(
                  "flex items-center gap-2 rounded-md border px-2 py-1",
                  blocked
                    ? "border-danger/45 bg-danger-surface/60 text-danger"
                    : completed
                      ? "border-success/35 bg-surface text-foreground"
                      : "border-border bg-surface text-foreground",
                )}
              >
                <span
                  className={cn(
                    "flex size-5 shrink-0 items-center justify-center rounded",
                    blocked
                      ? "text-danger"
                      : completed
                        ? "text-success"
                        : "text-accent",
                  )}
                >
                  {blocked ? (
                    <ShieldAlert aria-hidden="true" className="size-3.5" />
                  ) : completed ? (
                    <CheckCircle2 aria-hidden="true" className="size-3.5" />
                  ) : active ? (
                    <Spinner size="sm" className="text-accent" />
                  ) : (
                    <Download aria-hidden="true" className="size-3.5" />
                  )}
                </span>

                <div className="min-w-0 flex-1">
                  <div className="flex items-center gap-2">
                    <span
                      className="min-w-0 truncate font-medium"
                      title={download.filename}
                    >
                      {download.filename || t("Unnamed file")}
                    </span>

                    {active ? (
                      <span className="shrink-0 font-mono text-[10px] text-muted-foreground">
                        {percent !== null
                          ? `${percent}% · ${formatByteSize(receivedBytes)} / ${formatByteSize(totalBytes)}`
                          : receivedBytes !== null && receivedBytes > 0
                            ? formatByteSize(receivedBytes)
                            : download.status === "pending_approval"
                              ? t("Pending approval")
                              : t("Downloading…")}
                      </span>
                    ) : completed ? (
                      <span className="shrink-0 text-[10px] font-medium text-success">
                        {t("Completed")}
                        {totalBytes !== null
                          ? ` · ${formatByteSize(totalBytes)}`
                          : ""}
                      </span>
                    ) : blocked ? (
                      <span className="shrink-0 text-[10px] font-medium text-danger">
                        {download.status === "denied"
                          ? t("Blocked by security policy")
                          : t("Download failed")}
                      </span>
                    ) : cancelled ? (
                      <span className="shrink-0 text-[10px] text-muted-foreground">
                        {t("Cancelled")}
                      </span>
                    ) : null}
                  </div>

                  {active && download.status === "downloading" ? (
                    <div
                      role="progressbar"
                      aria-label={t("Download progress for {filename}", {
                        filename: download.filename || t("Unnamed file"),
                      })}
                      aria-valuemin={0}
                      aria-valuemax={100}
                      aria-valuenow={percent ?? undefined}
                      className="mt-1 h-1 w-full overflow-hidden rounded-full bg-surface-muted"
                    >
                      <div
                        className="h-full rounded-full bg-accent transition-[width] duration-150 ease-out"
                        style={{ width: `${percent ?? 12}%` }}
                      />
                    </div>
                  ) : null}
                </div>

                <div className="flex shrink-0 items-center gap-1">
                  {active ? (
                    <button
                      type="button"
                      data-testid={`browser-download-cancel-${download.download_id}`}
                      aria-label={t("Cancel")}
                      disabled={cancelling}
                      onClick={() => onCancelDownload(download.download_id)}
                      className="inline-flex h-6 items-center rounded border border-border px-2 text-[11px] text-muted-foreground transition-colors hover:bg-surface-muted hover:text-foreground disabled:pointer-events-none disabled:opacity-40"
                    >
                      {t("Cancel")}
                    </button>
                  ) : null}

                  {completed ? (
                    <button
                      type="button"
                      disabled={!download.sandbox_path}
                      onClick={() => onReveal(download.sandbox_path)}
                      className="inline-flex h-6 items-center gap-1 rounded border border-border px-2 text-[11px] text-muted-foreground transition-colors hover:bg-surface-muted hover:text-foreground disabled:pointer-events-none disabled:opacity-40"
                    >
                      <FolderOpen aria-hidden="true" className="size-3" />
                      <span>{t("Show in folder")}</span>
                    </button>
                  ) : null}

                  {!active ? (
                    <button
                      type="button"
                      aria-label={t("Dismiss download")}
                      title={t("Dismiss")}
                      onClick={() => onDismissItem(download)}
                      className="inline-flex size-6 items-center justify-center rounded text-muted-foreground transition-colors hover:bg-surface-muted hover:text-foreground"
                    >
                      <X aria-hidden="true" className="size-3" />
                    </button>
                  ) : null}
                </div>
              </div>
            );
          })}
        </div>

        <div className="flex shrink-0 items-center gap-1">
          <button
            type="button"
            data-testid="browser-shelf-stage-upload-btn"
            aria-expanded={uploadComposerOpen}
            onClick={() => setUploadComposerOpen((open) => !open)}
            className={cn(
              "inline-flex h-7 items-center gap-1 rounded-md border px-2 text-[11px] transition-colors",
              uploadComposerOpen
                ? "border-accent/60 bg-accent/15 text-accent"
                : "border-border bg-surface text-muted-foreground hover:bg-surface-muted hover:text-foreground",
            )}
          >
            <Upload aria-hidden="true" className="size-3" />
            <span>{t("Stage upload")}</span>
            {stagedUploads.length > 0 ? (
              <span className="rounded-full bg-accent/20 px-1 font-mono text-[10px] text-accent">
                {stagedUploads.length}
              </span>
            ) : null}
          </button>

          <button
            type="button"
            onClick={onOpenDrawer}
            className="inline-flex h-7 items-center rounded-md border border-border bg-surface px-2 text-[11px] text-muted-foreground transition-colors hover:bg-surface-muted hover:text-foreground"
          >
            {t("All downloads")}
          </button>

          <button
            type="button"
            aria-label={t("Close download shelf")}
            title={t("Close download shelf")}
            onClick={onCloseShelf}
            className="inline-flex size-7 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-surface-muted hover:text-foreground"
          >
            <X aria-hidden="true" className="size-3.5" />
          </button>
        </div>
      </div>

      {uploadComposerOpen ? (
        <div
          data-testid="browser-shelf-upload-panel"
          className="flex flex-col gap-1.5 rounded-md border border-border bg-surface p-2"
        >
          <form
            onSubmit={(event) => void handleStageSubmit(event)}
            className="flex min-w-0 items-center gap-1.5"
          >
            <input
              type="text"
              data-testid="browser-shelf-upload-input"
              aria-label={t("Local file path to stage")}
              placeholder={t("Enter local file path to stage for upload")}
              value={uploadPath}
              disabled={uploadBusy}
              onChange={(event) => setUploadPath(event.target.value)}
              className="h-7 min-w-0 flex-1 rounded border border-border bg-surface-raised px-2 font-mono text-[11px] text-foreground outline-none focus:border-accent"
            />
            {canPickUploadFile && onPickUploadFile ? (
              <button
                type="button"
                disabled={uploadBusy}
                onClick={() => void onPickUploadFile()}
                className="inline-flex h-7 shrink-0 items-center rounded border border-border px-2 text-[11px] text-muted-foreground transition-colors hover:bg-surface-muted hover:text-foreground disabled:opacity-40"
              >
                {t("Browse")}
              </button>
            ) : null}
            <button
              type="submit"
              data-testid="browser-shelf-upload-submit"
              disabled={uploadBusy || uploadPath.trim().length === 0}
              className="inline-flex h-7 shrink-0 items-center gap-1 rounded bg-accent px-2.5 text-[11px] font-medium text-accent-foreground transition-opacity hover:opacity-90 disabled:pointer-events-none disabled:opacity-40"
            >
              {uploadBusy ? <Spinner size="sm" /> : null}
              <span>{t("Stage")}</span>
            </button>
          </form>

          {uploadError ? (
            <p role="alert" className="text-[11px] text-danger">
              {uploadError}
            </p>
          ) : null}

          {stagedUploads.length > 0 ? (
            <div className="flex flex-wrap items-center gap-1">
              {stagedUploads.map((file) => (
                <span
                  key={file.staged_file_id}
                  data-testid={`browser-staged-upload-${file.staged_file_id}`}
                  className="inline-flex max-w-full items-center gap-1 rounded-full border border-border bg-surface-raised px-2 py-0.5 text-[10px] text-foreground"
                  title={file.sandbox_path}
                >
                  <Paperclip
                    aria-hidden="true"
                    className="size-2.5 shrink-0 text-muted-foreground"
                  />
                  <span className="truncate">{file.filename}</span>
                  <span className="shrink-0 font-mono text-muted-foreground">
                    {formatByteSize(file.size_bytes)}
                  </span>
                </span>
              ))}
            </div>
          ) : null}
        </div>
      ) : null}
    </section>
  );
}
