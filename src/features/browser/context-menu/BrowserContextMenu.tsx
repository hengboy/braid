import {
  ArrowLeft,
  ArrowRight,
  Copy,
  Crosshair,
  Download,
  ExternalLink,
  RefreshCw,
  RotateCcw,
  Search,
} from "lucide-react";
import {
  type KeyboardEvent as ReactKeyboardEvent,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
} from "react";
import { useEscapeDismiss } from "@/components/ui/escape-layer";
import { useT } from "@/lib/i18n";

export type BrowserContextMenuPosition = {
  x: number;
  y: number;
};

export type BrowserContextMenuProps = {
  open: boolean;
  position: BrowserContextMenuPosition | null;
  onClose: () => void;
  canGoBack: boolean;
  canGoForward: boolean;
  canCopyUrl: boolean;
  canOpenExternal: boolean;
  canInspect?: boolean;
  onBack: () => void;
  onForward: () => void;
  onReload: () => void;
  onHardReload: () => void;
  onInspect?: () => void;
  onCopyUrl: () => void;
  onOpenExternal: () => void;
  onFindInPage: () => void;
  onOpenDownloads: () => void;
};

const VIEWPORT_PADDING = 8;
const ESTIMATED_WIDTH = 224;
const ESTIMATED_HEIGHT = 320;

const itemClass =
  "flex w-full items-center gap-2 rounded-sm px-2 py-1.5 text-left text-xs text-muted-foreground transition-colors hover:bg-surface-muted hover:text-foreground focus-visible:bg-surface-muted focus-visible:text-foreground focus-visible:outline-none disabled:pointer-events-none disabled:opacity-40";

function clampPosition(
  raw: BrowserContextMenuPosition,
  width: number,
  height: number,
): BrowserContextMenuPosition {
  if (typeof window === "undefined") {
    return raw;
  }
  const maxX = Math.max(
    VIEWPORT_PADDING,
    window.innerWidth - width - VIEWPORT_PADDING,
  );
  const maxY = Math.max(
    VIEWPORT_PADDING,
    window.innerHeight - height - VIEWPORT_PADDING,
  );
  return {
    x: Math.min(Math.max(VIEWPORT_PADDING, raw.x), maxX),
    y: Math.min(Math.max(VIEWPORT_PADDING, raw.y), maxY),
  };
}

/**
 * Custom context menu for the browser canvas. Positioned within viewport
 * bounds, keyboard-navigable with arrow keys, and dismissed on Escape through
 * the shared escape layer.
 */
