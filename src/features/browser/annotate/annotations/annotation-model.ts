import type { BrowserGrabPayload, BrowserGrabRect } from "@braid/protocol-ts";

export type BrowserAnnotationIntent = "change" | "question";

/** Element bounds as percentages of the page viewport, clamped to 0..100. */
export type BrowserAnnotationRect = {
  x: number;
  y: number;
  width: number;
  height: number;
};

export type BrowserAnnotation = {
  id: string;
  rect: BrowserAnnotationRect;
  selector: string;
  sourceFile: string | null;
  reactComponents: string[];
  intent: BrowserAnnotationIntent;
  comment: string;
};

export const MAX_BROWSER_ANNOTATIONS = 20;
export const BROWSER_ANNOTATIONS_STORAGE_KEY = "braid.browser.annotations.v1";

let annotationSequence = 0;

function nextAnnotationId(): string {
  annotationSequence += 1;
  return `annotation-${Date.now().toString(36)}-${annotationSequence}`;
}

function clamp(value: number, min: number, max: number): number {
  return Math.max(min, Math.min(max, value));
}

function browserStorage(): Storage | null {
  if (typeof window === "undefined") {
    return null;
  }
  try {
    return window.localStorage ?? null;
  } catch {
    return null;
  }
}

export function browserAnnotationsStorageKey(url: string): string {
  return `${BROWSER_ANNOTATIONS_STORAGE_KEY}:${url}`;
}

function sanitizeRect(value: unknown): BrowserAnnotationRect | null {
  if (!value || typeof value !== "object") {
    return null;
  }
  const raw = value as Partial<BrowserAnnotationRect>;
  const x = Number(raw.x);
  const y = Number(raw.y);
  const width = Number(raw.width);
  const height = Number(raw.height);
  if (
    !Number.isFinite(x) ||
    !Number.isFinite(y) ||
    !Number.isFinite(width) ||
    !Number.isFinite(height)
  ) {
    return null;
  }
  const clampedX = clamp(x, 0, 100);
  const clampedY = clamp(y, 0, 100);
  return {
    x: clampedX,
    y: clampedY,
    width: clamp(width, 0, 100 - clampedX),
    height: clamp(height, 0, 100 - clampedY),
  };
}

function sanitizeAnnotation(value: unknown): BrowserAnnotation | null {
  if (!value || typeof value !== "object") {
    return null;
  }
  const raw = value as Record<string, unknown>;
  if (typeof raw.id !== "string" || raw.id.length === 0) {
    return null;
  }
  const rect = sanitizeRect(raw.rect);
  if (!rect) {
    return null;
  }
  const selector = typeof raw.selector === "string" ? raw.selector : "";
  const sourceFile =
    typeof raw.sourceFile === "string" && raw.sourceFile.length > 0
      ? raw.sourceFile
      : null;
  const reactComponents = Array.isArray(raw.reactComponents)
    ? raw.reactComponents.filter(
        (item): item is string => typeof item === "string",
      )
    : [];
  return {
    id: raw.id,
    rect,
    selector,
    sourceFile,
    reactComponents,
    intent: raw.intent === "question" ? "question" : "change",
    comment: typeof raw.comment === "string" ? raw.comment : "",
  };
}

export function limitBrowserAnnotations(
  annotations: readonly BrowserAnnotation[],
): BrowserAnnotation[] {
  return annotations.slice(0, MAX_BROWSER_ANNOTATIONS);
}

export function loadBrowserAnnotations(url: string): BrowserAnnotation[] {
  const storage = browserStorage();
  if (!storage) {
    return [];
  }
  try {
    const raw = storage.getItem(browserAnnotationsStorageKey(url));
    if (!raw) {
      return [];
    }
    const parsed: unknown = JSON.parse(raw);
    if (!Array.isArray(parsed)) {
      return [];
    }
    return limitBrowserAnnotations(
      parsed
        .map(sanitizeAnnotation)
        .filter((item): item is BrowserAnnotation => item !== null),
    );
  } catch {
    return [];
  }
}

