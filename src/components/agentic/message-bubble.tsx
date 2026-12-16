import type { AttachmentInfo, ToolCallProgress } from "@braid/protocol-ts";
import { memo, type ReactNode, useCallback, useState } from "react";
import { cn } from "../../lib/utils";
import { AttachmentChip } from "./attachment-chip";
import { BlobOutput } from "./blob-output";
import type { CompletionReportMeta } from "./completion-report";
import { CopyButton } from "./copy-button";
import { MarkdownText } from "./markdown-text";
import type { OpenFileHandler } from "./open-file";
import { SaveMarkdownButton } from "./save-markdown-button";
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
  onOpenFile?: OpenFileHandler;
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
  /** Message clock time shown beside the copy action; omitted when unknown. */
  timestamp?: number | null;
  /**
   * The turn's user prompt, used to name a saved reply. Absent on callers that
   * never offer the save action.
   */
  promptText?: string | null;
  /**
   * When true (default on assistant messages), separates glued `Status` blocks
   * and formats structured completion reports with folded verification details.
   */
  enhanceCompletionReport?: boolean;
  /** True while this message is still streaming from the hot snapshot. */
  streaming?: boolean;
  /** Turn facts the unified delivery card shows beside a completion report. */
  completionMeta?: CompletionReportMeta;
  /** Content pinned under a completion report, such as the changed-files card. */
  completionFooter?: ReactNode;
  /** Focuses the changed-files card's subagent filter. */
  onFocusChangedFiles?: () => void;
};

/**
 * Character ceiling above which a user message starts collapsed. Short prompts
 * always render in full, so only genuinely long pastes gain the control.
 */
const LONG_MESSAGE_THRESHOLD = 800;

/** One module-level formatter shared by every message timestamp. */
const MESSAGE_TIME_FORMATTER =
  typeof Intl !== "undefined" && typeof Intl.DateTimeFormat === "function"
    ? new Intl.DateTimeFormat(undefined, {
        hour: "2-digit",
        minute: "2-digit",
        hourCycle: "h23",
      })
    : null;

/** Clock label for a message footer ("14:05"), or null when there is no time. */
export function formatMessageTime(
  timestamp: number | null | undefined,
): string | null {
  if (timestamp === null || timestamp === undefined) {
    return null;
  }
  if (!Number.isFinite(timestamp)) {
    return null;
  }
  const date = new Date(timestamp);
  return MESSAGE_TIME_FORMATTER
    ? MESSAGE_TIME_FORMATTER.format(date)
    : date.toLocaleTimeString(undefined, {
        hour: "2-digit",
        minute: "2-digit",
        hourCycle: "h23",
      });
}

/**
 * One timeline message rendered from Braid's own turn model. Assistant
 * messages fold their reasoning summary and tool trace into a single
 * "Worked for xx" disclosure above the stream-styled Markdown answer; user
 * messages stay in a right-aligned rounded bubble with attachment chips.
 */
export const MessageBubble = memo(function MessageBubble({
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
  timestamp,
  promptText,
  enhanceCompletionReport = true,
  streaming = false,
  completionMeta,
  completionFooter,
  onFocusChangedFiles,
}: MessageBubbleProps) {
  const isAssistant = author === "assistant";
  const [messageExpanded, setMessageExpanded] = useState(false);
  const timeLabel = formatMessageTime(timestamp);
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
          : "group/user relative ml-auto max-w-[80%] gap-1.5 rounded-2xl rounded-tr-md border border-border/50 bg-surface-muted/90 px-3.5 py-2.5",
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
            enhanceCompletionReport={enhanceCompletionReport}
            streaming={streaming}
            completionMeta={completionMeta}
            completionFooter={completionFooter}
            onFocusChangedFiles={onFocusChangedFiles}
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
              <MarkdownText
                text={text}
                className="text-sm leading-relaxed text-foreground"
              />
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
          <MarkdownText
            text={text}
            className="text-sm leading-relaxed text-foreground"
          />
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
      {!isAssistant && text ? (
        <div className="absolute top-1/2 right-full flex -translate-y-1/2 items-center gap-1 pr-1.5 opacity-0 transition-opacity duration-150 group-hover/user:opacity-100 focus-within:opacity-100">
          <CopyButton text={text} label="Copy your message" iconOnly />
          {timeLabel ? (
            <time className="text-2xs whitespace-nowrap text-muted-foreground">
              {timeLabel}
            </time>
          ) : null}
        </div>
      ) : null}
      {isAssistant && text ? (
        <div className="flex items-center gap-1 pt-0.5 opacity-0 transition-opacity duration-150 group-hover/assistant:opacity-100 focus-within:opacity-100">
          <CopyButton text={text} iconOnly />
          {promptText !== undefined ? (
            <SaveMarkdownButton content={text} promptText={promptText} />
          ) : null}
          {timeLabel ? (
            <time className="text-2xs whitespace-nowrap text-muted-foreground">
              {timeLabel}
            </time>
          ) : null}
        </div>
      ) : null}
    </article>
  );
});
