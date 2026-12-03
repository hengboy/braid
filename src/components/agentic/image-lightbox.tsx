import { useEffect, useRef } from "react";
import { createPortal } from "react-dom";
import { Button } from "../ui/button";

/**
 * Shared image lightbox. It renders nothing until a source is supplied, mounts
 * its overlay on `document.body` so a transformed timeline row cannot clip it,
 * moves focus to the close control, and dismisses on Escape or the close action.
 */
export function ImageLightbox({
  src,
  alt = "",
  onClose,
}: {
  src: string | null;
  alt?: string;
  onClose: () => void;
}) {
  const closeRef = useRef<HTMLButtonElement | null>(null);
  const onCloseRef = useRef(onClose);
  onCloseRef.current = onClose;

  useEffect(() => {
    if (!src) {
      return;
    }
    closeRef.current?.focus();
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        event.preventDefault();
        onCloseRef.current();
      }
    };
    document.addEventListener("keydown", onKeyDown);
    return () => document.removeEventListener("keydown", onKeyDown);
  }, [src]);

  if (!src) {
    return null;
  }

  return createPortal(
    <div className="fixed inset-0 z-50 flex flex-col items-center justify-center gap-3 bg-black/80 p-6">
      <div
        role="dialog"
        aria-modal="true"
        aria-label={alt ? `Image: ${alt}` : "Image preview"}
        className="relative flex max-h-full max-w-full flex-col items-center gap-3"
      >
        <img
          src={src}
          alt={alt}
          referrerPolicy="no-referrer"
          className="max-h-[80vh] max-w-[90vw] rounded-md border border-border-strong object-contain"
        />
        <Button ref={closeRef} size="sm" variant="secondary" onClick={onClose}>
          Close
        </Button>
      </div>
    </div>,
    document.body,
  );
}
