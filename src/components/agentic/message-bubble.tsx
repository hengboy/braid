import type { AttachmentInfo, ToolCallProgress } from "@braid/protocol-ts";
import { Check, Copy, Link2 } from "lucide-react";
import {
  type ReactNode,
  useCallback,
  useEffect,
  useRef,
  useState,
} from "react";
import { cn } from "../../lib/utils";
import { AttachmentChip } from "./attachment-chip";
import { BlobOutput } from "./blob-output";
import { MarkdownText } from "./markdown-text";
import { WorkLog } from "./work-log";

export type MessageAuthor = "user" | "assistant";

export type MessageBubbleProps = {
  author: MessageAuthor;
  text: string;
  /** Persisted reasoning summary, folded inside the turn's Worked-for block. */
  reasoning?: string | null;
  /** Tool calls recorded for the turn. */
  tools?: ToolCallProgress[];
  /** Turn start time, used for the work-log elapsed label. */
  startedAt?: number | null;
  /** Turn finish time, used for the work-log elapsed label. */
  finishedAt?: number | null;
  /** Turn status used to choose the fold label ("Worked for" vs "Stopped after"). */
  status?: string;
  /** Opens the review tab focused on one changed path. */
  onOpenDiff?: (path: string) => void;
  /** Opens a workspace file in a dedicated file tab, optionally at a line. */
  onOpenFile?: (path: string, line?: number | null) => void;
  /** Opens a tool call inspector in a dedicated right-pane tab. */
  onOpenToolCall?: (tool: ToolCallProgress, title?: string) => void;
  /** Opens spilled output in a dedicated blob viewer tab. */
  onOpenBlob?: (sha256: string, label: string) => void;
  /** Opens an attachment preview in a dedicated attachment tab. */
  onOpenAttachment?: (attachment: AttachmentInfo) => void;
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
 * Character ceiling above which a user message starts collapsed. Short prompts
 * always render in full, so only genuinely long pastes gain the control.
 */
const LONG_MESSAGE_THRESHOLD = 800;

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
        className="inline-flex items-center gap-1 rounded-md border border-accent/25 bg-accent/10 px-1.5 py-0.5 align-baseline font-mono text-[0.82em] font-medium text-accent no-underline transition-colors hover:border-accent/45 hover:bg-accent/15"
        href={match[2]}
      >
        <Link2 className="size-3 shrink-0 opacity-80" aria-hidden="true" />
        <span>{match[1]}</span>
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

function AssistantCopyButton({ text }: { text: string }) {
  const [copied, setCopied] = useState(false);
  const timerRef = useRef<number | null>(null);

  useEffect(() => {
    return () => {
      if (timerRef.current !== null) {
        window.clearTimeout(timerRef.current);
      }
    };
  }, []);

  const copy = () => {
    const clipboard =
      typeof navigator === "undefined" ? undefined : navigator.clipboard;
    if (!clipboard?.writeText) {
      return;
    }
    void clipboard.writeText(text).then(
      () => {
        setCopied(true);
        if (timerRef.current !== null) {
          window.clearTimeout(timerRef.current);
        }
        timerRef.current = window.setTimeout(() => setCopied(false), 1500);
      },
      () => {},
    );
  };

  return (
    <button
      type="button"
      aria-label={copied ? "Copied message" : "Copy message"}
      title={copied ? "Copied" : "Copy message"}
      onClick={copy}
      className="inline-flex h-6 items-center gap-1 rounded-md px-1.5 text-2xs text-muted-foreground transition-colors hover:bg-surface-muted/60 hover:text-foreground focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-focus/70"
    >
      {copied ? (
        <Check className="size-3 text-success" aria-hidden="true" />
      ) : (
        <Copy className="size-3" aria-hidden="true" />
      )}
      <span>{copied ? "Copied" : "Copy"}</span>
    </button>
  );
}

/**
 * One timeline message rendered from Braid's own turn model. Assistant
 * messages fold their reasoning summary and tool trace into a single
 * "Worked for xx" disclosure above the stream-styled Markdown answer; user
 * messages stay in a right-aligned rounded bubble with attachment chips.
 */
export function MessageBubble({
  author,
  text,
  reasoning,
  tools,
  startedAt,
  finishedAt,
  status,
  onOpenDiff,
  onOpenFile,
  onOpenToolCall,
  onOpenBlob,
  onOpenAttachment,
  blobSha256,
  getBlob,
  attachments,
  getAttachment,
  checkpointId,
  onRestoreCheckpoint,
}: MessageBubbleProps) {
  const isAssistant = author === "assistant";
  const [messageExpanded, setMessageExpanded] = useState(false);
  const collapsible = !isAssistant && text.length > LONG_MESSAGE_THRESHOLD;
  const showsAttachments =
    !isAssistant && attachments && attachments.length > 0 && getAttachment;
  const hasWork =
    isAssistant &&
    ((tools !== undefined && tools.length > 0) || Boolean(reasoning?.trim()));
  // MarkdownText may call the diff handler without a path ("Open full diff"),
  // while this component's own contract keeps the path required.
  const openDiffFromMarkdown = useCallback(
    (path?: string | null) => {
      if (path) {
        onOpenDiff?.(path);
      }
    },
    [onOpenDiff],
  );

  return (
    <article
      data-message-author={author}
      className={cn(
        "flex flex-col",
        isAssistant
          ? "group/assistant min-w-0 gap-2.5 px-1 py-0.5"
          : "ml-auto max-w-[80%] gap-1.5 rounded-2xl rounded-tr-md border border-border/50 bg-surface-muted/90 px-3.5 py-2.5",
      )}
    >
      <span className="sr-only">{isAssistant ? "Agent" : "You"}</span>
      {hasWork ? (
        <WorkLog
          tools={tools ?? []}
          reasoning={reasoning}
          getBlob={getBlob}
          startedAt={startedAt}
          finishedAt={finishedAt}
          status={status}
          onOpenDiff={onOpenDiff}
          onOpenFile={onOpenFile}
          onOpenToolCall={onOpenToolCall}
          onOpenBlob={onOpenBlob}
        />
      ) : null}
      {text ? (
        isAssistant ? (
          <MarkdownText
            text={text}
            onOpenFile={onOpenFile}
            onOpenDiff={onOpenDiff ? openDiffFromMarkdown : undefined}
          />
        ) : collapsible ? (
          <div className="flex flex-col gap-1.5">
            <div
              className={cn(
                "relative",
                !messageExpanded && "collapsed max-h-40 overflow-hidden",
              )}
            >
              <p className="text-sm leading-relaxed whitespace-pre-wrap text-foreground">
                {renderContextLinks(text)}
              </p>
              {messageExpanded ? null : (
                <div
                  aria-hidden="true"
                  className="pointer-events-none absolute inset-x-0 bottom-0 h-10 bg-gradient-to-t from-surface-muted to-transparent"
                />
              )}
            </div>
            <button
              type="button"
              aria-expanded={messageExpanded}
              className="self-start text-xs text-muted-foreground underline underline-offset-2 transition-colors hover:text-foreground"
              onClick={() => setMessageExpanded((current) => !current)}
            >
              {messageExpanded ? "Show less" : "Show full message"}
            </button>
          </div>
        ) : (
          <p className="text-sm leading-relaxed whitespace-pre-wrap text-foreground">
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
              onOpenAttachment={onOpenAttachment}
            />
          ))}
        </div>
      ) : null}
      {!isAssistant && checkpointId && onRestoreCheckpoint ? (
        <button
          type="button"
          className="self-start text-xs text-muted-foreground underline underline-offset-2 transition-colors hover:text-foreground"
          onClick={onRestoreCheckpoint}
        >
          Restore checkpoint
        </button>
      ) : null}
      {isAssistant && blobSha256 && getBlob ? (
        <BlobOutput
          sha256={blobSha256}
          label="Show full output"
          getBlob={getBlob}
          onOpenBlob={onOpenBlob}
        />
      ) : null}
      {isAssistant && text ? (
        <div className="flex items-center gap-1 pt-0.5 opacity-0 transition-opacity duration-150 group-hover/assistant:opacity-100 focus-within:opacity-100">
          <AssistantCopyButton text={text} />
        </div>
      ) : null}
    </article>
  );
}
