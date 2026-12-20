/**
 * One-way request to append text to the active thread composer. The review
 * surface runs inside a sibling drawer, so a small window event carries the
 * generated review prompt without coupling either feature's React tree.
 */
export type ComposerInsertRequest = {
  threadId: string;
  text: string;
};

const EVENT = "braid:composer-insert";

export function requestComposerInsert(threadId: string, text: string): void {
  if (typeof window === "undefined" || !threadId || !text.trim()) {
    return;
  }
  window.dispatchEvent(
    new CustomEvent<ComposerInsertRequest>(EVENT, {
      detail: { threadId, text },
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
      typeof detail.text === "string"
    ) {
      listener(detail);
    }
  };
  window.addEventListener(EVENT, handler);
  return () => window.removeEventListener(EVENT, handler);
}
