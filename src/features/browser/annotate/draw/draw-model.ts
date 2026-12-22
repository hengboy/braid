export type DrawTool =
  | "pen"
  | "highlighter"
  | "arrow"
  | "rect"
  | "ellipse"
  | "text"
  | "eraser";

export type DrawColorOption = {
  id: string;
  label: string;
  hex: string;
};

export const DRAW_COLORS: readonly DrawColorOption[] = [
  { id: "red", label: "Red", hex: "#ef4444" },
  { id: "orange", label: "Orange", hex: "#f97316" },
  { id: "yellow", label: "Yellow", hex: "#eab308" },
  { id: "green", label: "Green", hex: "#22c55e" },
  { id: "blue", label: "Blue", hex: "#3b82f6" },
  { id: "black", label: "Black", hex: "#111827" },
  { id: "white", label: "White", hex: "#ffffff" },
] as const;

export const DEFAULT_DRAW_COLOR = DRAW_COLORS[0].hex;

export const DRAW_STROKE_WIDTHS = [2, 4, 8] as const;
export type DrawStrokeWidth = (typeof DRAW_STROKE_WIDTHS)[number];
export const DEFAULT_DRAW_STROKE_WIDTH: DrawStrokeWidth = 4;

export const HIGHLIGHTER_WIDTH_MULTIPLIER = 4;
export const HIGHLIGHTER_ALPHA = 0.35;

export const PNG_DOWNSCALE_STEPS = [1, 0.85, 0.7, 0.55, 0.4] as const;
export const DEFAULT_MAX_PNG_BYTES = 4 * 1024 * 1024;

export type DrawPoint = {
  x: number;
  y: number;
};

type BaseShape = {
  id: string;
  color: string;
  strokeWidth: number;
};

export type PenShape = BaseShape & {
  kind: "pen";
  points: readonly DrawPoint[];
};

export type HighlighterShape = BaseShape & {
  kind: "highlighter";
  points: readonly DrawPoint[];
};

export type ArrowShape = BaseShape & {
  kind: "arrow";
  start: DrawPoint;
  end: DrawPoint;
};

export type RectShape = BaseShape & {
  kind: "rect";
  start: DrawPoint;
  end: DrawPoint;
};

export type EllipseShape = BaseShape & {
  kind: "ellipse";
  start: DrawPoint;
  end: DrawPoint;
};

export type TextShape = BaseShape & {
  kind: "text";
  x: number;
  y: number;
  text: string;
  fontSize?: number;
};

export type DrawShape =
  | PenShape
  | HighlighterShape
  | ArrowShape
  | RectShape
  | EllipseShape
  | TextShape;

export type DrawHistoryState = {
  past: readonly (readonly DrawShape[])[];
  present: readonly DrawShape[];
  future: readonly (readonly DrawShape[])[];
};

let shapeIdCounter = 0;

export function nextDrawShapeId(): string {
  shapeIdCounter += 1;
  return `shape-${shapeIdCounter}`;
}

export function resolveTextFontSize(shape: TextShape): number {
  return shape.fontSize ?? 12 + shape.strokeWidth * 2;
}

export function createDrawHistory(
  initialShapes: readonly DrawShape[] = [],
): DrawHistoryState {
  return {
    past: [],
    present: [...initialShapes],
    future: [],
  };
}

export function addShape(
  state: DrawHistoryState,
  shape: DrawShape,
): DrawHistoryState {
  return {
    past: [...state.past, state.present],
    present: [...state.present, shape],
    future: [],
  };
}

export function removeShape(
  state: DrawHistoryState,
  shapeId: string,
): DrawHistoryState {
  const index = state.present.findIndex((shape) => shape.id === shapeId);
  if (index === -1) {
    return state;
  }
  return {
    past: [...state.past, state.present],
    present: [
      ...state.present.slice(0, index),
      ...state.present.slice(index + 1),
    ],
    future: [],
  };
}

export function eraseShapeAt(
  state: DrawHistoryState,
  x: number,
  y: number,
  tolerance?: number,
): DrawHistoryState {
  const hit = hitTestShape(state.present, x, y, tolerance);
  if (!hit) {
    return state;
  }
  return removeShape(state, hit.id);
}

