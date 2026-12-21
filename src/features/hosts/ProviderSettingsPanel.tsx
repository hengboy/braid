import {
  resolveUpdateChecksPreferences,
  type UpdateCheckIntervalHours,
  type UpdateChecksPreferences,
} from "@braid/client-runtime";
import type {
  ProviderSummary,
  ProviderUpdateCheck,
  UpdateJob,
} from "@braid/protocol-ts";
import { useState } from "react";
import { AgentLogo } from "@/components/agentic/agent-logo";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Dialog } from "@/components/ui/dialog";
import { useT } from "@/lib/i18n";
import { providerFallbackName } from "@/lib/providers";
import { cn } from "@/lib/utils";
import {
  FIRST_CLASS_PROVIDER_ORDER,
  providerDisplayName,
  providerSetupActionLabel,
} from "../agent-setup";

/** A rejected provider update start and its display message. */
export type ProviderStartError = {
  providerId: string;
  message: string;
};

export type ProviderSettingsPanelProps = {
  /** Latest provider update check rows; null before the first answer. */
  checks: ProviderUpdateCheck[] | null;
  /** Providers the active host currently offers. */
  availableProviders?: ProviderSummary[];
  checking?: boolean;
  checkError?: string | null;
  job?: UpdateJob | null;
  startError?: ProviderStartError | null;
  providerError?: string | null;
  runningProviderId?: string | null;
  onStart?: (check: ProviderUpdateCheck) => Promise<unknown> | unknown;
  /** Re-runs the host-wide provider update check on demand. */
  onCheck?: () => Promise<unknown> | unknown;
  /** Device-local automatic update check schedule. */
  updateChecks?: UpdateChecksPreferences;
  /** Persists a new automatic update check schedule. */
  onUpdateChecksChange?: (next: UpdateChecksPreferences) => void;
  /** Opens the first-run agent setup guide, optionally focused on one provider. */
  onOpenSetup?: (providerId?: string) => void;
  /** Whether this host can manage agent setup (local embedded only). */
  agentSetupEnabled?: boolean;
};

const UPDATE_CHECK_INTERVALS: readonly {
  hours: UpdateCheckIntervalHours;
  label: string;
}[] = [
  { hours: 1, label: "Every hour" },
  { hours: 6, label: "Every 6 hours" },
  { hours: 12, label: "Every 12 hours" },
  { hours: 24, label: "Every day" },
];

const SELECT_CLASS =
  "h-8 rounded-md border border-border bg-surface-raised px-2 text-xs text-foreground transition-colors focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus disabled:cursor-not-allowed disabled:opacity-45";

function availabilityLabel(
  availability: ProviderUpdateCheck["availability"],
): string {
  switch (availability) {
    case "available":
      return "Update available";
    case "up_to_date":
      return "Up to date";
    case "unsupported":
      return "Unsupported";
    default:
      return "Unknown";
  }
}

function jobLabel(status: UpdateJob["status"]): string {
  switch (status) {
    case "succeeded":
      return "Succeeded";
    case "failed":
      return "Failed";
    case "running":
      return "Running";
    default:
      return "Unknown";
  }
}

type Row = {
  check: ProviderUpdateCheck;
  name: string;
};

/**
 * Settings → Providers. Rows come from the active host's provider list plus
 * the latest check, so an unreadable or failed check renders an explicit
 * unknown instead of a stale success claim. Only an available provider offers
 * an Update action, and the action always opens a command-and-digest
 * confirmation first.
 */
