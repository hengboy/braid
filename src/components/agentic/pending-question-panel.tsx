import type { Approval, ApprovalDecision } from "@braid/protocol-ts";
import { Card, CardContent, CardHeader, CardTitle } from "../ui/card";
import { QuestionnaireFields } from "./questionnaire-card";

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
 * own: the timeline remains the only primary scroller of the workspace.
 */
export function PendingQuestionPanel({
  approval,
  onRespond,
  error,
}: PendingQuestionPanelProps) {
  return (
    <Card className="mb-2 border-warning/60 bg-warning-surface">
      <CardHeader>
        <CardTitle>Question from the agent</CardTitle>
        <span className="text-xs text-muted-foreground">{approval.status}</span>
      </CardHeader>
      <CardContent className="flex flex-col gap-2">
        {error ? (
          <p role="alert" className="text-xs text-danger">
            {error}
          </p>
        ) : null}
        <QuestionnaireFields approval={approval} onRespond={onRespond} />
      </CardContent>
    </Card>
  );
}
