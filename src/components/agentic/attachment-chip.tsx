import type { AttachmentInfo } from "@braid/protocol-ts";
import { X } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { type Translate, useT } from "../../lib/i18n";
import { cn } from "../../lib/utils";
import { Badge } from "../ui/badge";
import { Button } from "../ui/button";
import { ImageLightbox } from "./image-lightbox";

export type AttachmentChipProps = {
  attachment: AttachmentInfo;
  /** Fetches the bytes with host credentials; image pills use it for a thumbnail. */
  getBlob?: (attachmentId: string) => Promise<Blob>;
  /** When supplied, a non-image pill opens the attachment in a right-pane tab. */
  onOpenAttachment?: (attachment: AttachmentInfo) => void;
  /** When supplied, a small control removes the attachment from its draft. */
  onRemove?: (attachment: AttachmentInfo) => void;
  className?: string;
};

/**
 * Uppercase file type label: the file extension when it is short enough, else
 * the MIME subtype without parameters, else a generic fallback.
 */
function fileTypeLabel(attachment: AttachmentInfo, t: Translate): string {
  const dot = attachment.name.lastIndexOf(".");
  const extension = dot > 0 ? attachment.name.slice(dot + 1).toUpperCase() : "";
  if (extension.length > 0 && extension.length <= 5) {
    return extension;
  }
  const subtype = attachment.mime_type.split("/")[1]?.split(/[;+]/)[0]?.trim();
  return subtype ? subtype.toUpperCase() : t("FILE");
}

/**
 * One attachment reference rendered as a compact pill. An image pill fetches
 * its bytes once on mount, shows a square thumbnail and opens the shared
 * lightbox on click; any other pill shows a type badge and a truncating name.
 * The full name always stays available through the pill's tooltip.
 */
export function AttachmentChip({
  attachment,
  getBlob,
  onOpenAttachment,
  onRemove,
  className,
}: AttachmentChipProps) {
  const t = useT();
  const [thumbnailUrl, setThumbnailUrl] = useState<string | null>(null);
  const [thumbnailFailed, setThumbnailFailed] = useState(false);
  const [lightboxOpen, setLightboxOpen] = useState(false);
  // Keep the fetcher in a ref so an inline callback does not refetch the bytes.
  const getBlobRef = useRef(getBlob);
  getBlobRef.current = getBlob;
  const isImage = attachment.mime_type.startsWith("image/") && Boolean(getBlob);

  useEffect(() => {
    if (!isImage) {
      return;
    }
    const fetchBlob = getBlobRef.current;
    if (!fetchBlob) {
      return;
    }
    let cancelled = false;
    let objectUrl: string | null = null;
    setThumbnailUrl(null);
    setThumbnailFailed(false);
    void fetchBlob(attachment.attachment_id)
      .then((blob) => {
        if (cancelled) {
          return;
        }
        objectUrl = URL.createObjectURL(blob);
        setThumbnailUrl(objectUrl);
      })
      .catch(() => {
        if (!cancelled) {
          setThumbnailFailed(true);
        }
      });
    return () => {
      cancelled = true;
      if (objectUrl) {
        URL.revokeObjectURL(objectUrl);
      }
    };
  }, [attachment.attachment_id, isImage]);

  const typeLabel = fileTypeLabel(attachment, t);
  const body = (
    <>
      <Badge tone="neutral" className="shrink-0">
        {typeLabel}
      </Badge>
      <span className="min-w-0 max-w-40 truncate">{attachment.name}</span>
    </>
  );

  return (
    <span
      title={attachment.name}
      className={cn(
        "inline-flex min-w-0 max-w-full items-center gap-1.5 rounded-full border border-border bg-surface-muted px-1 py-0.5 text-xs text-foreground",
        className,
      )}
    >
      {isImage ? (
        <>
          {thumbnailUrl ? (
            <button
              type="button"
              aria-label={t("Open image {name}", { name: attachment.name })}
              className="shrink-0 cursor-zoom-in"
              onClick={() => setLightboxOpen(true)}
            >
              <img
                src={thumbnailUrl}
                alt={attachment.name}
                className="size-6 rounded object-cover"
              />
            </button>
          ) : (
            <span
              role="img"
              aria-label={attachment.name}
              title={
                thumbnailFailed
                  ? t("Thumbnail unavailable")
                  : t("Loading thumbnail")
              }
              className="size-6 shrink-0 rounded bg-border"
            />
          )}
          <ImageLightbox
            src={lightboxOpen ? thumbnailUrl : null}
            alt={attachment.name}
            onClose={() => setLightboxOpen(false)}
          />
        </>
      ) : onOpenAttachment ? (
        <button
          type="button"
          aria-label={t("Open {name}", { name: attachment.name })}
          className="flex min-w-0 items-center gap-1.5 rounded-full text-left"
          onClick={() => onOpenAttachment(attachment)}
        >
          {body}
        </button>
      ) : (
        <span className="flex min-w-0 items-center gap-1.5">{body}</span>
      )}
      {onRemove ? (
        <Button
          variant="ghost"
          size="sm"
          className="size-5 shrink-0 px-0"
          aria-label={t("Remove {name}", { name: attachment.name })}
          title={t("Remove attachment")}
          onClick={() => onRemove(attachment)}
        >
          <X aria-hidden="true" className="size-3" />
        </Button>
      ) : null}
    </span>
  );
}
