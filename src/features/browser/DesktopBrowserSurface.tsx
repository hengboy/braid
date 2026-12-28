import type { BrowserGrabRect, BrowserHandoff } from "@braid/protocol-ts";
import {
  type CSSProperties,
  type MouseEvent as ReactMouseEvent,
  type PointerEvent as ReactPointerEvent,
  useCallback,
  useEffect,
  useRef,
  useState,
} from "react";
import { cn } from "@/lib/utils";
import {
  prepareDesktopBrowserSurface,
  registerDesktopBrowserGuest,
  syncDesktopBrowserViewport,
  unregisterDesktopBrowserGuest,
} from "../../platform/desktop-browser-bridge";
import type { BrowserAnnotation } from "./annotate/annotations/annotation-model";
import {
  type BrowserAnnotationEditTarget,
  BrowserPageAnnotationOverlay,
  type BrowserPageAnnotationSelection,
} from "./annotate/annotations/BrowserPageAnnotationOverlay";
import type { BrowserGrabHoverStore } from "./annotate/grab/grab-hover-store";
import {
  BrowserGrabHoverHighlight,
  GRAB_HOVER_THROTTLE_MS,
  percentBoxStyle,
} from "./BrowserCanvas";
import { BrowserHandoffCard } from "./BrowserHandoffCard";
import type { BrowserAiMode } from "./BrowserToolbar";

type WebviewElement = HTMLElement & {
  getWebContentsId(): number;
};

export type DesktopBrowserSurfaceProps = {
  sessionId: string;
  spaceId: string;
  threadId?: string | null;
  initialUrl: string;
  visible?: boolean;
  inputLocked?: boolean;
  onTakeControl?: () => void;
  handoff?: BrowserHandoff | null;
  legacyWaiting?: boolean;
  handoffBusy?: boolean;
  handoffError?: string | null;
  nativeWindowSupported?: boolean;
  onOpenNativeWindow?: () => void;
  onReturnControl?: () => void;
  onCancelHandoff?: () => void;
  onExtendHandoff?: () => void;
  className?: string;
  interactMode?: BrowserAiMode | null;
  grabHoverStore?: BrowserGrabHoverStore | null;
  annotations?: readonly BrowserAnnotation[];
  annotationSelection?: BrowserPageAnnotationSelection | null;
  annotationEditTarget?: BrowserAnnotationEditTarget | null;
  onGrabHover?: (x: number, y: number) => void;
  onGrabHoverLeave?: () => void;
  onGrabPick?: (x: number, y: number) => void;
  onPageAnnotationComment?: () => void;
  onPageAnnotationCancelComment?: () => void;
  onPageAnnotationSaveComment?: (comment: string) => void;
  onPageAnnotationAddToChat?: () => void;
  onPageAnnotationDismiss?: () => void;
  onDeleteAnnotation?: (id: string) => void;
  onSaveAnnotationEditComment?: (comment: string) => void;
  onDismissAnnotationEdit?: () => void;
  onExitInteractMode?: () => void;
  onViewportSizeChange?: (width: number, height: number) => void;
  canAddPageAnnotationToChat?: boolean;
  pageAnnotationBusy?: boolean;
  emulatedViewport?: { width: number; height: number } | null;
  zoomPercent?: number;
  fitWidth?: boolean;
};

const EMPTY_ANNOTATIONS: readonly BrowserAnnotation[] = [];
const FALLBACK_VIEWPORT = { width: 1280, height: 720 };

function nowMs(): number {
  if (
    typeof performance !== "undefined" &&
    typeof performance.now === "function"
  ) {
    return performance.now();
  }
  return Date.now();
}

function rectToPercentBox(
  rect: BrowserGrabRect,
  viewport: { width: number; height: number },
): {
  left: number;
  top: number;
  width: number;
  height: number;
} {
  const clamp = (value: number) => Math.max(0, Math.min(100, value));
  const width = Math.max(1, viewport.width);
  const height = Math.max(1, viewport.height);
  return {
    left: clamp((rect.x / width) * 100),
    top: clamp((rect.y / height) * 100),
    width: clamp((rect.width / width) * 100),
    height: clamp((rect.height / height) * 100),
  };
}

