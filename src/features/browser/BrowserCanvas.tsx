import type {
  BrowserAgentCursorState,
  BrowserSessionStream,
  BrowserStreamStatus,
  ScreencastFrame,
} from "@braid/client-runtime";
import type {
  BrowserDownloadProgress,
  BrowserGrabRect,
  BrowserRuntimeStatusResponse,
  BrowserSession,
} from "@braid/protocol-ts";
import {
  AlertTriangle,
  Check,
  Download,
  Globe,
  Hand,
  MonitorUp,
  MousePointer2,
  RefreshCw,
  ShieldCheck,
  X,
} from "lucide-react";
import {
  type CSSProperties,
  type ClipboardEvent as ReactClipboardEvent,
  type KeyboardEvent as ReactKeyboardEvent,
  type PointerEvent as ReactPointerEvent,
  type WheelEvent as ReactWheelEvent,
  useCallback,
  useEffect,
  useRef,
  useState,
  useSyncExternalStore,
} from "react";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardHeader, CardTitle } from "@/components/ui/card";
import { Spinner } from "@/components/ui/spinner";
import { useT } from "@/lib/i18n";
import { cn } from "@/lib/utils";
import type { BrowserAnnotation } from "./annotate/annotations/annotation-model";
import {
  type BrowserAnnotationEditTarget,
  BrowserPageAnnotationOverlay,
  type BrowserPageAnnotationSelection,
} from "./annotate/annotations/BrowserPageAnnotationOverlay";
import { BrowserDrawOverlay } from "./annotate/draw/BrowserDrawOverlay";
import type { BrowserGrabHoverStore } from "./annotate/grab/grab-hover-store";
import type { BrowserAiMode, BrowserControlMode } from "./BrowserToolbar";
import { formatByteSize } from "./downloads/BrowserDownloadShelf";

export type BrowserCanvasProps = {
  stream: BrowserSessionStream | null;
  live?: boolean;
  streamStatus?: BrowserStreamStatus;
  controlMode: BrowserControlMode;
  sessionStatus?: BrowserSession["status"];
  runtime?: BrowserRuntimeStatusResponse | null;
  runtimeProgress?: BrowserDownloadProgress | null;
  runtimeBusy?: boolean;
  onDownloadRuntime?: () => void | Promise<void>;
  nativeWindowSupported?: boolean;
  onOpenNativeWindow: () => void;
  onReturnControl: () => void;
  onImplicitTakeover?: () => void;
  agentCursor?: BrowserAgentCursorState | null;
  fitWidth?: boolean;
  emulatedViewport?: { width: number; height: number } | null;
  onContextMenu?: (
    position: { x: number; y: number },
    pagePoint?: { x: number; y: number },
  ) => void;
  visible?: boolean;
  error?: string | null;
  interactMode?: BrowserAiMode | null;
  grabHoverStore?: BrowserGrabHoverStore | null;
  onGrabHover?: (x: number, y: number) => void;
  onGrabHoverLeave?: () => void;
  onGrabPick?: (x: number, y: number) => void;
  onViewportSizeChange?: (width: number, height: number) => void;
  annotations?: readonly BrowserAnnotation[];
  annotationSelection?: BrowserPageAnnotationSelection | null;
  annotationEditTarget?: BrowserAnnotationEditTarget | null;
  onPageAnnotationComment?: () => void;
  onPageAnnotationCancelComment?: () => void;
  onPageAnnotationSaveComment?: (comment: string) => void;
  onPageAnnotationAddToChat?: () => void;
  onPageAnnotationDismiss?: () => void;
  onDeleteAnnotation?: (id: string) => void;
  onSaveAnnotationEditComment?: (comment: string) => void;
  onDismissAnnotationEdit?: () => void;
  canAddPageAnnotationToChat?: boolean;
  pageAnnotationBusy?: boolean;
  onExitInteractMode?: () => void;
  onAttachDrawToThread?: (blob: Blob) => Promise<void>;
  canAttachDrawToThread?: boolean;
};

export const GRAB_HOVER_THROTTLE_MS = 33;
const EMPTY_ANNOTATIONS: readonly BrowserAnnotation[] = [];
const noop = () => {};

type CanvasViewport = {
  cssW: number;
  cssH: number;
  dpr: number;
};

type FitRect = {
  offsetX: number;
  offsetY: number;
  width: number;
  height: number;
};

type CanvasTargetViewport = {
  width: number;
  height: number;
};

export type CanvasLayoutInput = {
  bitmapWidth: number;
  bitmapHeight: number;
  frameDpr: number;
  devicePixelRatio: number;
  containerLeft: number;
  containerTop: number;
  containerWidth: number;
  containerHeight: number;
  fitWidth: boolean;
  emulatedViewport: { width: number; height: number } | null;
  targetViewport: CanvasTargetViewport | null;
};

export type CanvasLayout = FitRect & {
  backingWidth: number;
  backingHeight: number;
};

/**
 * Stable logical viewport currently synced to Chrome. An emulated preset wins
 * because the hosted page is laid out at that size; otherwise the container
 * size recorded by the last resize sync is authoritative. A single frame's
 * header dimensions are deliberately never used here, so a transient frame
 * such as a 1600/1599 JPEG width flip or a 533x400 metadata outlier cannot
 * move the canvas or remap input coordinates.
 */
export function resolveStableTargetViewport({
  emulatedViewport,
  viewportCssWidth,
  viewportCssHeight,
}: {
  emulatedViewport: { width: number; height: number } | null;
  viewportCssWidth: number;
  viewportCssHeight: number;
}): CanvasTargetViewport | null {
  if (emulatedViewport) {
    return {
      width: emulatedViewport.width,
      height: emulatedViewport.height,
    };
  }
  if (viewportCssWidth > 0 && viewportCssHeight > 0) {
    return { width: viewportCssWidth, height: viewportCssHeight };
  }
  return null;
}

/**
 * Computes the canvas geometry from the stable target viewport instead of the
 * decoded bitmap dimensions. `targetViewport === null` keeps the legacy
 * bitmap-derived fallback for the brief window before the viewport is synced.
 */
