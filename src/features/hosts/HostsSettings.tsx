import type { HostDescriptor } from "@braid/protocol-ts";
import { AlertTriangle, Monitor, Plus, Server } from "lucide-react";
import { Badge, type BadgeTone } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { useT } from "@/lib/i18n";
import { cn } from "@/lib/utils";
import type { HostSwitcherHost } from "./HostSwitcher";

export type HostsSettingsPanelProps = {
  descriptor?: HostDescriptor | null;
  hosts?: readonly HostSwitcherHost[];
  activeHostId?: string;
  onAddHost?: () => void;
  onEditHost?: (hostId: string) => void;
  onToggleHost?: (hostId: string, enabled: boolean) => void;
  onRemoveHost?: (hostId: string) => void;
};

const STATUS_BADGES: Record<
  HostSwitcherHost["status"],
  { label: string; tone: BadgeTone }
> = {
  connected: { label: "Connected", tone: "success" },
  connecting: { label: "Connecting", tone: "warning" },
  reconnecting: { label: "Reconnecting", tone: "warning" },
  incompatible: { label: "Incompatible", tone: "danger" },
  offline: { label: "Offline", tone: "neutral" },
};

function hostStatusBadge(host: HostSwitcherHost): {
  label: string;
  tone: BadgeTone;
} {
  if (host.credentialError) {
    return { label: "Credential error", tone: "danger" };
  }
  if (!host.enabled) {
    return { label: "Disabled", tone: "neutral" };
  }
  return STATUS_BADGES[host.status];
}

function HostSettingsCard({
  host,
  activeHostId,
  onEditHost,
  onToggleHost,
  onRemoveHost,
}: {
  host: HostSwitcherHost;
  activeHostId?: string;
  onEditHost?: (hostId: string) => void;
  onToggleHost?: (hostId: string, enabled: boolean) => void;
  onRemoveHost?: (hostId: string) => void;
}) {
  const t = useT();
  const remote = host.kind === "remote_headless";
  const active = host.hostId === activeHostId;
  const credentialError = host.credentialError ?? null;
  const status = hostStatusBadge(host);
  const Icon = remote ? Server : Monitor;
  const name = host.displayName.trim() || host.hostId || t("This host");

  let meta = t("Embedded host on this device");
  if (remote) {
    const parts: string[] = [];
    if (host.baseUrl) {
      parts.push(host.baseUrl);
    }
    if (host.status === "connected" && host.rttMs !== undefined) {
      parts.push(`${host.rttMs} ms`);
    }
    meta = parts.join(" · ");
  }

  return (
    <li
      className={cn(
        "flex flex-col gap-2 rounded-md border bg-surface p-3",
        active ? "border-accent/50" : "border-border",
        !host.enabled && "opacity-60",
      )}
    >
      <div className="flex items-start justify-between gap-3">
        <div className="flex min-w-0 items-start gap-2">
          <span className="flex size-8 shrink-0 items-center justify-center rounded-md border border-border bg-surface-muted text-muted-foreground">
            <Icon aria-hidden="true" className="size-4" />
          </span>
          <div className="flex min-w-0 flex-col gap-1">
            <span className="truncate text-sm font-medium text-foreground">
              {name}
            </span>
            <span className="flex flex-wrap items-center gap-1.5">
              <Badge tone={remote ? "info" : "neutral"}>
                {remote ? t("Remote") : t("Local")}
              </Badge>
              {active ? <Badge tone="info">{t("Active host")}</Badge> : null}
              <Badge tone={status.tone}>{t(status.label)}</Badge>
            </span>
          </div>
        </div>
        {remote ? (
          <div className="flex shrink-0 flex-wrap items-center justify-end gap-1">
            <Button
              size="sm"
              variant="ghost"
              disabled={onEditHost === undefined}
              onClick={() => onEditHost?.(host.hostId)}
            >
              {t("Edit")}
            </Button>
            <Button
              size="sm"
              variant="ghost"
              disabled={onToggleHost === undefined}
              onClick={() => onToggleHost?.(host.hostId, !host.enabled)}
            >
              {host.enabled ? t("Disable") : t("Enable")}
            </Button>
            <Button
              size="sm"
              variant="ghost"
              className="text-danger hover:bg-danger-surface hover:text-danger"
              disabled={onRemoveHost === undefined}
              onClick={() => onRemoveHost?.(host.hostId)}
            >
              {t("Remove")}
            </Button>
          </div>
        ) : null}
      </div>
      {credentialError ? (
        <p className="flex items-start gap-1.5 rounded-md border border-danger/30 bg-danger-surface px-2 py-1 text-xs text-danger">
          <AlertTriangle
            aria-hidden="true"
            className="mt-0.5 size-3.5 shrink-0"
          />
          <span className="break-words">{credentialError}</span>
        </p>
      ) : null}
      <span className="font-mono text-xs break-all text-muted-foreground">
        {meta}
      </span>
      {host.status === "incompatible" ? (
        <p className="text-xs text-warning">
          {t("Upgrade this host to match the workbench version.")}
        </p>
      ) : null}
    </li>
  );
}

