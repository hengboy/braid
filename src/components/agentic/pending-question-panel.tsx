import type { Approval, ApprovalDecision } from "@braid/protocol-ts";
import { ChevronDown, MessageCircleQuestion } from "lucide-react";
import { useId, useState } from "react";
import { useT } from "../../lib/i18n";
import { cn } from "../../lib/utils";
import { QuestionnaireFields, readQuestionnaire } from "./questionnaire-card";

export type PendingQuestionPanelProps = {
  approval: Approval;
  /** Receives the ordered answers once every required field is filled. */
  onRespond: (decision: ApprovalDecision) => void;
  /** Failure the host returned for the last answer, when it rejected it. */
  error?: string | null;
};

/**
 * Sticky question surface above the composer. A pending `user_input_question`
 * renders here and nowhere else, so the answer stays reachable while the
 * reader scrolls the conversation. The panel owns no scroll container of its
 * own: the timeline remains the only primary scroller of the workspace. It is
 * worded as the agent talking to the reader, and it renders one question step
 * at a time so a multi-question request never becomes a long form.
 */
export function PendingQuestionPanel({
  approval,
  onRespond,
  error,
}: PendingQuestionPanelProps) {
  const t = useT();
  const [collapsed, setCollapsed] = useState(false);
  const bodyId = useId();
  const { fields } = readQuestionnaire(approval, t);
  const questionSummary = fields.map((field) => field.text).join(" · ");
  const toggleLabel = collapsed
    ? t("Expand question panel")
    : t("Collapse question panel");
  return (
    <section
      aria-label={t("Question from the agent")}
      className="mx-auto mb-2 flex w-full max-w-3xl flex-col gap-2 rounded-card border border-accent/35 bg-surface-raised p-3"
    >
      <div className="flex items-center gap-2">
        <MessageCircleQuestion
          aria-hidden="true"
          className="size-4 shrink-0 text-accent"
        />
        <span className="shrink-0 text-xs font-medium text-foreground">
          {t("The agent has a question")}
        </span>
        {fields.length > 1 ? (
          <span className="shrink-0 text-2xs text-muted-foreground">
            {t("Answer one question at a time")}
          </span>
        ) : null}
        {collapsed && questionSummary ? (
          <span
            title={questionSummary}
            className="min-w-0 flex-1 truncate text-xs text-muted-foreground"
          >
            {questionSummary}
          </span>
        ) : null}
        <button
          type="button"
          data-question-panel-toggle=""
          aria-label={toggleLabel}
          aria-expanded={!collapsed}
          aria-controls={bodyId}
          title={toggleLabel}
          onClick={() => setCollapsed((current) => !current)}
          className="ml-auto flex size-5 shrink-0 items-center justify-center rounded text-muted-foreground/60 transition-colors hover:text-foreground focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus"
        >
          <ChevronDown
            aria-hidden="true"
            className={cn(
              "size-3.5 transition-transform duration-200",
              collapsed && "-rotate-90",
            )}
          />
        </button>
      </div>
      {error ? (
        <p role="alert" className="text-xs text-danger">
          {error}
        </p>
      ) : null}
      <div id={bodyId} hidden={collapsed}>
        <QuestionnaireFields approval={approval} onRespond={onRespond} />
      </div>
    </section>
  );
}
