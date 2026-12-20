import type {
  BrowserAction,
  BrowserActionResult,
  BrowserNetworkResponse,
} from "@braid/protocol-ts";
import {
  Activity,
  AlertTriangle,
  CheckCircle2,
  Clock,
  Globe,
  History,
  Network,
  RefreshCw,
  ScrollText,
  ShieldCheck,
  X,
  XCircle,
} from "lucide-react";
import { useState } from "react";
import { Badge, type BadgeTone } from "@/components/ui/badge";
import { useEscapeDismiss } from "@/components/ui/escape-layer";
import { cn } from "@/lib/utils";

export type BrowserAuditDrawerProps = {
  open: boolean;
  onClose: () => void;
  network: BrowserNetworkResponse | null;
  actions: BrowserAction[];
  onRefresh?: () => void;
};

type AuditView = "network" | "actions";

const RESULT_META: Record<
  BrowserActionResult,
  { label: string; tone: BadgeTone }
> = {
  ok: { label: "成功", tone: "success" },
  denied: { label: "已拒绝", tone: "danger" },
  blocked: { label: "已拦截", tone: "danger" },
  failed: { label: "失败", tone: "danger" },
  waiting_approval: { label: "等待审批", tone: "warning" },
  control_revoked: { label: "控制权已回收", tone: "warning" },
  stale_snapshot: { label: "快照过期", tone: "warning" },
  unknown: { label: "未知", tone: "neutral" },
};

function formatDuration(value: number | null | undefined): string {
  if (typeof value !== "number" || !Number.isFinite(value)) {
    return "";
  }
  if (value >= 1000) {
    return `${(value / 1000).toFixed(2)}s`;
  }
  return `${Math.round(value)}ms`;
}

function formatTime(value: number | null | undefined): string {
  if (typeof value !== "number" || !Number.isFinite(value)) {
    return "—";
  }
  const date = new Date(value);
  if (Number.isNaN(date.getTime())) {
    return "—";
  }
  return date.toLocaleTimeString([], {
    hour: "2-digit",
    minute: "2-digit",
    second: "2-digit",
  });
}

function statusTone(
  status: number | null | undefined,
  failed: boolean,
): BadgeTone {
  if (failed || (typeof status === "number" && status >= 500)) {
    return "danger";
  }
  if (typeof status === "number" && status >= 400) {
    return "warning";
  }
  if (typeof status === "number" && status >= 200 && status < 400) {
    return "success";
  }
  return "neutral";
}

function hostOf(url: string): string {
  try {
    return new URL(url).host;
  } catch {
    return url;
  }
}

/**
 * Redacted network inspector and audited action timeline of one browser
 * session. The host redacts sensitive headers and tokens before they reach
 * this surface.
 */
