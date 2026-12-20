import type {
  BrowserDownload,
  BrowserDownloadStatus,
} from "@braid/protocol-ts";
import {
  AlertTriangle,
  Bot,
  Download,
  FolderOpen,
  RefreshCw,
  ShieldAlert,
  ShieldCheck,
  X,
} from "lucide-react";
import { Badge, type BadgeTone } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { useEscapeDismiss } from "@/components/ui/escape-layer";

export type BrowserDownloadsDrawerProps = {
  open: boolean;
  onClose: () => void;
  downloads: BrowserDownload[];
  onRefresh?: () => void;
  onReveal?: (path: string) => void | Promise<void>;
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

function formatBytes(value: number): string {
  if (!Number.isFinite(value) || value <= 0) {
    return "—";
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
 * Isolated download records. Every row is sandboxed; the surface offers
 * reveal-in-file-manager only and never exposes a direct execute action.
 */
export function BrowserDownloadsDrawer({
  open,
  onClose,
  downloads,
  onRefresh,
  onReveal,
}: BrowserDownloadsDrawerProps) {
  useEscapeDismiss(open, onClose);

  if (!open) {
    return null;
  }

  const sorted = [...downloads].sort(
    (left, right) =>
      (right.updated_at ?? right.created_at) -
      (left.updated_at ?? left.created_at),
  );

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
              title="Refresh downloads"
              onClick={onRefresh}
              className="inline-flex size-6 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-surface-muted hover:text-foreground"
            >
              <RefreshCw aria-hidden="true" className="size-3.5" />
            </button>
          ) : null}
          <button
            type="button"
            aria-label="关闭下载抽屉"
            title="Close downloads"
            onClick={onClose}
            className="inline-flex size-6 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-surface-muted hover:text-foreground"
          >
            <X aria-hidden="true" className="size-3.5" />
          </button>
        </header>

        <div className="chat-code-scroll flex min-h-0 flex-1 flex-col gap-2 overflow-y-auto p-3">
          {sorted.length === 0 ? (
            <p className="rounded-lg border border-dashed border-border px-3 py-8 text-center text-xs text-muted-foreground">
              暂无下载记录。Agent 触发的下载会先经过审批并进入会话隔离目录。
            </p>
          ) : (
            sorted.map((download) => {
              const meta = STATUS_META[download.status] ?? STATUS_META.unknown;
              const blocked = blockedDownload(download);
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
                      {[download.mime, formatBytes(download.size_bytes)]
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
                </article>
              );
            })
          )}
        </div>
      </aside>
    </>
  );
}
