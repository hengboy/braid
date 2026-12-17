import type { Approval } from "@braid/protocol-ts";
import { ChevronRight, MessageCircle } from "lucide-react";
import { useState } from "react";
import { type Translate, translate, useT } from "@/lib/i18n";
import { cn } from "@/lib/utils";
import { CopyButton } from "./copy-button";
import { formatMessageTime } from "./message-bubble";
import { readQuestionnaire } from "./questionnaire-card";

export type QuestionAnswerItem = {
  text: string;
  answer: string | null;
};

/**
 * Extracts ordered Q&A pairs from a persisted `user_question` payload.
 */
export function parseQuestionHistory(
  payload: unknown,
  t: Translate = (source, vars) => translate("en", source, vars),
): QuestionAnswerItem[] {
  if (typeof payload !== "object" || payload === null) {
    return [];
  }
  const record = payload as Record<string, unknown>;
  const listed = Array.isArray(record.answers) ? record.answers : [];
  const entries = Array.isArray(record.questions) ? record.questions : [];
  const rows: QuestionAnswerItem[] = [];
  entries.forEach((entry, index) => {
    const item =
      typeof entry === "object" && entry !== null
        ? (entry as Record<string, unknown>)
        : null;
    const questionText =
      item && typeof item.text === "string" && item.text.trim()
        ? item.text.trim()
        : item && typeof item.question === "string" && item.question.trim()
          ? item.question.trim()
          : null;
    const inlineAnswer =
      item && typeof item.answer === "string" && item.answer.trim()
        ? item.answer.trim()
        : null;
    const fallback = listed[index];
    const answer =
      inlineAnswer ??
      (typeof fallback === "string" && fallback.trim()
        ? fallback.trim()
        : null);
    if (!questionText && !answer) {
      return;
    }
    rows.push({
      text: questionText ?? t("Question {number}", { number: index + 1 }),
      answer,
    });
  });
  return rows;
}

/**
 * Inline timeline row shown while an agent is waiting for the reader to answer
 * a `user_input_question`. Clicking expands a read-only preview of the pending
 * questions; clicking the status pill focuses the sticky input panel above the
 * composer.
 */
export function UserInputPendingRow({
  approval,
  onFocusPanel,
}: {
  approval: Approval;
  onFocusPanel?: () => void;
}) {
  const t = useT();
  const [expanded, setExpanded] = useState(false);
  const { fields } = readQuestionnaire(approval, t);
  const questionSummary =
    fields.map((field) => field.text).join(" · ") || t("Input requested");

  return (
    <div
      data-user-input-pending
      className="group/timeline-row min-w-0 px-0.5 py-0.5"
    >
      <div className="flex min-h-6 w-full items-center gap-1.5">
        <button
          type="button"
          aria-expanded={expanded}
          onClick={() => setExpanded((current) => !current)}
          className="flex min-h-6 min-w-0 flex-1 items-center gap-1.5 rounded-md text-left text-sm leading-relaxed select-none focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-focus/70"
        >
          <span className="flex w-6 shrink-0 items-center justify-center">
            <MessageCircle aria-hidden="true" className="size-4 text-accent" />
          </span>
          <span className="braid-thinking-shimmer shrink-0 font-medium">
            {t("Waiting for your input")}
          </span>
          <span className="min-w-0 flex-1 truncate text-muted-foreground">
            {questionSummary}
          </span>
        </button>
        <div className="flex shrink-0 items-center gap-2 pl-2">
          <button
            type="button"
            onClick={onFocusPanel}
            title={t("Focus the question panel below")}
            className="inline-flex items-center gap-1.5 rounded-full border border-accent/35 bg-accent/12 px-2 py-0.5 text-2xs font-medium text-accent transition-colors hover:bg-accent/20"
          >
            <span
              aria-hidden="true"
              className="size-1.5 rounded-full bg-accent animate-pulse"
            />
            <span>
              {fields.length > 0
                ? t("Waiting · {count}", { count: fields.length })
                : t("Waiting")}
            </span>
          </button>
          <button
            type="button"
            aria-label={
              expanded
                ? t("Collapse pending questions")
                : t("Preview pending questions")
            }
            aria-expanded={expanded}
            onClick={() => setExpanded((current) => !current)}
            className="flex size-5 items-center justify-center text-muted-foreground/60 transition-colors hover:text-foreground"
          >
            <ChevronRight
              aria-hidden="true"
              className={cn(
                "size-3 transition-transform duration-200",
                expanded && "rotate-90",
              )}
            />
          </button>
        </div>
      </div>
      {expanded && fields.length > 0 ? (
        <div className="ms-7.5 mt-2 mb-1 flex flex-col gap-2 rounded-lg border border-dashed border-accent/35 bg-surface/75 px-3 py-2.5 text-xs">
          {fields.map((field, index) => (
            <div
              key={field.id ?? `${field.text}:${index}`}
              className="flex flex-col gap-1"
            >
              <p className="text-sm text-foreground/90">
                {fields.length > 1 ? `${index + 1}. ` : ""}
                {field.text}
              </p>
              {field.options.length > 0 ? (
                <div className="ms-3 flex flex-wrap gap-1.5">
                  {field.options.map((option) => (
                    <span
                      key={option.label}
                      className="rounded border border-border bg-surface-muted px-1.5 py-0.5 text-2xs text-muted-foreground"
                    >
                      {option.label}
                    </span>
                  ))}
                </div>
              ) : null}
            </div>
          ))}
        </div>
      ) : null}
    </div>
  );
}

