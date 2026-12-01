import type { HostDescriptor } from "@braid/protocol-ts";
import { ChevronDown, Monitor } from "lucide-react";
import { Badge } from "@/components/ui/badge";
import { cn } from "@/lib/utils";

export type HostHeaderProps = {
  descriptor?: HostDescriptor;
  /** Turns the capsule into the host-switch trigger in desktop multi-host mode. */
  interactive?: boolean;
  /** Whether the switcher panel is open, mirrored into `aria-expanded`. */
  open?: boolean;
  /** Pending approvals across every connected host. */
  pendingApprovals?: number;
  onToggleHosts?: () => void;
};

/**
 * Sidebar brand and host identity row. It names the workbench and summarises
 * the active host with a readiness dot; provider names stay out of the
 * sidebar, so the host identity is the only thing this row reports. In desktop
 * multi-host mode the capsule is the trigger for the host switcher.
 */
export function HostHeader({
  descriptor,
  interactive = false,
  open = false,
  pendingApprovals = 0,
  onToggleHosts,
}: HostHeaderProps) {
  const allReady = (descriptor?.available_providers ?? []).every(
    (provider) => provider.health.status === "ready",
  );
  const hostKind = descriptor?.kind === "local_embedded" ? "Local" : "Remote";
  const displayName = descriptor ? descriptor.display_name : "Connecting…";

  const capsule = (
    <>
      <Monitor
        aria-hidden="true"
        className="size-3.5 shrink-0 text-muted-foreground"
      />
      <span className="min-w-0 max-w-28 truncate text-xs text-foreground">
        {displayName}
      </span>
      {descriptor ? (
        <>
          <span className="sr-only">{hostKind}</span>
          <span
            aria-hidden="true"
            data-testid="host-readiness-dot"
            className={cn(
              "size-1.5 shrink-0 rounded-full",
              allReady ? "bg-success" : "bg-warning",
            )}
          />
          <span
            className={cn(
              "text-[0.65rem] font-medium",
              allReady ? "text-success" : "text-warning",
            )}
          >
            {allReady ? "Ready" : "Degraded"}
          </span>
        </>
      ) : (
        <span className="text-[0.65rem] font-medium text-muted-foreground">
          Offline
        </span>
      )}
      {interactive ? (
        <>
          {pendingApprovals > 0 ? (
            <Badge
              tone="warning"
              aria-hidden="true"
              className="px-1.5 py-0 text-[0.6rem]"
            >
              {pendingApprovals}
            </Badge>
          ) : null}
          <ChevronDown
            aria-hidden="true"
            className={cn(
              "size-3 shrink-0 text-muted-foreground transition-transform",
              open && "rotate-180",
            )}
          />
        </>
      ) : null}
    </>
  );

  const capsuleClass =
    "flex min-w-0 items-center gap-1.5 rounded-full border border-border bg-surface-muted/60 px-2 py-1";

  return (
    <header className="flex items-center justify-between gap-2 px-3 py-3">
      <div className="flex min-w-0 items-center gap-2">
        <img
          src="/favicon.svg"
          alt="Braid"
          className="size-[18px] shrink-0 invert opacity-80"
        />
        <span className="text-sm font-semibold tracking-tight">Braid</span>
      </div>
      {interactive ? (
        <button
          type="button"
          aria-label={`Switch host: ${displayName}`}
          aria-haspopup="dialog"
          aria-expanded={open}
          onClick={onToggleHosts}
          className={cn(
            capsuleClass,
            "transition-colors hover:border-border-strong focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus",
          )}
        >
          {capsule}
        </button>
      ) : (
        <div className={capsuleClass}>{capsule}</div>
      )}
    </header>
  );
}
