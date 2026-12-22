import {
  ArrowUpRight,
  Check,
  Circle,
  Copy,
  Eraser,
  Highlighter,
  Paperclip,
  Pencil,
  Redo2,
  Square,
  Trash2,
  Type,
  Undo2,
  X,
} from "lucide-react";
import {
  type KeyboardEvent,
  type PointerEvent,
  useCallback,
  useEffect,
  useRef,
  useState,
} from "react";
import { Button } from "@/components/ui/button";
import { useEscapeDismiss } from "@/components/ui/escape-layer";
import { useT } from "@/lib/i18n";
import { cn } from "@/lib/utils";
import {
  addShape,
  canRedo,
  canUndo,
  clear,
  composeAnnotatedPng,
  createDrawHistory,
  DEFAULT_DRAW_COLOR,
  DEFAULT_DRAW_STROKE_WIDTH,
  DRAW_COLORS,
  DRAW_STROKE_WIDTHS,
  type DrawBackgroundSource,
  type DrawHistoryState,
  type DrawPoint,
  type DrawShape,
  type DrawStrokeWidth,
  type DrawTool,
  eraseShapeAt,
  loadImageElement,
  nextDrawShapeId,
  redo,
  renderDrawShapes,
  resolveTextFontSize,
  undo,
} from "./draw-model";

export type BrowserDrawOverlayProps = {
  open: boolean;
  backgroundUrl: string | null;
  onClose: () => void;
  onCopyImage?: (blob: Blob) => Promise<void>;
  onAttachToThread?: (blob: Blob) => Promise<void>;
  canAttachToThread?: boolean;
};

type TextDraft = {
  x: number;
  y: number;
  value: string;
};

type FeedbackNotice = {
  tone: "info" | "error";
  message: string;
};

const DEFAULT_CANVAS_WIDTH = 1280;
const DEFAULT_CANVAS_HEIGHT = 720;

const TOOL_ITEMS: readonly {
  id: DrawTool;
  label: string;
  Icon: typeof Pencil;
}[] = [
  { id: "pen", label: "Pen", Icon: Pencil },
  { id: "highlighter", label: "Highlighter", Icon: Highlighter },
  { id: "arrow", label: "Arrow", Icon: ArrowUpRight },
  { id: "rect", label: "Rectangle", Icon: Square },
  { id: "ellipse", label: "Ellipse", Icon: Circle },
  { id: "text", label: "Text", Icon: Type },
  { id: "eraser", label: "Eraser", Icon: Eraser },
] as const;

const toolButtonClass =
  "inline-flex size-7 shrink-0 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-surface-muted hover:text-foreground focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus disabled:pointer-events-none disabled:opacity-40";

function toCanvasPoint(
  event: PointerEvent<HTMLCanvasElement>,
  canvas: HTMLCanvasElement,
): DrawPoint {
  const rect = canvas.getBoundingClientRect();
  const scaleX = rect.width > 0 ? canvas.width / rect.width : 1;
  const scaleY = rect.height > 0 ? canvas.height / rect.height : 1;
  return {
    x: (event.clientX - rect.left) * scaleX,
    y: (event.clientY - rect.top) * scaleY,
  };
}

function createBlankBackgroundCanvas(
  width: number,
  height: number,
): HTMLCanvasElement {
  const canvas = document.createElement("canvas");
  canvas.width = Math.max(1, width);
  canvas.height = Math.max(1, height);
  return canvas;
}

/**
 * Full-bleed annotation overlay placed over a frozen browser screenshot.
 * Supports vector pen, highlighter, arrow, rectangle, ellipse, text and whole-
 * stroke eraser tools with immutable undo/redo history and PNG export.
 */
