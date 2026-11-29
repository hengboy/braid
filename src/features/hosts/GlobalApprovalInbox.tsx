import type {
  ActionApproval,
  ActionApprovalOutcome,
  Approval,
  ApprovalDecision,
} from "@braid/protocol-ts";
import { QuestionnaireCard } from "@/components/agentic/questionnaire-card";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";

/** One pending approval together with the host that reported it. */
export type HostApprovalItem = {
  hostId: string;
  /** Display name of the reporting host, when the caller knows it. */
  hostName?: string;
  approval: Approval;
};

/** One pending Quick Action approval together with its host. */
export type HostActionApprovalItem = {
  hostId: string;
  /** Display name of the reporting host, when the caller knows it. */
  hostName?: string;
  approval: ActionApproval;
};

/** One thread waiting for provider authentication, with its host. */
export type HostAuthRequirementItem = {
  hostId: string;
  /** Display name of the reporting host, when the caller knows it. */
  hostName?: string;
  threadId: string;
};

/**
 * Where a blocked item lives. A jump names the host it belongs to and the
 * thread or workspace to open there, so the caller can switch hosts first and
 * resolve the selection once that host's projects and threads arrive.
 */
export type InboxJumpTarget = {
  hostId: string;
  hostName?: string;
  /** Thread the blocked work belongs to, when the blocker names one. */
  threadId?: string | null;
  /** Workspace whose first thread is selected when no thread is named. */
  workspaceId?: string | null;
  /** Approval that triggered the jump. */
  approvalId?: string;
  /** Drawer tab the target opens once it is selected. */
  tab?: "quick-actions";
};

export type GlobalApprovalInboxProps = {
  approvals?: HostApprovalItem[];
  actionApprovals?: HostActionApprovalItem[];
  authRequiredThreads?: HostAuthRequirementItem[];
  onApprove?: (item: HostApprovalItem) => void;
  onReject?: (item: HostApprovalItem) => void;
  /** Receives a typed or picked answer for a `user_input_question`. */
  onAnswer?: (item: HostApprovalItem, decision: ApprovalDecision) => void;
  onActionApproval?: (
    item: HostActionApprovalItem,
    outcome: ActionApprovalOutcome,
  ) => void;
  onJump?: (target: InboxJumpTarget) => void;
};

const ROW_CLASS =
  "flex flex-wrap items-start justify-between gap-2 rounded-md border border-border p-2";

/** Host display name and id every blocker row starts with. */
function HostIdentity({
  hostId,
  hostName,
}: {
  hostId: string;
  hostName?: string;
}) {
  return (
    <span className="flex min-w-0 flex-wrap items-center gap-1">
      {hostName ? (
        <span className="truncate text-sm font-medium text-foreground">
          {hostName}
        </span>
      ) : null}
      <Badge tone="info">{hostId}</Badge>
    </span>
  );
}

/**
 * Cross-host inbox of everything currently blocking agent work: tool
 * approvals, Quick Action approvals and threads that need provider
 * authentication. Every row names its host, routes its decision back to that
 * host and offers a jump that survives the switch to a peer whose projects and
 * threads have not loaded yet.
 */
