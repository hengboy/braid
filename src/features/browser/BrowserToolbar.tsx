import type { BrowserDownload, BrowserSession } from "@braid/protocol-ts";
import {
  ArrowLeft,
  ArrowRight,
  Bot,
  ChevronDown,
  ChevronUp,
  Download,
  Ellipsis,
  ExternalLink,
  Globe,
  Hand,
  Layers,
  LoaderCircle,
  Lock,
  MonitorUp,
  Plus,
  RefreshCw,
  ScrollText,
  Search,
  ShieldAlert,
  ShieldCheck,
  Square,
  X,
} from "lucide-react";
import {
  type FormEvent,
  type KeyboardEvent as ReactKeyboardEvent,
  type RefObject,
  useEffect,
  useRef,
  useState,
} from "react";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { useEscapeDismiss } from "@/components/ui/escape-layer";
import { useT } from "@/lib/i18n";
import { cn } from "@/lib/utils";

/** Who currently drives the hosted page. */
export type BrowserControlMode = "agent" | "human" | "waiting_human" | "idle";

/** Whether session tabs show only the current thread or the whole project Space. */
export type BrowserTabScope = "thread" | "project";

/** One in-page find result reported by the host. */
export type BrowserFindResult = {
  matchesCount: number;
  activeMatchOrdinal: number;
};

export const ZOOM_PRESETS = [80, 90, 100, 110, 125, 150, 200] as const;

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
  tabScope: BrowserTabScope;
  onToggleTabScope: () => void;
  agentSessionIds?: ReadonlySet<string>;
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
  onOpenExternal: () => void;
  zoomPercent: number;
  zoomDisabled?: boolean;
  onZoomChange: (percent: number) => void;
  findOpen: boolean;
  findQuery: string;
  findResult: BrowserFindResult | null;
  findFocusSignal: number;
  onFindOpen: () => void;
  onFindClose: () => void;
  onFindQueryChange: (query: string) => void;
  onFindNext: () => void;
  onFindPrevious: () => void;
};

const iconButtonClass =
  "inline-flex size-7 shrink-0 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-surface-muted hover:text-foreground focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus disabled:pointer-events-none disabled:opacity-40";

const menuItemClass =
  "flex w-full items-center gap-2 rounded-sm px-2 py-1.5 text-left text-xs text-muted-foreground transition-colors hover:bg-surface-muted hover:text-foreground focus-visible:outline-2 focus-visible:outline-offset-1 focus-visible:outline-focus disabled:pointer-events-none disabled:opacity-40";

const CONTROL_META: Record<
  BrowserControlMode,
  { label: string; pill: string; dot: string }