export function undo(state: DrawHistoryState): DrawHistoryState {
  if (state.past.length === 0) {
    return state;
  }
  const previous = state.past[state.past.length - 1];
  return {
    past: state.past.slice(0, -1),
    present: previous,
    future: [state.present, ...state.future],
  };
}

export function redo(state: DrawHistoryState): DrawHistoryState {
  if (state.future.length === 0) {
    return state;
  }
  const [next, ...rest] = state.future;
  return {
    past: [...state.past, state.present],
    present: next,
    future: rest,
  };
}

export function clear(state: DrawHistoryState): DrawHistoryState {
  if (state.present.length === 0) {
    return state;
  }
  return {
    past: [...state.past, state.present],
    present: [],
    future: [],
  };
}

export function canUndo(state: DrawHistoryState): boolean {
  return state.past.length > 0;
}

export function canRedo(state: DrawHistoryState): boolean {
  return state.future.length > 0;
}

function distanceToSegment(
  px: number,
  py: number,
  ax: number,
  ay: number,
  bx: number,
  by: number,
): number {
  const dx = bx - ax;
  const dy = by - ay;
  const lengthSq = dx * dx + dy * dy;
  if (lengthSq === 0) {
    return Math.hypot(px - ax, py - ay);
  }
  const t = Math.max(
    0,
    Math.min(1, ((px - ax) * dx + (py - ay) * dy) / lengthSq),
  );
  const projX = ax + t * dx;
  const projY = ay + t * dy;
  return Math.hypot(px - projX, py - projY);
}

function arrowHeadPoints(shape: ArrowShape): {
  shaftEnd: DrawPoint;
  left: DrawPoint;
  right: DrawPoint;
} | null {
  const dx = shape.end.x - shape.start.x;
  const dy = shape.end.y - shape.start.y;
  const length = Math.hypot(dx, dy);
  if (length < 0.5) {
    return null;
  }
  const angle = Math.atan2(dy, dx);
  const headLength = Math.min(
    Math.max(10, shape.strokeWidth * 3.5),
    length * 0.75,
  );
  const spread = Math.PI / 6;
  const left: DrawPoint = {
    x: shape.end.x - headLength * Math.cos(angle - spread),
    y: shape.end.y - headLength * Math.sin(angle - spread),
  };
  const right: DrawPoint = {
    x: shape.end.x - headLength * Math.cos(angle + spread),
    y: shape.end.y - headLength * Math.sin(angle + spread),
  };
  const shaftInset = headLength * 0.65;
  const shaftEnd: DrawPoint = {
    x: shape.end.x - shaftInset * Math.cos(angle),
    y: shape.end.y - shaftInset * Math.sin(angle),
  };
  return { shaftEnd, left, right };
}

function estimateTextLineWidth(line: string, fontSize: number): number {
  let width = 0;
  for (const ch of line) {
    width += ch.charCodeAt(0) > 0x2e7f ? fontSize : fontSize * 0.62;
  }
  return Math.max(width, fontSize * 0.62);
}

