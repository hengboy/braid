import type { CliControlStatus } from "@braid/protocol-ts";
import { useEffect, useState } from "react";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { failureOr } from "@/lib/errors";
import { useT } from "@/lib/i18n";

export type CliControlSettingsPanelProps = {
  loadStatus?: () => Promise<CliControlStatus>;
  setEnabled?: (enabled: boolean) => Promise<CliControlStatus>;
  installSkill?: () => Promise<CliControlStatus>;
};

export function CliControlSettingsPanel({
  loadStatus,
  setEnabled,
  installSkill,
}: CliControlSettingsPanelProps) {
  const t = useT();
  const [status, setStatus] = useState<CliControlStatus | null>(null);
  const [loading, setLoading] = useState(true);
  const [busy, setBusy] = useState(false);
  const [confirming, setConfirming] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    let cancelled = false;
    setLoading(true);
    if (!loadStatus) {
      setStatus(null);
      setLoading(false);
      return;
    }
    void loadStatus()
      .then((next) => {
        if (!cancelled) {
          setStatus(next);
          setError(null);
          setLoading(false);
        }
      })
      .catch((caught: unknown) => {
        if (!cancelled) {
          setError(failureOr(caught, t("Could not read CLI settings.")));
          setLoading(false);
        }
      });
    return () => {
      cancelled = true;
    };
  }, [loadStatus, t]);

  const apply = async (action: () => Promise<CliControlStatus>) => {
    if (busy) {
      return;
    }
    setBusy(true);
    setError(null);
    try {
      setStatus(await action());
      setConfirming(false);
    } catch (caught) {
      setError(failureOr(caught, t("The CLI setting could not be updated.")));
    } finally {
      setBusy(false);
    }
  };

  if (loading) {
    return (
      <p className="text-xs text-muted-foreground">
        {t("Loading CLI settings…")}
      </p>
    );
  }
  if (!status || !status.available) {
    return (
      <p className="text-xs text-muted-foreground">
        {t("CLI control settings are unavailable on this host version.")}
      </p>
    );
  }

  return (
    <section data-testid="cli-control-settings" className="flex flex-col gap-3">
      <div className="rounded-md border border-border bg-surface p-3">
        <div className="mb-2 flex items-center justify-between gap-2">
          <div>
            <h3 className="text-xs font-semibold uppercase tracking-wide text-foreground">
              {t("CLI control channel")}
            </h3>
            <p className="text-xs text-muted-foreground">
              {t(
                "Braid-launched agents receive BRAID_* environment variables automatically. Enable this only to let your own terminal call the running desktop host.",
              )}
            </p>
          </div>
          <Badge tone={status.enabled ? "success" : "neutral"}>
            {status.enabled ? t("Enabled") : t("Off by default")}
          </Badge>
        </div>
        <div className="flex flex-wrap items-center gap-2">
          {status.enabled ? (
            <Button
              size="sm"
              variant="outline"
              disabled={busy || !setEnabled}
              onClick={() =>
                setEnabled ? void apply(() => setEnabled(false)) : undefined
              }
            >
              {t("Disable CLI control")}
            </Button>
          ) : (
            <Button
              size="sm"
              data-testid="cli-control-enable"
              disabled={busy || !setEnabled}
              onClick={() => setConfirming(true)}
            >
              {t("Enable local CLI control")}
            </Button>
          )}
          {status.url ? (
            <span className="font-mono text-xs text-muted-foreground">
              {status.url}
            </span>
          ) : null}
        </div>
        {confirming ? (
          <div className="mt-2 flex flex-col gap-2 rounded-md border border-warning/40 bg-surface-muted p-2 text-xs">
            <p>
              {t(
                "Only processes running as the same OS user on this machine can use the local control file. They can read projects, threads and diffs, create threads/worktrees and send messages, but cannot approve tool permissions or read unpaired peer credentials.",
              )}
            </p>
            <div className="flex gap-2">
              <Button
                size="sm"
                data-testid="cli-control-confirm"
                disabled={busy || !setEnabled}
                onClick={() =>
                  setEnabled ? void apply(() => setEnabled(true)) : undefined
                }
              >
                {t("Confirm enable")}
              </Button>
              <Button
                size="sm"
                variant="ghost"
                disabled={busy}
                onClick={() => setConfirming(false)}
              >
                {t("Cancel")}
              </Button>
            </div>
          </div>
        ) : null}
      </div>

      <div className="rounded-md border border-border bg-surface p-3">
        <div className="mb-2 flex items-center justify-between gap-2">
          <div>
            <h3 className="text-xs font-semibold uppercase tracking-wide text-foreground">
              {t("Braid skill")}
            </h3>
            <p className="text-xs text-muted-foreground">
              {t(
                "Teaches agents when to call braid and how to create isolated worktrees safely.",
              )}
            </p>
          </div>
          <Button
            size="sm"
            variant="outline"
            data-testid="braid-skill-install"
            disabled={busy || !installSkill}
            onClick={() =>
              installSkill ? void apply(installSkill) : undefined
            }
          >
            {t("Install / refresh skill")}
          </Button>
        </div>
        <ul className="flex flex-col gap-1">
          {status.skill_targets.map((target) => (
            <li
              key={target.target}
              className="flex items-center justify-between gap-2 text-xs"
            >
              <span className="min-w-0">
                <span className="font-medium capitalize">{target.target}</span>{" "}
                <span className="truncate font-mono text-muted-foreground">
                  {target.path}
                </span>
              </span>
              <Badge
                tone={
                  target.installed && target.up_to_date
                    ? "success"
                    : target.installed
                      ? "warning"
                      : "neutral"
                }
              >
                {target.installed && target.up_to_date
                  ? t("Installed")
                  : target.installed
                    ? t("Update available")
                    : t("Not installed")}
              </Badge>
            </li>
          ))}
        </ul>
      </div>
      {error ? (
        <p role="alert" className="text-xs text-danger">
          {error}
        </p>
      ) : null}
    </section>
  );
}
