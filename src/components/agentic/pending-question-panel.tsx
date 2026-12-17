import type { Approval, ApprovalDecision } from "@braid/protocol-ts";
import { MessageCircleQuestion } from "lucide-react";
import { useT } from "../../lib/i18n";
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
  const { fields } = readQuestionnaire(approval, t);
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
        <span className="text-xs font-medium text-foreground">
          {t("The agent has a question")}
        </span>
        {fields.length > 1 ? (
          <span className="text-2xs text-muted-foreground">
            {t("Answer one question at a time")}
          </span>
        ) : null}
      </div>
      {error ? (
        <p role="alert" className="text-xs text-danger">
          {error}
        </p>
      ) : null}
      <QuestionnaireFields approval={approval} onRespond={onRespond} />
    </section>
  );
}