/**
 * Native Electron browser surface aligned with Orca's local browser model:
 * the renderer mounts a sandboxed <webview> guest, while the main-process
 * BrowserHub gates attachment, owns navigation state and drives CDP actions.
 */
export function DesktopBrowserSurface({
  sessionId,
  spaceId,
  threadId,
  initialUrl,
  visible = true,
  inputLocked = false,
  onTakeControl,
  handoff = null,
  legacyWaiting = false,
  handoffBusy = false,
  handoffError = null,
  nativeWindowSupported = true,
  onOpenNativeWindow,
  onReturnControl,
  onCancelHandoff,
  onExtendHandoff,
  className,
  interactMode = null,
  grabHoverStore = null,
  annotations = EMPTY_ANNOTATIONS,
  annotationSelection = null,
  annotationEditTarget = null,
  onGrabHover,
  onGrabHoverLeave,
  onGrabPick,
  onPageAnnotationComment,
  onPageAnnotationCancelComment,
  onPageAnnotationSaveComment,
  onPageAnnotationAddToChat,
  onPageAnnotationDismiss,
  onDeleteAnnotation,
  onSaveAnnotationEditComment,
  onDismissAnnotationEdit,
  onExitInteractMode,
  onViewportSizeChange,
  canAddPageAnnotationToChat = false,
  pageAnnotationBusy = false,
  emulatedViewport = null,
  zoomPercent = 100,
  fitWidth = false,
}: DesktopBrowserSurfaceProps) {
  const containerRef = useRef<HTMLDivElement | null>(null);
  const webviewRef = useRef<WebviewElement | null>(null);
  const initialUrlRef = useRef(initialUrl);
  initialUrlRef.current = initialUrl;
  const visibleRef = useRef(visible);
  visibleRef.current = visible;
  const [error, setError] = useState<string | null>(null);
  const [containerSize, setContainerSize] = useState({ width: 0, height: 0 });

  const interactModeRef = useRef(interactMode);
  interactModeRef.current = interactMode;
  const onGrabHoverRef = useRef(onGrabHover);
  onGrabHoverRef.current = onGrabHover;
  const onGrabHoverLeaveRef = useRef(onGrabHoverLeave);
  onGrabHoverLeaveRef.current = onGrabHoverLeave;
  const onGrabPickRef = useRef(onGrabPick);
  onGrabPickRef.current = onGrabPick;
  const zoomRef = useRef(zoomPercent);
  zoomRef.current = zoomPercent;
  const onViewportSizeChangeRef = useRef(onViewportSizeChange);
  onViewportSizeChangeRef.current = onViewportSizeChange;

  const grabHoverTimerRef = useRef<number | null>(null);
  const pendingGrabPointRef = useRef<{ x: number; y: number } | null>(null);
  const lastGrabHoverAtRef = useRef(Number.NEGATIVE_INFINITY);
  const aiPickPointerDownRef = useRef(false);

  const zoom = zoomPercent > 0 ? zoomPercent / 100 : 1;
  const displayViewport =
    containerSize.width > 0 && containerSize.height > 0
      ? {
          width: containerSize.width / zoom,
          height: containerSize.height / zoom,
        }
      : null;
  // Pointer coordinates divide by zoom into page CSS pixels, so page-space
  // rects multiply back by the same zoom when projected onto the host surface.
  // `displayViewport` is the host surface size in those page CSS units; an
  // emulated viewport only clamps pointer input and is not the overlay basis.
  const pageViewport = emulatedViewport ?? displayViewport ?? FALLBACK_VIEWPORT;
  const overlayViewport =
    displayViewport ?? emulatedViewport ?? FALLBACK_VIEWPORT;
  const pageViewportRef = useRef(pageViewport);
  pageViewportRef.current = pageViewport;
  const overlayViewportRef = useRef(overlayViewport);
  overlayViewportRef.current = overlayViewport;

  useEffect(() => {
    onViewportSizeChangeRef.current?.(
      overlayViewport.width,
      overlayViewport.height,
    );
  }, [overlayViewport.width, overlayViewport.height]);

  // Keep the Electron browser hub in sync with the mounted panel dimensions so
  // pages adapt their resolution/zoom to fit the available width on open and
  // whenever the workbench is resized.
  useEffect(() => {
    if (containerSize.width <= 0 || containerSize.height <= 0) {
      return;
    }
    const timer = window.setTimeout(() => {
      void syncDesktopBrowserViewport({
        sessionId,
        width: Math.round(containerSize.width),
        height: Math.round(containerSize.height),
        fitWidth,
      }).catch(() => {});
    }, 60);
    return () => window.clearTimeout(timer);
  }, [sessionId, containerSize.width, containerSize.height, fitWidth]);

  useEffect(() => {
    const webview = webviewRef.current;
    if (webview) {
      webview.style.display = visible ? "flex" : "none";
    }
  }, [visible]);

  useEffect(() => {
    const container = containerRef.current;
    if (!container) {
      return;
    }
    const measure = () => {
      const rect = container.getBoundingClientRect();
      setContainerSize((previous) =>
        previous.width === rect.width && previous.height === rect.height
          ? previous
          : { width: rect.width, height: rect.height },
      );
    };
    measure();
    const observer =
      typeof ResizeObserver !== "undefined"
        ? new ResizeObserver(() => measure())
        : null;
    observer?.observe(container);
    window.addEventListener("resize", measure);
    return () => {
      observer?.disconnect();
      window.removeEventListener("resize", measure);
    };
  }, []);

  const cancelGrabHover = useCallback(() => {
    pendingGrabPointRef.current = null;
    lastGrabHoverAtRef.current = Number.NEGATIVE_INFINITY;
    if (grabHoverTimerRef.current !== null) {
      window.clearTimeout(grabHoverTimerRef.current);
      grabHoverTimerRef.current = null;
    }
  }, []);

  useEffect(() => {
    return () => {
      if (grabHoverTimerRef.current !== null) {
        window.clearTimeout(grabHoverTimerRef.current);
        grabHoverTimerRef.current = null;
      }
    };
  }, []);

  useEffect(() => {
    if (interactMode !== "annotate") {
      cancelGrabHover();
    }
  }, [cancelGrabHover, interactMode]);

  useEffect(() => {
    const container = containerRef.current;
    if (!container) {
      return;
    }
    let disposed = false;
    let registeredWebContentsId: number | null = null;
    setError(null);

    const webview = document.createElement("webview") as WebviewElement;
    webviewRef.current = webview;
    webview.style.display = visibleRef.current ? "flex" : "none";
    webview.style.flex = "1";
    webview.style.width = "100%";
    webview.style.height = "100%";
    webview.style.border = "none";
    webview.style.background = "#ffffff";

    let cleanupListeners = (): void => {};

    const registration = prepareDesktopBrowserSurface({
      sessionId,
      spaceId,
      url: initialUrlRef.current,
      threadId,
    })
      .then((descriptor) => {
        if (disposed) {
          return;
        }
        webview.setAttribute("partition", descriptor.partition);
        webview.setAttribute(
          "webpreferences",
          "contextIsolation=yes,sandbox=yes,nodeIntegration=no,disableHtmlFullscreenWindowResize",
        );
        webview.setAttribute("src", descriptor.markerUrl);

        const onDomReady = (): void => {
          if (disposed || registeredWebContentsId !== null) {
            return;
          }
          let webContentsId = 0;
          try {
            webContentsId = webview.getWebContentsId();
          } catch {
            webContentsId = 0;
          }
          if (!Number.isFinite(webContentsId) || webContentsId <= 0) {
            setError("browser guest did not expose a webContents id");
            return;
          }
          registeredWebContentsId = webContentsId;
          void registerDesktopBrowserGuest({
            sessionId,
            webContentsId,
            initialUrl: initialUrlRef.current,
          }).catch((reason: unknown) => {
            if (!disposed) {
              setError(
                reason instanceof Error
                  ? reason.message
                  : "browser guest registration failed",
              );
            }
          });
        };
        webview.addEventListener("dom-ready", onDomReady);
        cleanupListeners = () => {
          webview.removeEventListener("dom-ready", onDomReady);
        };
        container.appendChild(webview);
      })
      .catch((reason: unknown) => {
        if (!disposed) {
          setError(
            reason instanceof Error
              ? reason.message
              : "could not prepare the Electron browser surface",
          );
        }
      });

    return () => {
      disposed = true;
      cleanupListeners();
      void registration;
      if (registeredWebContentsId !== null) {
        void unregisterDesktopBrowserGuest({
          sessionId,
          webContentsId: registeredWebContentsId,
        }).catch(() => {});
      }
      webview.remove();
      if (webviewRef.current === webview) {
        webviewRef.current = null;
      }
    };
  }, [sessionId, spaceId, threadId]);

  const toGrabPoint = useCallback(
    (clientX: number, clientY: number): { x: number; y: number } => {
      const currentZoom = zoomRef.current > 0 ? zoomRef.current / 100 : 1;
      const rect = containerRef.current?.getBoundingClientRect();
      const measured = Boolean(rect && rect.width > 0 && rect.height > 0);
      const localX = measured && rect ? clientX - rect.left : clientX;
      const localY = measured && rect ? clientY - rect.top : clientY;
      const viewport = pageViewportRef.current;
      return {
        x: Math.max(0, Math.min(viewport.width, localX / currentZoom)),
        y: Math.max(0, Math.min(viewport.height, localY / currentZoom)),
      };
    },
    [],
  );

  const handlePointerMove = (event: ReactPointerEvent<HTMLElement>) => {
    if (interactModeRef.current !== "annotate") {
      return;
    }
    const grabPoint = toGrabPoint(event.clientX, event.clientY);
    pendingGrabPointRef.current = grabPoint;
    if (grabHoverTimerRef.current !== null) {
      return;
    }
    const now = nowMs();
    const elapsed = now - lastGrabHoverAtRef.current;
    if (elapsed >= GRAB_HOVER_THROTTLE_MS) {
      lastGrabHoverAtRef.current = now;
      pendingGrabPointRef.current = null;
      onGrabHoverRef.current?.(grabPoint.x, grabPoint.y);
      return;
    }
    grabHoverTimerRef.current = window.setTimeout(() => {
      grabHoverTimerRef.current = null;
      if (interactModeRef.current !== "annotate") {
        return;
      }
      const latest = pendingGrabPointRef.current;
      pendingGrabPointRef.current = null;
      if (!latest) {
        return;
      }
      lastGrabHoverAtRef.current = nowMs();
      onGrabHoverRef.current?.(latest.x, latest.y);
    }, GRAB_HOVER_THROTTLE_MS - elapsed);
  };

  const handlePointerLeave = () => {
    cancelGrabHover();
    if (interactModeRef.current === "annotate") {
      onGrabHoverLeaveRef.current?.();
    }
  };

  const handlePointerDown = (event: ReactPointerEvent<HTMLElement>) => {
    if (interactModeRef.current !== "annotate") {
      return;
    }
    if (typeof event.button === "number" && event.button !== 0) {
      return;
    }
    event.preventDefault();
    cancelGrabHover();
    aiPickPointerDownRef.current = true;
    const grabPoint = toGrabPoint(event.clientX, event.clientY);
    onGrabPickRef.current?.(grabPoint.x, grabPoint.y);
  };

  const handleClick = (event: ReactMouseEvent<HTMLElement>) => {
    if (interactModeRef.current !== "annotate") {
      return;
    }
    if (aiPickPointerDownRef.current) {
      aiPickPointerDownRef.current = false;
      return;
    }
    const grabPoint = toGrabPoint(event.clientX, event.clientY);
    onGrabPickRef.current?.(grabPoint.x, grabPoint.y);
  };

  const getGrabHoverGeometry = useCallback(
    (rect: BrowserGrabRect): CSSProperties | null =>
      percentBoxStyle(rectToPercentBox(rect, overlayViewportRef.current)),
    [],
  );

  const selectionBoxStyle = annotationSelection
    ? percentBoxStyle(
        rectToPercentBox(annotationSelection.payload.rect, overlayViewport),
      )
    : null;
  const selectionAnchorStyle = (() => {
    if (!annotationSelection) {
      return null;
    }
    const box = rectToPercentBox(
      annotationSelection.payload.rect,
      overlayViewport,
    );
    const bottom = Math.min(100, box.top + box.height);
    return {
      left: `clamp(8px, ${box.left}%, calc(100% - 248px))`,
      top:
        annotationSelection.phase === "comment"
          ? `clamp(8px, ${bottom}%, calc(100% - 196px))`
          : `clamp(8px, ${bottom}%, calc(100% - 72px))`,
    } satisfies CSSProperties;
  })();

  return (
    <div
      data-browser-desktop-surface={sessionId}
      className={cn(
        "relative flex min-h-0 min-w-0 flex-1 overflow-hidden bg-background",
        !visible && "invisible pointer-events-none",
        className,
      )}
    >
      <div ref={containerRef} className="flex min-h-0 min-w-0 flex-1" />
      {interactMode === "annotate" ? (
        <canvas
          aria-label="Select page element"
          tabIndex={-1}
          data-testid="browser-desktop-surface-annotation-capture"
          className="absolute inset-0 z-10 block h-full w-full cursor-crosshair bg-transparent"
          onPointerMove={handlePointerMove}
          onPointerLeave={handlePointerLeave}
          onPointerDown={handlePointerDown}
          onClick={handleClick}
        />
      ) : null}
      {grabHoverStore ? (
        <BrowserGrabHoverHighlight
          store={grabHoverStore}
          getGeometry={getGrabHoverGeometry}
        />
      ) : null}
      {interactMode !== "draw" &&
      (interactMode === "annotate" ||
        annotations.length > 0 ||
        annotationSelection ||
        annotationEditTarget) ? (
        <BrowserPageAnnotationOverlay
          annotations={annotations}
          selection={annotationSelection}
          selectionBoxStyle={selectionBoxStyle}
          selectionAnchorStyle={selectionAnchorStyle}
          editAnnotation={annotationEditTarget}
          onComment={onPageAnnotationComment}
          onCancelComment={onPageAnnotationCancelComment}
          onSaveComment={onPageAnnotationSaveComment}
          onAddToChat={onPageAnnotationAddToChat}
          onDismiss={onPageAnnotationDismiss}
          onExit={onExitInteractMode}
          onDeleteAnnotation={onDeleteAnnotation}
          onSaveEditComment={onSaveAnnotationEditComment}
          onDismissEdit={onDismissAnnotationEdit}
          active={interactMode === "annotate"}
          canAddToChat={canAddPageAnnotationToChat}
          busy={pageAnnotationBusy}
        />
      ) : null}
      {inputLocked ? (
        <button
          type="button"
          data-testid="browser-desktop-surface-agent-shield"
          className="absolute inset-0 z-10 flex cursor-pointer items-center justify-center bg-transparent"
          aria-label="Take over browser control"
          onClick={() => onTakeControl?.()}
        >
          <span className="rounded-full border border-border-strong bg-surface-raised/95 px-3 py-1.5 text-xs font-medium text-foreground shadow-lg backdrop-blur">
            Agent is controlling this page — click to take over
          </span>
        </button>
      ) : null}
      {error ? (
        <div
          role="alert"
          className="absolute inset-x-3 top-3 z-20 rounded-lg border border-danger/50 bg-danger-surface/95 px-3 py-2 text-xs text-danger shadow-lg"
        >
          {error}
        </div>
      ) : null}
      <BrowserHandoffCard
        handoff={handoff}
        legacyWaiting={legacyWaiting}
        handoffBusy={handoffBusy}
        handoffError={handoffError}
        nativeWindowSupported={nativeWindowSupported}
        onOpenNativeWindow={onOpenNativeWindow}
        onReturnControl={onReturnControl}
        onCancelHandoff={onCancelHandoff}
        onExtendHandoff={onExtendHandoff}
      />
    </div>
  );
}
