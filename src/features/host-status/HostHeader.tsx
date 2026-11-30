import type { HostDescriptor, ProviderHealthStatus } from "@braid/protocol-ts";
import { Inbox, Settings } from "lucide-react";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { cn } from "@/lib/utils";

export type HostHeaderProps = {
  descriptor?: HostDescriptor;
  /** Aggregated pending approval count shown on the inbox trigger. */
  pendingApprovals?: number;
  onOpenApprovals?: () => void;
  onOpenSettings?: () => void;
  /** Opens the sidebar host switcher popover; omitted when hosts cannot switch. */
  onToggleHosts?: () => void;
  /** Whether the host switcher popover is currently open. */
  hostsOpen?: boolean;
};

function healthLabel(status: ProviderHealthStatus): string {
  switch (status) {
    case "ready":
      return "Ready";
    case "not_installed":
      return "Not installed";
    case "unauthenticated":
      return "Unauthenticated";
    case "error":
      return "Error";
    default:
      return "Unknown";
  }
}

/**
 * Sidebar brand and host block: brand, the active host with its local or remote
 * kind, readiness, per-provider status dots and the inbox/settings actions.
 */
export function HostHeader({
  descriptor,
  pendingApprovals,
  onOpenApprovals,
  onOpenSettings,
  onToggleHosts,
  hostsOpen = false,
}: HostHeaderProps) {
  const providers = descriptor?.available_providers ?? [];
  const allReady =
    providers.length > 0 &&
    providers.every((provider) => provider.health.status === "ready");
  const approvalCount =
    typeof pendingApprovals === "number" && pendingApprovals > 0
      ? pendingApprovals
      : 0;

  return (
    <header className="flex flex-col gap-3 border-b border-border px-3 py-3">
      <div className="flex items-center justify-between gap-2">
        <div className="flex min-w-0 items-center gap-2">
          <span
            aria-hidden="true"
            className="flex size-6 shrink-0 items-center justify-center rounded-md border border-accent/30 bg-accent/15 text-xs font-semibold text-accent"
          >
            B
          </span>
          <span className="text-sm font-semibold tracking-tight">Braid</span>
        </div>
        {onOpenApprovals || onOpenSettings ? (
          <div className="flex items-center gap-0.5">
            {onOpenApprovals ? (
              <Button
                size="sm"
                variant="ghost"
                className="px-1.5"
                onClick={onOpenApprovals}
                aria-label={
                  approvalCount > 0
                    ? `Approvals, ${approvalCount} pending`
                    : "Approvals"
                }
              >
                <Inbox aria-hidden="true" className="size-3.5" />
                <span>Approvals</span>
                {approvalCount > 0 ? (
                  <Badge tone="info" aria-hidden="true">
                    {approvalCount}
                  </Badge>
                ) : null}
              </Button>
            ) : null}
            {onOpenSettings ? (
              <Button
                size="sm"
                variant="ghost"
                className="px-1.5"
                onClick={onOpenSettings}
                aria-label="Settings"
              >
                <Settings aria-hidden="true" className="size-3.5" />
                <span>Settings</span>
              </Button>
            ) : null}
          </div>
        ) : null}
      </div>

      <div className="flex items-start justify-between gap-2">
        <button
          type="button"
          onClick={onToggleHosts}
          disabled={!onToggleHosts}
          aria-label={`Switch host: ${descriptor ? descriptor.display_name : "Connecting"}`}
          aria-haspopup={onToggleHosts ? "dialog" : undefined}
          aria-expanded={onToggleHosts ? hostsOpen : undefined}
          className="flex min-w-0 flex-1 flex-col rounded-md text-left focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-accent disabled:cursor-default"
        >
          <span className="truncate text-sm font-medium text-foreground">
            {descriptor ? descriptor.display_name : "Connecting…"}
          </span>
          <span className="truncate text-xs text-muted-foreground">
            {descriptor
              ? descriptor.kind === "local_embedded"
                ? "Local host"
                : "Remote host"
              : "Waiting for host"}
          </span>
        </button>
        <div className="flex shrink-0 items-center gap-1">
          {descriptor ? (
            <Badge tone="neutral">
              {descriptor.kind === "local_embedded" ? "Local" : "Remote"}
            </Badge>
          ) : null}
          {descriptor ? (
            <Badge tone={allReady ? "success" : "warning"}>
              {allReady ? "Ready" : "Degraded"}
            </Badge>
          ) : (
            <Badge tone="neutral">Offline</Badge>
          )}
        </div>
      </div>

      <ul
        aria-label="Providers"
        className="flex flex-wrap items-center gap-x-3 gap-y-1"
      >
        {providers.map((provider) => {
          const ready = provider.health.status === "ready";
          return (
            <li
              key={provider.provider_id}
              className="flex min-w-0 items-center gap-1 text-xs"
            >
              <span
                aria-hidden="true"
                className={cn(
                  "size-1.5 shrink-0 rounded-full",
                  ready ? "bg-success" : "bg-warning",
                )}
              />
              <span
                className={cn(
                  "font-medium",
                  ready ? "text-foreground" : "text-muted-foreground",
                )}
              >
                {provider.display_name}
              </span>
              {!ready ? (
                <span className="truncate text-muted-foreground">
                  {healthLabel(provider.health.status)}
                </span>
              ) : null}
            </li>
          );
        })}
      </ul>
    </header>
  );
}