export function saveBrowserAnnotations(
  url: string,
  annotations: readonly BrowserAnnotation[],
): void {
  const storage = browserStorage();
  if (!storage) {
    return;
  }
  try {
    storage.setItem(
      browserAnnotationsStorageKey(url),
      JSON.stringify(limitBrowserAnnotations(annotations)),
    );
  } catch {
    // Draft persistence is best-effort; in-memory annotations stay usable.
  }
}

export function appendBrowserAnnotation(
  annotations: readonly BrowserAnnotation[],
  annotation: BrowserAnnotation,
): BrowserAnnotation[] {
  if (annotations.length >= MAX_BROWSER_ANNOTATIONS) {
    return [...annotations];
  }
  return [...annotations, annotation];
}

export function updateBrowserAnnotation(
  annotations: readonly BrowserAnnotation[],
  id: string,
  patch: Partial<Pick<BrowserAnnotation, "intent" | "comment">>,
): BrowserAnnotation[] {
  return annotations.map((annotation) =>
    annotation.id === id ? { ...annotation, ...patch } : annotation,
  );
}

export function removeBrowserAnnotation(
  annotations: readonly BrowserAnnotation[],
  id: string,
): BrowserAnnotation[] {
  return annotations.filter((annotation) => annotation.id !== id);
}

export function grabRectToPercentRect(
  rect: BrowserGrabRect,
  viewport?: { width: number; height: number } | null,
): BrowserAnnotationRect {
  const width = viewport?.width && viewport.width > 0 ? viewport.width : 1280;
  const height =
    viewport?.height && viewport.height > 0 ? viewport.height : 720;
  const x = clamp((rect.x / width) * 100, 0, 100);
  const y = clamp((rect.y / height) * 100, 0, 100);
  return {
    x,
    y,
    width: clamp((rect.width / width) * 100, 0, 100 - x),
    height: clamp((rect.height / height) * 100, 0, 100 - y),
  };
}

export function createBrowserAnnotationFromGrab(
  payload: BrowserGrabPayload,
  options: {
    viewport?: { width: number; height: number } | null;
    intent?: BrowserAnnotationIntent;
    comment?: string;
    id?: string;
  } = {},
): BrowserAnnotation {
  return {
    id: options.id ?? nextAnnotationId(),
    rect: grabRectToPercentRect(payload.rect, options.viewport),
    selector: payload.selector,
    sourceFile: payload.source_file ?? null,
    reactComponents: Array.isArray(payload.react_components)
      ? payload.react_components.filter(
          (item): item is string => typeof item === "string",
        )
      : [],
    intent: options.intent ?? "change",
    comment: options.comment ?? "",
  };
}

export function formatBrowserAnnotationsAsMarkdown(
  annotations: readonly BrowserAnnotation[],
  options: { url?: string | null } = {},
): string {
  const lines: string[] = ["## Browser annotations"];
  if (options.url) {
    lines.push("", `Page: ${options.url}`);
  }
  if (annotations.length === 0) {
    lines.push("", "(no annotations)");
    return lines.join("\n");
  }
  annotations.slice(0, MAX_BROWSER_ANNOTATIONS).forEach((annotation, index) => {
    const intent = annotation.intent === "question" ? "Question" : "Change";
    const selector = annotation.selector || "element";
    lines.push("", `### ${index + 1}. ${intent} · \`${selector}\``);
    if (annotation.sourceFile) {
      lines.push(`- Source file: \`${annotation.sourceFile}\``);
    }
    if (annotation.reactComponents.length > 0) {
      lines.push(
        `- React components: ${annotation.reactComponents.join(" > ")}`,
      );
    }
    lines.push(`- Intent: ${annotation.intent}`);
    lines.push(
      `- Rect: x=${annotation.rect.x.toFixed(1)}%, y=${annotation.rect.y.toFixed(1)}%, width=${annotation.rect.width.toFixed(1)}%, height=${annotation.rect.height.toFixed(1)}%`,
    );
    const comment = annotation.comment.trim();
    lines.push(`- Comment: ${comment.length > 0 ? comment : "(none)"}`);
  });
  return lines.join("\n");
}
