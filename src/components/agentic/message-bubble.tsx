import type { ToolCallProgress } from "@braid/protocol-ts";
import { cn } from "../../lib/utils";
import { BlobOutput, ToolTrace } from "./tool-trace";

export type MessageAuthor = "user" | "assistant";

export type MessageBubbleProps = {
  author: MessageAuthor;
  text: string;
  /** Persisted or streaming reasoning summary, collapsed by default. */
  reasoning?: string | null;
  /** Tool calls recorded for the turn. */
  tools?: ToolCallProgress[];
  /** Digest of assistant text that overflowed the hot buffer. */
  blobSha256?: string | null;
  getBlob?: (sha256: string) => Promise<Blob>;
};

/**
 * One timeline message rendered from Braid's own turn model. Assistant
 * messages also carry the reasoning summary, tool trace and an expansion
 * control for text that was spilled to the blob store.
 */
export function MessageBubble({
  author,
  text,
  reasoning,
  tools,
  blobSha256,
  getBlob,
}: MessageBubbleProps) {
  const isAssistant = author === "assistant";
  return (
    <article
      className={cn(
        "flex flex-col gap-1 rounded-card border px-3 py-2",
        isAssistant
          ? "border-border bg-surface"
          : "border-accent/30 bg-accent/5",
      )}
    >
      <span className="text-xs font-medium text-muted-foreground">
        {isAssistant ? "Agent" : "You"}
      </span>
      {text ? (
        <p className="text-sm whitespace-pre-wrap text-foreground">{text}</p>
      ) : null}
      {isAssistant && reasoning ? (
        <details className="rounded-md border border-border bg-surface-muted px-2 py-1">
          <summary className="cursor-pointer text-xs text-muted-foreground">
            Reasoning
          </summary>
          <p className="mt-1 text-xs whitespace-pre-wrap text-muted-foreground">
            {reasoning}
          </p>
        </details>
      ) : null}
      {isAssistant && tools && tools.length > 0 && getBlob ? (
        <ToolTrace tools={tools} getBlob={getBlob} />
      ) : null}
      {isAssistant && blobSha256 && getBlob ? (
        <BlobOutput
          sha256={blobSha256}
          label="Show full output"
          getBlob={getBlob}
        />
      ) : null}
    </article>
  );
}
