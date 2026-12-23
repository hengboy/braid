import type {
  BrowserDownload,
  BrowserSession,
  BrowserVisitEntry,
} from "@braid/protocol-ts";
import {
  ArrowLeft,
  ArrowRight,
  Bot,
  Check,
  ChevronDown,
  ChevronUp,
  Clock,
  Code,
  Crosshair,
  Download,
  Ellipsis,
  ExternalLink,
  Maximize2,
  MessageSquarePlus,
  Monitor,
  MonitorUp,
  Moon,
  Pencil,
  RefreshCw,
  RotateCcw,
  ScrollText,
  Search,
  ShieldCheck,
  Square,
  Sun,
  X,
} from "lucide-react";
import {
  type KeyboardEvent as ReactKeyboardEvent,
  type RefObject,
  useEffect,
  useRef,
  useState,
} from "react";
import { useEscapeDismiss } from "@/components/ui/escape-layer";
import { Spinner } from "@/components/ui/spinner";
import { useT } from "@/lib/i18n";
import { cn } from "@/lib/utils";
import {
  BrowserOmnibox,
  type FormattedUnfocusedUrl,
  formatUnfocusedUrl,
  isDirectUrlInput,
  normalizeBrowserAddress,
} from "./omnibox/BrowserOmnibox";
import { BrowserTabStrip, browserSessionLabel } from "./tabs/BrowserTabStrip";
import {
  APPEARANCE_MODES,
  formatViewportDimensions,
  getViewportPreset,
  type SiteAppearanceMode,
  VIEWPORT_PRESETS,
  type ViewportPresetId,
} from "./viewport/viewport-presets";

export type { FormattedUnfocusedUrl };
export {
  browserSessionLabel,
  formatUnfocusedUrl,
  isDirectUrlInput,
  normalizeBrowserAddress,
};

/** Who currently drives the hosted page. */
export type BrowserControlMode = "agent" | "human" | "waiting_human" | "idle";

/** Whether session tabs show only the current thread or the whole project Space. */
export type BrowserTabScope = "thread" | "project";

/** Active AI interaction mode layered over the browser viewport. */
export type BrowserAiMode = "grab" | "annotate" | "draw";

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
  onHardReload?: () => void;
  onStop: () => void;
  onNavigate: (url: string) => void;
  addressInputRef: RefObject<HTMLInputElement | null>;
  spaceName: string;
  sessions: BrowserSession[];
  allSpaceSessions?: BrowserSession[];
  activeSessionId: string | null;
  onActivateSession: (sessionId: string) => void;
  onCloseSession: (sessionId: string) => void;
  onNewSession: () => void;
  onToggleMute?: (sessionId: string, nextMuted: boolean) => void;
  tabScope: BrowserTabScope;
  onToggleTabScope: () => void;
  agentSessionIds?: ReadonlySet<string>;
  attentionSessionIds?: ReadonlySet<string>;
  onListVisits?: (query: string, limit: number) => Promise<BrowserVisitEntry[]>;
  onDeleteVisit?: (visitId: string) => Promise<void>;
  onOpenHistory?: () => void;
  canReopenClosedTab?: boolean;
  onReopenClosedTab?: () => void;
  nativeWindowSupported?: boolean;
  onOpenNativeWindow: () => void;
  downloads: BrowserDownload[];
  downloadsOpen?: boolean;
  onToggleDownloads: () => void;
  auditOpen?: boolean;
  onToggleAudit: () => void;
  devtoolsOpen?: boolean;
  onToggleDevTools?: () => void;
  onOpenPolicy?: () => void;
  delegateOpen?: boolean;
  onToggleDelegate?: () => void;
  onOpenExternal: () => void;
  zoomPercent: number;
  zoomDisabled?: boolean;
  onZoomChange: (percent: number) => void;
  onResetZoom?: () => void;
  viewportPresetId?: ViewportPresetId;
  viewportDisabled?: boolean;
  onViewportPresetChange?: (presetId: ViewportPresetId) => void;
  fitWidth?: boolean;
  onToggleFitWidth?: () => void;
  appearance?: SiteAppearanceMode;
  appearanceDisabled?: boolean;
  onAppearanceChange?: (mode: SiteAppearanceMode) => void;
  findOpen: boolean;
  findQuery: string;
  findResult: BrowserFindResult | null;
  findFocusSignal: number;
  onFindOpen: () => void;
  onFindClose: () => void;
  onFindQueryChange: (query: string) => void;
  onFindNext: () => void;
  onFindPrevious: () => void;
  interactMode?: BrowserAiMode | null;
  onToggleInteractMode?: (mode: BrowserAiMode) => void;
};