export function ProviderSettingsPanel({
  checks,
  availableProviders = [],
  checking = false,
  checkError = null,
  job = null,
  startError = null,
  providerError = null,
  runningProviderId = null,
  onStart,
  onCheck,
  updateChecks,
  onUpdateChecksChange,
  onOpenSetup,
  agentSetupEnabled = true,
}: ProviderSettingsPanelProps) {
  const t = useT();
  const [confirming, setConfirming] = useState<Row | null>(null);
  const resolvedUpdateChecks = resolveUpdateChecksPreferences(updateChecks);
  const setupDisabled = !agentSetupEnabled || onOpenSetup === undefined;
  const setupDisabledTitle = !agentSetupEnabled
    ? t("This connection cannot manage agents.")
    : undefined;
  const setupProviders = FIRST_CLASS_PROVIDER_ORDER.map((providerId) =>
    availableProviders.find((provider) => provider.provider_id === providerId),
  ).filter((provider): provider is ProviderSummary => provider !== undefined);

  const names = new Map(
    availableProviders.map((provider) => [
      provider.provider_id,
      provider.display_name,
    ]),
  );
  const byId = new Map(checks?.map((check) => [check.provider_id, check]));
  const rows: Row[] = [];
  for (const provider of availableProviders) {
    const check = byId.get(provider.provider_id);
    rows.push({
      check: check ?? {
        provider_id: provider.provider_id,
        installed_version: null,
        latest_version: null,
        availability: "unknown",
        command: null,
        command_digest: null,
      },
      name: provider.display_name || providerFallbackName(provider.provider_id),
    });
    byId.delete(provider.provider_id);
  }
  for (const check of byId.values()) {
    rows.push({
      check,
      name:
        names.get(check.provider_id) ?? providerFallbackName(check.provider_id),
    });
  }

  const confirm = () => {
    const row = confirming;
    if (!row) {
      return;
    }
    setConfirming(null);
    void onStart?.(row.check);
  };

  return (
    <div className="flex flex-col gap-5">
      <section aria-label={t("Agent setup")} className="flex flex-col gap-2">
        <div className="flex items-center justify-between gap-2">
          <h3 className="text-xs font-semibold tracking-wide text-foreground uppercase">
            {t("Agent setup")}
          </h3>
          <Button
            size="sm"
            variant="outline"
            disabled={setupDisabled}
            title={setupDisabledTitle}
            onClick={() => onOpenSetup?.()}
          >
            {t("Open first-run guide")}
          </Button>
        </div>
        {setupProviders.length === 0 ? (
          <p className="text-xs text-muted-foreground">
            {t("No first-class agents are available on this host.")}
          </p>
        ) : (
          <ul className="flex flex-col gap-2">
            {setupProviders.map((provider) => {
              const status = provider.health.status;
              const detail = provider.health.detail?.trim() || "";
              const actionDisabled = setupDisabled;
              return (
                <li
                  key={provider.provider_id}
                  data-setup-provider-id={provider.provider_id}
                  className="flex items-center justify-between gap-2 rounded-md border border-border p-2"
                >
                  <div className="flex min-w-0 items-center gap-2">
                    <AgentLogo
                      providerId={provider.provider_id}
                      className="size-5 shrink-0 text-foreground"
                    />
                    <div className="flex min-w-0 flex-col">
                      <span className="truncate text-sm font-medium text-foreground">
                        {providerDisplayName(provider)}
                      </span>
                      {detail ? (
                        <span className="truncate text-xs text-muted-foreground">
                          {detail}
                        </span>
                      ) : null}
                    </div>
                  </div>
                  {status === "ready" ? (
                    <Badge tone="success">{t("Ready")}</Badge>
                  ) : status === "unknown" ? (
                    <span className="shrink-0 text-xs text-muted-foreground">
                      {t("Checking…")}
                    </span>
                  ) : (
                    <Button
                      size="sm"
                      variant="secondary"
                      disabled={actionDisabled}
                      title={setupDisabledTitle}
                      onClick={() => onOpenSetup?.(provider.provider_id)}
                    >
                      {t(providerSetupActionLabel(status))}
                    </Button>
                  )}
                </li>
              );
            })}
          </ul>
        )}
      </section>
      <section className="flex flex-col gap-2">
        <div className="flex items-center justify-between gap-2">
          <h3 className="text-xs font-semibold tracking-wide text-foreground uppercase">
            {t("Providers")}
          </h3>
          <Button
            size="sm"
            variant="outline"
            disabled={
              checking || onCheck === undefined || runningProviderId !== null
            }
            onClick={() => void onCheck?.()}
          >
            {t("Check for provider updates")}
          </Button>
        </div>
        {onUpdateChecksChange ? (
          <section
            aria-label={t("Automatic update checks")}
            className="flex flex-col gap-2 rounded-md border border-border bg-surface p-3"
          >
            <div className="flex items-center justify-between gap-3">
              <div className="flex min-w-0 flex-col gap-0.5">
                <span className="text-sm font-medium text-foreground">
                  {t("Automatic update checks")}
                </span>
                <span className="text-xs text-muted-foreground">
                  {t(
                    "Check for provider updates in the background on a schedule.",
                  )}
                </span>
              </div>
              <button
                type="button"
                role="switch"
                aria-checked={resolvedUpdateChecks.enabled}
                aria-label={t("Automatic update checks")}
                onClick={() =>
                  onUpdateChecksChange({
                    enabled: !resolvedUpdateChecks.enabled,
                    intervalHours: resolvedUpdateChecks.intervalHours,
                  })
                }
                className={cn(
                  "relative inline-flex h-5 w-9 shrink-0 items-center rounded-full border transition-colors focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus",
                  resolvedUpdateChecks.enabled
                    ? "border-accent bg-accent"
                    : "border-border bg-surface-muted",
                )}
              >
                <span
                  aria-hidden="true"
                  className={cn(
                    "inline-block size-4 rounded-full shadow-sm transition-transform",
                    resolvedUpdateChecks.enabled
                      ? "translate-x-4 bg-accent-foreground"
                      : "translate-x-0.5 bg-muted-foreground",
                  )}
                />
              </button>
            </div>
            <div className="flex items-center justify-between gap-3">
              <label
                htmlFor="provider-update-check-interval"
                className="text-xs text-muted-foreground"
              >
                {t("Check frequency")}
              </label>
              <select
                id="provider-update-check-interval"
                className={SELECT_CLASS}
                value={String(resolvedUpdateChecks.intervalHours)}
                disabled={!resolvedUpdateChecks.enabled}
                onChange={(event) => {
                  const next = UPDATE_CHECK_INTERVALS.find(
                    (option) => String(option.hours) === event.target.value,
                  );
                  if (!next) {
                    return;
                  }
                  onUpdateChecksChange({
                    enabled: resolvedUpdateChecks.enabled,
                    intervalHours: next.hours,
                  });
                }}
              >
                {UPDATE_CHECK_INTERVALS.map((option) => (
                  <option key={option.hours} value={String(option.hours)}>
                    {t(option.label)}
                  </option>
                ))}
              </select>
            </div>
          </section>
        ) : null}
        {checking ? (
          <p className="text-xs text-muted-foreground">
            {t("Checking providers…")}
          </p>
        ) : null}
        {checkError ? (
          <p role="alert" className="text-xs text-danger">
            {checkError}
          </p>
        ) : null}
        {rows.length === 0 ? (
          <p className="text-xs text-muted-foreground">
            {t("No providers are installed on this host.")}
          </p>
        ) : (
          <ul className="flex flex-col gap-2">
            {rows.map((row) => {
              const check = row.check;
              const updateAvailable =
                check.availability === "available" &&
                Boolean(check.command) &&
                Boolean(check.command_digest);
              return (
                <li
                  key={check.provider_id}
                  data-provider-id={check.provider_id}
                  className="flex flex-col gap-1 rounded-md border border-border p-2"
                >
                  <div className="flex items-start justify-between gap-2">
                    <div className="flex min-w-0 flex-col">
                      <span className="truncate text-sm font-medium text-foreground">
                        {row.name}
                      </span>
                      <span className="text-xs text-muted-foreground">
                        {t("Installed {installed} · Latest {latest}", {
                          installed: check.installed_version ?? t("unknown"),
                          latest: check.latest_version ?? t("unknown"),
                        })}
                      </span>
                    </div>
                    <Badge
                      tone={
                        check.availability === "available"
                          ? "warning"
                          : check.availability === "up_to_date"
                            ? "success"
                            : "neutral"
                      }
                    >
                      {t(availabilityLabel(check.availability))}
                    </Badge>
                  </div>
                  {updateAvailable ? (
                    <div className="flex flex-col gap-0.5 text-[0.65rem] text-muted-foreground">
                      <code className="break-all select-all">
                        {check.command}
                      </code>
                      <code className="break-all select-all">
                        {check.command_digest}
                      </code>
                    </div>
                  ) : null}
                  {startError?.providerId === check.provider_id ? (
                    <p role="alert" className="text-xs text-danger">
                      {startError.message}
                    </p>
                  ) : null}
                  {updateAvailable ? (
                    <div>
                      <Button
                        size="sm"
                        variant="secondary"
                        aria-label={t("Update {name}", { name: row.name })}
                        disabled={checking || runningProviderId !== null}
                        onClick={() => setConfirming(row)}
                      >
                        {t("Update {name}", { name: row.name })}
                      </Button>
                    </div>
                  ) : null}
                </li>
              );
            })}
          </ul>
        )}
        {providerError ? (
          <p role="alert" className="text-xs text-danger">
            {providerError}
          </p>
        ) : null}
        {job && job.status !== "running" ? (
          <section
            aria-label={t("Update output")}
            className="flex flex-col gap-1 rounded-md border border-border p-2"
          >
            <p className="text-xs font-medium text-foreground">
              {job.status === "succeeded"
                ? t("Succeeded")
                : t(jobLabel(job.status))}
              {job.status === "failed" ? "" : null}
            </p>
            {job.output_tail ? (
              <pre className="max-h-40 overflow-y-auto text-[0.65rem] whitespace-pre-wrap break-all text-muted-foreground">
                {job.output_tail}
              </pre>
            ) : null}
          </section>
        ) : null}
        <Dialog
          open={confirming !== null}
          onOpenChange={(open) => {
            if (!open) {
              setConfirming(null);
            }
          }}
          title={t("Confirm provider update")}
          description={t(
            "The host runs exactly the displayed command and verifies the fetched version afterwards.",
          )}
        >
          {confirming ? (
            <div className="flex flex-col gap-2 text-xs text-muted-foreground">
              <p>
                {t("Update {name} with this command?", {
                  name: confirming.name,
                })}
              </p>
              <code className="break-all select-all text-foreground">
                {confirming.check.command}
              </code>
              <code className="break-all select-all text-foreground">
                {confirming.check.command_digest}
              </code>
              <div className="flex justify-end gap-2">
                <Button
                  size="sm"
                  variant="ghost"
                  onClick={() => setConfirming(null)}
                >
                  {t("Cancel")}
                </Button>
                <Button size="sm" onClick={confirm}>
                  {t("Confirm update")}
                </Button>
              </div>
            </div>
          ) : null}
        </Dialog>
      </section>
    </div>
  );
}
