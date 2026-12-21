import type {
  AttachmentInfo,
  ToolCallProgress,
  TurnItem,
} from "@braid/protocol-ts";
import { memo, type ReactNode, useCallback, useEffect, useState } from "react";
import { useT } from "../../lib/i18n";
import { computeTps, formatTps, formatTtft } from "../../lib/token-speed";
import { cn } from "../../lib/utils";
import { AttachmentChip } from "./attachment-chip";
import { BlobOutput } from "./blob-output";
import type { CompletionReportMeta } from "./completion-report";
import { CopyButton } from "./copy-button";
import { MarkdownText } from "./markdown-text";
import type { OpenFileHandler } from "./open-file";
import { SaveMarkdownButton } from "./save-markdown-button";
import { EMPTY_TOOLS, WorkLog } from "./work-log";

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
  /** Message clock time shown beside the copy action; omitted when unknown. */
  timestamp?: number | null;
  /** Host receipt time of the turn's first output token, for TTFT. */
  firstTokenAt?: number | null;
  /** The turn's output token count, for TPS once the turn finished. */
  outputTokens?: number | null;
  /** Provider-reported generation time in milliseconds, preferred over item timing. */
  generationMs?: number | null;
  /** Timeline segments used to isolate active model generation from tool waits. */
  items?: readonly TurnItem[] | null;
  /** Whether this bubble carries the turn's TTFT / TPS metrics. */
  showTokenSpeed?: boolean;
  /**
   * The turn's user prompt, used to name a saved reply. Absent on callers that
   * never offer the save action.
   */
  promptText?: string | null;
  /**
   * When true, separates glued `Status` blocks and formats structured
   * completion reports with folded verification details. Off unless a caller
   * explicitly enables it.
   */
  enhanceCompletionReport?: boolean;
  /**
   * When true (default), consecutive path lines and pure path fenced blocks may
   * collapse into `Changed files` cards. Q&A turns pass false to keep file
   * pills and ordinary code blocks.
   */
  summarizeChangedFiles?: boolean;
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
 * TTFT label isolated from MessageBubble so the 10Hz wait clock only
 * re-renders this span while a turn waits for its first output token.
 */
function TtftValue({
  startedAt,
  firstTokenAt,
  waitingForFirstToken,
}: {
  startedAt: number | null | undefined;
  firstTokenAt: number | null | undefined;
  waitingForFirstToken: boolean;
}) {
  const [waitTick, setWaitTick] = useState(() => Date.now());
  useEffect(() => {
    if (!waitingForFirstToken) {
      return;
    }
    setWaitTick(Date.now());
    const timer = window.setInterval(() => setWaitTick(Date.now()), 100);
    return () => window.clearInterval(timer);
  }, [waitingForFirstToken]);
  const ttftMs =
    startedAt != null && firstTokenAt != null && firstTokenAt >= startedAt
      ? firstTokenAt - startedAt
      : waitingForFirstToken && startedAt != null
        ? Math.max(0, waitTick - startedAt)
        : null;
  return (
    <span className="font-semibold text-foreground">{formatTtft(ttftMs)}</span>
  );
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
  timestamp,
  firstTokenAt,
  outputTokens,
  generationMs,
  items,
  showTokenSpeed = false,
  promptText,
  enhanceCompletionReport = false,
  summarizeChangedFiles = true,
  streaming = false,
  completionMeta,
  completionFooter,
  onFocusChangedFiles,
}: MessageBubbleProps) {
  const t = useT();
  const isAssistant = author === "assistant";
  const [messageExpanded, setMessageExpanded] = useState(false);
  const timeLabel = formatMessageTime(timestamp);
  const waitingForFirstToken =
    isAssistant && streaming && startedAt != null && firstTokenAt == null;
  const tps = computeTps({
    started_at: startedAt,
    first_token_at: firstTokenAt,
    finished_at: finishedAt,
    output_tokens: outputTokens,
    generation_ms: generationMs,
    items,
  });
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
      <span className="sr-only">{isAssistant ? t("Agent") : t("You")}</span>
      {hasWork ? (
        <WorkLog
          tools={tools ?? EMPTY_TOOLS}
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
            summarizeChangedFiles={summarizeChangedFiles}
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
              {messageExpanded ? t("Show less") : t("Show full message")}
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
      {isAssistant && blobSha256 && getBlob ? (
        <BlobOutput
          sha256={blobSha256}
          label={t("Show full output")}
          getBlob={getBlob}
          onOpenBlob={onOpenBlob}
        />
      ) : null}
      {!isAssistant && text ? (
        <div className="absolute top-1/2 right-full flex -translate-y-1/2 items-center gap-1 pr-1.5 opacity-0 transition-opacity duration-150 group-hover/user:opacity-100 focus-within:opacity-100">
          <CopyButton text={text} label={t("Copy your message")} iconOnly />
          {timeLabel ? (
            <time className="text-2xs whitespace-nowrap text-muted-foreground">
              {timeLabel}
            </time>
          ) : null}
        </div>
      ) : null}
      {isAssistant && text ? (
        <div className="flex items-center gap-1 pt-0.5">
          <CopyButton text={text} iconOnly />
          {promptText !== undefined ? (
            <SaveMarkdownButton content={text} promptText={promptText} />
          ) : null}
          {timeLabel ? (
            <time className="text-2xs whitespace-nowrap text-muted-foreground">
              {timeLabel}
            </time>
          ) : null}
          {showTokenSpeed ? (
            <>
              <span
                className="inline-flex items-center gap-1 rounded-md border border-border/60 bg-surface-muted/60 px-1.5 py-0.5 text-2xs whitespace-nowrap text-muted-foreground tabular-nums"
                title="Time to first token: first output token receipt minus turn start"
                data-testid="turn-ttft"
              >
                <span className="font-medium tracking-wide">TTFT</span>
                <TtftValue
                  startedAt={startedAt}
                  firstTokenAt={firstTokenAt}
                  waitingForFirstToken={waitingForFirstToken}
                />
              </span>
              <span
                className="inline-flex items-center gap-1 rounded-md border border-border/60 bg-surface-muted/60 px-1.5 py-0.5 text-2xs whitespace-nowrap text-muted-foreground tabular-nums"
                title="Output tokens per second during active model generation (excludes tool execution and waiting)"
                data-testid="turn-tps"
              >
                <span className="font-medium tracking-wide">TPS</span>
                <span className="font-semibold text-foreground">
                  {formatTps(tps)}
                </span>
              </span>
            </>
          ) : null}
        </div>
      ) : null}
    </article>
  );
});
