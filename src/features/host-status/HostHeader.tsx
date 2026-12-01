import type { HostDescriptor } from "@braid/protocol-ts";
import { Monitor } from "lucide-react";
import { cn } from "@/lib/utils";

export type HostHeaderProps = {
  descriptor?: HostDescriptor;
};

/**
 * Sidebar brand and host identity row. It names the workbench and summarises
 * the active host with a readiness dot; provider names stay out of the
 * sidebar, so the host identity is the only thing this row reports.
 */
export function HostHeader({ descriptor }: HostHeaderProps) {
  const allReady = (descriptor?.available_providers ?? []).every(
    (provider) => provider.health.status === "ready",
  );
  const hostKind = descriptor?.kind === "local_embedded" ? "Local" : "Remote";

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
      <div className="flex min-w-0 items-center gap-1.5 rounded-full border border-border bg-surface-muted/60 px-2 py-1">
        <Monitor
          aria-hidden="true"
          className="size-3.5 shrink-0 text-muted-foreground"
        />
        <span className="min-w-0 max-w-28 truncate text-xs text-foreground">
          {descriptor ? descriptor.display_name : "Connecting…"}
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
      </div>
    </header>
  );
}