function hitTestSingleShape(
  shape: DrawShape,
  x: number,
  y: number,
  tolerance: number,
): boolean {
  switch (shape.kind) {
    case "pen":
    case "highlighter": {
      if (shape.points.length === 0) {
        return false;
      }
      const effectiveWidth =
        shape.kind === "highlighter"
          ? shape.strokeWidth * HIGHLIGHTER_WIDTH_MULTIPLIER
          : shape.strokeWidth;
      const threshold = Math.max(tolerance, effectiveWidth / 2 + 4);
      if (shape.points.length === 1) {
        return (
          Math.hypot(x - shape.points[0].x, y - shape.points[0].y) <= threshold
        );
      }
      for (let i = 1; i < shape.points.length; i += 1) {
        const a = shape.points[i - 1];
        const b = shape.points[i];
        if (distanceToSegment(x, y, a.x, a.y, b.x, b.y) <= threshold) {
          return true;
        }
      }
      return false;
    }
    case "arrow": {
      const threshold = Math.max(tolerance, shape.strokeWidth / 2 + 5);
      if (
        distanceToSegment(
          x,
          y,
          shape.start.x,
          shape.start.y,
          shape.end.x,
          shape.end.y,
        ) <= threshold
      ) {
        return true;
      }
      const head = arrowHeadPoints(shape);
      if (!head) {
        return false;
      }
      return (
        distanceToSegment(
          x,
          y,
          shape.end.x,
          shape.end.y,
          head.left.x,
          head.left.y,
        ) <= threshold ||
        distanceToSegment(
          x,
          y,
          shape.end.x,
          shape.end.y,
          head.right.x,
          head.right.y,
        ) <= threshold
      );
    }
    case "rect": {
      const threshold = Math.max(tolerance, shape.strokeWidth / 2 + 5);
      const minX = Math.min(shape.start.x, shape.end.x);
      const maxX = Math.max(shape.start.x, shape.end.x);
      const minY = Math.min(shape.start.y, shape.end.y);
      const maxY = Math.max(shape.start.y, shape.end.y);
      return (
        distanceToSegment(x, y, minX, minY, maxX, minY) <= threshold ||
        distanceToSegment(x, y, maxX, minY, maxX, maxY) <= threshold ||
        distanceToSegment(x, y, maxX, maxY, minX, maxY) <= threshold ||
        distanceToSegment(x, y, minX, maxY, minX, minY) <= threshold
      );
    }
    case "ellipse": {
      const threshold = Math.max(tolerance, shape.strokeWidth / 2 + 5);
      const cx = (shape.start.x + shape.end.x) / 2;
      const cy = (shape.start.y + shape.end.y) / 2;
      const rx = Math.abs(shape.end.x - shape.start.x) / 2;
      const ry = Math.abs(shape.end.y - shape.start.y) / 2;
      if (rx < 1 || ry < 1) {
        return Math.hypot(x - cx, y - cy) <= threshold;
      }
      const dx = x - cx;
      const dy = y - cy;
      const norm = Math.hypot(dx / rx, dy / ry);
      if (norm === 0) {
        return Math.min(rx, ry) <= threshold;
      }
      const dist = Math.hypot(dx, dy);
      const boundaryDist = dist / norm;
      return Math.abs(dist - boundaryDist) <= threshold;
    }
    case "text": {
      const lines = shape.text.split("\n");
      const fontSize = resolveTextFontSize(shape);
      const lineHeight = fontSize * 1.25;
      const maxLineWidth = Math.max(
        ...lines.map((line) => estimateTextLineWidth(line, fontSize)),
      );
      const pad = Math.max(tolerance, 6);
      const totalHeight = lines.length * lineHeight;
      return (
        x >= shape.x - pad &&
        x <= shape.x + maxLineWidth + pad &&
        y >= shape.y - pad &&
        y <= shape.y + totalHeight + pad
      );
    }
  }
}

/**
 * Finds the topmost shape hit by `(x, y)` within `tolerance` pixels, or `null`
 * if nothing is hit. Iterates from newest (top) to oldest (bottom).
 */
export function hitTestShape(
  shapes: readonly DrawShape[],
  x: number,
  y: number,
  tolerance = 8,
): DrawShape | null {
  for (let i = shapes.length - 1; i >= 0; i -= 1) {
    const shape = shapes[i];
    if (hitTestSingleShape(shape, x, y, tolerance)) {
      return shape;
    }
  }
  return null;
}

