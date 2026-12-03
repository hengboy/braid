import type {
  ActionApproval,
  ActionApprovalOutcome,
  Approval,
  ApprovalOutcome,
  TrustWarning,
} from "@braid/protocol-ts";
import { Badge } from "../ui/badge";
import { Button } from "../ui/button";
import { Card, CardContent, CardHeader, CardTitle } from "../ui/card";

export type ApprovalCardProps = {
  approval: Approval;
  onRespond: (outcome: ApprovalOutcome) => void | Promise<void>;
  /** Failure the host returned for the last decision, when it rejected it. */
  error?: string | null;
};

/** Resolution label for the request's own state. */
const STATUS_LABEL: Record<Approval["status"], string> = {
  pending: "Pending",
  approved: "Approved",
  denied: "Denied",
  answered: "Answered",
  cancelled: "Cancelled",
  unknown: "Unknown",
};

/** Reason the request payload supplied, when it carried one. */
function payloadReason(payload: unknown): string | null {
  if (
    typeof payload !== "object" ||
    payload === null ||
    Array.isArray(payload)
  ) {
    return null;
  }
  const record = payload as Record<string, unknown>;
  for (const key of ["reason", "message"] as const) {
    const value = record[key];
    if (typeof value === "string" && value.trim().length > 0) {
      return value;
    }
  }
  return null;
}

/** Pretty-printed payload, or `null` when there is nothing to show. */
function payloadText(payload: unknown): string | null {
  if (payload === null || payload === undefined) {
    return null;
  }
  try {
    return JSON.stringify(payload, null, 2);
  } catch {
    return String(payload);
  }
}

/**
 * Reads the failure of one rejected decision command, which the workbench
 * command runner returns as `{ ok: false, error }`. A successful result or a
 * surface without a command runner yields `null`.
 */
export function approvalFailureMessage(result: unknown): string | null {
  if (typeof result !== "object" || result === null) {
    return null;
  }
  const record = result as Record<string, unknown>;
  if (record.ok !== false) {
    return null;
  }
  const failure = record.error;
  return failure instanceof Error && failure.message
    ? failure.message
    : "The host rejected the decision.";
}

/**
 * Human-in-the-loop tool request. The reader sees the tool, the full command,
 * the request payload and any supplied reason before deciding, inside bounded
 * scroll areas so a long request never widens the timeline. A resolved request
 * keeps its outcome visible for the turn it belongs to, and a rejected decision
 * leaves it pending with the host's error rather than a false success.
 */
export function ApprovalCard({
  approval,
  onRespond,
  error,
}: ApprovalCardProps) {
  const { tool_name: toolName, command, payload } = approval.request;
  const resolved = approval.status !== "pending";
  const reason = payloadReason(payload);
  const serialized = payloadText(payload);
  const subagentId = approval.subagent_id;
  return (
    <Card className="border-warning/60 bg-warning-surface">
      <CardHeader>
        <CardTitle>Approval required</CardTitle>
        <span className="flex flex-wrap items-center gap-1 text-xs text-muted-foreground">
          <span>{approval.kind}</span>
          {subagentId ? <Badge tone="info">Subagent {subagentId}</Badge> : null}
          <span aria-live="polite">{STATUS_LABEL[approval.status]}</span>
        </span>
      </CardHeader>
      <CardContent className="flex flex-col gap-2">
        {toolName ? (
          <p className="text-xs text-muted-foreground">Tool: {toolName}</p>
        ) : null}
        {command ? (
          <div className="flex flex-col gap-1">
            <span className="text-xs text-muted-foreground">Command</span>
            <pre className="max-h-40 overflow-auto rounded-md bg-surface px-2 py-1 font-mono text-xs text-foreground whitespace-pre-wrap">
              {command}
            </pre>
          </div>
        ) : null}
        {reason ? (
          <p className="text-xs text-foreground">
            <span className="text-muted-foreground">Reason: </span>
            {reason}
          </p>
        ) : null}
        {serialized ? (
          <div className="flex flex-col gap-1">
            <span className="text-xs text-muted-foreground">
              Request payload
            </span>
            <pre className="max-h-40 overflow-auto rounded-md bg-surface px-2 py-1 font-mono text-xs break-words text-foreground whitespace-pre-wrap">
              {serialized}
            </pre>
          </div>
        ) : null}
        {error ? (
          <p role="alert" className="text-xs text-danger">
            {error}
          </p>
        ) : null}
        <div className="flex gap-2">
          <Button
            size="sm"
            disabled={resolved}
            aria-label={
              subagentId ? `Approve ${approval.approval_id}` : undefined
            }
            onClick={() => onRespond("approved")}
          >
            Approve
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
