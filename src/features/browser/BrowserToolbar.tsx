import type {
  BrowserDownload,
  BrowserSession,
  BrowserVisitEntry,
} from "@braid/protocol-ts";
import {
  ArrowLeft,
  ArrowRight,
  Camera,
  Check,
  ChevronDown,
  ChevronUp,
  Code,
  Download,
  Ellipsis,
  ExternalLink,
  Globe,
  Lock,
  Maximize2,
  Monitor,
  MonitorUp,
  Moon,
  Pause,
  Pencil,
  RefreshCw,
  RotateCcw,
  ScrollText,
  Search,
  ShieldAlert,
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
import {
  APPEARANCE_MODES,
  formatViewportDimensions,
  getViewportPreset,
  type SiteAppearanceMode,
  VIEWPORT_PRESETS,
  type ViewportPresetId,
} from "./viewport/viewport-presets";

export type { FormattedUnfocusedUrl };
export { formatUnfocusedUrl, isDirectUrlInput, normalizeBrowserAddress };

/** Who currently drives the hosted page. */
export type BrowserControlMode = "agent" | "human" | "waiting_human" | "idle";

/** Active AI interaction mode layered over the browser viewport. */
export type BrowserAiMode = "annotate" | "draw";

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
  sessions?: BrowserSession[];
  activeSessionId?: string | null;
  onActivateSession?: (sessionId: string) => void;
  onListVisits?: (query: string, limit: number) => Promise<BrowserVisitEntry[]>;
  onDeleteVisit?: (visitId: string) => Promise<void>;
  nativeWindowSupported?: boolean;
  onOpenNativeWindow: () => void;
  downloads: BrowserDownload[];
  downloadsOpen?: boolean;
  onToggleDownloads: () => void;
  auditOpen?: boolean;
  onToggleAudit: () => void;
  devtoolsOpen?: boolean;
  onToggleDevTools?: () => void;
  onScreenshot?: () => void;
  screenshotBusy?: boolean;
  onOpenPolicy?: () => void;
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
  controlMode?: BrowserControlMode;
  controlBusy?: boolean;
  onTakeControl?: () => void;
  onReturnControl?: () => void;
};

const iconButtonClass =
  "inline-flex size-7 shrink-0 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-surface-muted hover:text-foreground focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus disabled:pointer-events-none disabled:opacity-40";

const menuItemClass =
  "flex w-full items-center gap-2 rounded-sm px-2 py-1.5 text-left text-xs text-muted-foreground transition-colors hover:bg-surface-muted hover:text-foreground focus-visible:outline-2 focus-visible:outline-offset-1 focus-visible:outline-focus disabled:pointer-events-none disabled:opacity-40";

const sectionButtonClass =
  "rounded-sm border px-1.5 py-0.5 text-[11px] transition-colors focus-visible:outline-2 focus-visible:outline-offset-1 focus-visible:outline-focus disabled:pointer-events-none disabled:opacity-40";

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
 * Antigravity circle + cursor page-annotation glyph: two concentric broken
 * rings open at the bottom-right with a filled cursor arrow pointing up-left
 * at center-right and a tail extending down-right.
 */
export function PageAnnotationIcon({ className }: { className?: string }) {
  return (
    <svg
      viewBox="0 0 24 24"
      fill="none"
      aria-hidden="true"
      data-testid="browser-page-annotation-icon"
      className={className}
    >
      <path
        d="M9.5 18.4A7.5 7.5 0 1 1 17.6 14.2"
        stroke="currentColor"
        strokeWidth="1.7"
        strokeLinecap="round"
      />
      <path
        d="M9.7 15.1A4.2 4.2 0 1 1 14.7 9.6"
        stroke="currentColor"
        strokeWidth="1.55"
        strokeLinecap="round"
      />
      <path
        d="M11.7 11.2L16.9 13.2L14.8 14.1L16.3 17.2L14.9 17.9L13.4 14.7L11.8 16Z"
        fill="currentColor"
        stroke="currentColor"
        strokeWidth="0.7"
        strokeLinejoin="round"
      />
    </svg>
  );
}

