import type { HostDescriptor, ProviderHealthStatus } from "@braid/protocol-ts";
import { Badge } from "@/components/ui/badge";
import { cn } from "@/lib/utils";

export type HostHeaderProps = {
  descriptor?: HostDescriptor;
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

/** Host identity and probed provider health for the active host. */
export function HostHeader({ descriptor }: HostHeaderProps) {
  const providers = descriptor?.available_providers ?? [];
  const allReady =
    providers.length > 0 &&
    providers.every((provider) => provider.health.status === "ready");

  return (
    <header className="flex flex-wrap items-center justify-between gap-3 border-b border-border bg-surface px-4 py-2">
      <div className="flex items-center gap-2">
        <span className="text-base font-semibold tracking-tight">Braid</span>
        <span className="text-xs text-muted-foreground">
          {descriptor ? descriptor.display_name : "Connecting…"}
        </span>
        {descriptor ? (
          <Badge tone="neutral">
            {descriptor.kind === "local_embedded" ? "Local" : "Remote"}
          </Badge>
        ) : null}
      </div>
      <div className="flex items-center gap-3">
        {descriptor ? (
          <Badge tone={allReady ? "success" : "warning"}>
            {allReady ? "Ready" : "Degraded"}
          </Badge>
        ) : (
          <Badge tone="neutral">Offline</Badge>
        )}
        <ul className="flex items-center gap-2" aria-label="Providers">
          {providers.map((provider) => (
            <li
              key={provider.provider_id}
              className="flex items-center gap-1 text-xs"
            >
              <span
                aria-hidden="true"
                className={cn(
                  "size-2 rounded-full",
                  provider.health.status === "ready"
                    ? "bg-success"
                    : "bg-warning",
                )}
              />
              <span className="font-medium text-foreground">
                {provider.display_name}
              </span>
              {provider.health.status !== "ready" ? (
                <span className="text-muted-foreground">
                  {healthLabel(provider.health.status)}
                </span>
              ) : null}
            </li>
          ))}
        </ul>
      </div>
    </header>
  );
}
