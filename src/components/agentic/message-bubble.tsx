import type { AttachmentInfo, ToolCallProgress } from "@braid/protocol-ts";
import type { ReactNode } from "react";
import { cn } from "../../lib/utils";
import { AttachmentChip } from "./attachment-chip";
import { BlobOutput } from "./blob-output";
import { MarkdownText } from "./markdown-text";
import { WorkLog } from "./work-log";

export type MessageAuthor = "user" | "assistant";

export type MessageBubbleProps = {
  author: MessageAuthor;
  text: string;
  /** Persisted or streaming reasoning summary, collapsed by default. */
  reasoning?: string | null;
  /** Tool calls recorded for the turn. */
  tools?: ToolCallProgress[];
  /** Turn start time, used for the work-log elapsed label. */
  startedAt?: number | null;
  /** Turn finish time, used for the work-log elapsed label. */
  finishedAt?: number | null;
  /** Opens the review drawer focused on one changed path. */
  onOpenDiff?: (path: string) => void;
  /** Digest of assistant text that overflowed the hot buffer. */
  blobSha256?: string | null;
  getBlob?: (sha256: string) => Promise<Blob>;
  /** Attachment metadata already hydrated for this message. */
  attachments?: AttachmentInfo[];
  getAttachment?: (attachmentId: string) => Promise<Blob>;
  /** Checkpoint captured after this turn, when one exists. */
  checkpointId?: string | null;
  onRestoreCheckpoint?: () => void;
};

const CONTEXT_LINK = /\[([^\]]+)\]\((braid-ctx:\/\/[^\s)]+)\)/g;

/**
 * Renders Braid context references inside plain message text. Only the
 * `braid-ctx://` scheme becomes a link, so pasted external URLs stay inert and
 * no HTML in a provider response is interpreted.
 */
function renderContextLinks(text: string): ReactNode[] {
  const nodes: ReactNode[] = [];
  let cursor = 0;
  let match = CONTEXT_LINK.exec(text);
  while (match) {
    if (match.index > cursor) {
      nodes.push(text.slice(cursor, match.index));
    }
    nodes.push(
      <a
        key={`${match.index}-${match[2]}`}
        className="text-accent underline"
        href={match[2]}
      >
        {match[1]}
      </a>,
    );
    cursor = match.index + match[0].length;
    match = CONTEXT_LINK.exec(text);
  }
  if (cursor < text.length) {
    nodes.push(text.slice(cursor));
  }
  CONTEXT_LINK.lastIndex = 0;
  return nodes;
}

/**
 * One timeline message rendered from Braid's own turn model. Assistant
 * messages also carry the reasoning summary, tool trace and an expansion
 * control for text that was spilled to the blob store; user messages carry
 * attachment chips and a checkpoint restore entry when the turn has one.
 */
export function MessageBubble({
  author,
  text,
  reasoning,
  tools,
  startedAt,
  finishedAt,
  onOpenDiff,
  blobSha256,
  getBlob,
  attachments,
  getAttachment,
  checkpointId,
  onRestoreCheckpoint,
}: MessageBubbleProps) {
  const isAssistant = author === "assistant";
  const showsAttachments =
    !isAssistant && attachments && attachments.length > 0 && getAttachment;
  return (
    <article
      data-message-author={author}
      className={cn(
        "flex flex-col gap-1",
        isAssistant
          ? "min-w-0"
          : "ml-auto max-w-[85%] rounded-2xl border border-border/60 bg-surface-muted px-3.5 py-2.5",
      )}
    >
      <span className="text-[0.6rem] font-medium tracking-[0.08em] text-muted-foreground/70 uppercase">
        {isAssistant ? "Agent" : "You"}
      </span>
      {text ? (
        isAssistant ? (
          <MarkdownText text={text} />
        ) : (
          <p className="text-sm whitespace-pre-wrap text-foreground">
            {renderContextLinks(text)}
          </p>
        )
      ) : null}
      {showsAttachments ? (
        <div className="flex flex-wrap gap-2">
          {attachments.map((attachment) => (
            <AttachmentChip
              key={attachment.attachment_id}
              attachment={attachment}
              getBlob={getAttachment}
            />
          ))}
        </div>
      ) : null}
      {!isAssistant && checkpointId && onRestoreCheckpoint ? (
        <button
          type="button"
          className="self-start text-xs text-muted-foreground underline underline-offset-2 hover:text-foreground"
          onClick={onRestoreCheckpoint}
        >
          Restore checkpoint
        </button>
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
        <WorkLog
          tools={tools}
          getBlob={getBlob}
          startedAt={startedAt}
          finishedAt={finishedAt}
          onOpenDiff={onOpenDiff}
        />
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
