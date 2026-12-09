import type { HostKind } from "@braid/protocol-ts";
import { Inbox } from "lucide-react";
import { Badge, type BadgeTone } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { cn } from "@/lib/utils";

/** Connection state the switcher reports for one host. */
export type HostConnectionStatus =
  | "connected"
  | "connecting"
  | "reconnecting"
  | "incompatible"
  | "offline";

/** One host row the multi-host switcher renders. */
export type HostSwitcherHost = {
  hostId: string;
  displayName: string;
  kind: Exclude<HostKind, "unknown">;
  status: HostConnectionStatus;
  /** Latest round-trip latency in milliseconds, when measured. */
  rttMs?: number;
  pendingApprovals: number;
  enabled: boolean;
  /** Registry target the row was registered with, when known. */
  baseUrl?: string;
  /** Last failed credential exchange, which keeps the peer unpooled. */
  credentialError?: string | null;
};

export type HostSwitcherProps = {
  hosts: HostSwitcherHost[];
  activeHostId?: string;
  onSelect?: (hostId: string) => void;
  onAdd?: () => void;
  onEdit?: (hostId: string) => void;
  onToggle?: (hostId: string, enabled: boolean) => void;
  onRemove?: (hostId: string) => void;
  /** Pending approvals across every connected host. */
  totalPendingApprovals?: number;
  /** Closes the panel and opens the aggregated approval inbox. */
  onOpenApprovals?: () => void;
};

const STATUS_LABELS: Record<HostConnectionStatus, string> = {
  connected: "Connected",
  connecting: "Connecting",
  reconnecting: "Reconnecting",
  incompatible: "Incompatible",
  offline: "Offline",
};

const STATUS_TONES: Record<HostConnectionStatus, BadgeTone> = {
  connected: "success",
  connecting: "warning",
  reconnecting: "warning",
  incompatible: "danger",
  offline: "neutral",
};

/**
 * Desktop-only left-bar switcher across the local embedded host and the
 * remote hosts the shell registered. Remote rows carry edit, enable/disable
 * and remove controls; the local host is fixed.
 *
 * A disabled peer and a peer whose credential exchange failed hold no usable
 * session, so their rows keep the management controls but never become the
 * active workspace.
 */
export function HostSwitcher({
  hosts,
  activeHostId,
  onSelect,
  onAdd,
  onEdit,
  onToggle,
  onRemove,
  totalPendingApprovals = 0,
  onOpenApprovals,
}: HostSwitcherProps) {
  return (
    <section
      data-testid="host-switcher"
      aria-label="Hosts"
      className="flex w-full flex-col gap-3 p-3"
    >
      <div className="flex items-center justify-between gap-3">
        <h2 className="text-[10px] font-semibold tracking-widest text-muted-foreground uppercase">
          Hosts
        </h2>
        <Button size="sm" variant="ghost" onClick={() => onAdd?.()}>
          Add remote host
        </Button>
      </div>
      <ul className="flex flex-col gap-1">
        {hosts.map((host) => {
          const remote = host.kind === "remote_headless";
          const active = host.hostId === activeHostId;
          const credentialError = host.credentialError ?? null;
          const selectable = host.enabled && credentialError === null;
          const errorId = `host-error-${host.hostId}`;
          return (
            <li
              key={host.hostId}
              className={cn(
                "flex flex-col gap-2 rounded-md px-2 py-2 transition-colors",
                active ? "bg-accent/10" : "hover:bg-surface-muted",
                !selectable && "opacity-60",
              )}
            >
              <div className="flex items-start justify-between gap-3">
                <button
                  type="button"
                  onClick={() => {
                    if (selectable) {
                      onSelect?.(host.hostId);
                    }
                  }}
                  aria-current={active ? "true" : undefined}
                  aria-disabled={selectable ? undefined : "true"}
                  aria-describedby={
                    credentialError !== null ? errorId : undefined
                  }
                  title={credentialError ?? undefined}
                  className={cn(
                    "flex min-w-0 flex-1 flex-col gap-1.5 rounded-md px-1 py-0.5 text-left",
                    !selectable && "cursor-not-allowed",
                    "focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-accent",
                  )}
                >
                  <span className="truncate text-sm font-medium text-foreground">
                    {host.displayName}
                  </span>
                  <span className="flex flex-wrap items-center gap-1.5">
                    <Badge tone={remote ? "info" : "neutral"}>
                      {remote ? "Remote" : "Local"}
                    </Badge>
                    <Badge tone={STATUS_TONES[host.status]}>
                      {STATUS_LABELS[host.status]}
                    </Badge>
                    {host.rttMs !== undefined ? (
                      <span className="text-xs text-muted-foreground">
                        {host.rttMs} ms
                      </span>
                    ) : null}
                  </span>
                </button>
                {host.pendingApprovals > 0 ? (
                  <Badge tone="warning">{host.pendingApprovals} pending</Badge>
                ) : null}
              </div>
              {!host.enabled ? (
                <p className="text-xs text-muted-foreground">
                  Disabled. Enable this host to use it again.
                </p>
              ) : null}
              {host.status === "incompatible" ? (
                <p className="text-xs text-warning">
                  Upgrade this host to match the workbench version.
                </p>
              ) : null}
              {remote ? (
                <div className="flex flex-wrap items-center gap-1">
                  <Button
                    size="sm"
                    variant="ghost"
                    aria-label={`Edit ${host.displayName}`}
                    onClick={() => onEdit?.(host.hostId)}
                  >
                    Edit
                  </Button>
                  <Button
                    size="sm"
                    variant="ghost"
                    aria-label={`${host.enabled ? "Disable" : "Enable"} ${host.displayName}`}
                    onClick={() => onToggle?.(host.hostId, !host.enabled)}
                  >
                    {host.enabled ? "Disable" : "Enable"}
                  </Button>
                  <Button
                    size="sm"
                    variant="ghost"
                    aria-label={`Remove ${host.displayName}`}
                    onClick={() => onRemove?.(host.hostId)}
                  >
                    Remove
                  </Button>
                </div>
              ) : null}
            </li>
          );
        })}
      </ul>
      {hosts.some((host) => (host.credentialError ?? null) !== null) ? (
        <fieldset className="flex flex-col gap-1 border-0 p-0">
          <legend className="px-1 text-xs text-muted-foreground">
            Connection errors
          </legend>
          {hosts.map((host) =>
            (host.credentialError ?? null) !== null ? (
              <p
                key={host.hostId}
                id={`host-error-${host.hostId}`}
                className="rounded-md border border-danger/40 bg-danger-surface px-2 py-1 text-xs text-danger"
              >
                {host.displayName}: {host.credentialError}
              </p>
            ) : null,
          )}
        </fieldset>
      ) : null}
      <div className="border-t border-border pt-2">
        <Button
          size="sm"
          variant="ghost"
          className="w-full justify-start"
          aria-label={
            totalPendingApprovals > 0
              ? `Approvals, ${totalPendingApprovals} pending`
              : "Approvals"
          }
          onClick={() => onOpenApprovals?.()}
        >
          <Inbox aria-hidden="true" className="size-3.5" />
          <span>Approvals</span>
          {totalPendingApprovals > 0 ? (
            <Badge tone="warning" aria-hidden="true">
              {totalPendingApprovals}
            </Badge>
          ) : null}
        </Button>
      </div>
    </section>
  );
}