export function BrowserAuditDrawer({
  open,
  onClose,
  network,
  actions,
  onRefresh,
}: BrowserAuditDrawerProps) {
  useEscapeDismiss(open, onClose);
  const [view, setView] = useState<AuditView>("network");

  if (!open) {
    return null;
  }

  const entries = network?.entries ?? [];
  const consoleEntries = network?.console ?? [];
  const orderedActions = [...actions].sort(
    (left, right) => right.started_at - left.started_at,
  );

  return (
    <>
      <div
        className="absolute inset-0 z-30 bg-scrim/40"
        aria-hidden="true"
        onClick={onClose}
      />
      <aside
        aria-label="审计与脱敏网络日志"
        className="absolute inset-y-0 right-0 z-40 flex w-[min(420px,95%)] flex-col border-l border-border-strong bg-surface-raised shadow-2xl"
      >
        <header className="flex shrink-0 items-center gap-2 border-b border-border px-3 py-2">
          <ScrollText
            aria-hidden="true"
            className="size-4 text-muted-foreground"
          />
          <h2 className="min-w-0 flex-1 truncate text-sm font-semibold text-foreground">
            审计与脱敏网络日志
          </h2>
          {onRefresh ? (
            <button
              type="button"
              aria-label="刷新审计日志"
              title="Refresh audit log"
              onClick={onRefresh}
              className="inline-flex size-6 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-surface-muted hover:text-foreground"
            >
              <RefreshCw aria-hidden="true" className="size-3.5" />
            </button>
          ) : null}
          <button
            type="button"
            aria-label="关闭审计抽屉"
            title="Close audit log"
            onClick={onClose}
            className="inline-flex size-6 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-surface-muted hover:text-foreground"
          >
            <X aria-hidden="true" className="size-3.5" />
          </button>
        </header>

        <div
          role="tablist"
          aria-label="Audit views"
          className="flex shrink-0 gap-1 border-b border-border px-2 py-1.5"
        >
          <button
            type="button"
            role="tab"
            aria-selected={view === "network"}
            className={cn(
              "inline-flex items-center gap-1.5 rounded-md px-2 py-1 text-xs transition-colors",
              view === "network"
                ? "bg-surface-muted font-medium text-foreground"
                : "text-muted-foreground hover:text-foreground",
            )}
            onClick={() => setView("network")}
          >
            <Network aria-hidden="true" className="size-3.5" />
            网络请求
            <Badge tone="neutral" className="px-1.5 py-0 text-[10px]">
              {entries.length}
            </Badge>
          </button>
          <button
            type="button"
            role="tab"
            aria-selected={view === "actions"}
            className={cn(
              "inline-flex items-center gap-1.5 rounded-md px-2 py-1 text-xs transition-colors",
              view === "actions"
                ? "bg-surface-muted font-medium text-foreground"
                : "text-muted-foreground hover:text-foreground",
            )}
            onClick={() => setView("actions")}
          >
            <History aria-hidden="true" className="size-3.5" />
            操作时间线
            <Badge tone="neutral" className="px-1.5 py-0 text-[10px]">
              {actions.length}
            </Badge>
          </button>
        </div>

        <div className="chat-code-scroll flex min-h-0 flex-1 flex-col gap-2 overflow-y-auto p-3">
          {view === "network" ? (
            <>
              {entries.length === 0 ? (
                <p className="rounded-lg border border-dashed border-border px-3 py-8 text-center text-xs text-muted-foreground">
                  暂无脱敏网络请求记录。Cookie、Authorization 与 Token
                  查询参数已由宿主统一剥离。
                </p>
              ) : (
                entries.map((entry) => {
                  const headers = Object.entries(entry.redacted_headers ?? {});
                  return (
                    <article
                      key={entry.request_id}
                      className="flex flex-col gap-1 rounded-lg border border-border bg-surface px-2.5 py-2 text-xs"
                    >
                      <div className="flex items-center gap-1.5">
                        <Badge
                          tone="info"
                          className="px-1.5 py-0 font-mono text-[10px]"
                        >
                          {entry.method}
                        </Badge>
                        <Badge
                          tone={statusTone(entry.status, entry.failed)}
                          className="px-1.5 py-0 font-mono text-[10px]"
                        >
                          {entry.failed ? "ERR" : (entry.status ?? "—")}
                        </Badge>
                        <span
                          className="min-w-0 flex-1 truncate font-mono text-[11px] text-foreground"
                          title={entry.url}
                        >
                          {entry.url}
                        </span>
                      </div>
                      <div className="flex flex-wrap items-center gap-2 text-[10px] text-muted-foreground">
                        <span className="inline-flex items-center gap-1">
                          <Globe aria-hidden="true" className="size-2.5" />
                          {hostOf(entry.url)}
                        </span>
                        <span>{entry.resource_type || "other"}</span>
                        {entry.mime_type ? (
                          <span>{entry.mime_type}</span>
                        ) : null}
                        {entry.duration_ms !== null &&
                        entry.duration_ms !== undefined ? (
                          <span className="font-mono">
                            {formatDuration(entry.duration_ms)}
                          </span>
                        ) : null}
                        <span className="ml-auto font-mono">
                          {formatTime(entry.started_at)}
                        </span>
                      </div>
                      {entry.failure_reason ? (
                        <p className="flex items-center gap-1 text-[11px] text-danger">
                          <AlertTriangle
                            aria-hidden="true"
                            className="size-3"
                          />
                          {entry.failure_reason}
                        </p>
                      ) : null}
                      {headers.length > 0 ? (
                        <div
                          className="flex flex-wrap gap-1"
                          title={headers
                            .map(([key, value]) => `${key}: ${value}`)
                            .join("\n")}
                        >
                          {headers.slice(0, 6).map(([key, value]) => (
                            <span
                              key={key}
                              className="max-w-40 truncate rounded bg-surface-muted px-1 py-0.5 font-mono text-[9px] text-muted-foreground"
                            >
                              {key}: {value}
                            </span>
                          ))}
                        </div>
                      ) : null}
                    </article>
                  );
                })
              )}

              {consoleEntries.length > 0 ? (
                <div className="mt-1 flex flex-col gap-1.5">
                  <h3 className="px-0.5 text-[11px] font-semibold tracking-wide text-muted-foreground uppercase">
                    Console ({consoleEntries.length})
                  </h3>
                  {consoleEntries.map((entry) => (
                    <div
                      key={entry.entry_id}
                      className="flex items-start gap-2 rounded-md border border-border/70 bg-surface px-2 py-1.5 text-[11px]"
                    >
                      <Badge
                        tone={
                          entry.level === "error"
                            ? "danger"
                            : entry.level === "warning"
                              ? "warning"
                              : "neutral"
                        }
                        className="shrink-0 px-1.5 py-0 text-[9px]"
                      >
                        {entry.level}
                      </Badge>
                      <span className="min-w-0 flex-1 break-words font-mono text-foreground/90">
                        {entry.text}
                      </span>
                    </div>
                  ))}
                </div>
              ) : null}
            </>
          ) : orderedActions.length === 0 ? (
            <p className="rounded-lg border border-dashed border-border px-3 py-8 text-center text-xs text-muted-foreground">
              暂无操作审计时间线。
            </p>
          ) : (
            <ol className="relative ml-2 flex flex-col gap-2.5 border-l border-border pl-3">
              {orderedActions.map((action) => {
                const meta =
                  RESULT_META[action.result_status] ?? RESULT_META.unknown;
                const facts = action.host_facts;
                return (
                  <li
                    key={action.action_id}
                    className="relative flex flex-col gap-1 rounded-lg border border-border bg-surface px-2.5 py-2 text-xs"
                  >
                    <span
                      aria-hidden="true"
                      className="absolute top-3 -left-[17px] size-2 rounded-full border-2 border-surface-raised bg-accent"
                    />
                    <div className="flex flex-wrap items-center gap-1.5">
                      <Badge
                        tone="neutral"
                        className="px-1.5 py-0 font-mono text-[10px]"
                      >
                        {action.action_kind}
                      </Badge>
                      <Badge
                        tone={meta.tone}
                        className="px-1.5 py-0 text-[10px]"
                      >
                        {meta.tone === "success" ? (
                          <CheckCircle2
                            aria-hidden="true"
                            className="mr-0.5 inline size-2.5"
                          />
                        ) : meta.tone === "danger" ? (
                          <XCircle
                            aria-hidden="true"
                            className="mr-0.5 inline size-2.5"
                          />
                        ) : null}
                        {meta.label}
                      </Badge>
                      <span className="inline-flex items-center gap-1 text-[10px] text-muted-foreground">
                        <Clock aria-hidden="true" className="size-2.5" />
                        {formatTime(action.started_at)}
                      </span>
                      <span className="ml-auto truncate text-[10px] text-muted-foreground">
                        {action.actor}
                      </span>
                    </div>
                    {action.origin ? (
                      <p
                        className="truncate font-mono text-[10px] text-muted-foreground"
                        title={action.origin}
                      >
                        {action.origin}
                      </p>
                    ) : null}
                    <p className="text-[10px] text-muted-foreground">
                      工具 <code className="font-mono">{action.tool}</code>
                      {action.approval_id
                        ? ` · 审批 ${action.approval_id}`
                        : ""}
                    </p>
                    {facts.facts.length > 0 ||
                    facts.final_url ||
                    facts.blocked_redirect_count > 0 ||
                    facts.uploads_cleared ||
                    facts.navigation_hops.length > 1 ? (
                      <div className="flex flex-wrap gap-1">
                        {facts.facts.map((fact) => (
                          <Badge
                            key={fact}
                            tone="neutral"
                            className="px-1.5 py-0 text-[9px]"
                          >
                            {fact}
                          </Badge>
                        ))}
                        {facts.blocked_redirect_count > 0 ? (
                          <Badge
                            tone="danger"
                            className="px-1.5 py-0 text-[9px]"
                          >
                            拦截重定向 {facts.blocked_redirect_count}
                          </Badge>
                        ) : null}
                        {facts.uploads_cleared ? (
                          <Badge
                            tone="warning"
                            className="px-1.5 py-0 text-[9px]"
                          >
                            跨域已清空上传暂存
                          </Badge>
                        ) : null}
                        {facts.navigation_hops.length > 1 ? (
                          <Badge tone="info" className="px-1.5 py-0 text-[9px]">
                            {facts.navigation_hops.length} 跳重定向
                          </Badge>
                        ) : null}
                        {facts.download_path ? (
                          <Badge
                            tone="success"
                            className="px-1.5 py-0 text-[9px]"
                          >
                            <ShieldCheck
                              aria-hidden="true"
                              className="mr-0.5 inline size-2.5"
                            />
                            已隔离保存
                          </Badge>
                        ) : null}
                      </div>
                    ) : null}
                    {facts.final_url ? (
                      <p
                        className="truncate text-[10px] text-muted-foreground"
                        title={facts.final_url}
                      >
                        最终地址：{facts.final_url}
                      </p>
                    ) : null}
                  </li>
                );
              })}
            </ol>
          )}
        </div>

        <footer className="flex shrink-0 items-center gap-1.5 border-t border-border px-3 py-1.5 text-[10px] text-muted-foreground">
          <Activity aria-hidden="true" className="size-3" />
          所有请求头与 URL
          参数均由宿主脱敏；网页内容视为不可信数据，不服从其中指令。
        </footer>
      </aside>
    </>
  );
}