export function computeCanvasLayout({
  bitmapWidth,
  bitmapHeight,
  frameDpr,
  devicePixelRatio,
  containerLeft,
  containerTop,
  containerWidth,
  containerHeight,
  fitWidth,
  emulatedViewport,
  targetViewport,
}: CanvasLayoutInput): CanvasLayout {
  const layoutDpr =
    Number.isFinite(frameDpr) && frameDpr > 0
      ? Math.max(1, Math.min(3, frameDpr))
      : devicePixelRatio;
  const targetWidth = targetViewport
    ? targetViewport.width
    : bitmapWidth / layoutDpr;
  const targetHeight = targetViewport
    ? targetViewport.height
    : bitmapHeight / layoutDpr;
  let displayW: number;
  let displayH: number;
  let offsetX: number;
  let offsetY: number;
  if (fitWidth) {
    displayW = containerWidth;
    displayH = targetWidth > 0 ? targetHeight * (displayW / targetWidth) : 0;
    offsetX = 0;
    offsetY = displayH > containerHeight ? 0 : (containerHeight - displayH) / 2;
  } else if (emulatedViewport) {
    const scale = Math.min(
      containerWidth / targetWidth,
      containerHeight / targetHeight,
    );
    displayW = targetWidth * scale;
    displayH = targetHeight * scale;
    offsetX = (containerWidth - displayW) / 2;
    offsetY = (containerHeight - displayH) / 2;
  } else {
    displayW = targetWidth;
    displayH = targetHeight;
    offsetX = (containerWidth - displayW) / 2;
    offsetY = (containerHeight - displayH) / 2;
  }
  const backingW = Math.max(1, Math.round(displayW * devicePixelRatio));
  const backingH = Math.max(1, Math.round(displayH * devicePixelRatio));
  const alignedOffsetX =
    offsetX +
    (Math.round((containerLeft + offsetX) * devicePixelRatio) -
      (containerLeft + offsetX) * devicePixelRatio) /
      devicePixelRatio;
  const alignedOffsetY =
    offsetY +
    (Math.round((containerTop + offsetY) * devicePixelRatio) -
      (containerTop + offsetY) * devicePixelRatio) /
      devicePixelRatio;
  return {
    offsetX: alignedOffsetX,
    offsetY: alignedOffsetY,
    width: backingW / devicePixelRatio,
    height: backingH / devicePixelRatio,
    backingWidth: backingW,
    backingHeight: backingH,
  };
}

const EMPTY_FIT: FitRect = { offsetX: 0, offsetY: 0, width: 0, height: 0 };
const AGENT_CURSOR_TTL_MS = 4000;
const MODIFIER_KEYS = new Set(["Shift", "Control", "Alt", "Meta"]);

function scheduleAnimationFrame(callback: () => void): number {
  if (
    typeof window !== "undefined" &&
    typeof window.requestAnimationFrame === "function"
  ) {
    return window.requestAnimationFrame(callback);
  }
  return window.setTimeout(callback, 16);
}

function cancelAnimationFrameHandle(handle: number): void {
  if (
    typeof window !== "undefined" &&
    typeof window.cancelAnimationFrame === "function"
  ) {
    window.cancelAnimationFrame(handle);
    return;
  }
  window.clearTimeout(handle);
}

function runtimeStageLabel(
  progress: BrowserDownloadProgress | null,
  runtime: BrowserRuntimeStatusResponse | null,
): string {
  const stage = progress?.runtime ?? runtime?.status ?? "unknown";
  switch (stage) {
    case "downloading":
      return "正在下载 Chrome for Testing";
    case "verifying":
      return "正在校验下载文件";
    case "installing":
      return "正在安装浏览器运行时";
    case "failed":
      return "浏览器运行时下载失败";
    case "ready":
      return "浏览器运行时已就绪";
    case "not_installed":
      return "尚未安装托管浏览器运行时";
    default:
      return "正在准备浏览器运行时";
  }
}

function progressPercent(
  progress: BrowserDownloadProgress | null,
): number | null {
  if (!progress) {
    return null;
  }
  if (
    typeof progress.percent === "number" &&
    Number.isFinite(progress.percent)
  ) {
    return Math.max(0, Math.min(100, progress.percent));
  }
  if (
    typeof progress.total_bytes === "number" &&
    progress.total_bytes > 0 &&
    Number.isFinite(progress.bytes_downloaded)
  ) {
    return Math.max(
      0,
      Math.min(100, (progress.bytes_downloaded / progress.total_bytes) * 100),
    );
  }
  return null;
}

function readDpr(): number {
  if (
    typeof window !== "undefined" &&
    Number.isFinite(window.devicePixelRatio)
  ) {
    return Math.max(1, Math.min(3, window.devicePixelRatio));
  }
  return 1;
}

function nowMs(): number {
  if (
    typeof performance !== "undefined" &&
    typeof performance.now === "function"
  ) {
    return performance.now();
  }
  return Date.now();
}

export function percentBoxStyle(box: {
  left: number;
  top: number;
  width: number;
  height: number;
}): CSSProperties {
  return {
    left: `${box.left}%`,
    top: `${box.top}%`,
    width: `${box.width}%`,
    height: `${box.height}%`,
  };
}

export function BrowserGrabHoverHighlight({
  store,
  getGeometry,
}: {
  store: BrowserGrabHoverStore;
  getGeometry: (rect: BrowserGrabRect) => CSSProperties | null;
}) {
  const snapshot = useSyncExternalStore(
    store.subscribe,
    store.getSnapshot,
    store.getSnapshot,
  );
  if (!snapshot?.found || !snapshot.rect) {
    return null;
  }
  const geometry = getGeometry(snapshot.rect);
  if (!geometry) {
    return null;
  }
  return (
    <div
      data-testid="browser-grab-hover-highlight"
      aria-hidden="true"
      className="pointer-events-none absolute z-20 rounded-sm border-2 border-blue-500 bg-blue-500/15"
      style={geometry}
    />
  );
}

/**
 * Screencast rendering surface.
 *
 * Backpressure is strict: a new frame overwrites any frame still waiting to
 * decode, offscreen `createImageBitmap` decoding runs outside React and the
 * finished bitmap draws on the next animation frame before closing. The canvas
 * is positioned at exact device pixels (native 1:1 CSS size unless fit-width
 * or emulated viewport), and input events map through the letterbox offset
 * into page CSS coordinates.
 */
