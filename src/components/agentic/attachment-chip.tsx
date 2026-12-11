import type { AttachmentInfo } from "@braid/protocol-ts";
import { useEffect, useRef, useState } from "react";
import { cn } from "../../lib/utils";
import { Badge } from "../ui/badge";
import { Button } from "../ui/button";
import { ImageLightbox } from "./image-lightbox";

export type AttachmentChipProps = {
  attachment: AttachmentInfo;
  /** Fetches the bytes with host credentials; the chip never stores them. */
  getBlob: (attachmentId: string) => Promise<Blob>;
  /** When supplied, previews the attachment in a dedicated right-pane tab. */
  onOpenAttachment?: (attachment: AttachmentInfo) => void;
  className?: string;
};

type PreviewKind = "image" | "text" | "binary";

type PreviewState =
  | { status: "idle" }
  | { status: "loading" }
  | { status: "error" }
  | {
      status: "ready";
      objectUrl: string;
      kind: PreviewKind;
      text: string | null;
    };

/** MIME types the browser renders as plain text inside a `<pre>`. */
const TEXT_MIME = [
  "application/json",
  "application/xml",
  "application/javascript",
  "application/x-javascript",
  "application/x-sh",
  "application/x-yaml",
  "application/yaml",
  "application/toml",
];

/** How a fetched attachment should preview, from its declared media type. */
function previewKind(mimeType: string): PreviewKind {
  if (mimeType.startsWith("image/")) {
    return "image";
  }
  if (mimeType.startsWith("text/") || TEXT_MIME.includes(mimeType)) {
    return "text";
  }
  return "binary";
}

function formatBytes(bytes: number): string {
  if (bytes < 1024) {
    return `${bytes} B`;
  }
  if (bytes < 1024 * 1024) {
    return `${Math.round(bytes / 1024)} KiB`;
  }
  return `${(bytes / (1024 * 1024)).toFixed(1)} MiB`;
}

/**
 * One attachment reference rendered as a previewable and downloadable chip.
 * Previewing fetches the bytes through the authenticated HTTP client and keeps
 * them in an object URL; downloads reuse the same fetch path, and every URL is
 * revoked once the browser has had time to start the download or when the chip
 * unmounts, so a download is never aborted by an eager revoke.
 */
export function AttachmentChip({
  attachment,
  getBlob,
  onOpenAttachment,
  className,
}: AttachmentChipProps) {
  const [state, setState] = useState<PreviewState>({ status: "idle" });
  const [lightboxOpen, setLightboxOpen] = useState(false);
  const urls = useRef<Set<string>>(new Set());

  const track = (url: string): string => {
    urls.current.add(url);
    return url;
  };

  useEffect(
    () => () => {
      for (const url of urls.current) {
        URL.revokeObjectURL(url);
      }
      urls.current.clear();
    },
    [],
  );

  const preview = async () => {
    if (onOpenAttachment) {
      onOpenAttachment(attachment);
      return;
    }
    setState({ status: "loading" });
    try {
      const blob = await getBlob(attachment.attachment_id);
      const kind = previewKind(attachment.mime_type);
      const url = track(URL.createObjectURL(blob));
      setState({
        status: "ready",
        objectUrl: url,
        kind,
        text: kind === "text" ? await blob.text() : null,
      });
    } catch {
      setState({ status: "error" });
    }
  };

  const download = () => {
    void getBlob(attachment.attachment_id)
      .then((blob) => {
        const url = track(URL.createObjectURL(blob));
        const anchor = document.createElement("a");
        anchor.href = url;
        anchor.download = attachment.name;
        anchor.rel = "noopener";
        document.body.append(anchor);
        anchor.click();
        anchor.remove();
        // A browser starts reading the blob asynchronously, so the URL stays
        // alive briefly after the click and is revoked on the next turn.
        window.setTimeout(() => {
          urls.current.delete(url);
          URL.revokeObjectURL(url);
        }, 1000);
      })
      .catch(() => {
        setState({ status: "error" });
      });
  };

  return (
    <span className={cn("inline-flex flex-col gap-1", className)}>
      <span className="inline-flex items-center gap-1">
        <Button
          variant="outline"
          size="sm"
          aria-label={`Preview ${attachment.name}`}
          aria-expanded={state.status === "ready"}
          onClick={() => void preview()}
        >
          Preview
        </Button>
        <span className="truncate text-xs text-foreground">
          {attachment.name}
        </span>
        <Badge tone="neutral">{formatBytes(attachment.size_bytes)}</Badge>
        <a
          className="text-xs text-accent underline"
          href={`/api/attachments/${attachment.attachment_id}`}
          download={attachment.name}
          aria-label={`Download ${attachment.name}`}
          onClick={(event) => {
            // The visible link names the canonical URL, but the bytes must be
            // fetched with the host client so token-authenticated hosts work.
            event.preventDefault();
            download();
          }}
        >
          Download
        </a>
      </span>
      {state.status === "loading" ? (
        <span className="text-xs text-muted-foreground">Loading preview…</span>
      ) : null}
      {state.status === "error" ? (
        <span className="text-xs text-danger">Preview unavailable.</span>
      ) : null}
      {state.status === "ready" ? (
        state.kind === "image" ? (
          <>
            <button
              type="button"
              aria-label={`Open image: ${attachment.name}`}
              className="max-w-full cursor-zoom-in self-start"
              onClick={() => setLightboxOpen(true)}
            >
              <img
                src={state.objectUrl}
                alt={attachment.name}
                className="max-h-48 max-w-full rounded-md border border-border"
              />
            </button>
            <ImageLightbox
              src={lightboxOpen ? state.objectUrl : null}
              alt={attachment.name}
              onClose={() => setLightboxOpen(false)}
            />
          </>
        ) : state.kind === "text" ? (
          <pre className="max-h-48 overflow-auto rounded-md bg-surface-muted p-2 font-mono text-xs whitespace-pre-wrap text-foreground">
            {state.text}
          </pre>
        ) : (
          <p className="rounded-md bg-surface-muted p-2 text-xs text-muted-foreground">
            This file is not previewable; download it to open it.
          </p>
        )
      ) : null}
    </span>
  );
}
