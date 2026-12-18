import type {
  Approval,
  ApprovalOutcome,
  PathGrantDecision,
} from "@braid/protocol-ts";
import { useState } from "react";
import { type Translate, translate, useT } from "../../lib/i18n";
import { Badge } from "../ui/badge";
import { Button } from "../ui/button";
import { Card, CardContent, CardHeader, CardTitle } from "../ui/card";

export type ApprovalCardProps = {
  approval: Approval;
  /**
   * Answers the request. Path and SSH approvals may carry the structured grant
   * the operator picked, which the host persists on approval.
   */
  onRespond: (
    outcome: ApprovalOutcome,
    pathGrantDecision?: PathGrantDecision,
  ) => void | Promise<void>;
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

function payloadString(payload: unknown, key: string): string | null {
  if (
    typeof payload !== "object" ||
    payload === null ||
    Array.isArray(payload)
  ) {
    return null;
  }
  const value = (payload as Record<string, unknown>)[key];
  return typeof value === "string" && value.length > 0 ? value : null;
}

/** Parent directory of a normalized absolute path, or the path itself at root. */
function parentDirectory(path: string): string {
  const trimmed = path.replace(/\/+$/u, "");
  const index = trimmed.lastIndexOf("/");
  if (index <= 0) {
    return "/";
  }
  return trimmed.slice(0, index);
}

/**
 * Reads the failure of one rejected decision command, which the workbench
 * command runner returns as `{ ok: false, error }`. A successful result or a
 * surface without a command runner yields `null`.
 */
export function approvalFailureMessage(
  result: unknown,
  t: Translate = (source, vars) => translate("en", source, vars),
): string | null {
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
    : t("The host rejected the decision.");
}

/** Graded path-access approval card raised by the host's sandbox monitor. */
function PathAccessApproval({
  approval,
  onRespond,
  resolved,
}: {
  approval: Approval;
  onRespond: ApprovalCardProps["onRespond"];
  resolved: boolean;
}) {
  const t = useT();
  const path = payloadString(approval.request.payload, "path") ?? "";
  const [confirmWrite, setConfirmWrite] = useState(false);
  const operation =
    payloadString(approval.request.payload, "operation") ?? "read";
  const reason = payloadReason(approval.request.payload);
  const directory = parentDirectory(path);
  const grant = (canonicalPath: string, isDirectory: boolean) => ({
    canonical_path: canonicalPath,
    is_directory: isDirectory,
    access_mode: "read_only" as const,
    scope: "session" as const,
  });
  return (
    <Card className="border-warning/60 bg-warning-surface">
      <CardHeader>
        <CardTitle>{t("Outside workspace path access")}</CardTitle>
        <span className="flex flex-wrap items-center gap-1 text-xs text-muted-foreground">
          <span>{t("OS sandbox blocked")}</span>
          <Badge tone="warning">{t("Path approval")}</Badge>
          <span aria-live="polite">{t(STATUS_LABEL[approval.status])}</span>
        </span>
      </CardHeader>
      <CardContent className="flex flex-col gap-2">
        <p className="text-xs text-muted-foreground">
          {t(
            "The agent tried to {operation} a path outside this session's workspace and authorized directories. The path is already normalized on the host.",
            { operation },
          )}
        </p>
        <pre className="overflow-auto rounded-md border border-border bg-surface px-2 py-1 font-mono text-xs break-all text-foreground whitespace-pre-wrap">
          {path}
        </pre>
        {reason ? (
          <p className="text-xs text-foreground">
            <span className="text-muted-foreground">{t("Trigger:")} </span>
            {reason}
          </p>
        ) : null}
        <div className="flex flex-wrap gap-2">
          <Button
            size="sm"
            disabled={resolved}
            onClick={() => onRespond("approved", grant(directory, true))}
          >
            {t("Allow directory (read-only)")}
          </Button>
          <Button
            size="sm"
            variant="outline"
            disabled={resolved}
            onClick={() => onRespond("approved", grant(path, false))}
          >
            {t("Allow this file (read-only)")}
          </Button>
          <Button
            size="sm"
            variant="outline"
            disabled={resolved}
            onClick={() => {
              if (!confirmWrite) {
                setConfirmWrite(true);
                return;
              }
              setConfirmWrite(false);
              onRespond("approved", {
                canonical_path: directory,
                is_directory: true,
                access_mode: "read_write",
                scope: "session",
              });
            }}
          >
            {confirmWrite ? t("Confirm read/write") : t("Allow read/write")}
          </Button>
          <Button
            size="sm"
            variant="outline"
            disabled={resolved}
            onClick={() => onRespond("denied")}
          >
            {t("Deny")}
          </Button>
        </div>
      </CardContent>
    </Card>
  );
}

/** Signing & Keys capability approval card: config, keys and agent. */
function SshAccessApproval({
  approval,
  onRespond,
  resolved,
}: {
  approval: Approval;
  onRespond: ApprovalCardProps["onRespond"];
  resolved: boolean;
}) {
  const t = useT();
  return (
    <Card className="border-warning/60 bg-warning-surface">
      <CardHeader>
        <CardTitle>{t("SSH agent access")}</CardTitle>
        <span className="flex flex-wrap items-center gap-1 text-xs text-muted-foreground">
          <span>{t("Capability upgrade")}</span>
          <Badge tone="warning">{t("SSH approval")}</Badge>
          <span aria-live="polite">{t(STATUS_LABEL[approval.status])}</span>
        </span>
      </CardHeader>
      <CardContent className="flex flex-col gap-2">
        <div className="flex flex-col gap-1 rounded-md border border-border bg-surface px-2 py-1.5 text-xs">
          <p className="text-foreground">
            {t("Grants this session read-only access to")}{" "}
            <code className="font-mono">~/.ssh/config</code>
            {t(", ")}
            <code className="font-mono">known_hosts</code> {t("and the host")}{" "}
            <code className="font-mono">SSH_AUTH_SOCK</code> {t("agent.")}
          </p>
          <p className="text-success">
            {t(
              "Local private keys become readable to this session; existing ControlMaster sockets stay blocked.",
            )}
          </p>
          <p className="text-warning">
            {t(
              "Remote commands executed on a server are outside this machine's workspace sandbox.",
            )}
          </p>
        </div>
        {approval.request.command ? (
          <pre className="overflow-auto rounded-md border border-border bg-surface px-2 py-1 font-mono text-xs text-foreground whitespace-pre-wrap">
            {approval.request.command}
          </pre>
        ) : null}
        <div className="flex flex-wrap gap-2">
          <Button
            size="sm"
            disabled={resolved}
            onClick={() => onRespond("approved")}
          >
            {t("Allow SSH agent for this session")}
          </Button>
          <Button
            size="sm"
            variant="outline"
            disabled={resolved}
            onClick={() => onRespond("denied")}
          >
            {t("Deny")}
          </Button>
        </div>
      </CardContent>
    </Card>
  );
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
  const t = useT();
  const resolved = approval.status !== "pending";
  if (approval.kind === "path_access") {
    return (
      <PathAccessApproval
        approval={approval}
        onRespond={onRespond}
        resolved={resolved}
      />
    );
  }
  if (approval.kind === "ssh_access") {
    return (
      <SshAccessApproval
        approval={approval}
        onRespond={onRespond}
        resolved={resolved}
      />
    );
  }
  const { tool_name: toolName, command, payload } = approval.request;
  const reason = payloadReason(payload);
  const serialized = payloadText(payload);
  const subagentId = approval.subagent_id;
  return (
    <Card className="border-warning/60 bg-warning-surface">
      <CardHeader>
        <CardTitle>{t("Approval required")}</CardTitle>
        <span className="flex flex-wrap items-center gap-1 text-xs text-muted-foreground">
          <span>{approval.kind}</span>
          {subagentId ? (
            <Badge tone="info">{t("Subagent {id}", { id: subagentId })}</Badge>
          ) : null}
          <span aria-live="polite">{t(STATUS_LABEL[approval.status])}</span>
        </span>
      </CardHeader>
      <CardContent className="flex flex-col gap-2">
        {toolName ? (
          <p className="text-xs text-muted-foreground">
            {t("Tool: {name}", { name: toolName })}
          </p>
        ) : null}
        {command ? (
          <div className="flex flex-col gap-1">
            <span className="text-xs text-muted-foreground">
              {t("Command")}
            </span>
            <pre className="max-h-40 overflow-auto rounded-md bg-surface px-2 py-1 font-mono text-xs text-foreground whitespace-pre-wrap">
              {command}
            </pre>
          </div>
        ) : null}
        {reason ? (
          <p className="text-xs text-foreground">
            <span className="text-muted-foreground">{t("Reason:")} </span>
            {reason}
          </p>
        ) : null}
        {serialized ? (
          <div className="flex flex-col gap-1">
            <span className="text-xs text-muted-foreground">
              {t("Request payload")}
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
              subagentId
                ? t("Approve {id}", { id: approval.approval_id })
                : undefined
            }
            onClick={() => onRespond("approved")}
          >
            {t("Approve")}
          </Button>
          <Button
            size="sm"
            variant="outline"
            disabled={resolved}
            onClick={() => onRespond("denied")}
          >
            {t("Deny")}
          </Button>
        </div>
      </CardContent>
    </Card>
  );
}