export function BrowserContextMenu({
  open,
  position,
  onClose,
  canGoBack,
  canGoForward,
  canCopyUrl,
  canOpenExternal,
  canInspect = true,
  onBack,
  onForward,
  onReload,
  onHardReload,
  onInspect,
  onCopyUrl,
  onOpenExternal,
  onFindInPage,
  onOpenDownloads,
}: BrowserContextMenuProps) {
  const t = useT();
  const menuRef = useRef<HTMLDivElement | null>(null);
  const [coords, setCoords] = useState<BrowserContextMenuPosition>(() =>
    position
      ? clampPosition(position, ESTIMATED_WIDTH, ESTIMATED_HEIGHT)
      : { x: VIEWPORT_PADDING, y: VIEWPORT_PADDING },
  );

  useEscapeDismiss(open, onClose);

  useLayoutEffect(() => {
    if (!open || !position) {
      return;
    }
    const menu = menuRef.current;
    const rect = menu?.getBoundingClientRect();
    const width = rect && rect.width > 0 ? rect.width : ESTIMATED_WIDTH;
    const height = rect && rect.height > 0 ? rect.height : ESTIMATED_HEIGHT;
    setCoords(clampPosition(position, width, height));
  }, [open, position]);

  useEffect(() => {
    if (!open) {
      return;
    }
    const menu = menuRef.current;
    if (!menu) {
      return;
    }
    const firstEnabled = menu.querySelector<HTMLButtonElement>(
      'button[role="menuitem"]:not(:disabled)',
    );
    (firstEnabled ?? menu).focus();
  }, [open]);

  if (!open || !position) {
    return null;
  }

  const runAndClose = (action: () => void) => {
    onClose();
    action();
  };

  const handleMenuKeyDown = (event: ReactKeyboardEvent<HTMLDivElement>) => {
    const menu = menuRef.current;
    if (!menu) {
      return;
    }
    const items = Array.from(
      menu.querySelectorAll<HTMLButtonElement>(
        'button[role="menuitem"]:not(:disabled)',
      ),
    );
    if (items.length === 0) {
      return;
    }
    const currentIndex = items.indexOf(
      document.activeElement as HTMLButtonElement,
    );

    if (event.key === "ArrowDown") {
      event.preventDefault();
      const next = currentIndex < 0 ? 0 : (currentIndex + 1) % items.length;
      items[next]?.focus();
      return;
    }
    if (event.key === "ArrowUp") {
      event.preventDefault();
      const prev = currentIndex <= 0 ? items.length - 1 : currentIndex - 1;
      items[prev]?.focus();
      return;
    }
    if (event.key === "Home") {
      event.preventDefault();
      items[0]?.focus();
      return;
    }
    if (event.key === "End") {
      event.preventDefault();
      items[items.length - 1]?.focus();
      return;
    }
    if (event.key === "Enter" && currentIndex >= 0) {
      event.preventDefault();
      items[currentIndex]?.click();
    }
  };

  return (
    <>
      <div
        aria-hidden="true"
        className="fixed inset-0 z-50"
        onClick={onClose}
        onContextMenu={(event) => {
          event.preventDefault();
          onClose();
        }}
      />
      <div
        ref={menuRef}
        role="menu"
        tabIndex={-1}
        aria-label={t("Page actions")}
        data-testid="browser-context-menu"
        style={{ left: `${coords.x}px`, top: `${coords.y}px` }}
        onKeyDown={handleMenuKeyDown}
        className="fixed z-50 flex w-56 flex-col gap-0.5 rounded-card border border-border-strong bg-surface-raised p-1 text-xs text-foreground shadow-2xl outline-none"
      >
        <button
          type="button"
          role="menuitem"
          disabled={!canGoBack}
          className={itemClass}
          onClick={() => runAndClose(onBack)}
        >
          <ArrowLeft aria-hidden="true" className="size-3.5 shrink-0" />
          <span className="truncate">{t("Back")}</span>
        </button>
        <button
          type="button"
          role="menuitem"
          disabled={!canGoForward}
          className={itemClass}
          onClick={() => runAndClose(onForward)}
        >
          <ArrowRight aria-hidden="true" className="size-3.5 shrink-0" />
          <span className="truncate">{t("Forward")}</span>
        </button>
        <button
          type="button"
          role="menuitem"
          className={itemClass}
          onClick={() => runAndClose(onReload)}
        >
          <RefreshCw aria-hidden="true" className="size-3.5 shrink-0" />
          <span className="truncate">{t("Reload")}</span>
        </button>
        <button
          type="button"
          role="menuitem"
          className={itemClass}
          onClick={() => runAndClose(onHardReload)}
        >
          <RotateCcw aria-hidden="true" className="size-3.5 shrink-0" />
          <span className="truncate">{t("Hard reload")}</span>
        </button>
        {onInspect ? (
          <button
            type="button"
            role="menuitem"
            disabled={!canInspect}
            className={itemClass}
            onClick={() => runAndClose(onInspect)}
          >
            <Crosshair aria-hidden="true" className="size-3.5 shrink-0" />
            <span className="truncate">{t("Inspect")}</span>
          </button>
        ) : null}

        <div className="my-0.5 h-px bg-border" />

        <button
          type="button"
          role="menuitem"
          disabled={!canCopyUrl}
          className={itemClass}
          onClick={() => runAndClose(onCopyUrl)}
        >
          <Copy aria-hidden="true" className="size-3.5 shrink-0" />
          <span className="truncate">{t("Copy page URL")}</span>
        </button>
        <button
          type="button"
          role="menuitem"
          disabled={!canOpenExternal}
          className={itemClass}
          onClick={() => runAndClose(onOpenExternal)}
        >
          <ExternalLink aria-hidden="true" className="size-3.5 shrink-0" />
          <span className="truncate">{t("Open in system browser")}</span>
        </button>

        <div className="my-0.5 h-px bg-border" />

        <button
          type="button"
          role="menuitem"
          className={itemClass}
          onClick={() => runAndClose(onFindInPage)}
        >
          <Search aria-hidden="true" className="size-3.5 shrink-0" />
          <span className="truncate">{t("Find in page")}</span>
        </button>
        <button
          type="button"
          role="menuitem"
          className={itemClass}
          onClick={() => runAndClose(onOpenDownloads)}
        >
          <Download aria-hidden="true" className="size-3.5 shrink-0" />
          <span className="truncate">{t("Downloads")}</span>
        </button>
      </div>
    </>
  );
}