/** Renders every vector annotation shape onto a 2D canvas context. */
export function renderDrawShapes(
  ctx: CanvasRenderingContext2D,
  shapes: readonly DrawShape[],
): void {
  for (const shape of shapes) {
    ctx.save();
    switch (shape.kind) {
      case "pen":
      case "highlighter": {
        if (shape.points.length === 0) {
          break;
        }
        const isHighlighter = shape.kind === "highlighter";
        ctx.globalAlpha = isHighlighter ? HIGHLIGHTER_ALPHA : 1;
        ctx.strokeStyle = shape.color;
        ctx.fillStyle = shape.color;
        ctx.lineCap = "round";
        ctx.lineJoin = "round";
        ctx.lineWidth = isHighlighter
          ? shape.strokeWidth * HIGHLIGHTER_WIDTH_MULTIPLIER
          : shape.strokeWidth;

        if (shape.points.length === 1) {
          const pt = shape.points[0];
          ctx.beginPath();
          ctx.arc(pt.x, pt.y, ctx.lineWidth / 2, 0, Math.PI * 2);
          ctx.fill();
        } else {
          ctx.beginPath();
          ctx.moveTo(shape.points[0].x, shape.points[0].y);
          for (let i = 1; i < shape.points.length; i += 1) {
            ctx.lineTo(shape.points[i].x, shape.points[i].y);
          }
          ctx.stroke();
        }
        break;
      }
      case "arrow": {
        ctx.strokeStyle = shape.color;
        ctx.fillStyle = shape.color;
        ctx.lineWidth = shape.strokeWidth;
        ctx.lineCap = "round";
        ctx.lineJoin = "round";
        const head = arrowHeadPoints(shape);
        if (!head) {
          break;
        }
        ctx.beginPath();
        ctx.moveTo(shape.start.x, shape.start.y);
        ctx.lineTo(head.shaftEnd.x, head.shaftEnd.y);
        ctx.stroke();

        ctx.beginPath();
        ctx.moveTo(shape.end.x, shape.end.y);
        ctx.lineTo(head.left.x, head.left.y);
        ctx.lineTo(head.right.x, head.right.y);
        ctx.closePath();
        ctx.fill();
        break;
      }
      case "rect": {
        const x = Math.min(shape.start.x, shape.end.x);
        const y = Math.min(shape.start.y, shape.end.y);
        const width = Math.abs(shape.end.x - shape.start.x);
        const height = Math.abs(shape.end.y - shape.start.y);
        ctx.strokeStyle = shape.color;
        ctx.lineWidth = shape.strokeWidth;
        ctx.lineJoin = "miter";
        ctx.strokeRect(x, y, width, height);
        break;
      }
      case "ellipse": {
        const cx = (shape.start.x + shape.end.x) / 2;
        const cy = (shape.start.y + shape.end.y) / 2;
        const rx = Math.abs(shape.end.x - shape.start.x) / 2;
        const ry = Math.abs(shape.end.y - shape.start.y) / 2;
        if (rx === 0 && ry === 0) {
          break;
        }
        ctx.strokeStyle = shape.color;
        ctx.lineWidth = shape.strokeWidth;
        ctx.beginPath();
        ctx.ellipse(
          cx,
          cy,
          Math.max(0.5, rx),
          Math.max(0.5, ry),
          0,
          0,
          Math.PI * 2,
        );
        ctx.stroke();
        break;
      }
      case "text": {
        const fontSize = resolveTextFontSize(shape);
        const lineHeight = fontSize * 1.25;
        ctx.fillStyle = shape.color;
        ctx.font = `600 ${fontSize}px -apple-system, BlinkMacSystemFont, "Segoe UI", system-ui, sans-serif`;
        ctx.textBaseline = "top";
        const lines = shape.text.split("\n");
        lines.forEach((line, index) => {
          ctx.fillText(line, shape.x, shape.y + index * lineHeight);
        });
        break;
      }
    }
    ctx.restore();
  }
}

export type DrawBackgroundSource =
  | HTMLImageElement
  | HTMLCanvasElement
  | ImageBitmap;

export type ComposeAnnotatedPngOptions = {
  maxBytes?: number;
  sourceWidth?: number;
  sourceHeight?: number;
  createCanvas?: (width: number, height: number) => HTMLCanvasElement;
  encodePng?: (canvas: HTMLCanvasElement) => Promise<Blob>;
};

function resolveBackgroundDimensions(
  source: DrawBackgroundSource,
  fallbackWidth?: number,
  fallbackHeight?: number,
): { width: number; height: number } {
  const isImg =
    typeof HTMLImageElement !== "undefined" &&
    source instanceof HTMLImageElement;
  const rawWidth = isImg ? source.naturalWidth || source.width : source.width;
  const rawHeight = isImg
    ? source.naturalHeight || source.height
    : source.height;
  return {
    width: Math.max(1, Math.round(rawWidth || fallbackWidth || 1)),
    height: Math.max(1, Math.round(rawHeight || fallbackHeight || 1)),
  };
}