const SITE_VIEWPORT_SHORTCUTS: readonly ViewportPresetId[] = [
  "responsive",
  "mobile-m",
  "tablet",
];

/**
 * Browser chrome above the screencast canvas: one Antigravity-style primary
 * row (navigation, omnibox with a site & isolation popover, Downloads, page
 * annotation, Screenshot, open external and `...` overflow) plus a compact
 * agent control pill and the find bar while open.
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
  sessions = [],
  activeSessionId = null,
  onActivateSession,
  onListVisits,
  onDeleteVisit,
  nativeWindowSupported = true,
  onOpenNativeWindow,
  downloads,
  downloadsOpen = false,
  onToggleDownloads,
  auditOpen = false,
  onToggleAudit,
  devtoolsOpen = false,
  onToggleDevTools,
  onScreenshot,
  screenshotBusy = false,
  onOpenPolicy,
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
  controlMode = "idle",
  controlBusy = false,
  onTakeControl,
  onReturnControl,
}: BrowserToolbarProps) {
  const t = useT();
  const [overflowOpen, setOverflowOpen] = useState(false);
  const [reloadMenuOpen, setReloadMenuOpen] = useState(false);
  const [siteControlsOpen, setSiteControlsOpen] = useState(false);
  const findInputRef = useRef<HTMLInputElement | null>(null);

  useEscapeDismiss(overflowOpen, () => setOverflowOpen(false));
  useEscapeDismiss(reloadMenuOpen, () => setReloadMenuOpen(false));
  useEscapeDismiss(siteControlsOpen, () => setSiteControlsOpen(false));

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
  const formattedUrl = formatUnfocusedUrl(sessionUrl ?? "");
  const activeViewportPreset = getViewportPreset(viewportPresetId);
  const viewportDimensions = formatViewportDimensions(activeViewportPreset);
  const canOpenExternal = isHttpUrl(sessionUrl ?? "");
  const showControlPill =
    controlMode === "agent" || controlMode === "waiting_human";

  const stepZoom = (direction: 1 | -1) => {
    if (zoomDisabled) {
      return;
    }
    if (direction > 0) {
      const next =
        ZOOM_PRESETS.find((preset) => preset > zoomPercent) ??
        ZOOM_PRESETS[ZOOM_PRESETS.length - 1];
      onZoomChange(next);
      return;
    }
    const smaller = [...ZOOM_PRESETS]
      .reverse()
      .find((preset) => preset < zoomPercent);
    onZoomChange(smaller ?? ZOOM_PRESETS[0]);
  };

  const resetZoom = () => {
    if (zoomDisabled) {
      return;
    }
    if (onResetZoom) {
      onResetZoom();
    } else {
      onZoomChange(100);
    }
  };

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
              setSiteControlsOpen(false);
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
          sessions={sessions}
          activeSessionId={activeSessionId}
          onNavigate={onNavigate}
          onActivateSession={onActivateSession}
          onListVisits={onListVisits}
          onDeleteVisit={onDeleteVisit}
          onOpenSiteControls={() => {
            setOverflowOpen(false);
            setReloadMenuOpen(false);
            setSiteControlsOpen((open) => !open);
          }}
          siteControlsOpen={siteControlsOpen}
        />

        <button
          type="button"
          aria-label={t("Downloads")}
          title={t("Downloads")}
          aria-expanded={downloadsOpen}
          data-testid="browser-downloads-btn"
          onClick={() => onToggleDownloads()}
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
              data-testid="browser-downloads-badge"
              className="absolute -top-0.5 -right-0.5 flex h-3.5 min-w-3.5 items-center justify-center rounded-full bg-accent px-0.5 text-[9px] leading-none font-semibold text-accent-foreground"
            >
              {pendingDownloads}
            </span>
          ) : null}
        </button>

        <button
          type="button"
          aria-label={t("Page annotation")}
          title={t("Page annotation: hover and select a page element")}
          aria-pressed={interactMode === "annotate"}
          data-testid="browser-page-annotation"
          disabled={!onToggleInteractMode}
          onClick={() => onToggleInteractMode?.("annotate")}
          className={cn(
            iconButtonClass,
            interactMode === "annotate" && "bg-accent/15 text-accent",
          )}
        >
          <PageAnnotationIcon className="size-4" />
        </button>

        <button
          type="button"
          aria-label={t("Screenshot")}
          title={t("Screenshot")}
          data-testid="browser-screenshot-btn"
          disabled={screenshotBusy || !onScreenshot}
          onClick={() => onScreenshot?.()}
          className={iconButtonClass}
        >
          {screenshotBusy ? (
            <Spinner size="md" />
          ) : (
            <Camera aria-hidden="true" className="size-4" />
          )}
        </button>

        <button
          type="button"
          aria-label={t("Open in system browser")}
          title={t("Open in system browser")}
          data-testid="browser-open-external-btn"
          disabled={!canOpenExternal}
          onClick={onOpenExternal}
          className={iconButtonClass}
        >
          <ExternalLink aria-hidden="true" className="size-4" />
        </button>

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
            data-testid="browser-overflow-btn"
            onClick={() => {
              setReloadMenuOpen(false);
              setSiteControlsOpen(false);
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
                role="menuitemcheckbox"
                aria-checked={interactMode === "draw"}
                data-testid="browser-draw-btn"
                disabled={!onToggleInteractMode}
                className={cn(
                  menuItemClass,
                  interactMode === "draw" && "bg-accent/10 text-accent",
                )}
                onClick={() => {
                  setOverflowOpen(false);
                  onToggleInteractMode?.("draw");
                }}
              >
                <Pencil aria-hidden="true" className="size-3.5 shrink-0" />
                <span className="min-w-0 flex-1 truncate">{t("Draw")}</span>
                {interactMode === "draw" ? (
                  <Check aria-hidden="true" className="size-3.5 shrink-0" />
                ) : null}
              </button>

              <button
                type="button"
                role="menuitem"
                aria-label={t("Audit & network")}
                title={t("Audit & network log")}
                aria-expanded={auditOpen}
                data-testid="browser-audit-menu-item"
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
                      data-testid={`browser-zoom-preset-${preset}`}
                      aria-pressed={zoomPercent === preset}
                      disabled={zoomDisabled}
                      onClick={() => onZoomChange(preset)}
                      className={cn(
                        sectionButtonClass,
                        "font-mono",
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
                            sectionButtonClass,
                            "flex items-center justify-between gap-1 px-1.5 py-1 text-left",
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
                            sectionButtonClass,
                            "flex items-center justify-center gap-1 px-1.5 py-1",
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

              {onOpenPolicy ? (
                <button
                  type="button"
                  role="menuitem"
                  aria-label={t("Browser spaces & isolation")}
                  title={t("Browser spaces & isolation")}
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
                    {t("Browser spaces & isolation")}
                  </span>
                </button>
              ) : null}
            </div>
          ) : null}
        </div>
      </div>

      {showControlPill ? (
        controlMode === "waiting_human" ? (
          <div
            role="status"
            aria-live="polite"
            data-testid="browser-control-pill"
            data-control-mode="waiting_human"
            className="flex min-w-0 items-center justify-between gap-2 rounded-full border border-warning/40 bg-warning-surface/90 px-2.5 py-0.5 text-[11px] text-warning"
          >
            <span className="flex min-w-0 items-center gap-1.5">
              <span className="relative flex size-2 shrink-0">
                <span
                  aria-hidden="true"
                  className="absolute inline-flex h-full w-full animate-ping rounded-full bg-warning opacity-75"
                />
                <span
                  aria-hidden="true"
                  className="relative inline-flex size-2 rounded-full bg-warning"
                />
              </span>
              <span className="truncate font-medium">
                {t("Waiting for human")}
              </span>
            </span>
            <button
              type="button"
              disabled={controlBusy}
              onClick={onReturnControl}
              className="inline-flex h-5 shrink-0 items-center gap-1 rounded-full bg-success px-2 text-[10px] font-medium text-accent-foreground transition-colors hover:bg-success/90 focus-visible:outline-2 focus-visible:outline-offset-1 focus-visible:outline-focus disabled:pointer-events-none disabled:opacity-40"
            >
              <Check aria-hidden="true" className="size-3" />
              <span>{t("Done, resume Agent")}</span>
            </button>
          </div>
        ) : (
          <div
            role="status"
            aria-live="polite"
            data-testid="browser-control-pill"
            data-control-mode="agent"
            className="flex min-w-0 items-center justify-between gap-2 rounded-full border border-accent/30 bg-accent/10 px-2.5 py-0.5 text-[11px] text-accent"
          >
            <span className="flex min-w-0 items-center gap-1.5">
              <span className="relative flex size-2 shrink-0">
                <span
                  aria-hidden="true"
                  className="absolute inline-flex h-full w-full animate-ping rounded-full bg-accent opacity-75"
                />
                <span
                  aria-hidden="true"
                  className="relative inline-flex size-2 rounded-full bg-accent"
                />
              </span>
              <span className="truncate font-medium">
                {t("Agent in control")}
              </span>
            </span>
            <button
              type="button"
              aria-label={t("Take over and pause")}
              title={t("Take over and pause")}
              disabled={controlBusy}
              onClick={onTakeControl}
              className="inline-flex h-5 shrink-0 items-center gap-1 rounded-full bg-surface-raised px-2 text-[10px] font-medium text-foreground transition-colors hover:bg-surface-muted focus-visible:outline-2 focus-visible:outline-offset-1 focus-visible:outline-focus disabled:pointer-events-none disabled:opacity-40"
            >
              <Pause aria-hidden="true" className="size-3" />
              <span>{t("Take over and pause")}</span>
            </button>
          </div>
        )
      ) : null}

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

      {siteControlsOpen ? (
        <>
          <div
            aria-hidden="true"
            className="fixed inset-0 z-40"
            onClick={() => setSiteControlsOpen(false)}
          />
          <div
            role="dialog"
            aria-label={t("Site and isolation")}
            data-testid="browser-site-popover"
            className="absolute top-full left-2 z-50 mt-1 flex w-80 max-w-[calc(100%-1rem)] flex-col gap-3 rounded-card border border-border-strong bg-surface-raised/95 p-3 text-xs text-foreground shadow-2xl backdrop-blur"
          >
            <section className="flex flex-col gap-1.5 rounded-md border border-success/25 bg-success-surface/40 p-2">
              <div className="flex min-w-0 items-center gap-1.5">
                <ShieldCheck
                  aria-hidden="true"
                  className="size-3.5 shrink-0 text-success"
                />
                <span className="truncate font-medium">{spaceName}</span>
                <span
                  data-testid="browser-site-isolation-badge"
                  className="shrink-0 rounded-full border border-success/30 bg-success-surface px-1.5 py-0 text-[10px] leading-4 font-medium text-success"
                >
                  隔离
                </span>
              </div>
              <p className="text-[11px] leading-relaxed text-muted-foreground">
                {t(
                  "Pages you open here stay in this project's isolated browser space.",
                )}
              </p>
            </section>

            <div
              data-testid="browser-site-connection"
              className="flex min-w-0 items-center gap-1.5 text-[11px] text-muted-foreground"
            >
              {formattedUrl.secure ? (
                <>
                  <Lock
                    aria-hidden="true"
                    className="size-3.5 shrink-0 text-success"
                  />
                  <span className="truncate">{t("Secure connection")}</span>
                </>
              ) : formattedUrl.insecure ? (
                <>
                  <ShieldAlert
                    aria-hidden="true"
                    className="size-3.5 shrink-0 text-warning"
                  />
                  <span className="truncate">{t("Not secure")}</span>
                </>
              ) : (
                <>
                  <Globe aria-hidden="true" className="size-3.5 shrink-0" />
                  <span className="truncate">
                    {sessionUrl || "about:blank"}
                  </span>
                </>
              )}
            </div>

            <section
              aria-label={t("Zoom")}
              className="flex items-center justify-between gap-2"
            >
              <span className="text-[11px] font-medium text-muted-foreground">
                {t("Zoom")}
              </span>
              <div className="flex items-center gap-1">
                <button
                  type="button"
                  data-testid="browser-site-zoom-out"
                  aria-label={t("Zoom out")}
                  title={t("Zoom out")}
                  disabled={zoomDisabled}
                  onClick={() => stepZoom(-1)}
                  className={cn(sectionButtonClass, "border-border")}
                >
                  −
                </button>
                <button
                  type="button"
                  data-testid="browser-site-zoom-percent"
                  aria-label={t("Zoom {percent}%", { percent: zoomPercent })}
                  title={t("Reset zoom")}
                  disabled={zoomDisabled}
                  onClick={resetZoom}
                  className={cn(
                    sectionButtonClass,
                    "min-w-12 border-border font-mono text-foreground",
                  )}
                >
                  {zoomPercent}%
                </button>
                <button
                  type="button"
                  data-testid="browser-site-zoom-in"
                  aria-label={t("Zoom in")}
                  title={t("Zoom in")}
                  disabled={zoomDisabled}
                  onClick={() => stepZoom(1)}
                  className={cn(sectionButtonClass, "border-border")}
                >
                  +
                </button>
              </div>
            </section>

            {onAppearanceChange ? (
              <section
                aria-label={t("Appearance")}
                className="flex flex-col gap-1"
              >
                <span className="text-[11px] font-medium text-muted-foreground">
                  {t("Appearance")}
                </span>
                <div className="grid grid-cols-3 gap-1">
                  {APPEARANCE_MODES.map((mode) => {
                    const selected = appearance === mode;
                    return (
                      <button
                        key={mode}
                        type="button"
                        data-testid={`browser-site-appearance-${mode}`}
                        aria-pressed={selected}
                        disabled={appearanceDisabled}
                        onClick={() => onAppearanceChange(mode)}
                        className={cn(
                          sectionButtonClass,
                          "px-1.5 py-1",
                          selected
                            ? "border-accent/60 bg-accent/15 text-accent"
                            : "border-border text-muted-foreground hover:bg-surface-muted hover:text-foreground",
                        )}
                      >
                        {appearanceLabels[mode]}
                      </button>
                    );
                  })}
                </div>
              </section>
            ) : null}

            {onViewportPresetChange ? (
              <section
                aria-label={t("Viewport size")}
                className="flex flex-col gap-1"
              >
                <span className="text-[11px] font-medium text-muted-foreground">
                  {t("Viewport size")}
                </span>
                <div className="grid grid-cols-3 gap-1">
                  {SITE_VIEWPORT_SHORTCUTS.map((id) => {
                    const preset = getViewportPreset(id);
                    const selected = viewportPresetId === id;
                    const dims = formatViewportDimensions(preset);
                    return (
                      <button
                        key={id}
                        type="button"
                        data-testid={`browser-site-viewport-${id}`}
                        aria-pressed={selected}
                        disabled={viewportDisabled}
                        onClick={() => onViewportPresetChange(id)}
                        className={cn(
                          sectionButtonClass,
                          "flex flex-col items-center gap-0.5 px-1.5 py-1",
                          selected
                            ? "border-accent/60 bg-accent/15 text-accent"
                            : "border-border text-muted-foreground hover:bg-surface-muted hover:text-foreground",
                        )}
                      >
                        <span className="truncate">{t(preset.label)}</span>
                        {dims ? (
                          <span className="font-mono text-[9px] opacity-80">
                            {dims}
                          </span>
                        ) : null}
                        {id === viewportPresetId ? (
                          <span className="sr-only">
                            {viewportDimensions || t("Responsive")}
                          </span>
                        ) : null}
                      </button>
                    );
                  })}
                </div>
              </section>
            ) : null}

            {onOpenPolicy ? (
              <button
                type="button"
                data-testid="browser-space-policy-menu-item"
                aria-label={t("Browser spaces & isolation")}
                title={t("Browser spaces & isolation")}
                className={cn(
                  menuItemClass,
                  "border-t border-border pt-2 text-foreground",
                )}
                onClick={() => {
                  setSiteControlsOpen(false);
                  onOpenPolicy();
                }}
              >
                <ShieldCheck
                  aria-hidden="true"
                  className="size-3.5 shrink-0 text-success"
                />
                <span className="truncate">
                  {t("Browser spaces & isolation")}
                </span>
              </button>
            ) : null}
          </div>
        </>
      ) : null}
    </div>
  );
}
