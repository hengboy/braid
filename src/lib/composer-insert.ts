import type { AttachmentInfo } from "@braid/protocol-ts";

/**
 * One-way request to append text and/or attachments to the active thread
 * composer. Sibling surfaces such as the review drawer and the browser
 * annotation overlay use this small window event without coupling React trees.
 */
export type ComposerInsertRequest = {
  threadId: string;
  text: string;
  attachments?: AttachmentInfo[];
};

export const MAX_COMPOSER_ATTACHMENTS = 32;

const EVENT = "braid:composer-insert";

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
): void {
  const hasText = text.trim().length > 0;
  const hasAttachments = Array.isArray(attachments) && attachments.length > 0;
  if (
    typeof window === "undefined" ||
    !threadId ||
    (!hasText && !hasAttachments)
  ) {
    return;
  }
  const detail: ComposerInsertRequest = hasAttachments
    ? { threadId, text, attachments }
    : { threadId, text };
  window.dispatchEvent(
    new CustomEvent<ComposerInsertRequest>(EVENT, { detail }),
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
      (detail.attachments === undefined || Array.isArray(detail.attachments))
    ) {
      listener(detail);
    }
  };
  window.addEventListener(EVENT, handler);
  return () => window.removeEventListener(EVENT, handler);
}