function dataUrlToPngBlob(dataUrl: string): Blob {
  const commaIndex = dataUrl.indexOf(",");
  if (commaIndex === -1) {
    return new Blob([], { type: "image/png" });
  }
  const base64 = dataUrl.slice(commaIndex + 1);
  if (typeof atob !== "function") {
    return new Blob([base64], { type: "image/png" });
  }
  const binary = atob(base64);
  const bytes = new Uint8Array(binary.length);
  for (let i = 0; i < binary.length; i += 1) {
    bytes[i] = binary.charCodeAt(i);
  }
  return new Blob([bytes], { type: "image/png" });
}

async function defaultEncodePng(canvas: HTMLCanvasElement): Promise<Blob> {
  if (typeof canvas.toBlob === "function") {
    const blob = await new Promise<Blob | null>((resolve) => {
      canvas.toBlob((result) => resolve(result), "image/png");
    });
    if (blob) {
      return blob;
    }
  }
  if (typeof canvas.toDataURL === "function") {
    const dataUrl = canvas.toDataURL("image/png");
    if (dataUrl) {
      return dataUrlToPngBlob(dataUrl);
    }
  }
  throw new Error("Canvas PNG encoding is unavailable");
}

function defaultCreateCanvas(width: number, height: number): HTMLCanvasElement {
  const canvas = document.createElement("canvas");
  canvas.width = width;
  canvas.height = height;
  return canvas;
}

/**
 * Composites a frozen screenshot background with vector annotations into a PNG
 * Blob, progressively downscaling (`1 -> 0.85 -> 0.7 -> 0.55 -> 0.4`) while
 * the encoded result exceeds `maxBytes`.
 */
export async function composeAnnotatedPng(
  backgroundImage: DrawBackgroundSource,
  shapes: readonly DrawShape[],
  options: ComposeAnnotatedPngOptions = {},
): Promise<Blob> {
  const maxBytes = options.maxBytes ?? DEFAULT_MAX_PNG_BYTES;
  const createCanvas = options.createCanvas ?? defaultCreateCanvas;
  const encodePng = options.encodePng ?? defaultEncodePng;

  const { width: bgWidth, height: bgHeight } = resolveBackgroundDimensions(
    backgroundImage,
    options.sourceWidth,
    options.sourceHeight,
  );
  const logicalWidth = Math.max(1, options.sourceWidth ?? bgWidth);
  const logicalHeight = Math.max(1, options.sourceHeight ?? bgHeight);

  let lastBlob: Blob | null = null;
  for (const scale of PNG_DOWNSCALE_STEPS) {
    const targetWidth = Math.max(1, Math.round(bgWidth * scale));
    const targetHeight = Math.max(1, Math.round(bgHeight * scale));
    const canvas = createCanvas(targetWidth, targetHeight);
    canvas.width = targetWidth;
    canvas.height = targetHeight;
    const ctx = canvas.getContext("2d");
    if (!ctx) {
      throw new Error("2D canvas context is unavailable");
    }
    ctx.clearRect(0, 0, targetWidth, targetHeight);
    ctx.drawImage(backgroundImage, 0, 0, targetWidth, targetHeight);
    ctx.save();
    ctx.scale(targetWidth / logicalWidth, targetHeight / logicalHeight);
    renderDrawShapes(ctx, shapes);
    ctx.restore();

    const blob = await encodePng(canvas);
    lastBlob = blob;
    if (maxBytes <= 0 || blob.size <= maxBytes) {
      return blob;
    }
  }

  return lastBlob ?? new Blob([], { type: "image/png" });
}

export function loadImageElement(url: string): Promise<HTMLImageElement> {
  return new Promise((resolve, reject) => {
    const image = new Image();
    image.decoding = "async";
    image.onload = () => resolve(image);
    image.onerror = () => reject(new Error("Failed to load screenshot image"));
    image.src = url;
  });
}