const iconButtonClass =
  "inline-flex size-7 shrink-0 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-surface-muted hover:text-foreground focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus disabled:pointer-events-none disabled:opacity-40";

const menuItemClass =
  "flex w-full items-center gap-2 rounded-sm px-2 py-1.5 text-left text-xs text-muted-foreground transition-colors hover:bg-surface-muted hover:text-foreground focus-visible:outline-2 focus-visible:outline-offset-1 focus-visible:outline-focus disabled:pointer-events-none disabled:opacity-40";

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

function isHttpUrl(url: string): boolean {
  return /^https?:\/\//i.test(url.trim());
}

/**
 * Browser chrome above the screencast canvas: single primary navigation row
 * with an Orca-style omnibox, optional zoom chip and a `...` overflow menu;
 * a second row holds the Space chip, tab scope toggle and horizontally
 * scrollable session tabs; the find bar appears below only while open.
 */
export function BrowserToolbar({
  sessionUrl,
  canGoBack = false,
  canGoForward = false,
  loading = false,
  onBack,
  onForward,
  onReload,
  onHardReload,
  onStop,
  onNavigate,
  addressInputRef,
  spaceName,
  sessions,
  allSpaceSessions,
  activeSessionId,
  onActivateSession,
  onCloseSession,
  onNewSession,
  onToggleMute,
  tabScope,
  onToggleTabScope,
  agentSessionIds,
  attentionSessionIds,
  onListVisits,
  onDeleteVisit,
  onOpenHistory,
  canReopenClosedTab = false,
  onReopenClosedTab,
  nativeWindowSupported = true,
  onOpenNativeWindow,
  downloads,
  downloadsOpen = false,
  onToggleDownloads,
  auditOpen = false,
  onToggleAudit,
  devtoolsOpen = false,
  onToggleDevTools,
  onOpenPolicy,
  delegateOpen = false,
  onToggleDelegate,
  onOpenExternal,
  zoomPercent,
  zoomDisabled = false,
  onZoomChange,
  onResetZoom,
  viewportPresetId = "responsive",
  viewportDisabled = false,
  onViewportPresetChange,
  fitWidth = false,
  onToggleFitWidth,
  appearance = "system",
  appearanceDisabled = false,
  onAppearanceChange,
  findOpen,
  findQuery,
  findResult,
  findFocusSignal,
  onFindOpen,
  onFindClose,
  onFindQueryChange,
  onFindNext,
  onFindPrevious,
  interactMode = null,
  onToggleInteractMode,
}: BrowserToolbarProps) {
  const t = useT();
  const [overflowOpen, setOverflowOpen] = useState(false);
  const [reloadMenuOpen, setReloadMenuOpen] = useState(false);
  const findInputRef = useRef<HTMLInputElement | null>(null);

  useEscapeDismiss(overflowOpen, () => setOverflowOpen(false));
  useEscapeDismiss(reloadMenuOpen, () => setReloadMenuOpen(false));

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

  const pendingDownloads = downloads.filter(
    (download) =>
      download.status === "downloading" ||
      download.status === "pending" ||
      download.status === "pending_approval",
  ).length;
  const showZoomChip = zoomPercent !== 100;
  const activeViewportPreset = getViewportPreset(viewportPresetId);
  const showViewportChip = !activeViewportPreset.reset;
  const viewportDimensions = formatViewportDimensions(activeViewportPreset);
  const appearanceLabels: Record<SiteAppearanceMode, string> = {
    system: t("System"),
    light: t("Light"),
    dark: t("Dark"),
  };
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
  const devtoolsShortcut =
    typeof navigator !== "undefined" &&
    /Mac|iPhone|iPad/i.test(navigator.platform)
      ? "⌘⌥I"
      : "Ctrl+Alt+I";

  return (
    <div
      data-browser-toolbar=""
      className="relative z-50 flex shrink-0 flex-col gap-1.5 border-b border-border bg-surface/90 px-2 py-1.5 backdrop-blur"
    >
      <div className="relative flex min-w-0 items-center gap-1">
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

        <div className="relative shrink-0">
          {reloadMenuOpen ? (
            <div
              aria-hidden="true"
              className="fixed inset-0 z-40"
              onClick={() => setReloadMenuOpen(false)}
            />
          ) : null}
          <button
            type="button"
            aria-label={t("Reload")}
            title={t("Reload")}
            onClick={onReload}
            onContextMenu={(event) => {
              if (!onHardReload) {
                return;
              }
              event.preventDefault();
              setOverflowOpen(false);
              setReloadMenuOpen(true);
            }}
            className={cn(
              iconButtonClass,
              reloadMenuOpen &&
                "relative z-50 bg-surface-muted text-foreground",
            )}
          >
            {loading ? (
              <Spinner size="md" />
            ) : (
              <RefreshCw aria-hidden="true" className="size-3.5" />
            )}
          </button>
          {reloadMenuOpen && onHardReload ? (
            <div
              role="menu"
              aria-label={t("Reload options")}
              className="absolute top-full left-0 z-50 mt-1 flex w-52 flex-col gap-0.5 rounded-card border border-border-strong bg-surface-raised p-1 text-xs text-foreground shadow-2xl"
            >
              <button
                type="button"
                role="menuitem"
                className={menuItemClass}
                onClick={() => {
                  setReloadMenuOpen(false);
                  onReload();
                }}
              >
                <RefreshCw aria-hidden="true" className="size-3.5 shrink-0" />
                <span className="truncate">{t("Reload")}</span>
              </button>
              <button
                type="button"
                role="menuitem"
                className={menuItemClass}
                onClick={() => {
                  setReloadMenuOpen(false);
                  onHardReload();
                }}
              >
                <RotateCcw aria-hidden="true" className="size-3.5 shrink-0" />
                <span className="truncate">{t("Hard reload")}</span>
              </button>
            </div>
          ) : null}
        </div>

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

        <BrowserOmnibox
          sessionUrl={sessionUrl}
          loading={loading}
          addressInputRef={addressInputRef}
          sessions={allSpaceSessions ?? sessions}
          activeSessionId={activeSessionId}
          onNavigate={onNavigate}
          onActivateSession={onActivateSession}
          onListVisits={onListVisits}
          onDeleteVisit={onDeleteVisit}
        />

        {showViewportChip ? (
          <button
            type="button"
            data-testid="browser-viewport-chip"
            aria-label={t("Reset viewport ({dimensions})", {
              dimensions: viewportDimensions,
            })}
            title={t("Reset viewport ({dimensions})", {
              dimensions: viewportDimensions,
            })}
            disabled={viewportDisabled}
            onClick={() => onViewportPresetChange?.("responsive")}
            className="inline-flex h-6 shrink-0 items-center gap-1 rounded-full border border-accent/40 bg-accent/10 px-1.5 font-mono text-[10px] text-accent transition-colors hover:bg-accent/20 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus disabled:pointer-events-none disabled:opacity-40"
          >
            <span>{viewportDimensions}</span>
            <X aria-hidden="true" className="size-2.5 shrink-0" />
          </button>
        ) : null}

        {fitWidth ? (
          <button
            type="button"
            data-testid="browser-fit-width-chip"
            aria-label={t("Disable fit to width")}
            title={t("Disable fit to width")}
            onClick={() => onToggleFitWidth?.()}
            className="inline-flex h-6 shrink-0 items-center gap-1 rounded-full border border-accent/40 bg-accent/10 px-1.5 font-mono text-[10px] text-accent transition-colors hover:bg-accent/20 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus"
          >
            <span>{t("Fit")}</span>
            <X aria-hidden="true" className="size-2.5 shrink-0" />
          </button>
        ) : null}

        {showZoomChip ? (
          <span className="inline-flex h-6 shrink-0 items-center rounded-full border border-border bg-surface-raised/80 font-mono text-[10px] text-muted-foreground">
            <button
              type="button"
              data-testid="browser-zoom-chip"
              aria-label={t("Zoom {percent}%", { percent: zoomPercent })}
              title={t("Zoom {percent}%", { percent: zoomPercent })}
              onClick={() => setOverflowOpen(true)}
              className="inline-flex h-full items-center rounded-l-full pl-1.5 pr-1 transition-colors hover:bg-surface-muted hover:text-foreground focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus"
            >
              {zoomPercent}%
            </button>
            <button
              type="button"
              data-testid="browser-zoom-reset"
              aria-label={t("Reset zoom")}
              title={t("Reset zoom")}
              disabled={zoomDisabled}
              onClick={() => (onResetZoom ? onResetZoom() : onZoomChange(100))}
              className="inline-flex h-full items-center rounded-r-full pr-1.5 pl-0.5 text-muted-foreground transition-colors hover:bg-surface-muted hover:text-foreground focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus disabled:pointer-events-none disabled:opacity-40"
            >
              <X aria-hidden="true" className="size-2.5" />
            </button>
          </span>
        ) : null}

        <fieldset
          aria-label={t("AI tools")}
          data-testid="browser-ai-tools"
          className="m-0 flex min-w-0 shrink-0 items-center gap-0.5 rounded-md border border-border/70 bg-surface-raised/70 p-0.5"
        >
          {(
            [
              { mode: "grab", label: "Grab", Icon: Crosshair },
              { mode: "annotate", label: "Annotate", Icon: MessageSquarePlus },
              { mode: "draw", label: "Draw", Icon: Pencil },
            ] as const
          ).map(({ mode, label, Icon }) => {
            const active = interactMode === mode;
            return (
              <button
                key={mode}
                type="button"
                aria-label={t(label)}
                title={t(label)}
                aria-pressed={active}
                disabled={!onToggleInteractMode}
                data-testid={`browser-ai-${mode}`}
                onClick={() => onToggleInteractMode?.(mode)}
                className={cn(
                  "inline-flex h-6 shrink-0 items-center justify-center gap-1 rounded-sm px-1.5 text-[11px] font-medium transition-colors focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus disabled:pointer-events-none disabled:opacity-40",
                  active
                    ? "bg-accent/15 text-accent"
                    : "text-muted-foreground hover:bg-surface-muted hover:text-foreground",
                )}
              >
                <Icon aria-hidden="true" className="size-3.5 shrink-0" />
                <span className="hidden @min-[640px]:inline">{t(label)}</span>
              </button>
            );
          })}
        </fieldset>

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
            onClick={() => {
              setReloadMenuOpen(false);
              setOverflowOpen((open) => !open);
            }}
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
              className="chat-code-scroll absolute top-full right-0 z-50 mt-1 flex max-h-[75vh] w-72 flex-col gap-0.5 overflow-y-auto rounded-card border border-border-strong bg-surface-raised p-1 text-xs text-foreground shadow-2xl"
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

              {onHardReload ? (
                <button
                  type="button"
                  role="menuitem"
                  className={menuItemClass}
                  onClick={() => {
                    setOverflowOpen(false);
                    onHardReload();
                  }}
                >
                  <RotateCcw aria-hidden="true" className="size-3.5 shrink-0" />
                  <span className="truncate">{t("Hard reload")}</span>
                </button>
              ) : null}

              {onOpenHistory ? (
                <button
                  type="button"
                  role="menuitem"
                  className={menuItemClass}
                  onClick={() => {
                    setOverflowOpen(false);
                    onOpenHistory();
                  }}
                >
                  <Clock aria-hidden="true" className="size-3.5 shrink-0" />
                  <span className="truncate">{t("History")}</span>
                </button>
              ) : null}

              {onReopenClosedTab ? (
                <button
                  type="button"
                  role="menuitem"
                  disabled={!canReopenClosedTab}
                  className={menuItemClass}
                  onClick={() => {
                    setOverflowOpen(false);
                    onReopenClosedTab();
                  }}
                >
                  <RotateCcw aria-hidden="true" className="size-3.5 shrink-0" />
                  <span className="truncate">{t("Reopen closed tab")}</span>
                </button>
              ) : null}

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

              {onViewportPresetChange ? (
                <fieldset
                  aria-label={t("Viewport size")}
                  className="m-0 flex min-w-0 flex-col gap-1 rounded-sm border-0 p-2 py-1"
                >
                  <legend className="p-0 text-[11px] font-medium text-muted-foreground">
                    {t("Viewport size")}
                  </legend>
                  <div className="grid grid-cols-2 gap-1">
                    {VIEWPORT_PRESETS.map((preset) => {
                      const dims = formatViewportDimensions(preset);
                      const selected = viewportPresetId === preset.id;
                      return (
                        <button
                          key={preset.id}
                          type="button"
                          data-testid={`browser-viewport-preset-${preset.id}`}
                          aria-pressed={selected}
                          disabled={viewportDisabled}
                          onClick={() => {
                            onViewportPresetChange(preset.id);
                          }}
                          className={cn(
                            "flex items-center justify-between gap-1 rounded-sm border px-1.5 py-1 text-left text-[11px] transition-colors focus-visible:outline-2 focus-visible:outline-offset-1 focus-visible:outline-focus disabled:pointer-events-none disabled:opacity-40",
                            selected
                              ? "border-accent/60 bg-accent/15 text-accent"
                              : "border-border text-muted-foreground hover:bg-surface-muted hover:text-foreground",
                          )}
                        >
                          <span className="truncate">{t(preset.label)}</span>
                          {dims ? (
                            <span className="shrink-0 font-mono text-[9px] opacity-80">
                              {dims}
                            </span>
                          ) : null}
                        </button>
                      );
                    })}
                  </div>
                </fieldset>
              ) : null}

              {onToggleFitWidth ? (
                <button
                  type="button"
                  role="menuitemcheckbox"
                  aria-checked={fitWidth}
                  data-testid="browser-fit-width-toggle"
                  className={cn(
                    menuItemClass,
                    fitWidth && "bg-accent/10 text-accent",
                  )}
                  onClick={() => onToggleFitWidth()}
                >
                  <Maximize2 aria-hidden="true" className="size-3.5 shrink-0" />
                  <span className="min-w-0 flex-1 truncate">
                    {t("Fit to width")}
                  </span>
                  {fitWidth ? (
                    <Check aria-hidden="true" className="size-3.5 shrink-0" />
                  ) : null}
                </button>
              ) : null}

              {onAppearanceChange ? (
                <fieldset
                  aria-label={t("Appearance")}
                  className="m-0 flex min-w-0 flex-col gap-1 rounded-sm border-0 p-2 py-1"
                >
                  <legend className="p-0 text-[11px] font-medium text-muted-foreground">
                    {t("Appearance")}
                  </legend>
                  <div className="grid grid-cols-3 gap-1">
                    {APPEARANCE_MODES.map((mode) => {
                      const selected = appearance === mode;
                      const Icon =
                        mode === "light"
                          ? Sun
                          : mode === "dark"
                            ? Moon
                            : Monitor;
                      return (
                        <button
                          key={mode}
                          type="button"
                          data-testid={`browser-appearance-${mode}`}
                          aria-pressed={selected}
                          disabled={appearanceDisabled}
                          onClick={() => onAppearanceChange(mode)}
                          className={cn(
                            "flex items-center justify-center gap-1 rounded-sm border px-1.5 py-1 text-[11px] transition-colors focus-visible:outline-2 focus-visible:outline-offset-1 focus-visible:outline-focus disabled:pointer-events-none disabled:opacity-40",
                            selected
                              ? "border-accent/60 bg-accent/15 text-accent"
                              : "border-border text-muted-foreground hover:bg-surface-muted hover:text-foreground",
                          )}
                        >
                          <Icon
                            aria-hidden="true"
                            className="size-3 shrink-0"
                          />
                          <span className="truncate">
                            {appearanceLabels[mode]}
                          </span>
                        </button>
                      );
                    })}
                  </div>
                </fieldset>
              ) : null}

              <div className="my-0.5 h-px bg-border" />

              <button
                type="button"
                role="menuitem"
                aria-label={t("Native window")}
                disabled={!nativeWindowSupported}
                title={
                  nativeWindowSupported
                    ? t("Native window")
                    : t("Native browser window is not supported on this host")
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

              {onToggleDevTools ? (
                <button
                  type="button"
                  role="menuitem"
                  aria-label={t("DevTools")}
                  title={`${t("DevTools")} (${devtoolsShortcut})`}
                  aria-expanded={devtoolsOpen}
                  data-testid="browser-devtools-menu-item"
                  className={cn(
                    menuItemClass,
                    devtoolsOpen && "text-foreground",
                  )}
                  onClick={() => {
                    setOverflowOpen(false);
                    onToggleDevTools();
                  }}
                >
                  <Code aria-hidden="true" className="size-3.5 shrink-0" />
                  <span className="min-w-0 flex-1 truncate">
                    {t("DevTools")}
                  </span>
                  <span className="shrink-0 rounded border border-border px-1 font-mono text-[9px] text-muted-foreground">
                    {devtoolsShortcut}
                  </span>
                </button>
              ) : null}

              {onOpenPolicy ? (
                <button
                  type="button"
                  role="menuitem"
                  aria-label={t("Space policy & isolation")}
                  title={t("Space policy & isolation")}
                  data-testid="browser-space-policy-menu-item"
                  className={menuItemClass}
                  onClick={() => {
                    setOverflowOpen(false);
                    onOpenPolicy();
                  }}
                >
                  <ShieldCheck
                    aria-hidden="true"
                    className="size-3.5 shrink-0"
                  />
                  <span className="truncate">
                    {t("Space policy & isolation")}
                  </span>
                </button>
              ) : null}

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

      <div
        className="min-w-0"
        onClickCapture={(event) => {
          if (!onOpenPolicy) {
            return;
          }
          const target = event.target;
          if (!(target instanceof Element)) {
            return;
          }
          const chip = target.closest('[title^="项目隔离 Space"]');
          if (!chip) {
            return;
          }
          event.preventDefault();
          event.stopPropagation();
          onOpenPolicy();
        }}
      >
        <BrowserTabStrip
          spaceName={spaceName}
          sessions={sessions}
          activeSessionId={activeSessionId}
          activeLoading={loading}
          tabScope={tabScope}
          onToggleTabScope={onToggleTabScope}
          onActivateSession={onActivateSession}
          onCloseSession={onCloseSession}
          onNewSession={onNewSession}
          onToggleMute={onToggleMute}
          agentSessionIds={agentSessionIds}
          attentionSessionIds={attentionSessionIds}
        />
      </div>
    </div>
  );
}