export function BrowserDrawOverlay({
  open,
  backgroundUrl,
  onClose,
  onCopyImage,
  onAttachToThread,
  canAttachToThread = true,
}: BrowserDrawOverlayProps) {
  const t = useT();
  const [tool, setTool] = useState<DrawTool>("pen");
  const [color, setColor] = useState<string>(DEFAULT_DRAW_COLOR);
  const [strokeWidth, setStrokeWidth] = useState<DrawStrokeWidth>(
    DEFAULT_DRAW_STROKE_WIDTH,
  );
  const [history, setHistory] = useState<DrawHistoryState>(() =>
    createDrawHistory(),
  );
  const [draftShape, setDraftShape] = useState<DrawShape | null>(null);
  const [textDraft, setTextDraft] = useState<TextDraft | null>(null);
  const [canvasSize, setCanvasSize] = useState({
    width: DEFAULT_CANVAS_WIDTH,
    height: DEFAULT_CANVAS_HEIGHT,
  });
  const [busy, setBusy] = useState<"copy" | "attach" | null>(null);
  const [feedback, setFeedback] = useState<FeedbackNotice | null>(null);

  const imageRef = useRef<HTMLImageElement | null>(null);
  const canvasRef = useRef<HTMLCanvasElement | null>(null);
  const textInputRef = useRef<HTMLInputElement | null>(null);
  const activePointerIdRef = useRef<number | null>(null);
  const erasingRef = useRef(false);

  // Reset transient annotation state whenever a fresh frozen capture opens.
  useEffect(() => {
    if (!open) {
      return;
    }
    setHistory(createDrawHistory());
    setDraftShape(null);
    setTextDraft(null);
    setFeedback(null);
    setBusy(null);
    activePointerIdRef.current = null;
    erasingRef.current = false;
  }, [open, backgroundUrl]);

  // Focus the floating text box as soon as the user clicks to place a label.
  useEffect(() => {
    if (textDraft) {
      textInputRef.current?.focus();
    }
  }, [textDraft !== null]);

  // Auto-dismiss transient info notices while keeping error messages readable.
  useEffect(() => {
    if (feedback?.tone !== "info") {
      return;
    }
    const timer = window.setTimeout(() => setFeedback(null), 2400);
    return () => window.clearTimeout(timer);
  }, [feedback]);

  // Join the shared Escape stack: close an open text box first, else exit draw mode.
  const handleEscape = useCallback(() => {
    if (textDraft) {
      setTextDraft(null);
      return;
    }
    onClose();
  }, [onClose, textDraft]);

  useEscapeDismiss(open, handleEscape);

  // Re-render vector shapes whenever committed history, active stroke or size changes.
  useEffect(() => {
    if (!open) {
      return;
    }
    const canvas = canvasRef.current;
    if (!canvas) {
      return;
    }
    const ctx = canvas.getContext("2d");
    if (!ctx) {
      return;
    }
    ctx.clearRect(0, 0, canvas.width, canvas.height);
    const shapesToRender = draftShape
      ? [...history.present, draftShape]
      : history.present;
    renderDrawShapes(ctx, shapesToRender);
  }, [canvasSize, draftShape, history.present, open]);

  const commitTextDraft = useCallback(() => {
    if (!textDraft) {
      return;
    }
    const trimmed = textDraft.value.trim();
    if (trimmed.length > 0) {
      const shape: DrawShape = {
        id: nextDrawShapeId(),
        kind: "text",
        x: textDraft.x,
        y: textDraft.y,
        text: trimmed,
        color,
        strokeWidth,
      };
      setHistory((prev) => addShape(prev, shape));
    }
    setTextDraft(null);
  }, [color, strokeWidth, textDraft]);

  const handleImageLoad = useCallback(() => {
    const img = imageRef.current;
    if (img && img.naturalWidth > 0 && img.naturalHeight > 0) {
      setCanvasSize({ width: img.naturalWidth, height: img.naturalHeight });
    }
  }, []);

  const handlePointerDown = useCallback(
    (event: PointerEvent<HTMLCanvasElement>) => {
      if (event.button !== 0) {
        return;
      }
      const canvas = canvasRef.current;
      if (!canvas) {
        return;
      }
      if (textDraft) {
        commitTextDraft();
      }
      const point = toCanvasPoint(event, canvas);
      if (tool === "text") {
        setTextDraft({ x: point.x, y: point.y, value: "" });
        return;
      }
      if (tool === "eraser") {
        erasingRef.current = true;
        activePointerIdRef.current = event.pointerId;
        canvas.setPointerCapture?.(event.pointerId);
        setHistory((prev) => eraseShapeAt(prev, point.x, point.y));
        return;
      }

      activePointerIdRef.current = event.pointerId;
      canvas.setPointerCapture?.(event.pointerId);
      const id = nextDrawShapeId();
      if (tool === "pen" || tool === "highlighter") {
        setDraftShape({
          id,
          kind: tool,
          color,
          strokeWidth,
          points: [point],
        });
      } else {
        setDraftShape({
          id,
          kind: tool,
          color,
          strokeWidth,
          start: point,
          end: point,
        });
      }
    },
    [color, commitTextDraft, strokeWidth, textDraft, tool],
  );

  const handlePointerMove = useCallback(
    (event: PointerEvent<HTMLCanvasElement>) => {
      if (activePointerIdRef.current !== event.pointerId) {
        return;
      }
      const canvas = canvasRef.current;
      if (!canvas) {
        return;
      }
      const point = toCanvasPoint(event, canvas);
      if (erasingRef.current) {
        setHistory((prev) => eraseShapeAt(prev, point.x, point.y));
        return;
      }
      setDraftShape((current) => {
        if (!current) {
          return null;
        }
        if (current.kind === "pen" || current.kind === "highlighter") {
          const last = current.points[current.points.length - 1];
          if (last && Math.hypot(point.x - last.x, point.y - last.y) < 1.5) {
            return current;
          }
          return {
            ...current,
            points: [...current.points, point],
          };
        }
        if (
          current.kind === "arrow" ||
          current.kind === "rect" ||
          current.kind === "ellipse"
        ) {
          return {
            ...current,
            end: point,
          };
        }
        return current;
      });
    },
    [],
  );

  const finishPointer = useCallback(
    (event: PointerEvent<HTMLCanvasElement>) => {
      if (activePointerIdRef.current !== event.pointerId) {
        return;
      }
      activePointerIdRef.current = null;
      canvasRef.current?.releasePointerCapture?.(event.pointerId);
      if (erasingRef.current) {
        erasingRef.current = false;
        return;
      }
      const current = draftShape;
      if (!current) {
        return;
      }
      const shouldCommit =
        current.kind === "pen" || current.kind === "highlighter"
          ? current.points.length > 0
          : current.kind === "text"
            ? current.text.trim().length > 0
            : Math.hypot(
                current.end.x - current.start.x,
                current.end.y - current.start.y,
              ) >= 2;
      if (shouldCommit) {
        setHistory((prev) => addShape(prev, current));
      }
      setDraftShape(null);
    },
    [draftShape],
  );

  const resolveBackgroundSource =
    useCallback(async (): Promise<DrawBackgroundSource> => {
      const img = imageRef.current;
      if (img?.complete && img.naturalWidth > 0 && img.naturalHeight > 0) {
        return img;
      }
      if (backgroundUrl && img && !img.complete) {
        try {
          const loaded = await loadImageElement(backgroundUrl);
          if (loaded.naturalWidth > 0 && loaded.naturalHeight > 0) {
            return loaded;
          }
        } catch {
          // Fall through to blank canvas fallback when image decoding is unavailable.
        }
      }
      return createBlankBackgroundCanvas(canvasSize.width, canvasSize.height);
    }, [backgroundUrl, canvasSize.height, canvasSize.width]);

  const exportAnnotatedPng = useCallback(async (): Promise<Blob> => {
    const source = await resolveBackgroundSource();
    return composeAnnotatedPng(source, history.present, {
      sourceWidth: canvasSize.width,
      sourceHeight: canvasSize.height,
    });
  }, [
    canvasSize.height,
    canvasSize.width,
    history.present,
    resolveBackgroundSource,
  ]);

  const handleCopyPng = useCallback(async () => {
    if (busy !== null) {
      return;
    }
    setBusy("copy");
    setFeedback(null);
    try {
      const blob = await exportAnnotatedPng();
      if (onCopyImage) {
        await onCopyImage(blob);
        setFeedback({ tone: "info", message: t("Copied PNG") });
        return;
      }
      const clipboard =
        typeof navigator !== "undefined" ? navigator.clipboard : undefined;
      if (
        !clipboard ||
        typeof clipboard.write !== "function" ||
        typeof ClipboardItem === "undefined"
      ) {
        setFeedback({
          tone: "error",
          message: t("Clipboard image copy is not supported in this browser."),
        });
        return;
      }
      await clipboard.write([new ClipboardItem({ "image/png": blob })]);
      setFeedback({ tone: "info", message: t("Copied PNG") });
    } catch {
      setFeedback({
        tone: "error",
        message: t("Could not copy image to clipboard."),
      });
    } finally {
      setBusy(null);
    }
  }, [busy, exportAnnotatedPng, onCopyImage, t]);

  const handleAttachToThread = useCallback(async () => {
    if (busy !== null || !onAttachToThread || !canAttachToThread) {
      return;
    }
    setBusy("attach");
    setFeedback(null);
    try {
      const blob = await exportAnnotatedPng();
      await onAttachToThread(blob);
      setFeedback({ tone: "info", message: t("Attached to thread") });
    } catch {
      setFeedback({
        tone: "error",
        message: t("Could not attach annotated screenshot."),
      });
    } finally {
      setBusy(null);
    }
  }, [busy, canAttachToThread, exportAnnotatedPng, onAttachToThread, t]);

  const handleTextKeyDown = useCallback(
    (event: KeyboardEvent<HTMLInputElement>) => {
      if (event.key === "Enter" && !event.nativeEvent.isComposing) {
        event.preventDefault();
        commitTextDraft();
      }
    },
    [commitTextDraft],
  );

  if (!open) {
    return null;
  }

  const attachEnabled = Boolean(onAttachToThread) && canAttachToThread;
  const cursorClass =
    tool === "text"
      ? "cursor-text"
      : tool === "eraser"
        ? "cursor-pointer"
        : "cursor-crosshair";
  const textDraftFontSize = resolveTextFontSize({
    id: "preview",
    kind: "text",
    x: 0,
    y: 0,
    text: "",
    color,
    strokeWidth,
  });

  return (
    <section
      aria-label={t("Annotate screenshot")}
      data-browser-draw-overlay=""
      className="absolute inset-0 z-40 flex flex-col items-center justify-center overflow-hidden bg-surface/95 backdrop-blur-sm"
    >
      {feedback ? (
        <div
          role={feedback.tone === "error" ? "alert" : "status"}
          className={cn(
            "pointer-events-none absolute top-3 left-1/2 z-50 -translate-x-1/2 rounded-full border px-3 py-1 text-xs font-medium shadow-lg backdrop-blur",
            feedback.tone === "error"
              ? "border-danger/50 bg-danger-surface text-danger"
              : "border-border-strong bg-surface-raised/95 text-foreground",
          )}
        >
          {feedback.message}
        </div>
      ) : null}

      <div className="flex h-full w-full min-h-0 items-center justify-center p-4 pb-20">
        <div className="relative inline-flex max-h-full max-w-full items-center justify-center">
          {backgroundUrl ? (
            <img
              ref={imageRef}
              src={backgroundUrl}
              alt={t("Frozen screenshot")}
              draggable={false}
              onLoad={handleImageLoad}
              className="block max-h-full max-w-full rounded-md border border-border object-contain shadow-2xl select-none"
            />
          ) : (
            <div
              style={{
                aspectRatio: `${canvasSize.width} / ${canvasSize.height}`,
              }}
              className="h-full max-h-full w-full max-w-full rounded-md border border-border bg-background shadow-2xl"
            />
          )}

          <canvas
            ref={canvasRef}
            width={canvasSize.width}
            height={canvasSize.height}
            aria-label={t("Annotate screenshot")}
            data-draw-canvas=""
            onPointerDown={handlePointerDown}
            onPointerMove={handlePointerMove}
            onPointerUp={finishPointer}
            onPointerCancel={finishPointer}
            className={cn(
              "absolute inset-0 h-full w-full touch-none",
              cursorClass,
            )}
          />

          {textDraft ? (
            <div
              style={{
                left: `${(textDraft.x / Math.max(1, canvasSize.width)) * 100}%`,
                top: `${(textDraft.y / Math.max(1, canvasSize.height)) * 100}%`,
              }}
              className="absolute z-20 flex items-center gap-1 rounded-md border border-border-strong bg-surface-raised/95 px-2 py-1 shadow-xl backdrop-blur"
            >
              <input
                ref={textInputRef}
                type="text"
                aria-label={t("Type annotation text")}
                placeholder={t("Type annotation text")}
                value={textDraft.value}
                onChange={(event) =>
                  setTextDraft((current) =>
                    current ? { ...current, value: event.target.value } : null,
                  )
                }
                onKeyDown={handleTextKeyDown}
                style={{
                  color,
                  fontSize: `${Math.min(24, textDraftFontSize)}px`,
                }}
                className="w-44 bg-transparent font-semibold outline-none placeholder:text-xs placeholder:font-normal placeholder:text-muted-foreground"
              />
              <button
                type="button"
                aria-label={t("Add text")}
                title={t("Add text")}
                onClick={commitTextDraft}
                className={toolButtonClass}
              >
                <Check aria-hidden="true" className="size-3.5" />
              </button>
            </div>
          ) : null}
        </div>
      </div>

      <div
        role="toolbar"
        aria-label={t("Draw tools")}
        data-draw-toolbar=""
        className="absolute bottom-4 left-1/2 z-50 flex max-w-[calc(100%-1.5rem)] -translate-x-1/2 flex-wrap items-center justify-center gap-1 rounded-full border border-border-strong bg-surface-raised/95 px-2.5 py-1.5 shadow-2xl backdrop-blur"
      >
        <div className="flex items-center gap-0.5">
          {TOOL_ITEMS.map(({ id, label, Icon }) => {
            const active = tool === id;
            return (
              <button
                key={id}
                type="button"
                aria-label={t(label)}
                aria-pressed={active}
                title={t(label)}
                onClick={() => setTool(id)}
                className={cn(
                  toolButtonClass,
                  active &&
                    "bg-accent/15 text-accent hover:bg-accent/20 hover:text-accent",
                )}
              >
                <Icon aria-hidden="true" className="size-3.5" />
              </button>
            );
          })}
        </div>

        <span aria-hidden="true" className="mx-0.5 h-4 w-px bg-border" />

        <div className="flex items-center gap-1 px-0.5">
          {DRAW_COLORS.map((item) => {
            const active = color === item.hex;
            return (
              <button
                key={item.id}
                type="button"
                aria-label={t(item.label)}
                aria-pressed={active}
                title={t(item.label)}
                onClick={() => setColor(item.hex)}
                className={cn(
                  "flex size-5 items-center justify-center rounded-full transition-transform hover:scale-110 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus",
                  active &&
                    "ring-2 ring-accent ring-offset-1 ring-offset-surface-raised",
                )}
              >
                <span
                  aria-hidden="true"
                  style={{ backgroundColor: item.hex }}
                  className={cn(
                    "block size-3.5 rounded-full",
                    item.hex === "#ffffff" && "border border-border-strong",
                  )}
                />
              </button>
            );
          })}
        </div>

        <span aria-hidden="true" className="mx-0.5 h-4 w-px bg-border" />

        <div className="flex items-center gap-0.5">
          {DRAW_STROKE_WIDTHS.map((widthOption) => {
            const active = strokeWidth === widthOption;
            const dotSize =
              widthOption === 2
                ? "size-1.5"
                : widthOption === 4
                  ? "size-2.5"
                  : "size-3.5";
            return (
              <button
                key={widthOption}
                type="button"
                aria-label={t("Stroke width {size}px", { size: widthOption })}
                aria-pressed={active}
                title={t("Stroke width {size}px", { size: widthOption })}
                onClick={() => setStrokeWidth(widthOption)}
                className={cn(
                  toolButtonClass,
                  active &&
                    "bg-accent/15 text-accent hover:bg-accent/20 hover:text-accent",
                )}
              >
                <span
                  aria-hidden="true"
                  className={cn("rounded-full bg-current", dotSize)}
                />
              </button>
            );
          })}
        </div>

        <span aria-hidden="true" className="mx-0.5 h-4 w-px bg-border" />

        <div className="flex items-center gap-0.5">
          <button
            type="button"
            aria-label={t("Undo")}
            title={t("Undo")}
            disabled={!canUndo(history)}
            onClick={() => setHistory((prev) => undo(prev))}
            className={toolButtonClass}
          >
            <Undo2 aria-hidden="true" className="size-3.5" />
          </button>
          <button
            type="button"
            aria-label={t("Redo")}
            title={t("Redo")}
            disabled={!canRedo(history)}
            onClick={() => setHistory((prev) => redo(prev))}
            className={toolButtonClass}
          >
            <Redo2 aria-hidden="true" className="size-3.5" />
          </button>
          <button
            type="button"
            aria-label={t("Clear")}
            title={t("Clear")}
            disabled={history.present.length === 0}
            onClick={() => setHistory((prev) => clear(prev))}
            className={toolButtonClass}
          >
            <Trash2 aria-hidden="true" className="size-3.5" />
          </button>
        </div>

        <span aria-hidden="true" className="mx-0.5 h-4 w-px bg-border" />

        <div className="flex items-center gap-1">
          <Button
            size="sm"
            variant="ghost"
            disabled={busy !== null}
            onClick={() => void handleCopyPng()}
            className="h-7 gap-1 px-2 text-xs"
          >
            <Copy aria-hidden="true" className="size-3.5" />
            <span>{t("Copy PNG")}</span>
          </Button>
          <Button
            size="sm"
            variant="default"
            disabled={!attachEnabled || busy !== null}
            title={
              attachEnabled
                ? t("Attach to thread")
                : t("Open a thread to attach this screenshot")
            }
            onClick={() => void handleAttachToThread()}
            className="h-7 gap-1 px-2.5 text-xs"
          >
            <Paperclip aria-hidden="true" className="size-3.5" />
            <span>{t("Attach to thread")}</span>
          </Button>
          <button
            type="button"
            aria-label={t("Close annotation")}
            title={t("Close annotation")}
            onClick={onClose}
            className={toolButtonClass}
          >
            <X aria-hidden="true" className="size-3.5" />
          </button>
        </div>
      </div>
    </section>
  );
}
