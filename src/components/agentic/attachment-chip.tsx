import type { AttachmentInfo } from "@braid/protocol-ts";
import { useEffect, useRef, useState } from "react";
import { cn } from "../../lib/utils";
import { Badge } from "../ui/badge";
import { Button } from "../ui/button";

export type AttachmentChipProps = {
  attachment: AttachmentInfo;
  /** Fetches the bytes with host credentials; the chip never stores them. */
  getBlob: (attachmentId: string) => Promise<Blob>;
  className?: string;
};

type PreviewState =
  | { status: "idle" }
  | { status: "loading" }
  | { status: "error" }
  | {
      status: "ready";
      objectUrl: string;
      image: boolean;
      text: string | null;
    };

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
 * them in an object URL that is revoked as soon as the chip or the preview is
 * replaced, so repeated previews never leak blob memory.
 */
export function AttachmentChip({
  attachment,
  getBlob,
  className,
}: AttachmentChipProps) {
  const [state, setState] = useState<PreviewState>({ status: "idle" });
  const objectUrl = useRef<string | null>(null);

  const release = () => {
    if (objectUrl.current) {
      URL.revokeObjectURL(objectUrl.current);
      objectUrl.current = null;
    }
  };

  useEffect(
    () => () => {
      release();
    },
    [],
  );

  const preview = async () => {
    setState({ status: "loading" });
    try {
      const blob = await getBlob(attachment.attachment_id);
      const image = attachment.mime_type.startsWith("image/");
      release();
      const url = URL.createObjectURL(blob);
      objectUrl.current = url;
      setState({
        status: "ready",
        objectUrl: url,
        image,
        text: image ? null : await blob.text(),
      });
    } catch {
      setState({ status: "error" });
    }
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
        {state.status === "ready" ? (
          <a
            className="text-xs text-accent underline"
            href={state.objectUrl}
            download={attachment.name}
            aria-label={`Download ${attachment.name}`}
          >
            Download
          </a>
        ) : null}
      </span>
      {state.status === "loading" ? (
        <span className="text-xs text-muted-foreground">Loading preview…</span>
      ) : null}
      {state.status === "error" ? (
        <span className="text-xs text-danger">Preview unavailable.</span>
      ) : null}
      {state.status === "ready" ? (
        state.image ? (
          <img
            src={state.objectUrl}
            alt={attachment.name}
            className="max-h-48 max-w-full rounded-md border border-border"
          />
        ) : (
          <pre className="max-h-48 overflow-auto rounded-md bg-surface-muted p-2 font-mono text-xs whitespace-pre-wrap text-foreground">
            {state.text}
          </pre>
        )
      ) : null}
    </span>
  );
}