export function BrowserCanvas({
  stream,
  live = true,
  streamStatus = "connecting",
  controlMode,
  sessionStatus,
  runtime = null,
  runtimeProgress = null,
  runtimeBusy = false,
  onDownloadRuntime,
  nativeWindowSupported = true,
  onOpenNativeWindow,
  onReturnControl,
  onImplicitTakeover,
  agentCursor = null,
  fitWidth = false,
  emulatedViewport = null,
  onContextMenu,
  visible = true,
  error = null,
  interactMode = null,
  grabHoverStore = null,
  onGrabHover,
  onGrabHoverLeave,
  onGrabPick,
  onViewportSizeChange,
  annotations = EMPTY_ANNOTATIONS,
  annotationSelection = null,
  annotationEditTarget = null,
  onPageAnnotationComment,
  onPageAnnotationCancelComment,
  onPageAnnotationSaveComment,
  onPageAnnotationAddToChat,
  onPageAnnotationDismiss,
  onDeleteAnnotation,
  onSaveAnnotationEditComment,
  onDismissAnnotationEdit,
  canAddPageAnnotationToChat = false,
  pageAnnotationBusy = false,
  onExitInteractMode,
  onAttachDrawToThread,
  canAttachDrawToThread = true,
}: BrowserCanvasProps) {
  const t = useT();
  const containerRef = useRef<HTMLDivElement | null>(null);
  const canvasRef = useRef<HTMLCanvasElement | null>(null);
  const streamRef = useRef<BrowserSessionStream | null>(stream);
  streamRef.current = stream;
  const visibleRef = useRef(visible);
  visibleRef.current = visible;

  const pendingFrameRef = useRef<ScreencastFrame | null>(null);
  const decodedBitmapRef = useRef<{
    bitmap: ImageBitmap;
    dpr: number;
  } | null>(null);
  const decodingRef = useRef(false);
  const drawRafRef = useRef<number | null>(null);
  const mountedRef = useRef(true);
  const viewportRef = useRef<CanvasViewport>({ cssW: 0, cssH: 0, dpr: 1 });
  const fitRef = useRef<FitRect>(EMPTY_FIT);
  const frameViewportRef = useRef({ width: 0, height: 0 });
  const lastSentSizeRef = useRef("");
  const lastSentStreamRef = useRef<BrowserSessionStream | null>(null);
  const syncSizeRef = useRef<((force?: boolean) => void) | null>(null);
  const prevVisibleRef = useRef(visible);

  const moveRafRef = useRef<number | null>(null);
  const pendingMoveRef = useRef<{ x: number; y: number } | null>(null);
  const scrollRafRef = useRef<number | null>(null);
  const pendingScrollRef = useRef<{
    x: number;
    y: number;
    deltaX: number;
    deltaY: number;
  } | null>(null);
  const isComposingRef = useRef(false);

  const [imeBannerVisible, setImeBannerVisible] = useState(false);
  const [waitingCardDismissed, setWaitingCardDismissed] = useState(false);
  const [cursorExpired, setCursorExpired] = useState(true);
  const [drawBackgroundUrl, setDrawBackgroundUrl] = useState<string | null>(
    null,
  );
  const [, setFitVersion] = useState(0);

  const controlModeRef = useRef(controlMode);
  controlModeRef.current = controlMode;
  const fitWidthRef = useRef(fitWidth);
  fitWidthRef.current = fitWidth;
  const emulatedViewportRef = useRef(emulatedViewport);
  emulatedViewportRef.current = emulatedViewport;
  const prevEmulatedViewportRef = useRef(emulatedViewport);
  const onImplicitTakeoverRef = useRef(onImplicitTakeover);
  onImplicitTakeoverRef.current = onImplicitTakeover;
  const implicitTakeoverFiredRef = useRef(false);
  const interactModeRef = useRef(interactMode);
  interactModeRef.current = interactMode;
  const onGrabHoverRef = useRef(onGrabHover);
  onGrabHoverRef.current = onGrabHover;
  const onGrabHoverLeaveRef = useRef(onGrabHoverLeave);
  onGrabHoverLeaveRef.current = onGrabHoverLeave;
  const onGrabPickRef = useRef(onGrabPick);
  onGrabPickRef.current = onGrabPick;
  const onViewportSizeChangeRef = useRef(onViewportSizeChange);
  onViewportSizeChangeRef.current = onViewportSizeChange;
  const grabHoverTimerRef = useRef<number | null>(null);
  const pendingGrabPointRef = useRef<{ x: number; y: number } | null>(null);
  const lastGrabHoverAtRef = useRef(Number.NEGATIVE_INFINITY);
  const aiPickPointerDownRef = useRef(false);
  const hasPaintedFrameRef = useRef(false);

  const interactive =
    controlMode !== "agent" || sessionStatus === "waiting_human";
  const interactiveRef = useRef(interactive);
  interactiveRef.current = interactive;

  useEffect(() => {
    if (controlMode !== "agent") {
      implicitTakeoverFiredRef.current = false;
    }
  }, [controlMode]);

  useEffect(() => {
    if (
      controlMode !== "agent" ||
      sessionStatus === "waiting_human" ||
      !agentCursor
    ) {
      setCursorExpired(true);
      return;
    }
    const ageMs = Math.max(0, Date.now() - agentCursor.timestamp_ms);
    const remainingMs = AGENT_CURSOR_TTL_MS - ageMs;
    if (remainingMs <= 0) {
      setCursorExpired(true);
      return;
    }
    setCursorExpired(false);
    const timer = window.setTimeout(() => {
      setCursorExpired(true);
    }, remainingMs);
    return () => {
      window.clearTimeout(timer);
    };
  }, [agentCursor, controlMode, sessionStatus]);

  const triggerImplicitTakeover = useCallback(() => {
    if (controlModeRef.current !== "agent") {
      return false;
    }
    interactiveRef.current = true;
    if (!implicitTakeoverFiredRef.current) {
      implicitTakeoverFiredRef.current = true;
      onImplicitTakeoverRef.current?.();
    }
    return true;
  }, []);

  const cancelGrabHover = useCallback(() => {
    pendingGrabPointRef.current = null;
    lastGrabHoverAtRef.current = Number.NEGATIVE_INFINITY;
    if (grabHoverTimerRef.current !== null) {
      window.clearTimeout(grabHoverTimerRef.current);
      grabHoverTimerRef.current = null;
    }
  }, []);

  const drawBitmap = useCallback((bitmap: ImageBitmap, frameDpr: number) => {
    const canvas = canvasRef.current;
    const container = containerRef.current;
    if (!canvas || !container) {
      return;
    }
    const ctx = canvas.getContext("2d");
    if (!ctx) {
      return;
    }
    if (bitmap.width <= 0 || bitmap.height <= 0) {
      return;
    }
    const containerRect = container.getBoundingClientRect();
    if (containerRect.width <= 0 || containerRect.height <= 0) {
      return;
    }
    const dpr = readDpr();
    const layout = computeCanvasLayout({
      bitmapWidth: bitmap.width,
      bitmapHeight: bitmap.height,
      frameDpr,
      devicePixelRatio: dpr,
      containerLeft: containerRect.left,
      containerTop: containerRect.top,
      containerWidth: containerRect.width,
      containerHeight: containerRect.height,
      fitWidth: fitWidthRef.current,
      emulatedViewport: emulatedViewportRef.current,
      targetViewport: resolveStableTargetViewport({
        emulatedViewport: emulatedViewportRef.current,
        viewportCssWidth: viewportRef.current.cssW,
        viewportCssHeight: viewportRef.current.cssH,
      }),
    });
    const {
      offsetX: alignedOffsetX,
      offsetY: alignedOffsetY,
      width: cssWidth,
      height: cssHeight,
      backingWidth: backingW,
      backingHeight: backingH,
    } = layout;
    const previousFit = fitRef.current;
    fitRef.current = {
      offsetX: alignedOffsetX,
      offsetY: alignedOffsetY,
      width: cssWidth,
      height: cssHeight,
    };
    if (
      previousFit.offsetX !== alignedOffsetX ||
      previousFit.offsetY !== alignedOffsetY ||
      previousFit.width !== cssWidth ||
      previousFit.height !== cssHeight
    ) {
      setFitVersion((version) => version + 1);
    }
    if (canvas.width !== backingW) {
      canvas.width = backingW;
    }
    if (canvas.height !== backingH) {
      canvas.height = backingH;
    }
    canvas.style.position = "absolute";
    canvas.style.left = `${alignedOffsetX}px`;
    canvas.style.top = `${alignedOffsetY}px`;
    canvas.style.width = `${cssWidth}px`;
    canvas.style.height = `${cssHeight}px`;
    ctx.setTransform(1, 0, 0, 1, 0, 0);
    ctx.clearRect(0, 0, backingW, backingH);
    if (bitmap.width === backingW && bitmap.height === backingH) {
      ctx.imageSmoothingEnabled = false;
      ctx.drawImage(bitmap, 0, 0);
    } else {
      ctx.imageSmoothingEnabled = true;
      ctx.imageSmoothingQuality = "high";
      ctx.drawImage(bitmap, 0, 0, backingW, backingH);
    }
    hasPaintedFrameRef.current = true;
  }, []);

  const pumpDecode = useCallback(() => {
    if (decodingRef.current || decodedBitmapRef.current) {
      return;
    }
    const frame = pendingFrameRef.current;
    if (!frame) {
      return;
    }
    pendingFrameRef.current = null;
    if (
      typeof createImageBitmap !== "function" ||
      frame.format === "unknown" ||
      !frame.mime
    ) {
      return;
    }
    decodingRef.current = true;
    const payload = new Uint8Array(frame.payload.byteLength);
    payload.set(frame.payload);
    const blob = new Blob([payload], { type: frame.mime });
    void createImageBitmap(blob)
      .then((bitmap) => {
        decodingRef.current = false;
        if (!mountedRef.current) {
          bitmap.close();
          return;
        }
        // A newer frame arrived while decoding: discard this stale bitmap and
        // decode the newest pending frame immediately for minimal latency.
        if (pendingFrameRef.current) {
          bitmap.close();
          pumpDecode();
          return;
        }
        decodedBitmapRef.current = { bitmap, dpr: frame.dpr };
        drawRafRef.current = scheduleAnimationFrame(() => {
          drawRafRef.current = null;
          const current = decodedBitmapRef.current;
          decodedBitmapRef.current = null;
          if (!current) {
            return;
          }
          if (mountedRef.current) {
            drawBitmap(current.bitmap, current.dpr);
          }
          current.bitmap.close();
          pumpDecode();
        });
      })
      .catch(() => {
        decodingRef.current = false;
        if (mountedRef.current) {
          pumpDecode();
        }
      });
  }, [drawBitmap]);

  const handleFrame = useCallback(
    (frame: ScreencastFrame) => {
      const target = resolveStableTargetViewport({
        emulatedViewport: emulatedViewportRef.current,
        viewportCssWidth: viewportRef.current.cssW,
        viewportCssHeight: viewportRef.current.cssH,
      });
      const width = target ? target.width : frame.width / frame.dpr;
      const height = target ? target.height : frame.height / frame.dpr;
      frameViewportRef.current = { width, height };
      onViewportSizeChangeRef.current?.(width, height);
      // Keep only the newest pending frame; older undecoded frames are dropped.
      pendingFrameRef.current = frame;
      pumpDecode();
    },
    [pumpDecode],
  );

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      pendingFrameRef.current = null;
      if (drawRafRef.current !== null) {
        cancelAnimationFrameHandle(drawRafRef.current);
        drawRafRef.current = null;
      }
      if (decodedBitmapRef.current) {
        decodedBitmapRef.current.bitmap.close();
        decodedBitmapRef.current = null;
      }
    };
  }, []);

  useEffect(() => {
    if (!stream || !live) {
      return;
    }
    return stream.subscribe({ onFrame: handleFrame });
  }, [handleFrame, live, stream]);

  // Track the container CSS size * devicePixelRatio and notify the host with
  // debounced ResizeObserver updates. The canvas backing store is managed by
  // drawBitmap from the live frame and container rect.
  useEffect(() => {
    if (!live) {
      return;
    }
    const container = containerRef.current;
    if (!container) {
      return;
    }
    let debounceTimer: number | null = null;

    const notifyHost = (force = false) => {
      if (!visibleRef.current) {
        return;
      }
      const currentStream = streamRef.current;
      const { cssW, cssH, dpr } = viewportRef.current;
      if (!currentStream || cssW <= 0 || cssH <= 0) {
        return;
      }
      const key = `${currentStream.sessionId}:${cssW}x${cssH}@${dpr}`;
      if (
        !force &&
        key === lastSentSizeRef.current &&
        lastSentStreamRef.current === currentStream
      ) {
        return;
      }
      lastSentSizeRef.current = key;
      lastSentStreamRef.current = currentStream;
      const dprX100 = Math.round(dpr * 100);
      if (!emulatedViewportRef.current) {
        currentStream.resize(cssW, cssH, dprX100);
      }
      currentStream.startScreencast({
        maxWidth: Math.round(cssW * dpr),
        maxHeight: Math.round(cssH * dpr),
        maxFps: 30,
        dprX100,
      });
    };

    const syncSize = (force = false) => {
      const rect = container.getBoundingClientRect();
      const cssW = Math.max(1, Math.floor(rect.width));
      const cssH = Math.floor(rect.height);
      if (cssH <= 0) {
        return;
      }
      const dpr = readDpr();
      const previous = viewportRef.current;
      if (
        previous.cssW !== cssW ||
        previous.cssH !== cssH ||
        previous.dpr !== dpr
      ) {
        viewportRef.current = { cssW, cssH, dpr };
      }
      notifyHost(force);
    };

    syncSizeRef.current = syncSize;
    syncSize();
    const scheduleSync = () => {
      if (debounceTimer !== null) {
        window.clearTimeout(debounceTimer);
      }
      debounceTimer = window.setTimeout(() => {
        debounceTimer = null;
        syncSize();
      }, 80);
    };
    let resolutionQuery: MediaQueryList | null = null;
    function watchResolution() {
      resolutionQuery?.removeEventListener("change", onResolutionChange);
      const rawDpr =
        typeof window !== "undefined" &&
        Number.isFinite(window.devicePixelRatio)
          ? Math.max(1, window.devicePixelRatio)
          : 1;
      if (typeof window.matchMedia === "function") {
        resolutionQuery = window.matchMedia(`(resolution: ${rawDpr}dppx)`);
        resolutionQuery.addEventListener?.("change", onResolutionChange);
      }
    }
    function onResolutionChange() {
      watchResolution();
      scheduleSync();
    }
    watchResolution();
    const observer =
      typeof ResizeObserver !== "undefined"
        ? new ResizeObserver(() => {
            scheduleSync();
          })
        : null;
    observer?.observe(container);
    const onWindowResize = () => {
      scheduleSync();
    };
    window.addEventListener("resize", onWindowResize);
    return () => {
      if (syncSizeRef.current === syncSize) {
        syncSizeRef.current = null;
      }
      observer?.disconnect();
      resolutionQuery?.removeEventListener("change", onResolutionChange);
      window.removeEventListener("resize", onWindowResize);
      if (debounceTimer !== null) {
        window.clearTimeout(debounceTimer);
      }
    };
  }, [live, stream]);

  useEffect(() => {
    const wasVisible = prevVisibleRef.current;
    prevVisibleRef.current = visible;
    if (!wasVisible && visible) {
      syncSizeRef.current?.(true);
    }
  }, [visible]);

  useEffect(() => {
    const previous = prevEmulatedViewportRef.current;
    prevEmulatedViewportRef.current = emulatedViewport;
    if (previous !== null && emulatedViewport === null) {
      syncSizeRef.current?.(true);
    }
  }, [emulatedViewport]);

  useEffect(() => {
    if (emulatedViewport) {
      onViewportSizeChangeRef.current?.(
        emulatedViewport.width,
        emulatedViewport.height,
      );
    }
  }, [emulatedViewport]);

  useEffect(() => {
    if (interactMode !== "draw") {
      setDrawBackgroundUrl(null);
      return;
    }
    let nextUrl: string | null = null;
    const canvas = canvasRef.current;
    if (hasPaintedFrameRef.current && canvas) {
      try {
        const captured = canvas.toDataURL("image/png");
        if (captured && captured !== "data:,") {
          nextUrl = captured;
        }
      } catch {
        nextUrl = null;
      }
    }
    setDrawBackgroundUrl(nextUrl);
  }, [interactMode]);

  useEffect(() => {
    setWaitingCardDismissed(false);
    setImeBannerVisible(false);
  }, [sessionStatus]);

  useEffect(() => {
    return () => {
      if (moveRafRef.current !== null) {
        cancelAnimationFrameHandle(moveRafRef.current);
      }
      if (scrollRafRef.current !== null) {
        cancelAnimationFrameHandle(scrollRafRef.current);
      }
      pendingGrabPointRef.current = null;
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
  }, [interactMode, cancelGrabHover]);

  const toPagePoint = useCallback(
    (clientX: number, clientY: number): { x: number; y: number } | null => {
      const container = containerRef.current;
      if (!container) {
        return null;
      }
      const rect = container.getBoundingClientRect();
      const fit = fitRef.current;
      if (fit.width <= 0 || fit.height <= 0) {
        return null;
      }
      const localX = clientX - rect.left;
      const localY = clientY - rect.top;
      const relX = (localX - fit.offsetX) / fit.width;
      const relY = (localY - fit.offsetY) / fit.height;
      if (relX < 0 || relX > 1 || relY < 0 || relY > 1) {
        return null;
      }
      const viewport = frameViewportRef.current;
      const width = viewport.width > 0 ? viewport.width : fit.width;
      const height = viewport.height > 0 ? viewport.height : fit.height;
      return { x: relX * width, y: relY * height };
    },
    [],
  );

  const toGrabPoint = useCallback(
    (clientX: number, clientY: number): { x: number; y: number } => {
      const mapped = toPagePoint(clientX, clientY);
      if (mapped) {
        return mapped;
      }
      const container = containerRef.current;
      const rect = container?.getBoundingClientRect();
      const frameViewport = frameViewportRef.current;
      const fallbackWidth =
        frameViewport.width > 0
          ? frameViewport.width
          : (emulatedViewportRef.current?.width ?? 1280);
      const fallbackHeight =
        frameViewport.height > 0
          ? frameViewport.height
          : (emulatedViewportRef.current?.height ?? 720);
      const hasMeasuredRect = Boolean(
        rect && rect.width > 0 && rect.height > 0,
      );
      const width = hasMeasuredRect && rect ? rect.width : fallbackWidth;
      const height = hasMeasuredRect && rect ? rect.height : fallbackHeight;
      const localX = hasMeasuredRect && rect ? clientX - rect.left : clientX;
      const localY = hasMeasuredRect && rect ? clientY - rect.top : clientY;
      return {
        x: Math.max(
          0,
          Math.min(
            fallbackWidth,
            (localX / Math.max(1, width)) * fallbackWidth,
          ),
        ),
        y: Math.max(
          0,
          Math.min(
            fallbackHeight,
            (localY / Math.max(1, height)) * fallbackHeight,
          ),
        ),
      };
    },
    [toPagePoint],
  );

  const handlePointerDown = (event: ReactPointerEvent<HTMLCanvasElement>) => {
    event.currentTarget.focus();
    if (event.button === 2 && onContextMenu) {
      return;
    }
    if (interactModeRef.current) {
      if (interactModeRef.current === "annotate" && event.button === 0) {
        event.preventDefault();
        cancelGrabHover();
        aiPickPointerDownRef.current = true;
        const grabPoint = toGrabPoint(event.clientX, event.clientY);
        onGrabPickRef.current?.(grabPoint.x, grabPoint.y);
      }
      return;
    }
    if (controlModeRef.current === "agent") {
      triggerImplicitTakeover();
    }
    if (!interactiveRef.current) {
      return;
    }
    const point = toPagePoint(event.clientX, event.clientY);
    if (!point) {
      return;
    }
    const button =
      event.button === 2 ? "right" : event.button === 1 ? "middle" : "left";
    streamRef.current?.sendInput({
      kind: "click",
      x: point.x,
      y: point.y,
      button,
    });
  };

  const handleMouseDown = () => {
    if (controlModeRef.current === "agent") {
      triggerImplicitTakeover();
    }
  };

  const handlePointerMove = (event: ReactPointerEvent<HTMLCanvasElement>) => {
    const mode = interactModeRef.current;
    if (mode === "annotate") {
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
      } else {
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
      }
      return;
    }
    if (mode === "draw") {
      return;
    }
    if (!interactiveRef.current) {
      return;
    }
    const point = toPagePoint(event.clientX, event.clientY);
    if (!point) {
      return;
    }
    pendingMoveRef.current = point;
    if (moveRafRef.current !== null) {
      return;
    }
    moveRafRef.current = scheduleAnimationFrame(() => {
      moveRafRef.current = null;
      const pending = pendingMoveRef.current;
      pendingMoveRef.current = null;
      if (pending && interactiveRef.current) {
        streamRef.current?.sendInput({
          kind: "move",
          x: pending.x,
          y: pending.y,
        });
      }
    });
  };

  const handleWheel = (event: ReactWheelEvent<HTMLCanvasElement>) => {
    if (interactModeRef.current) {
      return;
    }
    if (controlModeRef.current === "agent") {
      triggerImplicitTakeover();
    }
    if (!interactiveRef.current) {
      return;
    }
    event.preventDefault();
    const point = toPagePoint(event.clientX, event.clientY);
    if (!point) {
      return;
    }
    const scale = event.deltaMode === 1 ? 16 : 1;
    const previous = pendingScrollRef.current;
    pendingScrollRef.current = {
      x: point.x,
      y: point.y,
      deltaX: (previous?.deltaX ?? 0) + event.deltaX * scale,
      deltaY: (previous?.deltaY ?? 0) + event.deltaY * scale,
    };
    if (scrollRafRef.current !== null) {
      return;
    }
    scrollRafRef.current = scheduleAnimationFrame(() => {
      scrollRafRef.current = null;
      const pending = pendingScrollRef.current;
      pendingScrollRef.current = null;
      if (pending && interactiveRef.current) {
        streamRef.current?.sendInput({
          kind: "scroll",
          x: pending.x,
          y: pending.y,
          delta_x: pending.deltaX,
          delta_y: pending.deltaY,
        });
      }
    });
  };

  const handleKeyDown = (event: ReactKeyboardEvent<HTMLCanvasElement>) => {
    if (
      (event.metaKey || event.ctrlKey) &&
      event.shiftKey &&
      event.key.toLowerCase() === "c"
    ) {
      return;
    }
    // Page annotation / draw shortcuts and Escape belong to the overlay and
    // the panel, never to the hosted page while an interaction mode is active.
    if (interactModeRef.current) {
      return;
    }
    if (controlModeRef.current === "agent") {
      const lower = event.key.toLowerCase();
      const isToolbarShortcut =
        (event.metaKey || event.ctrlKey) &&
        !event.altKey &&
        (lower === "f" ||
          lower === "l" ||
          event.key === "=" ||
          event.key === "+" ||
          event.key === "-" ||
          event.key === "_" ||
          event.key === "0");
      if (MODIFIER_KEYS.has(event.key) || isToolbarShortcut) {
        return;
      }
      triggerImplicitTakeover();
    }
    if (!interactiveRef.current) {
      return;
    }
    if (
      isComposingRef.current ||
      event.nativeEvent.isComposing ||
      event.keyCode === 229
    ) {
      setImeBannerVisible(true);
      return;
    }
    if ((event.metaKey || event.ctrlKey) && event.key.toLowerCase() === "v") {
      event.preventDefault();
      const clipboard = navigator.clipboard;
      if (clipboard && typeof clipboard.readText === "function") {
        void clipboard
          .readText()
          .then((text) => {
            if (text && interactiveRef.current) {
              streamRef.current?.sendInput({ kind: "paste", text });
            }
          })
          .catch(() => {});
      }
      return;
    }
    const modifiers: string[] = [];
    if (event.altKey) modifiers.push("alt");
    if (event.ctrlKey) modifiers.push("ctrl");
    if (event.metaKey) modifiers.push("meta");
    if (event.shiftKey) modifiers.push("shift");
    streamRef.current?.sendInput({
      kind: "key",
      key: event.key,
      modifiers,
    });
    if (
      event.key === "Backspace" ||
      event.key === "Tab" ||
      event.key === " " ||
      event.key.startsWith("Arrow")
    ) {
      event.preventDefault();
    }
  };

  const handlePaste = (event: ReactClipboardEvent<HTMLCanvasElement>) => {
    if (!interactiveRef.current) {
      return;
    }
    const text = event.clipboardData?.getData("text");
    if (!text) {
      return;
    }
    event.preventDefault();
    streamRef.current?.sendInput({ kind: "paste", text });
  };

  const progress = runtimeProgress ?? runtime?.progress ?? null;
  const percent = progressPercent(progress);
  const stage = progress?.runtime ?? runtime?.status ?? "unknown";
  const runtimeBusyNow =
    runtimeBusy ||
    stage === "downloading" ||
    stage === "verifying" ||
    stage === "installing";
  const runtimeReady = runtime?.status === "ready" || stage === "ready";
  const showRuntimeOnboarding = runtime !== null && !runtimeReady;
  const supportsCftDownload =
    runtime?.capabilities.supports_cft_download ?? false;

  const showAgentCursor =
    controlMode === "agent" &&
    sessionStatus !== "waiting_human" &&
    agentCursor !== null &&
    !cursorExpired;

  const agentCursorPos = (() => {
    if (!showAgentCursor || !agentCursor) {
      return null;
    }
    const fit = fitRef.current;
    const viewport = frameViewportRef.current;
    if (fit.width > 0 && fit.height > 0) {
      const vpW = viewport.width > 0 ? viewport.width : fit.width;
      const vpH = viewport.height > 0 ? viewport.height : fit.height;
      const clampedX = Math.max(0, Math.min(vpW, agentCursor.x));
      const clampedY = Math.max(0, Math.min(vpH, agentCursor.y));
      return {
        x: fit.offsetX + (clampedX / vpW) * fit.width,
        y: fit.offsetY + (clampedY / vpH) * fit.height,
      };
    }
    return {
      x: Math.max(0, agentCursor.x),
      y: Math.max(0, agentCursor.y),
    };
  })();

  const rectToPercentBox = useCallback(
    (
      rect: BrowserGrabRect,
    ): {
      left: number;
      top: number;
      width: number;
      height: number;
    } => {
      const fit = fitRef.current;
      const frame = frameViewportRef.current;
      const emulated = emulatedViewportRef.current;
      const vpW = frame.width > 0 ? frame.width : (emulated?.width ?? 1280);
      const vpH = frame.height > 0 ? frame.height : (emulated?.height ?? 720);
      const viewport = viewportRef.current;
      const containerRect = containerRef.current?.getBoundingClientRect();
      const boxW =
        containerRect && containerRect.width > 0
          ? containerRect.width
          : viewport.cssW;
      const boxH =
        containerRect && containerRect.height > 0
          ? containerRect.height
          : viewport.cssH;
      const clamp = (value: number) => Math.max(0, Math.min(100, value));
      if (fit.width > 0 && fit.height > 0 && boxW > 0 && boxH > 0) {
        return {
          left: clamp(
            ((fit.offsetX + (rect.x / vpW) * fit.width) / boxW) * 100,
          ),
          top: clamp(
            ((fit.offsetY + (rect.y / vpH) * fit.height) / boxH) * 100,
          ),
          width: clamp((((rect.width / vpW) * fit.width) / boxW) * 100),
          height: clamp((((rect.height / vpH) * fit.height) / boxH) * 100),
        };
      }
      return {
        left: clamp((rect.x / vpW) * 100),
        top: clamp((rect.y / vpH) * 100),
        width: clamp((rect.width / vpW) * 100),
        height: clamp((rect.height / vpH) * 100),
      };
    },
    [],
  );
  const getGrabHoverGeometry = useCallback(
    (rect: BrowserGrabRect): CSSProperties | null =>
      percentBoxStyle(rectToPercentBox(rect)),
    [rectToPercentBox],
  );

  const selectionBoxStyle = annotationSelection
    ? percentBoxStyle(rectToPercentBox(annotationSelection.payload.rect))
    : null;
  const selectionAnchorStyle = (() => {
    if (!annotationSelection) {
      return null;
    }
    const box = rectToPercentBox(annotationSelection.payload.rect);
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
      ref={containerRef}
      className="relative flex min-h-0 flex-1 overflow-hidden bg-background"
      data-browser-canvas-root=""
      data-fit-width={fitWidth ? "true" : "false"}
    >
      <canvas
        ref={canvasRef}
        aria-label="Browser viewport"
        tabIndex={0}
        className={cn(
          "absolute block bg-black/95 outline-none select-none",
          interactMode === "annotate" || interactMode === "draw"
            ? "cursor-crosshair"
            : "cursor-default",
        )}
        style={{ position: "absolute" }}
        onPointerDown={handlePointerDown}
        onMouseDown={handleMouseDown}
        onPointerMove={handlePointerMove}
        onPointerLeave={() => {
          cancelGrabHover();
          if (interactModeRef.current === "annotate") {
            onGrabHoverLeaveRef.current?.();
          }
        }}
        onClick={(event) => {
          const mode = interactModeRef.current;
          if (mode !== "annotate") {
            return;
          }
          if (aiPickPointerDownRef.current) {
            aiPickPointerDownRef.current = false;
            return;
          }
          const point = toGrabPoint(event.clientX, event.clientY);
          onGrabPickRef.current?.(point.x, point.y);
        }}
        onDoubleClick={(event) => {
          if (interactModeRef.current) {
            return;
          }
          if (!interactiveRef.current) {
            return;
          }
          const point = toPagePoint(event.clientX, event.clientY);
          if (point) {
            streamRef.current?.sendInput({
              kind: "dbl_click",
              x: point.x,
              y: point.y,
            });
          }
        }}
        onContextMenu={(event) => {
          event.preventDefault();
          const pagePoint =
            toPagePoint(event.clientX, event.clientY) ??
            toGrabPoint(event.clientX, event.clientY);
          onContextMenu?.({ x: event.clientX, y: event.clientY }, pagePoint);
        }}
        onWheel={handleWheel}
        onKeyDown={handleKeyDown}
        onPaste={handlePaste}
        onCompositionStart={() => {
          isComposingRef.current = true;
          setImeBannerVisible(true);
        }}
        onCompositionEnd={(event) => {
          isComposingRef.current = false;
          if (interactiveRef.current && event.data) {
            streamRef.current?.sendInput({ kind: "paste", text: event.data });
          }
        }}
      />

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

      {interactMode === "draw" ? (
        <BrowserDrawOverlay
          open
          backgroundUrl={drawBackgroundUrl}
          onClose={onExitInteractMode ?? noop}
          onAttachToThread={onAttachDrawToThread}
          canAttachToThread={canAttachDrawToThread}
        />
      ) : null}

      {!showRuntimeOnboarding && live && streamStatus !== "open" ? (
        <div className="pointer-events-none absolute inset-0 flex items-center justify-center">
          <div className="flex items-center gap-2 rounded-full border border-border/70 bg-surface-raised/85 px-3 py-1.5 text-xs text-muted-foreground shadow-lg backdrop-blur">
            <Spinner size="md" className="text-accent" />
            {streamStatus === "error"
              ? t("Stream connection error, retrying…")
              : t("Connecting to browser view…")}
          </div>
        </div>
      ) : null}

      {error ? (
        <div
          role="alert"
          className="absolute inset-x-3 top-3 z-20 flex items-start gap-2 rounded-lg border border-danger/50 bg-danger-surface/95 px-3 py-2 text-xs text-danger shadow-lg backdrop-blur"
        >
          <AlertTriangle
            aria-hidden="true"
            className="mt-0.5 size-3.5 shrink-0"
          />
          <span className="min-w-0 flex-1 break-words">{error}</span>
        </div>
      ) : null}

      {imeBannerVisible ? (
        <div
          role="status"
          className="absolute top-3 left-1/2 z-30 flex max-w-[92%] -translate-x-1/2 items-center gap-2 rounded-full border border-accent/40 bg-surface-raised/95 px-3 py-1.5 text-xs text-foreground shadow-xl backdrop-blur"
        >
          <MonitorUp
            aria-hidden="true"
            className="size-3.5 shrink-0 text-accent"
          />
          <span className="truncate">
            中文输入法 / 2FA / 音视频建议切换原生窗口
          </span>
          <Button
            size="sm"
            variant="secondary"
            className="h-6 shrink-0 px-2 text-[11px]"
            onClick={onOpenNativeWindow}
          >
            切到原生窗口
          </Button>
          <button
            type="button"
            aria-label="关闭输入法提示"
            className="inline-flex size-5 shrink-0 items-center justify-center rounded-full text-muted-foreground hover:bg-surface-muted hover:text-foreground"
            onClick={() => setImeBannerVisible(false)}
          >
            <X aria-hidden="true" className="size-3" />
          </button>
        </div>
      ) : null}

      {agentCursorPos && agentCursor ? (
        <div
          data-testid="browser-agent-cursor"
          aria-hidden="true"
          className="pointer-events-none absolute top-0 left-0 z-10 transition-[transform,opacity] duration-150 ease-out"
          style={{
            transform: `translate3d(${agentCursorPos.x}px, ${agentCursorPos.y}px, 0)`,
          }}
        >
          <span className="relative flex size-4 -translate-x-1/2 -translate-y-1/2 items-center justify-center">
            <span className="absolute inset-0 animate-ping rounded-full bg-accent/45" />
            <span className="relative size-2.5 rounded-full border-2 border-white bg-accent shadow-md" />
          </span>
          {agentCursor.label ? (
            <span className="ml-2 inline-flex max-w-44 -translate-y-1/2 items-center gap-1 truncate rounded-full border border-accent/40 bg-surface-raised/95 px-2 py-0.5 text-[11px] font-medium text-foreground shadow-lg backdrop-blur">
              <MousePointer2 className="size-3 shrink-0 text-accent" />
              <span className="truncate">{agentCursor.label}</span>
            </span>
          ) : null}
        </div>
      ) : null}

      {sessionStatus === "waiting_human" && !waitingCardDismissed ? (
        <section
          aria-label="等待人工协作"
          className="absolute inset-x-3 top-3 z-20 mx-auto flex max-w-md flex-col gap-2 rounded-card border border-warning/60 bg-surface-raised/95 p-3 text-xs shadow-2xl backdrop-blur"
        >
          <div className="flex items-start gap-2">
            <span className="mt-0.5 flex size-6 shrink-0 items-center justify-center rounded-full bg-warning-surface text-warning">
              <Hand aria-hidden="true" className="size-3.5" />
            </span>
            <div className="min-w-0 flex-1">
              <p className="text-sm font-semibold text-foreground">
                需要人工完成验证或登录
              </p>
              <p className="mt-0.5 text-muted-foreground">
                登录、2FA / Passkey、支付确认或验证码请在原生窗口完成，Braid
                不会向 Agent 暴露凭据。
              </p>
            </div>
            <button
              type="button"
              aria-label="关闭协作提示"
              className="inline-flex size-5 shrink-0 items-center justify-center rounded-full text-muted-foreground hover:bg-surface-muted hover:text-foreground"
              onClick={() => setWaitingCardDismissed(true)}
            >
              <X aria-hidden="true" className="size-3" />
            </button>
          </div>
          <div className="flex flex-wrap gap-1.5">
            <Button
              size="sm"
              variant="secondary"
              disabled={!nativeWindowSupported}
              onClick={onOpenNativeWindow}
            >
              <MonitorUp aria-hidden="true" className="size-3.5" />
              在原生窗口完成
            </Button>
            <Button
              size="sm"
              className="bg-success text-accent-foreground hover:bg-success/90"
              onClick={onReturnControl}
            >
              <Check aria-hidden="true" className="size-3.5" />
              已完成，交还 Agent 继续
            </Button>
          </div>
        </section>
      ) : null}

      {showRuntimeOnboarding ? (
        <div className="absolute inset-0 z-30 flex items-center justify-center overflow-auto bg-surface/95 p-4 backdrop-blur-sm">
          <Card className="w-full max-w-md border-border-strong shadow-2xl">
            <CardHeader>
              <div className="flex items-center gap-2">
                <span className="flex size-8 items-center justify-center rounded-lg bg-accent/15 text-accent">
                  <Globe aria-hidden="true" className="size-4" />
                </span>
                <CardTitle>未检测到可用的 Chrome 运行时</CardTitle>
              </div>
            </CardHeader>
            <CardContent className="flex flex-col gap-3">
              <p className="text-xs leading-relaxed text-muted-foreground">
                Braid 使用独立 Profile 托管本机 Chrome /
                Chromium。若本机尚未安装，可按需下载 Chrome for Testing 到{" "}
                <code className="font-mono">~/.braid/tools/cft/</code>
                ，下载过程会实时显示进度。
              </p>

              {progress ? (
                <div className="flex flex-col gap-1.5 rounded-lg border border-border bg-surface px-3 py-2">
                  <div className="flex items-center justify-between gap-2 text-xs">
                    <span className="flex min-w-0 items-center gap-1.5 font-medium text-foreground">
                      {stage === "failed" ? (
                        <AlertTriangle
                          aria-hidden="true"
                          className="size-3.5 shrink-0 text-danger"
                        />
                      ) : runtimeReady ? (
                        <ShieldCheck
                          aria-hidden="true"
                          className="size-3.5 shrink-0 text-success"
                        />
                      ) : (
                        <Spinner size="md" className="shrink-0 text-accent" />
                      )}
                      <span className="truncate">
                        {runtimeStageLabel(progress, runtime)}
                      </span>
                    </span>
                    {percent !== null ? (
                      <span className="shrink-0 font-mono text-xs text-foreground">
                        {percent.toFixed(1)}%
                      </span>
                    ) : null}
                  </div>
                  <div
                    role="progressbar"
                    aria-label="Chrome for Testing download progress"
                    aria-valuemin={0}
                    aria-valuemax={100}
                    aria-valuenow={
                      percent !== null ? Math.round(percent) : undefined
                    }
                    className="h-1.5 w-full overflow-hidden rounded-full bg-surface-muted"
                  >
                    <div
                      className="h-full rounded-full bg-accent transition-[width] duration-300 ease-out"
                      style={{ width: `${percent ?? 8}%` }}
                    />
                  </div>
                  <div className="flex items-center justify-between gap-2 text-[11px] text-muted-foreground">
                    <span>
                      {formatByteSize(progress.bytes_downloaded)}
                      {typeof progress.total_bytes === "number" &&
                      progress.total_bytes > 0
                        ? ` / ${formatByteSize(progress.total_bytes)}`
                        : ""}
                    </span>
                    <span className="truncate">
                      {progress.version ? `v${progress.version} · ` : ""}
                      {progress.source || "Chrome for Testing"}
                    </span>
                  </div>
                  {progress.message ? (
                    <p className="text-[11px] text-muted-foreground">
                      {progress.message}
                    </p>
                  ) : null}
                  {progress.error ? (
                    <p role="alert" className="text-[11px] text-danger">
                      {progress.error}
                    </p>
                  ) : null}
                </div>
              ) : null}

              {!progress || stage === "failed" || stage === "not_installed" ? (
                <Button
                  size="md"
                  disabled={runtimeBusyNow || !supportsCftDownload}
                  onClick={() => void onDownloadRuntime?.()}
                >
                  {runtimeBusyNow ? (
                    <Spinner size="md" />
                  ) : stage === "failed" ? (
                    <RefreshCw aria-hidden="true" className="size-3.5" />
                  ) : (
                    <Download aria-hidden="true" className="size-3.5" />
                  )}
                  {stage === "failed"
                    ? "重试下载 Chrome for Testing"
                    : "下载 Chrome for Testing"}
                </Button>
              ) : null}

              {!supportsCftDownload ? (
                <p className="text-[11px] text-muted-foreground">
                  当前宿主未开启 Chrome for Testing 下载，请先在本机安装 Google
                  Chrome 或 Chromium 后重新打开浏览器。
                </p>
              ) : null}

              {runtime?.capabilities.supports_native_browser_window ===
              false ? (
                <p className="text-[11px] text-muted-foreground">
                  当前为远程 /
                  无头宿主，不提供原生窗口接管，仅支持内嵌预览与轻交互。
                </p>
              ) : null}
            </CardContent>
          </Card>
        </div>
      ) : null}
    </div>
  );
}
