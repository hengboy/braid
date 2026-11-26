import type { Approval, ApprovalOutcome } from "@braid/protocol-ts";
import { Button } from "../ui/button";
import { Card, CardContent, CardHeader, CardTitle } from "../ui/card";

export type ApprovalCardProps = {
  approval: Approval;
  onRespond: (outcome: ApprovalOutcome) => void;
};

/** Pending human-in-the-loop request with approve and deny actions. */
export function ApprovalCard({ approval, onRespond }: ApprovalCardProps) {
  const { tool_name: toolName, command } = approval.request;
  return (
    <Card className="border-warning/60 bg-warning-surface">
      <CardHeader>
        <CardTitle>Approval required</CardTitle>
        <span className="text-xs text-muted-foreground">{approval.kind}</span>
      </CardHeader>
      <CardContent className="flex flex-col gap-2">
        {toolName ? (
          <p className="text-xs text-muted-foreground">Tool: {toolName}</p>
        ) : null}
        {command ? (
          <pre className="overflow-auto rounded-md bg-surface px-2 py-1 font-mono text-xs text-foreground">
            {command}
          </pre>
        ) : null}
        <div className="flex gap-2">
          <Button size="sm" onClick={() => onRespond("approved")}>
            Approve
          </Button>
          <Button
            size="sm"
            variant="outline"
            onClick={() => onRespond("denied")}
          >
            Deny
          </Button>
        </div>
      </CardContent>
    </Card>
  );
}