/**
 * Inline expandable timeline row for an answered `user_input_question`, aligned
 * on the same 30px work-row axis as Thinking and tool groups.
 *
 * Collapsed: muted question summary + higher-contrast answer summary on one line.
 * Expanded: header answer recedes and full Q&A renders below (questions at 30px,
 * answers indented an extra 12px).
 */
export function UserInputAnsweredRow({
  payload,
  timestamp,
  defaultExpanded = false,
}: {
  payload: unknown;
  timestamp?: number | null;
  defaultExpanded?: boolean;
}) {
  const t = useT();
  const [expanded, setExpanded] = useState(defaultExpanded);
  const rows = parseQuestionHistory(payload, t);
  if (rows.length === 0) {
    return null;
  }

  const questionSummary = rows.map((row) => row.text).join(" · ");
  const answerSummary = rows
    .map((row) => row.answer ?? t("No answer"))
    .join(" · ");
  const copyText = rows.map((row) => row.answer ?? t("No answer")).join("\n");
  const timeLabel = formatMessageTime(timestamp);

  return (
    <article
      data-message-author="user"
      data-question-reply
      aria-label={t("Answer to the agent's question")}
      className="group/timeline-row min-w-0 px-0.5 py-0.5"
    >
      <span className="sr-only">{t("You answered the agent")}</span>
      <div className="flex min-h-6 w-full items-center gap-1.5">
        <button
          type="button"
          aria-expanded={expanded}
          onClick={() => setExpanded((current) => !current)}
          className="flex min-h-6 min-w-0 flex-1 items-baseline gap-2 rounded-md text-left text-sm leading-relaxed select-none focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-focus/70"
        >
          <span className="flex w-6 shrink-0 translate-y-0.5 items-center justify-center self-center">
            <MessageCircle
              aria-hidden="true"
              className="size-4 text-muted-foreground/75"
            />
          </span>
          <span className="max-w-[58%] min-w-0 shrink truncate text-muted-foreground">
            {questionSummary}
          </span>
          <span
            className={cn(
              "min-w-0 flex-1 truncate transition-colors",
              expanded ? "text-muted-foreground/80" : "text-foreground/92",
            )}
          >
            {answerSummary}
          </span>
        </button>
        <div className="flex shrink-0 items-center gap-1.5 pl-2">
          <div
            className={cn(
              "flex items-center gap-1 transition-opacity duration-150",
              expanded
                ? "opacity-100"
                : "opacity-0 group-hover/timeline-row:opacity-100 focus-within:opacity-100",
            )}
          >
            <CopyButton
              text={copyText}
              label={t("Copy your answer")}
              iconOnly
            />
            {timeLabel ? (
              <time className="text-xs tabular-nums whitespace-nowrap text-muted-foreground/75">
                {timeLabel}
              </time>
            ) : null}
          </div>
          <button
            type="button"
            aria-label={
              expanded
                ? t("Collapse answered questions")
                : t("Expand answered questions")
            }
            aria-expanded={expanded}
            onClick={() => setExpanded((current) => !current)}
            className="flex size-5 items-center justify-center text-muted-foreground/55 transition-colors hover:text-foreground"
          >
            <ChevronRight
              aria-hidden="true"
              className={cn(
                "size-3 transition-transform duration-200",
                expanded && "rotate-90 text-muted-foreground",
              )}
            />
          </button>
        </div>
      </div>
      {expanded ? (
        <div className="ms-7.5 mt-2 mb-1.5 flex flex-col gap-3 select-text">
          {rows.map((row, index) => (
            <div key={`${row.text}:${index}`} className="flex flex-col gap-1">
              <p className="text-sm leading-relaxed whitespace-pre-wrap text-foreground/82">
                {row.text}
              </p>
              <p className="ms-3 text-sm leading-relaxed whitespace-pre-wrap text-muted-foreground">
                {row.answer ?? t("No answer")}
              </p>
            </div>
          ))}
        </div>
      ) : null}
    </article>
  );
}
