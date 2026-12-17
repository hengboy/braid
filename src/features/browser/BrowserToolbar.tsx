import type { BrowserDownload, BrowserSession } from "@braid/protocol-ts";
import {
  ArrowLeft,
  ArrowRight,
  Bot,
  Download,
  Globe,
  Hand,
  Lock,
  MonitorUp,
  Plus,
  RefreshCw,
  ScrollText,
  ShieldAlert,
  ShieldCheck,
  Square,
  X,
} from "lucide-react";
import {
  type FormEvent,
  type RefObject,
  useEffect,
  useRef,
  useState,
} from "react";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { cn } from "@/lib/utils";

/** Who currently drives the hosted page. */
export type BrowserControlMode = "agent" | "human" | "waiting_human" | "idle";

export type BrowserToolbarProps = {
  sessionUrl: string;
  canGoBack?: boolean;
  canGoForward?: boolean;
  loading?: boolean;
  onBack: () => void;
  onForward: () => void;
  onReload: () => void;
  onStop: () => void;
  onNavigate: (url: string) => void;
  addressInputRef: RefObject<HTMLInputElement | null>;
  spaceName: string;
  sessions: BrowserSession[];
  activeSessionId: string | null;
  onActivateSession: (sessionId: string) => void;
  onCloseSession: (sessionId: string) => void;
  onNewSession: () => void;
  controlMode: BrowserControlMode;
  controlBusy?: boolean;
  onTakeControl: () => void;
  onReturnControl: () => void;
  nativeWindowSupported?: boolean;
  onOpenNativeWindow: () => void;
  downloads: BrowserDownload[];
  downloadsOpen?: boolean;
  onToggleDownloads: () => void;
  auditOpen?: boolean;
  onToggleAudit: () => void;
  delegateOpen?: boolean;
  onToggleDelegate?: () => void;
};

const iconButtonClass =
  "inline-flex size-7 shrink-0 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-surface-muted hover:text-foreground focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus disabled:pointer-events-none disabled:opacity-40";

const CONTROL_META: Record<
  BrowserControlMode,
  { label: string; pill: string; dot: string }
> = {
  agent: {
    label: "Agent 控制中",
    pill: "border-accent/40 bg-accent/10 text-accent",
    dot: "bg-accent",
  },
  human: {
    label: "人工接管中",
    pill: "border-success/40 bg-success-surface text-success",
    dot: "bg-success",
  },
  waiting_human: {
    label: "等待人工介入",
    pill: "border-warning/50 bg-warning-surface text-warning",
    dot: "bg-warning",
  },
  idle: {
    label: "空闲",
    pill: "border-border bg-surface-muted text-muted-foreground",
    dot: "bg-muted-foreground",
  },
};

/** Splits a URL into its highlighted origin and the rest of the address. */
export function splitBrowserUrl(url: string): {
  origin: string;
  rest: string;
  secure: boolean;
  scheme: "https" | "http" | "other";
} {
  const trimmed = url.trim();
  try {
    const parsed = new URL(trimmed);
    if (parsed.protocol === "https:" || parsed.protocol === "http:") {
      const origin = parsed.origin;
      const withoutOrigin = trimmed.slice(origin.length);
      return {
        origin,
        rest:
          withoutOrigin.startsWith("/") || withoutOrigin === ""
            ? withoutOrigin || "/"
            : withoutOrigin,
        secure: parsed.protocol === "https:",
        scheme: parsed.protocol === "https:" ? "https" : "http",
      };
    }
  } catch {
    // Relative or not-yet-complete input falls through as one muted segment.
  }
  return {
    origin: trimmed,
    rest: "",
    secure: false,
    scheme: "other",
  };
}

/** Normalizes address-bar input into a navigable http/https URL. */
export function normalizeBrowserAddress(raw: string): string | null {
  const trimmed = raw.trim();
  if (!trimmed) {
    return null;
  }
  if (
    /^(https?|about|file|chrome|data|view-source):/i.test(trimmed) ||
    /^[a-zA-Z][a-zA-Z0-9+.-]*:\/\//.test(trimmed)
  ) {
    return trimmed;
  }
  if (
    /^(localhost|127\.0\.0\.1|\[::1\]|0\.0\.0\.0)(:\d+)?(\/.*)?$/i.test(trimmed)
  ) {
    return `http://${trimmed}`;
  }
  if (!/\s/.test(trimmed) && (trimmed.includes(".") || trimmed.includes(":"))) {
    return `https://${trimmed}`;
  }
  return `https://www.google.com/search?q=${encodeURIComponent(trimmed)}`;
}

