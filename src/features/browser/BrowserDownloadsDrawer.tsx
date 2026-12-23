import type {
  BrowserDownload,
  BrowserDownloadStatus,
  BrowserUploadStagedFile,
} from "@braid/protocol-ts";
import {
  AlertTriangle,
  Bot,
  Download,
  FolderOpen,
  Paperclip,
  RefreshCw,
  ShieldAlert,
  ShieldCheck,
  Upload,
  X,
} from "lucide-react";
import { type FormEvent, useState } from "react";
import { Badge, type BadgeTone } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { useEscapeDismiss } from "@/components/ui/escape-layer";
import { Spinner } from "@/components/ui/spinner";
import { useT } from "@/lib/i18n";
import { formatByteSize } from "./downloads/BrowserDownloadShelf";

export type BrowserDownloadsDrawerProps = {
  open: boolean;
  onClose: () => void;
  downloads: BrowserDownload[];
  stagedUploads?: BrowserUploadStagedFile[];
  cancellingIds?: ReadonlySet<string>;
  uploadBusy?: boolean;
  uploadError?: string | null;
  canPickUploadFile?: boolean;
  onRefresh?: () => void;
  onReveal?: (path: string) => void | Promise<void>;
  onCancelDownload?: (downloadId: string) => void | Promise<void>;
  onStageUpload?: (sourcePath: string) => void | Promise<void>;
  onPickUploadFile?: () => void | Promise<void>;
};

const STATUS_META: Record<
  BrowserDownloadStatus,
  { label: string; tone: BadgeTone }
> = {
  pending: { label: "等待中", tone: "neutral" },
  pending_approval: { label: "待审批", tone: "warning" },
  downloading: { label: "下载中", tone: "info" },
  completed: { label: "已完成（隔离）", tone: "success" },
  denied: { label: "安全拦截", tone: "danger" },
  failed: { label: "失败", tone: "danger" },
  cancelled: { label: "已取消", tone: "neutral" },
  unknown: { label: "未知", tone: "neutral" },
};

function sourceHost(url: string): string {
  try {
    return new URL(url).host;
  } catch {
    return url;
  }
}

function blockedDownload(download: BrowserDownload): boolean {
  return (
    download.status === "denied" ||
    download.status === "failed" ||
    download.status === "cancelled"
  );
}

/**
 * Isolated download records and staged upload sandbox. Every download row is
 * sandboxed; the surface offers reveal-in-file-manager only and never exposes
 * a direct execute action.
 */