function BrowserLocalHostCard({
  descriptor,
}: {
  descriptor?: HostDescriptor | null;
}) {
  const t = useT();
  const remote = descriptor?.kind === "remote_headless";
  const Icon = remote ? Server : Monitor;
  const name =
    descriptor?.display_name.trim() || descriptor?.host_id || t("This host");
  const meta = descriptor
    ? `${descriptor.os} · ${descriptor.arch} · braid ${descriptor.server_version}`
    : null;

  return (
    <ul className="flex flex-col gap-2">
      <li className="flex flex-col gap-2 rounded-md border border-accent/50 bg-surface p-3">
        <div className="flex min-w-0 items-start gap-2">
          <span className="flex size-8 shrink-0 items-center justify-center rounded-md border border-border bg-surface-muted text-muted-foreground">
            <Icon aria-hidden="true" className="size-4" />
          </span>
          <div className="flex min-w-0 flex-col gap-1">
            <span className="truncate text-sm font-medium text-foreground">
              {name}
            </span>
            <span className="flex flex-wrap items-center gap-1.5">
              <Badge tone="info">{t("Active host")}</Badge>
              <Badge tone={remote ? "info" : "neutral"}>
                {remote ? t("Remote") : t("Local")}
              </Badge>
            </span>
          </div>
        </div>
        <span className="font-mono text-xs break-all text-muted-foreground">
          {t("Embedded host on this device")}
        </span>
        {meta ? (
          <span className="font-mono text-xs break-all text-muted-foreground">
            {meta}
          </span>
        ) : null}
      </li>
    </ul>
  );
}

/**
 * Settings → Hosts. The browser workbench has no peer registry, so it shows a
 * desktop-only notice and the active host descriptor. The desktop shell passes
 * the registry rows and management callbacks: the local embedded host is fixed,
 * while remote peers carry edit, enable/disable and remove actions.
 */
export function HostsSettingsPanel({
  descriptor,
  hosts,
  activeHostId,
  onAddHost,
  onEditHost,
  onToggleHost,
  onRemoveHost,
}: HostsSettingsPanelProps) {
  const t = useT();
  const hostList = hosts ?? null;
  const localHosts =
    hostList?.filter((host) => host.kind === "local_embedded") ?? [];
  const remoteHosts =
    hostList?.filter((host) => host.kind === "remote_headless") ?? [];

  return (
    <section className="flex flex-col gap-3">
      <div className="flex items-center justify-between gap-2">
        <h3 className="text-xs font-semibold tracking-wide text-foreground uppercase">
          {t("Hosts")}
        </h3>
        {hostList !== null && onAddHost ? (
          <Button size="sm" variant="outline" onClick={() => onAddHost()}>
            <Plus aria-hidden="true" className="size-3.5" />
            {t("Add remote host")}
          </Button>
        ) : null}
      </div>
      {hostList === null ? (
        <>
          <div className="rounded-md border border-accent/30 bg-accent/10 px-3 py-2 text-xs text-foreground">
            <p>
              {t(
                "Remote host management is desktop-only. Browser builds keep only the active host; the composer host switcher stays the quick way to switch.",
              )}
            </p>
          </div>
          <BrowserLocalHostCard descriptor={descriptor} />
        </>
      ) : (
        <>
          <div className="flex flex-col gap-2">
            <div className="flex items-center gap-2">
              <h4 className="text-[10px] font-semibold tracking-widest text-muted-foreground uppercase">
                {t("This host")}
              </h4>
              <span className="text-[10px] text-muted-foreground">
                {t("local")}
              </span>
            </div>
            <ul className="flex flex-col gap-2">
              {localHosts.map((host) => (
                <HostSettingsCard
                  key={host.hostId}
                  host={host}
                  activeHostId={activeHostId}
                  onEditHost={onEditHost}
                  onToggleHost={onToggleHost}
                  onRemoveHost={onRemoveHost}
                />
              ))}
            </ul>
          </div>
          <div className="flex flex-col gap-2">
            <div className="flex items-center gap-2">
              <h4 className="text-[10px] font-semibold tracking-widest text-muted-foreground uppercase">
                {t("Remote hosts")}
              </h4>
              <span className="text-[10px] text-muted-foreground">
                {remoteHosts.length}
              </span>
            </div>
            {remoteHosts.length === 0 ? (
              <div className="flex flex-col gap-1 rounded-md border border-dashed border-border bg-surface p-3">
                <p className="text-xs font-medium text-foreground">
                  {t("No remote hosts yet.")}
                </p>
                <p className="text-xs text-muted-foreground">
                  {t(
                    "Add a remote host to reach another Braid workspace from this desktop app.",
                  )}
                </p>
              </div>
            ) : (
              <ul className="flex flex-col gap-2">
                {remoteHosts.map((host) => (
                  <HostSettingsCard
                    key={host.hostId}
                    host={host}
                    activeHostId={activeHostId}
                    onEditHost={onEditHost}
                    onToggleHost={onToggleHost}
                    onRemoveHost={onRemoveHost}
                  />
                ))}
              </ul>
            )}
          </div>
        </>
      )}
    </section>
  );
}
