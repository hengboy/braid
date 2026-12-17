import type { HostDescriptor, HostKind } from "@braid/protocol-ts";
import { FileText } from "lucide-react";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { type Translate, useT } from "@/lib/i18n";
import { DesktopUpdateCard } from "./DesktopUpdate";
import type { DesktopUpdateController } from "./useDesktopUpdate";

export type AboutSettingsPanelProps = {
  descriptor?: HostDescriptor | null;
  exporting: boolean;
  exportError: string | null;
  onExport: () => void;
  desktopUpdate?: DesktopUpdateController;
};

function hostKindLabel(kind: HostKind, t: Translate): string {
  switch (kind) {
    case "local_embedded":
      return t("local embedded");
    case "remote_headless":
      return t("remote headless");
    default:
      return kind;
  }
}

/**
 * Settings -> About & Diagnostics: host identity, desktop update controls and
 * the redacted diagnostics export.
 */
export function AboutSettingsPanel({
  descriptor,
  exporting,
  exportError,
  onExport,
  desktopUpdate,
}: AboutSettingsPanelProps) {
  const t = useT();
  const version = descriptor?.server_version;
  const kind = descriptor?.kind;
  return (
    <div className="flex flex-col gap-5">
      <section className="flex flex-col gap-2">
        <div className="flex items-center justify-between gap-2">
          <h3 className="text-xs font-semibold tracking-wide text-foreground uppercase">
            {t("About Braid")}
          </h3>
          {descriptor ? (
            <Badge tone="neutral">
              {descriptor.kind === "local_embedded" ? t("Local") : t("Remote")}
            </Badge>
          ) : null}
        </div>
        <div className="flex flex-col gap-3 rounded-md border border-border bg-surface p-3">
          <div className="flex items-center gap-3">
            <div
              aria-hidden="true"
              className="flex size-10 shrink-0 items-center justify-center rounded-md bg-gradient-to-br from-accent to-accent/60 text-base font-semibold text-accent-foreground"
            >
              B
            </div>
            <div className="flex min-w-0 flex-col gap-0.5">
              <span className="truncate text-sm font-semibold text-foreground">
                {version ? `Braid ${version}` : "Braid"}
              </span>
              <span className="truncate text-xs text-muted-foreground">
                {kind
                  ? t("{kind} host", { kind: hostKindLabel(kind, t) })
                  : t("Host details unavailable")}
              </span>
            </div>
          </div>
          <dl className="grid grid-cols-[7rem_minmax(0,1fr)] gap-x-4 gap-y-2 border-t border-border pt-3 text-xs">
            <dt className="text-muted-foreground">{t("Host")}</dt>
            <dd className="min-w-0 text-foreground">
              {descriptor?.display_name ?? t("Unavailable")}
            </dd>
            <dt className="text-muted-foreground">{t("Host ID")}</dt>
            <dd className="min-w-0 font-mono break-all text-foreground">
              {descriptor?.host_id ?? t("Unavailable")}
            </dd>
            <dt className="text-muted-foreground">{t("Host version")}</dt>
            <dd className="text-foreground">{version ?? t("Unavailable")}</dd>
            <dt className="text-muted-foreground">{t("Protocol")}</dt>
            <dd className="text-foreground">
              {descriptor
                ? String(descriptor.protocol_version)
                : t("Unavailable")}
            </dd>
            <dt className="text-muted-foreground">{t("Environment")}</dt>
            <dd className="text-foreground">
              {descriptor
                ? `${descriptor.os} · ${descriptor.arch}`
                : t("Unavailable")}
            </dd>
            <dt className="text-muted-foreground">{t("Host kind")}</dt>
            <dd className="text-foreground">
              {kind ? hostKindLabel(kind, t) : t("Unavailable")}
            </dd>
          </dl>
        </div>
      </section>
      <DesktopUpdateCard update={desktopUpdate} />
      <section className="flex flex-col gap-2">
        <h3 className="text-xs font-semibold tracking-wide text-foreground uppercase">
          {t("Support bundle")}
        </h3>
        <div className="flex flex-col gap-3 rounded-md border border-border bg-surface p-3">
          <div className="flex items-start gap-3">
            <FileText
              aria-hidden="true"
              className="mt-0.5 size-4 shrink-0 text-muted-foreground"
            />
            <div className="flex min-w-0 flex-col gap-0.5">
              <span className="text-sm font-medium text-foreground">
                {t("Diagnostics bundle")}
              </span>
              <span className="text-xs text-muted-foreground">
                {t(
                  "Redacted host configuration, recent logs and runtime counters. Nothing from project files is included.",
                )}
              </span>
            </div>
          </div>
          {exportError ? (
            <p role="alert" className="text-xs text-danger">
              {exportError}
            </p>
          ) : null}
          <div className="flex flex-wrap items-center gap-2">
            <Button
              size="sm"
              variant="outline"
              disabled={exporting}
              onClick={onExport}
            >
              {exporting ? t("Exporting…") : t("Export diagnostics")}
            </Button>
            <span className="text-[0.65rem] text-muted-foreground">
              {t("Saved to Downloads. No credentials are included.")}
            </span>
          </div>
        </div>
      </section>
    </div>
  );
}
