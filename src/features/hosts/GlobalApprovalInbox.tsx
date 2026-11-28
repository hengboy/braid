import type { Approval } from "@braid/protocol-ts";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";

/** One pending approval together with the host that reported it. */
export type HostApprovalItem = {
  hostId: string;
  approval: Approval;
};

export type GlobalApprovalInboxProps = {
  approvals: HostApprovalItem[];
  onApprove?: (item: HostApprovalItem) => void;
  onReject?: (item: HostApprovalItem) => void;
  onJump?: (item: HostApprovalItem) => void;
};

/**
 * Cross-host pending approval inbox. Each row names its host and hands the
 * whole item back to the caller, so the action reaches the owning host.
 */
export function GlobalApprovalInbox({
  approvals,
  onApprove,
  onReject,
  onJump,
}: GlobalApprovalInboxProps) {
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
          {approvals.length} approvals
        </span>
      </div>
      {approvals.length === 0 ? (
        <p className="text-xs text-muted-foreground">No pending approvals.</p>
      ) : (
        <ul className="flex flex-col gap-2">
          {approvals.map((item) => (
            <li
              key={`${item.hostId}:${item.approval.approval_id}`}
              className="flex flex-wrap items-center justify-between gap-2 rounded-md border border-border p-2"
            >
              <div className="flex min-w-0 flex-col gap-1">
                <Badge tone="info">{item.hostId}</Badge>
                <span className="truncate text-xs text-muted-foreground">
                  {item.approval.kind} · {item.approval.approval_id}
                </span>
              </div>
              <div className="flex flex-wrap items-center gap-1">
                <Button
                  size="sm"
                  onClick={() => onApprove?.(item)}
                  aria-label={`Approve ${item.approval.approval_id}`}
                >
                  Approve
                </Button>
                <Button
                  size="sm"
                  variant="secondary"
                  onClick={() => onReject?.(item)}
                  aria-label={`Reject ${item.approval.approval_id}`}
                >
                  Reject
                </Button>
                <Button
                  size="sm"
                  variant="ghost"
                  onClick={() => onJump?.(item)}
                  aria-label={`Jump ${item.approval.approval_id}`}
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