export function GlobalApprovalInbox({
  approvals = [],
  actionApprovals = [],
  authRequiredThreads = [],
  onApprove,
  onReject,
  onAnswer,
  onActionApproval,
  onJump,
}: GlobalApprovalInboxProps) {
  // `auth_required` is a blocker but not an approval, so the header counts only
  // the two approval kinds, matching the tray badge and per-host badges.
  const pendingApprovals = approvals.length + actionApprovals.length;
  const empty = pendingApprovals === 0 && authRequiredThreads.length === 0;

  return (
    <section
      aria-label="Approval inbox"
      className="flex flex-col gap-2 rounded-card border border-border bg-surface p-3"
    >
      <div className="flex items-center justify-between gap-2">
        <h2 className="text-sm font-semibold text-foreground">
          Approval inbox
        </h2>
        <span className="text-xs text-muted-foreground">
          {pendingApprovals} approvals
        </span>
      </div>
      {empty ? (
        <p className="text-xs text-muted-foreground">No pending approvals.</p>
      ) : (
        <ul className="flex flex-col gap-2">
          {approvals.map((item) => {
            const { approval } = item;
            const question = approval.kind === "user_input_question";
            return (
              <li
                key={`tool:${item.hostId}:${approval.approval_id}`}
                className={ROW_CLASS}
              >
                <div className="flex min-w-0 flex-col gap-1">
                  <HostIdentity hostId={item.hostId} hostName={item.hostName} />
                  <span className="truncate text-xs text-muted-foreground">
                    {approval.kind} · {approval.approval_id}
                  </span>
                  {approval.request.tool_name ? (
                    <span className="text-xs text-muted-foreground">
                      Tool: {approval.request.tool_name}
                    </span>
                  ) : null}
                  {approval.request.command ? (
                    <pre className="overflow-auto rounded-md bg-surface px-2 py-1 font-mono text-xs text-foreground">
                      {approval.request.command}
                    </pre>
                  ) : null}
                  {question ? (
                    <QuestionnaireCard
                      approval={approval}
                      onRespond={(decision) => onAnswer?.(item, decision)}
                    />
                  ) : null}
                </div>
                <div className="flex flex-wrap items-center gap-1">
                  {question ? null : (
                    <Button
                      size="sm"
                      onClick={() => onApprove?.(item)}
                      aria-label={`Approve ${approval.approval_id}`}
                    >
                      Approve
                    </Button>
                  )}
                  <Button
                    size="sm"
                    variant="secondary"
                    onClick={() => onReject?.(item)}
                    aria-label={`Reject ${approval.approval_id}`}
                  >
                    Reject
                  </Button>
                  <Button
                    size="sm"
                    variant="ghost"
                    onClick={() =>
                      onJump?.({
                        hostId: item.hostId,
                        hostName: item.hostName,
                        threadId: approval.thread_id,
                        approvalId: approval.approval_id,
                      })
                    }
                    aria-label={`Jump ${approval.approval_id}`}
                  >
                    Jump
                  </Button>
                </div>
              </li>
            );
          })}
          {actionApprovals.map((item) => {
            const { approval } = item;
            const threadId = approval.thread_id ?? null;
            return (
              <li
                key={`action:${item.hostId}:${approval.approval_id}`}
                className={ROW_CLASS}
              >
                <div className="flex min-w-0 flex-col gap-1">
                  <HostIdentity hostId={item.hostId} hostName={item.hostName} />
                  <span className="truncate text-xs text-muted-foreground">
                    Quick Action approval · {approval.action_id}
                  </span>
                  <div className="flex flex-col gap-1">
                    {approval.canonical_commands.map((command) => (
                      <code
                        key={command}
                        className="block overflow-auto rounded-md bg-surface px-2 py-1 font-mono text-xs text-foreground"
                      >
                        {command}
                      </code>
                    ))}
                  </div>
                  <p className="font-mono text-xs break-all text-muted-foreground">
                    SHA-256 {approval.command_sha256}
                  </p>
                </div>
                <div className="flex flex-wrap items-center gap-1">
                  <Button
                    size="sm"
                    onClick={() => onActionApproval?.(item, "allow_once")}
                    aria-label={`Run once ${approval.approval_id}`}
                  >
                    Run once
                  </Button>
                  <Button
                    size="sm"
                    variant="secondary"
                    onClick={() => onActionApproval?.(item, "trust_always")}
                    aria-label={`Always trust ${approval.approval_id}`}
                  >
                    Always trust
                  </Button>
                  <Button
                    size="sm"
                    variant="outline"
                    onClick={() => onActionApproval?.(item, "denied")}
                    aria-label={`Deny ${approval.approval_id}`}
                  >
                    Deny
                  </Button>
                  <Button
                    size="sm"
                    variant="ghost"
                    onClick={() =>
                      onJump?.({
                        hostId: item.hostId,
                        hostName: item.hostName,
                        threadId,
                        workspaceId: approval.workspace_id,
                        approvalId: approval.approval_id,
                        // A workspace-wide action has no thread to select, so
                        // the jump lands on the Quick Actions tab instead.
                        tab: threadId ? undefined : "quick-actions",
                      })
                    }
                    aria-label={`Jump ${approval.approval_id}`}
                  >
                    Jump
                  </Button>
                </div>
              </li>
            );
          })}
          {authRequiredThreads.map((item) => (
            <li
              key={`auth:${item.hostId}:${item.threadId}`}
              className={ROW_CLASS}
            >
              <div className="flex min-w-0 flex-col gap-1">
                <HostIdentity hostId={item.hostId} hostName={item.hostName} />
                <span className="flex flex-wrap items-center gap-1 text-xs text-muted-foreground">
                  <Badge tone="danger">auth_required</Badge>
                  <span className="truncate">{item.threadId}</span>
                </span>
                <p className="text-xs text-muted-foreground">
                  Authentication required before this thread can continue.
                </p>
              </div>
              <div className="flex flex-wrap items-center gap-1">
                <Button
                  size="sm"
                  variant="ghost"
                  onClick={() =>
                    onJump?.({
                      hostId: item.hostId,
                      hostName: item.hostName,
                      threadId: item.threadId,
                    })
                  }
                  aria-label={`Jump ${item.threadId}`}
                >
                  Jump
                </Button>
              </div>
            </li>
          ))}
        </ul>
      )}
    </section>
  );
}
