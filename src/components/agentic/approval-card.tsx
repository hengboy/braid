import type {
  ActionApproval,
  ActionApprovalOutcome,
  Approval,
  ApprovalOutcome,
  TrustWarning,
} from "@braid/protocol-ts";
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

export type QuickActionApprovalCardProps = {
  approval: ActionApproval;
  /** Trust warnings reported for the action behind this approval. */
  warnings?: TrustWarning[];
  onRespond: (outcome: ActionApprovalOutcome) => void;
};

/**
 * Persisted approval of one workspace Quick Action. The host only executes the
 * exact commands whose canonical SHA-256 the reader confirms here, so the card
 * always shows the digest next to the three decisions.
 */
export function QuickActionApprovalCard({
  approval,
  warnings,
  onRespond,
}: QuickActionApprovalCardProps) {
  const resolved = approval.status !== "pending";
  return (
    <Card className="border-warning/60 bg-warning-surface">
      <CardHeader>
        <CardTitle>Quick Action approval</CardTitle>
        <span className="text-xs text-muted-foreground">{approval.status}</span>
      </CardHeader>
      <CardContent className="flex flex-col gap-2">
        {warnings && warnings.length > 0 ? (
          <ul className="flex flex-col gap-1">
            {warnings.map((warning) => (
              <li
                key={`${warning.action_id}-${warning.message}`}
                className="rounded-md bg-warning-surface px-2 py-1 text-xs text-warning"
              >
                {warning.message}
              </li>
            ))}
          </ul>
        ) : null}
        <ul className="flex flex-col gap-1">
          {approval.canonical_commands.map((command) => (
            <li key={command}>
              <code className="block overflow-auto rounded-md bg-surface px-2 py-1 font-mono text-xs text-foreground">
                {command}
              </code>
            </li>
          ))}
        </ul>
        <p className="font-mono text-xs break-all text-muted-foreground">
          SHA-256 {approval.command_sha256}
        </p>
        <div className="flex flex-wrap gap-2">
          <Button
            size="sm"
            disabled={resolved}
            onClick={() => onRespond("allow_once")}
          >
            Run once
          </Button>
          <Button
            size="sm"
            variant="secondary"
            disabled={resolved}
            onClick={() => onRespond("trust_always")}
          >
            Always trust
          </Button>
          <Button
            size="sm"
            variant="outline"
            disabled={resolved}
            onClick={() => onRespond("denied")}
          >
            Deny
          </Button>
        </div>
      </CardContent>
    </Card>
  );
}

export type TrustWarningListProps = {
  warnings: TrustWarning[];
};

/** Banners for untrusted or changed workspace action configurations. */
export function TrustWarningList({ warnings }: TrustWarningListProps) {
  if (warnings.length === 0) {
    return null;
  }
  return (
    <ul className="flex flex-col gap-1" aria-label="Trust warnings">
      {warnings.map((warning) => (
        <li
          key={`${warning.action_id}-${warning.message}`}
          className="rounded-md border border-warning/60 bg-warning-surface px-2 py-1 text-xs text-warning"
        >
          {warning.message}
        </li>
      ))}
    </ul>
  );
}