export function BrowserDownloadsDrawer({
  open,
  onClose,
  downloads,
  stagedUploads = [],
  cancellingIds,
  uploadBusy = false,
  uploadError = null,
  canPickUploadFile = false,
  onRefresh,
  onReveal,
  onCancelDownload,
  onStageUpload,
  onPickUploadFile,
}: BrowserDownloadsDrawerProps) {
  const t = useT();
  const [uploadPath, setUploadPath] = useState("");
  useEscapeDismiss(open, onClose);

  if (!open) {
    return null;
  }

  const sorted = [...downloads].sort(
    (left, right) =>
      (right.updated_at ?? right.created_at) -
      (left.updated_at ?? left.created_at),
  );

  const handleUploadSubmit = async (event: FormEvent) => {
    event.preventDefault();
    const trimmed = uploadPath.trim();
    if (!trimmed || !onStageUpload || uploadBusy) {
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
    <>
      <div
        className="absolute inset-0 z-30 bg-scrim/40"
        aria-hidden="true"
        onClick={onClose}
      />
      <aside
        aria-label="隔离下载记录"
        className="absolute inset-y-0 right-0 z-40 flex w-[min(380px,94%)] flex-col border-l border-border-strong bg-surface-raised shadow-2xl"
      >
        <header className="flex shrink-0 items-center gap-2 border-b border-border px-3 py-2">
          <Download
            aria-hidden="true"
            className="size-4 text-muted-foreground"
          />
          <h2 className="min-w-0 flex-1 truncate text-sm font-semibold text-foreground">
            隔离下载
          </h2>
          <Badge tone="neutral">{sorted.length}</Badge>
          {onRefresh ? (
            <button
              type="button"
              aria-label="刷新下载列表"
              title={t("Refresh downloads")}
              onClick={onRefresh}
              className="inline-flex size-6 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-surface-muted hover:text-foreground"
            >
              <RefreshCw aria-hidden="true" className="size-3.5" />
            </button>
          ) : null}
          <button
            type="button"
            aria-label="关闭下载抽屉"
            title={t("Close downloads")}
            onClick={onClose}
            className="inline-flex size-6 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-surface-muted hover:text-foreground"
          >
            <X aria-hidden="true" className="size-3.5" />
          </button>
        </header>

        <div className="chat-code-scroll flex min-h-0 flex-1 flex-col gap-3 overflow-y-auto p-3">
          {onStageUpload ? (
            <section
              aria-label={t("Staged uploads")}
              data-testid="browser-drawer-uploads"
              className="flex flex-col gap-2 rounded-lg border border-border bg-surface p-2.5 text-xs"
            >
              <div className="flex items-center gap-1.5">
                <Upload
                  aria-hidden="true"
                  className="size-3.5 text-muted-foreground"
                />
                <h3 className="min-w-0 flex-1 text-xs font-semibold text-foreground">
                  {t("Staged uploads")}
                </h3>
                <Badge tone="neutral">{stagedUploads.length}</Badge>
              </div>
              <form
                onSubmit={(event) => void handleUploadSubmit(event)}
                className="flex items-center gap-1.5"
              >
                <input
                  type="text"
                  data-testid="browser-drawer-upload-input"
                  aria-label={t("Local file path to stage")}
                  placeholder={t("Enter local file path to stage for upload")}
                  value={uploadPath}
                  disabled={uploadBusy}
                  onChange={(event) => setUploadPath(event.target.value)}
                  className="h-7 min-w-0 flex-1 rounded border border-border bg-surface-raised px-2 font-mono text-[11px] text-foreground outline-none focus:border-accent"
                />
                {canPickUploadFile && onPickUploadFile ? (
                  <Button
                    size="sm"
                    variant="outline"
                    type="button"
                    disabled={uploadBusy}
                    onClick={() => void onPickUploadFile()}
                  >
                    {t("Browse")}
                  </Button>
                ) : null}
                <Button
                  size="sm"
                  type="submit"
                  data-testid="browser-drawer-upload-submit"
                  disabled={uploadBusy || uploadPath.trim().length === 0}
                >
                  {uploadBusy ? <Spinner size="sm" /> : null}
                  {t("Stage upload")}
                </Button>
              </form>
              {uploadError ? (
                <p role="alert" className="text-[11px] text-danger">
                  {uploadError}
                </p>
              ) : null}
              {stagedUploads.length === 0 ? (
                <p className="text-[11px] text-muted-foreground">
                  {t(
                    "No files staged yet. Staged files stay in the session upload sandbox.",
                  )}
                </p>
              ) : (
                <ul className="flex flex-col gap-1">
                  {stagedUploads.map((file) => (
                    <li
                      key={file.staged_file_id}
                      data-testid={`browser-drawer-staged-${file.staged_file_id}`}
                      className="flex items-center gap-2 rounded border border-border bg-surface-raised/70 px-2 py-1"
                    >
                      <Paperclip
                        aria-hidden="true"
                        className="size-3 shrink-0 text-muted-foreground"
                      />
                      <div className="min-w-0 flex-1">
                        <p
                          className="truncate font-medium text-foreground"
                          title={file.filename}
                        >
                          {file.filename}
                        </p>
                        <p
                          className="truncate font-mono text-[10px] text-muted-foreground"
                          title={file.sandbox_path}
                        >
                          {file.sandbox_path}
                        </p>
                      </div>
                      <span className="shrink-0 font-mono text-[10px] text-muted-foreground">
                        {formatByteSize(file.size_bytes, "—")}
                      </span>
                    </li>
                  ))}
                </ul>
              )}
            </section>
          ) : null}

          {sorted.length === 0 ? (
            <p className="rounded-lg border border-dashed border-border px-3 py-8 text-center text-xs text-muted-foreground">
              暂无下载记录。Agent 触发的下载会先经过审批并进入会话隔离目录。
            </p>
          ) : (
            sorted.map((download) => {
              const meta = STATUS_META[download.status] ?? STATUS_META.unknown;
              const blocked = blockedDownload(download);
              const inProgress =
                download.status === "downloading" ||
                download.status === "pending" ||
                download.status === "pending_approval";
              const cancelling =
                cancellingIds?.has(download.download_id) ?? false;
              const displaySize =
                typeof download.total_bytes === "number" &&
                download.total_bytes > 0
                  ? download.total_bytes
                  : download.size_bytes;
              return (
                <article
                  key={download.download_id}
                  className="flex flex-col gap-1.5 rounded-lg border border-border bg-surface px-2.5 py-2 text-xs"
                >
                  <div className="flex items-start gap-2">
                    <span
                      className={`mt-0.5 flex size-6 shrink-0 items-center justify-center rounded-md ${
                        blocked
                          ? "bg-danger-surface text-danger"
                          : "bg-surface-muted text-muted-foreground"
                      }`}
                    >
                      {blocked ? (
                        <ShieldAlert aria-hidden="true" className="size-3.5" />
                      ) : (
                        <Download aria-hidden="true" className="size-3.5" />
                      )}
                    </span>
                    <div className="min-w-0 flex-1">
                      <p
                        className="truncate font-medium text-foreground"
                        title={download.filename}
                      >
                        {download.filename || "未命名文件"}
                      </p>
                      <p
                        className="truncate font-mono text-[10px] text-muted-foreground"
                        title={download.url}
                      >
                        {sourceHost(download.url)}
                        {download.redirect_origin
                          ? ` · 重定向自 ${download.redirect_origin}`
                          : ""}
                      </p>
                    </div>
                  </div>

                  <div className="flex flex-wrap items-center gap-1">
                    <Badge
                      tone="info"
                      className="gap-1 px-1.5 py-0 text-[10px]"
                    >
                      <Bot aria-hidden="true" className="size-2.5" />
                      Agent
                    </Badge>
                    <Badge tone={meta.tone} className="px-1.5 py-0 text-[10px]">
                      {meta.tone === "success" ? (
                        <ShieldCheck
                          aria-hidden="true"
                          className="mr-0.5 inline size-2.5"
                        />
                      ) : null}
                      {meta.label}
                    </Badge>
                    <span className="ml-auto font-mono text-[10px] text-muted-foreground">
                      {[download.mime, formatByteSize(displaySize, "—")]
                        .filter(Boolean)
                        .join(" · ")}
                    </span>
                  </div>

                  {download.sandbox_path ? (
                    <p
                      className="truncate rounded bg-surface-muted/70 px-1.5 py-0.5 font-mono text-[10px] text-muted-foreground"
                      title={download.sandbox_path}
                    >
                      {download.sandbox_path}
                    </p>
                  ) : null}

                  <div className="flex items-center justify-between gap-2">
                    <span className="flex items-center gap-1 text-[10px] text-muted-foreground">
                      {blocked ? (
                        <>
                          <AlertTriangle
                            aria-hidden="true"
                            className="size-3 text-danger"
                          />
                          已拦截，未离开隔离区
                        </>
                      ) : (
                        "保存于会话隔离沙箱，不提供直接执行"
                      )}
                    </span>
                    <div className="flex items-center gap-1">
                      {inProgress && onCancelDownload ? (
                        <Button
                          size="sm"
                          variant="outline"
                          disabled={cancelling}
                          onClick={() =>
                            void onCancelDownload(download.download_id)
                          }
                        >
                          {t("Cancel")}
                        </Button>
                      ) : null}
                      <Button
                        size="sm"
                        variant="outline"
                        title="Reveal in folder"
                        disabled={!download.sandbox_path || !onReveal}
                        onClick={() => void onReveal?.(download.sandbox_path)}
                      >
                        <FolderOpen aria-hidden="true" className="size-3.5" />
                        在文件夹中显示
                      </Button>
                    </div>
                  </div>
                </article>
              );
            })
          )}
        </div>
      </aside>
    </>
  );
}
