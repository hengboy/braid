import type { AttachmentInfo, BrowserGrabPayload } from "@braid/protocol-ts";
import {
  type ComposerAnnotation,
  type ComposerContext,
  formatElementContextLine,
  formatElementContextMarkdown,
  nextComposerItemId,
} from "@/lib/composer-annotations";
import {
  requestComposerAnnotationInsert,
  requestComposerContextInsert,
} from "@/lib/composer-insert";
import { grabRectToPercentRect } from "../annotations/annotation-model";

export type AttachGrabContextToComposerOptions = {
  threadId: string;
  payload: BrowserGrabPayload;
  screenshotBlob?: Blob | null;
  screenshotFileName?: string;
  onUploadAttachment?: (
    threadId: string,
    file: File,
  ) => Promise<AttachmentInfo>;
};

export type AttachGrabAnnotationToComposerOptions =
  AttachGrabContextToComposerOptions & {
    comment: string;
    viewport?: { width: number; height: number } | null;
  };

export type AttachGrabPayloadToComposerOptions =
  AttachGrabContextToComposerOptions;

const THUMBNAIL_MAX_SIZE = 96;

function safeFileName(payload: BrowserGrabPayload): string {
  const raw = `${payload.tag_name || "element"}-screenshot.png`;
  return raw.replace(/[^a-zA-Z0-9._-]+/g, "-");
}

function readBlobAsDataUrl(blob: Blob): Promise<string | null> {
  if (typeof FileReader === "undefined") {
    return Promise.resolve(null);
  }
  return new Promise((resolve) => {
    try {
      const reader = new FileReader();
      reader.onload = () => {
        resolve(typeof reader.result === "string" ? reader.result : null);
      };
      reader.onerror = () => resolve(null);
      reader.onabort = () => resolve(null);
      reader.readAsDataURL(blob);
    } catch {
      resolve(null);
    }
  });
}

export async function blobToThumbnailDataUrl(
  blob: Blob,
): Promise<string | null> {
  const raw = await readBlobAsDataUrl(blob);
  if (!raw) {
    return null;
  }
  if (
    typeof globalThis.createImageBitmap !== "function" ||
    typeof document === "undefined" ||
    typeof document.createElement !== "function"
  ) {
    return raw;
  }
  try {
    const bitmap = await globalThis.createImageBitmap(blob);
    const maxSide = Math.max(bitmap.width, bitmap.height);
    if (!Number.isFinite(maxSide) || maxSide <= 0) {
      bitmap.close();
      return raw;
    }
    const scale = Math.min(1, THUMBNAIL_MAX_SIZE / maxSide);
    const width = Math.max(1, Math.round(bitmap.width * scale));
    const height = Math.max(1, Math.round(bitmap.height * scale));
    const canvas = document.createElement("canvas");
    canvas.width = width;
    canvas.height = height;
    const context = canvas.getContext("2d");
    if (!context) {
      bitmap.close();
      return raw;
    }
    context.drawImage(bitmap, 0, 0, width, height);
    bitmap.close();
    const scaled = canvas.toDataURL("image/png");
    if (
      typeof scaled === "string" &&
      scaled.startsWith("data:") &&
      scaled.length < raw.length
    ) {
      return scaled;
    }
    return raw;
  } catch {
    return raw;
  }
}

/**
 * Renders one grabbed element as a concise Markdown context block.
 */
export function formatGrabPayloadAsMarkdown(
  payload: BrowserGrabPayload,
  options: { comment?: string | null } = {},
): string {
  return formatElementContextMarkdown({
    url: payload.url,
    title: payload.title,
    selector: payload.selector,
    sourceFile: payload.source_file ?? null,
    reactComponents: Array.isArray(payload.react_components)
      ? payload.react_components
      : [],
    textSnippet: payload.text_snippet,
    comment: options.comment ?? null,
  });
}

export function formatGrabPayloadAsContextLine(
  payload: BrowserGrabPayload,
): string {
  return formatElementContextLine({
    tagName: payload.tag_name,
    textSnippet:
      payload.text_snippet?.trim() || payload.accessible_name?.trim() || "",
    url: payload.url,
  });
}

type PreparedGrabMedia = {
  thumbnailDataUrl: string | null;
  attachment: AttachmentInfo | null;
};

async function prepareGrabMedia(
  options: AttachGrabContextToComposerOptions,
): Promise<PreparedGrabMedia> {
  const blob = options.screenshotBlob ?? null;
  const thumbnailDataUrl = blob ? await blobToThumbnailDataUrl(blob) : null;
  if (blob && options.onUploadAttachment) {
    const file = new File(
      [blob],
      options.screenshotFileName ?? safeFileName(options.payload),
      {
        type: blob.type || "image/png",
      },
    );
    const attachment = await options.onUploadAttachment(options.threadId, file);
    return { thumbnailDataUrl, attachment };
  }
  return { thumbnailDataUrl, attachment: null };
}

/**
 * Inserts a grabbed element as a composer context item, pairing its screenshot
 * thumbnail and uploaded attachment with the formatted quote line.
 */
export async function attachGrabContextToComposer(
  options: AttachGrabContextToComposerOptions,
): Promise<void> {
  const { thumbnailDataUrl, attachment } = await prepareGrabMedia(options);
  const context: ComposerContext = {
    id: nextComposerItemId("context"),
    url: options.payload.url,
    title: options.payload.title,
    formatted: formatGrabPayloadAsContextLine(options.payload),
    thumbnailDataUrl,
    attachment,
  };
  requestComposerContextInsert(options.threadId, context);
}

/**
 * Inserts a grabbed element as a pending composer annotation paired with its
 * screenshot thumbnail and uploaded attachment.
 */
export async function attachGrabAnnotationToComposer(
  options: AttachGrabAnnotationToComposerOptions,
): Promise<void> {
  const { thumbnailDataUrl, attachment } = await prepareGrabMedia(options);
  const annotation: ComposerAnnotation = {
    id: nextComposerItemId("annotation"),
    url: options.payload.url,
    title: options.payload.title,
    tagName: options.payload.tag_name,
    selector: options.payload.selector,
    sourceFile: options.payload.source_file ?? null,
    reactComponents: Array.isArray(options.payload.react_components)
      ? options.payload.react_components.filter(
          (item): item is string => typeof item === "string",
        )
      : [],
    textSnippet: options.payload.text_snippet.trim(),
    comment: options.comment.trim(),
    rect: grabRectToPercentRect(options.payload.rect, options.viewport),
    thumbnailDataUrl,
    attachment,
  };
  requestComposerAnnotationInsert(options.threadId, annotation);
}

/**
 * Backward-compatible alias for {@link attachGrabContextToComposer}.
 */
export async function attachGrabPayloadToComposer(
  options: AttachGrabPayloadToComposerOptions,
): Promise<void> {
  await attachGrabContextToComposer(options);
}