function sessionLabel(session: BrowserSession): string {
  const title = session.title?.trim();
  if (title && title.toLowerCase() !== "about:blank") {
    return title;
  }
  try {
    const parsed = new URL(session.url);
    return parsed.hostname || "New Tab";
  } catch {
    return "New Tab";
  }
}

/**
 * Browser chrome above the screencast canvas: navigation controls, a modern
 * origin-highlighting address bar, isolated Space indicator, same-Space tab
 * strip, control-ownership pill and the takeover / native-window actions.
 */
export function BrowserToolbar({
  sessionUrl,
  canGoBack = false,
  canGoForward = false,
  loading = false,
  onBack,
  onForward,
  onReload,
  onStop,
  onNavigate,
  addressInputRef,
  spaceName,
  sessions,
  activeSessionId,
  onActivateSession,
  onCloseSession,
  onNewSession,
  controlMode,
  controlBusy = false,
  onTakeControl,
  onReturnControl,
  nativeWindowSupported = true,
  onOpenNativeWindow,
  downloads,
  downloadsOpen = false,
  onToggleDownloads,
  auditOpen = false,
  onToggleAudit,
  delegateOpen = false,
  onToggleDelegate,
}: BrowserToolbarProps) {
  const [address, setAddress] = useState(sessionUrl ?? "");
  const [editing, setEditing] = useState(false);
  const localInputRef = useRef<HTMLInputElement | null>(null);
  const selectTimerRef = useRef<number | null>(null);

  useEffect(() => {
    if (!editing) {
      setAddress(sessionUrl ?? "");
    }
  }, [editing, sessionUrl]);

  useEffect(() => {
    return () => {
      if (selectTimerRef.current !== null) {
        window.clearTimeout(selectTimerRef.current);
        selectTimerRef.current = null;
      }
    };
  }, []);

  const setInputRef = (node: HTMLInputElement | null) => {
    localInputRef.current = node;
    addressInputRef.current = node;
  };

  const submitAddress = (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    const target = normalizeBrowserAddress(address);
    if (!target) {
      return;
    }
    onNavigate(target);
    setEditing(false);
    localInputRef.current?.blur();
  };

  const parts = splitBrowserUrl(sessionUrl ?? "");
  const control = CONTROL_META[controlMode];
  const pendingDownloads = downloads.filter(
    (download) =>
      download.status === "downloading" ||
      download.status === "pending" ||
      download.status === "pending_approval",
  ).length;

  return (
    <div className="flex shrink-0 flex-col gap-1.5 border-b border-border bg-surface/90 px-2 py-1.5 backdrop-blur">
      <div className="flex flex-wrap items-center gap-1">
        <button
          type="button"
          aria-label="Back"
          title="Back"
          disabled={!canGoBack}
          onClick={onBack}
          className={iconButtonClass}
        >
          <ArrowLeft aria-hidden="true" className="size-4" />
        </button>
        <button
          type="button"
          aria-label="Forward"
          title="Forward"
          disabled={!canGoForward}
          onClick={onForward}
          className={iconButtonClass}
        >
          <ArrowRight aria-hidden="true" className="size-4" />
        </button>
        <button
          type="button"
          aria-label="Reload"
          title="Reload"
          onClick={onReload}
          className={iconButtonClass}
        >
          <RefreshCw
            aria-hidden="true"
            className={cn("size-3.5", loading && "animate-spin")}
          />
        </button>
        <button
          type="button"
          aria-label="Stop loading"
          title="Stop"
          disabled={!loading}
          onClick={onStop}
          className={iconButtonClass}
        >
          <Square aria-hidden="true" className="size-3 fill-current" />
        </button>

        <form
          onSubmit={submitAddress}
          className="flex min-w-[160px] flex-1 items-center gap-1.5 rounded-full border border-border bg-surface-raised/80 py-1 pr-2 pl-2 shadow-xs transition-colors focus-within:border-accent/70 focus-within:ring-2 focus-within:ring-accent/15"
        >
          {parts.scheme === "https" ? (
            <Lock
              aria-label="Secure connection"
              className="size-3.5 shrink-0 text-success"
            />
          ) : parts.scheme === "http" ? (
            <ShieldAlert
              aria-label="Not secure"
              className="size-3.5 shrink-0 text-warning"
            />
          ) : (
            <Globe
              aria-hidden="true"
              className="size-3.5 shrink-0 text-muted-foreground"
            />
          )}
          <div className="relative min-w-0 flex-1">
            {!editing ? (
              <div
                aria-hidden="true"
                className="pointer-events-none absolute inset-0 flex items-center truncate text-xs"
              >
                <span className="shrink-0 font-medium text-foreground">
                  {parts.origin}
                </span>
                <span className="truncate text-muted-foreground">
                  {parts.rest}
                </span>
              </div>
            ) : null}
            <input
              ref={setInputRef}
              aria-label="Address bar"
              placeholder="Search or enter URL"
              value={address}
              spellCheck={false}
              autoComplete="off"
              className={cn(
                "h-5 w-full min-w-0 bg-transparent font-mono text-xs text-foreground outline-none placeholder:text-muted-foreground",
                !editing && "text-transparent caret-transparent",
              )}
              onChange={(event) => setAddress(event.target.value)}
              onFocus={(event) => {
                setEditing(true);
                const node = event.currentTarget;
                if (selectTimerRef.current !== null) {
                  window.clearTimeout(selectTimerRef.current);
                }
                selectTimerRef.current = window.setTimeout(() => {
                  selectTimerRef.current = null;
                  if (document.activeElement === node) {
                    node.select();
                  }
                }, 0);
              }}
              onBlur={() => {
                if (selectTimerRef.current !== null) {
                  window.clearTimeout(selectTimerRef.current);
                  selectTimerRef.current = null;
                }
                setEditing(false);
                setAddress(sessionUrl ?? "");
              }}
            />
          </div>
        </form>

        <span
          className={cn(
            "inline-flex shrink-0 items-center gap-1.5 rounded-full border px-2 py-1 text-[11px] font-medium",
            control.pill,
          )}
          aria-live="polite"
        >
          <span className="relative flex size-1.5">
            {controlMode === "agent" || controlMode === "waiting_human" ? (
              <span
                aria-hidden="true"
                className={cn(
                  "absolute inline-flex h-full w-full animate-ping rounded-full opacity-70",
                  control.dot,
                )}
              />
            ) : null}
            <span
              aria-hidden="true"
              className={cn(
                "relative inline-flex size-1.5 rounded-full",
                control.dot,
              )}
            />
          </span>
          {control.label}
        </span>

        {controlMode === "human" ? (
          <Button
            size="sm"
            aria-label="归还控制 (Return Control)"
            title="归还将控制权交还 Agent (Return Control)"
            disabled={controlBusy}
            className="shrink-0 border-none bg-success text-accent-foreground hover:bg-success/90 active:bg-success/80"
            onClick={onReturnControl}
          >
            <Hand aria-hidden="true" className="size-3.5" />
            归还控制
          </Button>
        ) : (
          <Button
            size="sm"
            variant="danger"
            aria-label="接管 (Take Control)"
            title="接管浏览器控制权 (Take Control)"
            disabled={controlBusy}
            className="shrink-0 shadow-[0_0_0_1px_rgba(255,255,255,0.08),0_4px_14px_-4px_rgba(220,70,50,0.7)]"
            onClick={onTakeControl}
          >
            <Hand aria-hidden="true" className="size-3.5" />
            接管
          </Button>
        )}

        <Button
          size="sm"
          variant="secondary"
          aria-label="原生窗口 (Native Window)"
          title={
            nativeWindowSupported
              ? "在原生 Chrome 窗口打开并完成登录 / 2FA / 中文输入"
              : "当前宿主不支持原生浏览器窗口"
          }
          disabled={!nativeWindowSupported}
          className="shrink-0"
          onClick={onOpenNativeWindow}
        >
          <MonitorUp aria-hidden="true" className="size-3.5" />
          原生窗口
        </Button>

        {onToggleDelegate ? (
          <Button
            size="sm"
            variant="secondary"
            data-testid="browser-delegate-btn"
            aria-label="隔离委派"
            aria-expanded={delegateOpen}
            title="隔离委派浏览器子代理 (Delegate)"
            className={cn(
              "shrink-0",
              delegateOpen && "border-accent/60 bg-accent/10 text-accent",
            )}
            onClick={onToggleDelegate}
          >
            <Bot aria-hidden="true" className="size-3.5" />
            隔离委派
          </Button>
        ) : null}

        <button
          type="button"
          aria-label="Downloads"
          title="Downloads"
          aria-expanded={downloadsOpen}
          onClick={onToggleDownloads}
          className={cn(
            iconButtonClass,
            "relative",
            downloadsOpen && "bg-surface-muted text-foreground",
          )}
        >
          <Download aria-hidden="true" className="size-4" />
          {pendingDownloads > 0 ? (
            <span
              aria-hidden="true"
              className="absolute -top-0.5 -right-0.5 flex h-4 min-w-4 items-center justify-center rounded-full bg-accent px-1 text-[9px] leading-none font-semibold text-accent-foreground"
            >
              {pendingDownloads}
            </span>
          ) : null}
        </button>
        <button
          type="button"
          aria-label="Audit & network"
          title="Audit & network log"
          aria-expanded={auditOpen}
          onClick={onToggleAudit}
          className={cn(
            iconButtonClass,
            auditOpen && "bg-surface-muted text-foreground",
          )}
        >
          <ScrollText aria-hidden="true" className="size-4" />
        </button>
      </div>

      <div className="flex min-w-0 items-center gap-1.5">
        <div
          className="flex min-w-0 max-w-44 shrink-0 items-center gap-1 rounded-md border border-success/25 bg-success-surface/50 px-1.5 py-0.5 text-[11px]"
          title={`项目隔离 Space：${spaceName}（独立 Profile，登录态不跨项目共享）`}
        >
          <ShieldCheck
            aria-hidden="true"
            className="size-3.5 shrink-0 text-success"
          />
          <span className="truncate font-medium text-foreground">
            {spaceName}
          </span>
          <Badge
            tone="success"
            className="shrink-0 px-1.5 py-0 text-[10px] leading-4"
          >
            隔离
          </Badge>
        </div>

        <div
          role="tablist"
          aria-label="Browser tabs"
          className="chat-code-scroll flex min-w-0 flex-1 items-center gap-1 overflow-x-auto"
        >
          {sessions.map((session) => {
            const active = session.session_id === activeSessionId;
            const label = sessionLabel(session);
            return (
              <div
                key={session.session_id}
                className={cn(
                  "group/tab flex max-w-48 shrink-0 items-center gap-0.5 rounded-md border transition-colors",
                  active
                    ? "border-border-strong bg-surface-raised text-foreground shadow-xs"
                    : "border-transparent text-muted-foreground hover:bg-surface-muted/70 hover:text-foreground",
                )}
              >
                <button
                  type="button"
                  role="tab"
                  aria-selected={active}
                  title={session.url || label}
                  className={cn(
                    "flex min-w-0 items-center gap-1 rounded-l-md py-0.5 pr-1 pl-1.5 text-[11px]",
                    "focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-accent",
                    active && "font-medium",
                  )}
                  onClick={() => onActivateSession(session.session_id)}
                >
                  <Globe
                    aria-hidden="true"
                    className="size-3 shrink-0 opacity-70"
                  />
                  <span className="max-w-28 truncate">{label}</span>
                </button>
                <button
                  type="button"
                  aria-label={`Close tab ${label}`}
                  title={`Close tab ${label}`}
                  className={cn(
                    "mr-0.5 flex size-4 shrink-0 items-center justify-center rounded-sm text-muted-foreground transition-colors",
                    "hover:bg-surface-muted hover:text-foreground focus-visible:outline-2 focus-visible:outline-offset-1 focus-visible:outline-accent",
                    active
                      ? "opacity-80"
                      : "opacity-55 group-hover/tab:opacity-100",
                  )}
                  onClick={(event) => {
                    event.stopPropagation();
                    onCloseSession(session.session_id);
                  }}
                >
                  <X aria-hidden="true" className="size-3" />
                </button>
              </div>
            );
          })}
          <button
            type="button"
            aria-label="New tab"
            title="New tab"
            onClick={onNewSession}
            className="inline-flex size-6 shrink-0 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-surface-muted hover:text-foreground focus-visible:outline-2 focus-visible:outline-offset-1 focus-visible:outline-focus"
          >
            <Plus aria-hidden="true" className="size-3.5" />
          </button>
        </div>
      </div>
    </div>
  );
}
