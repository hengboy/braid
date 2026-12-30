import type { AttachmentInfo } from "@braid/protocol-ts";
import type {
  ComposerAnnotation,
  ComposerContext,
} from "@/lib/composer-annotations";

/**
 * One-way request to append text and/or attachments to the active thread
 * composer. Sibling surfaces such as the review drawer and the browser
 * annotation overlay use this small window event without coupling React trees.
 */
export type ComposerInsertRequest = {
  threadId: string;
  text: string;
  attachments?: AttachmentInfo[];
  annotations?: ComposerAnnotation[];
  contexts?: ComposerContext[];
  /** Focuses the composer after the insert lands, when requested. */
  focus?: boolean;
};

export type ComposerAnnotationUpdateRequest = {
  threadId: string;
  annotationId: string;
  comment: string;
};

export const MAX_COMPOSER_ATTACHMENTS = 32;

const EVENT = "braid:composer-insert";
const ANNOTATION_UPDATE_EVENT = "braid:composer-annotation-update";

/**
 * Appends incoming attachments onto existing ones, deduplicating by
 * `attachment_id` and capping the total at `limit` (default 32).
 */
export function mergeComposerAttachments(
  existing: readonly AttachmentInfo[],
  incoming: readonly AttachmentInfo[] | undefined,
  limit = MAX_COMPOSER_ATTACHMENTS,
): AttachmentInfo[] {
  const merged: AttachmentInfo[] = [];
  const seen = new Set<string>();
  const append = (items: readonly AttachmentInfo[] | undefined) => {
    if (!items) {
      return;
    }
    for (const item of items) {
      if (merged.length >= limit) {
        break;
      }
      if (!item.attachment_id || seen.has(item.attachment_id)) {
        continue;
      }
      seen.add(item.attachment_id);
      merged.push(item);
    }
  };
  append(existing);
  append(incoming);
  return merged;
}

export function requestComposerInsert(
  threadId: string,
  text: string,
  attachments?: AttachmentInfo[],
  annotations?: ComposerAnnotation[],
  contexts?: ComposerContext[],
  options?: { focus?: boolean },
): void {
  const hasText = text.trim().length > 0;
  const hasAttachments = Array.isArray(attachments) && attachments.length > 0;
  const hasAnnotations = Array.isArray(annotations) && annotations.length > 0;
  const hasContexts = Array.isArray(contexts) && contexts.length > 0;
  if (
    typeof window === "undefined" ||
    !threadId ||
    (!hasText && !hasAttachments && !hasAnnotations && !hasContexts)
  ) {
    return;
  }
  const detail: ComposerInsertRequest = { threadId, text };
  if (hasAttachments) {
    detail.attachments = attachments;
  }
  if (hasAnnotations) {
    detail.annotations = annotations;
  }
  if (hasContexts) {
    detail.contexts = contexts;
  }
  if (options?.focus === true) {
    detail.focus = true;
  }
  window.dispatchEvent(
    new CustomEvent<ComposerInsertRequest>(EVENT, { detail }),
  );
}

export function requestComposerAnnotationInsert(
  threadId: string,
  annotation: ComposerAnnotation,
): void {
  if (typeof window === "undefined" || !threadId || !annotation) {
    return;
  }
  const detail: ComposerInsertRequest = {
    threadId,
    text: "",
    annotations: [annotation],
  };
  window.dispatchEvent(
    new CustomEvent<ComposerInsertRequest>(EVENT, { detail }),
  );
}

export function requestComposerContextInsert(
  threadId: string,
  context: ComposerContext,
): void {
  if (typeof window === "undefined" || !threadId || !context) {
    return;
  }
  const detail: ComposerInsertRequest = {
    threadId,
    text: "",
    contexts: [context],
  };
  window.dispatchEvent(
    new CustomEvent<ComposerInsertRequest>(EVENT, { detail }),
  );
}

export function requestComposerAnnotationUpdate(
  threadId: string,
  annotationId: string,
  comment: string,
): void {
  if (typeof window === "undefined" || !threadId || !annotationId) {
    return;
  }
  const detail: ComposerAnnotationUpdateRequest = {
    threadId,
    annotationId,
    comment,
  };
  window.dispatchEvent(
    new CustomEvent<ComposerAnnotationUpdateRequest>(ANNOTATION_UPDATE_EVENT, {
      detail,
    }),
  );
}

export function subscribeComposerInsert(
  listener: (request: ComposerInsertRequest) => void,
): () => void {
  if (typeof window === "undefined") {
    return () => {};
  }
  const handler = (event: Event) => {
    const detail = (event as CustomEvent<ComposerInsertRequest>).detail;
    if (
      detail &&
      typeof detail.threadId === "string" &&
      typeof detail.text === "string" &&
      (detail.attachments === undefined || Array.isArray(detail.attachments)) &&
      (detail.annotations === undefined || Array.isArray(detail.annotations)) &&
      (detail.contexts === undefined || Array.isArray(detail.contexts))
    ) {
      listener(detail);
    }
  };
  window.addEventListener(EVENT, handler);
  return () => window.removeEventListener(EVENT, handler);
}

export function subscribeComposerAnnotationUpdate(
  listener: (request: ComposerAnnotationUpdateRequest) => void,
): () => void {
  if (typeof window === "undefined") {
    return () => {};
  }
  const handler = (event: Event) => {
    const detail = (event as CustomEvent<ComposerAnnotationUpdateRequest>)
      .detail;
    if (
      detail &&
      typeof detail.threadId === "string" &&
      typeof detail.annotationId === "string" &&
      typeof detail.comment === "string"
    ) {
      listener(detail);
    }
  };
  window.addEventListener(ANNOTATION_UPDATE_EVENT, handler);
  return () => window.removeEventListener(ANNOTATION_UPDATE_EVENT, handler);
}