> = {
  agent: {
    label: "Agent in control",
    pill: "border-accent/40 bg-accent/10 text-accent",
    dot: "bg-accent",
  },
  human: {
    label: "Human in control",
    pill: "border-success/40 bg-success-surface text-success",
    dot: "bg-success",
  },
  waiting_human: {
    label: "Waiting for human",
    pill: "border-warning/50 bg-warning-surface text-warning",
    dot: "bg-warning",
  },
  idle: {
    label: "Idle",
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

/** Human-readable tab label derived from the page title or URL host. */
export function browserSessionLabel(session: BrowserSession): string {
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

function isHttpUrl(url: string): boolean {
  return /^https?:\/\//i.test(url.trim());
}

/**
 * Browser chrome above the screencast canvas: single primary navigation row
 * with an origin-highlighting address bar, control ownership, a primary control
 * CTA and a `...` overflow menu; a second row holds the Space chip, tab scope
 * toggle and horizontally scrollable session tabs; the find bar appears below
 * only while open.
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
  tabScope,
  onToggleTabScope,
  agentSessionIds,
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
  onOpenExternal,
  zoomPercent,
  zoomDisabled = false,
  onZoomChange,
  findOpen,
  findQuery,
  findResult,
  findFocusSignal,
  onFindOpen,
  onFindClose,
  onFindQueryChange,
  onFindNext,
  onFindPrevious,
}: BrowserToolbarProps) {
  const t = useT();
  const [address, setAddress] = useState(sessionUrl ?? "");
  const [editing, setEditing] = useState(false);
  const [overflowOpen, setOverflowOpen] = useState(false);
  const localInputRef = useRef<HTMLInputElement | null>(null);
  const findInputRef = useRef<HTMLInputElement | null>(null);
  const selectTimerRef = useRef<number | null>(null);

  useEscapeDismiss(overflowOpen, () => setOverflowOpen(false));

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

  useEffect(() => {
    if (!findOpen) {
      return;
    }
    const node = findInputRef.current;
    if (node) {
      node.focus();
      node.select();
    }
  }, [findOpen, findFocusSignal]);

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

  const handleFindKeyDown = (event: ReactKeyboardEvent<HTMLInputElement>) => {
    if (event.key === "Enter") {
      event.preventDefault();
      if (event.shiftKey) {
        onFindPrevious();
      } else {
        onFindNext();
      }
    }
  };

  const parts = splitBrowserUrl(sessionUrl ?? "");
  const control = CONTROL_META[controlMode];
  const pendingDownloads = downloads.filter(
    (download) =>
      download.status === "downloading" ||
      download.status === "pending" ||
      download.status === "pending_approval",
  ).length;
  const showZoomChip = zoomPercent !== 100;
  const findSummary =
    findQuery.length === 0
      ? ""
      : findResult === null
        ? ""
        : findResult.matchesCount === 0
          ? t("No matches")
          : t("{active} of {total}", {
              active: findResult.activeMatchOrdinal,
              total: findResult.matchesCount,
            });

  return (
    <div
      data-browser-toolbar=""
      className="relative z-50 flex shrink-0 flex-col gap-1.5 border-b border-border bg-surface/90 px-2 py-1.5 backdrop-blur"
    >
      <div className="flex min-w-0 items-center gap-1">
        <button
          type="button"
          aria-label={t("Back")}
          title={t("Back")}
          disabled={!canGoBack}
          onClick={onBack}
          className={iconButtonClass}
        >
          <ArrowLeft aria-hidden="true" className="size-4" />
        </button>
        <button
          type="button"
          aria-label={t("Forward")}
          title={t("Forward")}
          disabled={!canGoForward}
          onClick={onForward}
          className={iconButtonClass}
        >
          <ArrowRight aria-hidden="true" className="size-4" />
        </button>
        <button
          type="button"
          aria-label={t("Reload")}
          title={t("Reload")}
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
          aria-label={t("Stop loading")}
          title={t("Stop")}
          disabled={!loading}
          onClick={onStop}
          className={iconButtonClass}
        >
          <Square aria-hidden="true" className="size-3 fill-current" />
        </button>

        <form
          onSubmit={submitAddress}
          className="flex min-w-0 flex-1 items-center gap-1.5 rounded-full border border-border bg-surface-raised/80 py-1 pr-2 pl-2 shadow-xs transition-colors focus-within:border-accent/70 focus-within:ring-2 focus-within:ring-accent/15"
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
              placeholder={t("Search or enter URL")}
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

        {showZoomChip ? (
          <button
            type="button"
            data-testid="browser-zoom-chip"
            aria-label={t("Zoom {percent}%", { percent: zoomPercent })}
            title={t("Zoom {percent}%", { percent: zoomPercent })}
            onClick={() => setOverflowOpen(true)}
            className="inline-flex h-6 shrink-0 items-center rounded-full border border-border bg-surface-raised/80 px-1.5 font-mono text-[10px] text-muted-foreground transition-colors hover:bg-surface-muted hover:text-foreground focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus"
          >
            {zoomPercent}%
          </button>
        ) : null}

        <span
          className={cn(
            "inline-flex shrink-0 items-center gap-1.5 rounded-full border px-2 py-1 text-[11px] font-medium",
            control.pill,
          )}
          title={t(control.label)}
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
          <span className="hidden @min-[480px]:inline">{t(control.label)}</span>
        </span>

        {controlMode === "human" ? (
          <Button
            size="sm"
            aria-label={t("Return control")}
            title={t("Return control")}
            disabled={controlBusy}
            className="shrink-0 border-none bg-success text-accent-foreground hover:bg-success/90 active:bg-success/80"
            onClick={onReturnControl}
          >
            <Hand aria-hidden="true" className="size-3.5" />
            <span className="hidden @min-[460px]:inline">
              {t("Return control")}
            </span>
          </Button>
        ) : (
          <Button
            size="sm"
            variant="danger"
            aria-label={t("Stop and take over")}
            title={t("Stop and take over")}
            disabled={controlBusy}
            className="shrink-0 shadow-[0_0_0_1px_rgba(255,255,255,0.08),0_4px_14px_-4px_rgba(220,70,50,0.7)]"
            onClick={onTakeControl}
          >
            <Hand aria-hidden="true" className="size-3.5" />
            <span className="hidden @min-[460px]:inline">
              {t("Stop and take over")}
            </span>
          </Button>
        )}

        <div className="relative shrink-0">
          {overflowOpen ? (
            <div
              aria-hidden="true"
              className="fixed inset-0 z-40"
              onClick={() => setOverflowOpen(false)}
            />
          ) : null}
          <button
            type="button"
            aria-label={t("More browser actions")}
            title={t("More browser actions")}
            aria-haspopup="menu"
            aria-expanded={overflowOpen}
            onClick={() => setOverflowOpen((open) => !open)}
            className={cn(
              iconButtonClass,
              "relative z-50",
              overflowOpen && "bg-surface-muted text-foreground",
            )}
          >
            <Ellipsis aria-hidden="true" className="size-4" />
          </button>
          {overflowOpen ? (
            <div
              role="menu"
              aria-label={t("More browser actions")}
              className="absolute top-full right-0 z-50 mt-1 flex w-64 flex-col gap-0.5 rounded-card border border-border-strong bg-surface-raised p-1 text-xs text-foreground shadow-2xl"
            >
              <button
                type="button"
                role="menuitem"
                className={menuItemClass}
                onClick={() => {
                  setOverflowOpen(false);
                  onFindOpen();
                }}
              >
                <Search aria-hidden="true" className="size-3.5 shrink-0" />
                <span className="truncate">{t("Find in page")}</span>
              </button>

              <fieldset
                aria-label={t("Zoom")}
                className="m-0 flex min-w-0 flex-col gap-1 rounded-sm border-0 p-2 py-1"
              >
                <legend className="p-0 text-[11px] font-medium text-muted-foreground">
                  {t("Zoom")}
                </legend>
                <div className="flex flex-wrap gap-1">
                  {ZOOM_PRESETS.map((preset) => (
                    <button
                      key={preset}
                      type="button"
                      aria-pressed={zoomPercent === preset}
                      disabled={zoomDisabled}
                      onClick={() => onZoomChange(preset)}
                      className={cn(
                        "rounded-sm border px-1.5 py-0.5 font-mono text-[11px] transition-colors focus-visible:outline-2 focus-visible:outline-offset-1 focus-visible:outline-focus disabled:pointer-events-none disabled:opacity-40",
                        zoomPercent === preset
                          ? "border-accent/60 bg-accent/15 text-accent"
                          : "border-border text-muted-foreground hover:bg-surface-muted hover:text-foreground",
                      )}
                    >
                      {preset}%
                    </button>
                  ))}
                </div>
              </fieldset>

              <div className="my-0.5 h-px bg-border" />

              <button
                type="button"
                role="menuitem"
                aria-label={t("Native window")}
                disabled={!nativeWindowSupported}
                title={
                  nativeWindowSupported
                    ? t("Native window")
                    : "当前宿主不支持原生浏览器窗口"
                }
                className={menuItemClass}
                onClick={() => {
                  setOverflowOpen(false);
                  onOpenNativeWindow();
                }}
              >
                <MonitorUp aria-hidden="true" className="size-3.5 shrink-0" />
                <span className="truncate">{t("Native window")}</span>
              </button>

              {onToggleDelegate ? (
                <button
                  type="button"
                  role="menuitem"
                  data-testid="browser-delegate-btn"
                  aria-label={t("Delegate to isolated Browser Subagent")}
                  aria-expanded={delegateOpen}
                  title={t("Delegate to isolated Browser Subagent")}
                  className={cn(
                    menuItemClass,
                    delegateOpen && "bg-accent/10 text-accent",
                  )}
                  onClick={() => {
                    setOverflowOpen(false);
                    onToggleDelegate();
                  }}
                >
                  <Bot aria-hidden="true" className="size-3.5 shrink-0" />
                  <span className="truncate">
                    {t("Delegate to isolated Browser Subagent")}
                  </span>
                </button>
              ) : null}

              <button
                type="button"
                role="menuitem"
                aria-label={t("Downloads")}
                title={t("Downloads")}
                aria-expanded={downloadsOpen}
                className={cn(
                  menuItemClass,
                  downloadsOpen && "text-foreground",
                )}
                onClick={() => {
                  setOverflowOpen(false);
                  onToggleDownloads();
                }}
              >
                <Download aria-hidden="true" className="size-3.5 shrink-0" />
                <span className="truncate">{t("Downloads")}</span>
                {pendingDownloads > 0 ? (
                  <span
                    aria-hidden="true"
                    className="ml-auto flex h-4 min-w-4 items-center justify-center rounded-full bg-accent px-1 text-[9px] leading-none font-semibold text-accent-foreground"
                  >
                    {pendingDownloads}
                  </span>
                ) : null}
              </button>

              <button
                type="button"
                role="menuitem"
                aria-label={t("Audit & network")}
                title={t("Audit & network log")}
                aria-expanded={auditOpen}
                className={cn(menuItemClass, auditOpen && "text-foreground")}
                onClick={() => {
                  setOverflowOpen(false);
                  onToggleAudit();
                }}
              >
                <ScrollText aria-hidden="true" className="size-3.5 shrink-0" />
                <span className="truncate">{t("Audit & network")}</span>
              </button>

              <button
                type="button"
                role="menuitem"
                aria-label={t("Open in system browser")}
                title={t("Open in system browser")}
                disabled={!isHttpUrl(sessionUrl ?? "")}
                className={menuItemClass}
                onClick={() => {
                  setOverflowOpen(false);
                  onOpenExternal();
                }}
              >
                <ExternalLink
                  aria-hidden="true"
                  className="size-3.5 shrink-0"
                />
                <span className="truncate">{t("Open in system browser")}</span>
              </button>
            </div>
          ) : null}
        </div>
      </div>

      {findOpen ? (
        <div
          data-testid="browser-find-bar"
          className="flex min-w-0 items-center gap-1 rounded-md border border-border bg-surface-raised/85 px-2 py-1 shadow-xs"
        >
          <Search
            aria-hidden="true"
            className="size-3.5 shrink-0 text-muted-foreground"
          />
          <input
            ref={findInputRef}
            aria-label={t("Find in page")}
            placeholder={t("Find in page")}
            value={findQuery}
            spellCheck={false}
            autoComplete="off"
            className="h-5 min-w-0 flex-1 bg-transparent text-xs text-foreground outline-none placeholder:text-muted-foreground"
            onChange={(event) => onFindQueryChange(event.target.value)}
            onKeyDown={handleFindKeyDown}
          />
          <span
            role="status"
            aria-live="polite"
            className="shrink-0 font-mono text-[11px] text-muted-foreground"
          >
            {findSummary}
          </span>
          <button
            type="button"
            aria-label={t("Previous match")}
            title={t("Previous match")}
            onClick={onFindPrevious}
            className={iconButtonClass}
          >
            <ChevronUp aria-hidden="true" className="size-4" />
          </button>
          <button
            type="button"
            aria-label={t("Next match")}
            title={t("Next match")}
            onClick={onFindNext}
            className={iconButtonClass}
          >
            <ChevronDown aria-hidden="true" className="size-4" />
          </button>
          <button
            type="button"
            aria-label={t("Close find bar")}
            title={t("Close find bar")}
            onClick={onFindClose}
            className={iconButtonClass}
          >
            <X aria-hidden="true" className="size-4" />
          </button>
        </div>
      ) : null}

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

        <button
          type="button"
          data-testid="browser-tab-scope"
          aria-label={
            tabScope === "thread"
              ? t("Show all project tabs")
              : t("Show current thread tabs")
          }
          title={
            tabScope === "thread"
              ? t("Show all project tabs")
              : t("Show current thread tabs")
          }
          aria-pressed={tabScope === "project"}
          onClick={onToggleTabScope}
          className={cn(
            iconButtonClass,
            tabScope === "project" && "bg-surface-muted text-foreground",
          )}
        >
          <Layers aria-hidden="true" className="size-4" />
        </button>

        <div
          role="tablist"
          aria-label="Browser tabs"
          className="chat-code-scroll flex min-w-0 flex-1 items-center gap-1 overflow-x-auto"
        >
          {sessions.map((session) => {
            const active = session.session_id === activeSessionId;
            const label = browserSessionLabel(session);
            const ownerIsAgent =
              agentSessionIds?.has(session.session_id) ?? false;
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
                  {active && loading ? (
                    <LoaderCircle
                      aria-hidden="true"
                      className="size-3 shrink-0 animate-spin text-accent"
                    />
                  ) : (
                    <Globe
                      aria-hidden="true"
                      className="size-3 shrink-0 opacity-70"
                    />
                  )}
                  <span className="max-w-28 truncate">
                    {label === "New Tab" ? t("New Tab") : label}
                  </span>
                  <span
                    aria-hidden="true"
                    className={cn(
                      "shrink-0 rounded-sm px-1 text-[9px] leading-4 font-medium",
                      ownerIsAgent
                        ? "bg-accent/15 text-accent"
                        : "bg-surface-muted text-muted-foreground",
                    )}
                  >
                    {ownerIsAgent ? t("Agent") : t("You")}
                  </span>
                </button>
                <button
                  type="button"
                  aria-label={`Close tab ${label === "New Tab" ? t("New Tab") : label}`}
                  title={`Close tab ${label === "New Tab" ? t("New Tab") : label}`}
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
            aria-label={t("New tab")}
            title={t("New tab")}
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
