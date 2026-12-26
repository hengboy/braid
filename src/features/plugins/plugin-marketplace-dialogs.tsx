import type {
  PluginSummary,
  PluginValidateRequest,
  PluginValidationReport,
} from "@braid/protocol-ts";
import { AlertTriangle, CheckCircle2, Trash2, XCircle } from "lucide-react";
import { useEffect, useId, useState } from "react";
import { Button } from "@/components/ui/button";
import { Checkbox } from "@/components/ui/checkbox";
import { Dialog } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Spinner } from "@/components/ui/spinner";
import { failureOr } from "@/lib/errors";
import { useT } from "@/lib/i18n";
import { cn } from "@/lib/utils";
import {
  type PluginGrowthMode,
  type PluginGrowthSubject,
  pluginCapabilityDescription,
  pluginExecutionMetadata,
  pluginGrowthDetails,
} from "./plugin-marketplace-model";

export type LocalInstallClient = {
  validatePlugin: (
    request: PluginValidateRequest,
  ) => Promise<PluginValidationReport>;
};

export function LocalInstallDialog({
  open,
  onOpenChange,
  client,
  readOnly,
  onInstall,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  client: LocalInstallClient;
  readOnly: boolean;
  onInstall: (
    path: string,
    validation: PluginValidationReport,
  ) => Promise<string | null>;
}) {
  const t = useT();
  const pathInputId = useId();
  const [path, setPath] = useState("");
  const [validating, setValidating] = useState(false);
  const [validation, setValidation] = useState<PluginValidationReport | null>(
    null,
  );
  const [validationError, setValidationError] = useState<string | null>(null);
  const [installing, setInstalling] = useState(false);

  useEffect(() => {
    if (!open) {
      return;
    }
    setPath("");
    setValidating(false);
    setValidation(null);
    setValidationError(null);
    setInstalling(false);
  }, [open]);

  const handleValidate = async () => {
    const trimmed = path.trim();
    if (!trimmed || validating || readOnly) {
      return;
    }
    setValidating(true);
    setValidation(null);
    setValidationError(null);
    try {
      const report = await client.validatePlugin({ path: trimmed });
      setValidation(report);
    } catch (caught: unknown) {
      setValidationError(
        failureOr(caught, t("Could not validate plugin package.")),
      );
    } finally {
      setValidating(false);
    }
  };

  const handleInstall = async () => {
    const trimmed = path.trim();
    if (!trimmed || !validation?.valid || installing || readOnly) {
      return;
    }
    setInstalling(true);
    setValidationError(null);
    try {
      const error = await onInstall(trimmed, validation);
      if (error) {
        setValidationError(error);
      }
    } catch (caught: unknown) {
      setValidationError(failureOr(caught, t("Could not install plugin.")));
    } finally {
      setInstalling(false);
    }
  };

  const execution = validation?.execution
    ? pluginExecutionMetadata(validation.execution)
    : null;

  return (
    <Dialog
      open={open}
      onOpenChange={(next) => {
        if (!next && installing) {
          return;
        }
        onOpenChange(next);
      }}
      title={t("Local install")}
      description={t(
        "Validate a local plugin directory before installing and enabling it on this host.",
      )}
      className="w-[min(600px,calc(100vw-2rem))]"
    >
      <div className="flex flex-col gap-3">
        <label
          htmlFor={pathInputId}
          className="flex flex-col gap-1 text-xs text-muted-foreground"
        >
          <span>{t("Local plugin directory path")}</span>
          <Input
            id={pathInputId}
            placeholder="/path/to/my-plugin"
            value={path}
            disabled={readOnly || installing}
            aria-label={t("Local plugin directory path")}
            onChange={(event) => {
              setPath(event.currentTarget.value);
              setValidation(null);
              setValidationError(null);
            }}
          />
        </label>

        {validationError ? (
          <div
            role="alert"
            className="rounded-lg border border-danger/35 bg-danger-surface px-3 py-2 text-xs text-danger"
          >
            {validationError}
          </div>
        ) : null}

        {validation ? (
          <div className="flex flex-col gap-2 rounded-lg border border-border bg-surface p-3">
            <div className="flex flex-wrap items-center gap-2">
              {validation.valid ? (
                <CheckCircle2
                  aria-hidden="true"
                  className="size-4 text-success"
                />
              ) : (
                <XCircle aria-hidden="true" className="size-4 text-danger" />
              )}
              <span
                className={cn(
                  "text-xs font-semibold",
                  validation.valid ? "text-success" : "text-danger",
                )}
              >
                {validation.valid ? t("Valid") : t("Invalid")}
              </span>
              <span className="text-2xs text-muted-foreground">
                {validation.valid
                  ? t("Ready to install and enable.")
                  : t("Fix the failing checks before installing.")}
              </span>
            </div>
            {validation.qualified_key ||
            validation.version ||
            validation.content_hash ||
            execution ? (
              <dl className="grid grid-cols-[auto_minmax(0,1fr)] gap-x-3 gap-y-1 text-2xs">
                {validation.qualified_key ? (
                  <>
                    <dt className="text-muted-foreground">
                      {t("Qualified key")}
                    </dt>
                    <dd className="font-mono text-foreground">
                      {validation.qualified_key}
                    </dd>
                  </>
                ) : null}
                {validation.version ? (
                  <>
                    <dt className="text-muted-foreground">{t("Version")}</dt>
                    <dd className="text-foreground">{validation.version}</dd>
                  </>
                ) : null}
                {execution ? (
                  <>
                    <dt className="text-muted-foreground">{t("Execution")}</dt>
                    <dd className="text-foreground">{t(execution.label)}</dd>
                  </>
                ) : null}
                {validation.content_hash ? (
                  <>
                    <dt className="text-muted-foreground">
                      {t("Content hash")}
                    </dt>
                    <dd className="font-mono text-foreground [overflow-wrap:anywhere]">
                      {validation.content_hash}
                    </dd>
                  </>
                ) : null}
              </dl>
            ) : null}
            <ul className="flex flex-col gap-1.5">
              {validation.checks.map((check, index) => (
                <li
                  key={`${check.code}-${index}`}
                  className={cn(
                    "flex items-start gap-2 rounded-md border px-2.5 py-1.5 text-xs",
                    check.passed
                      ? "border-success/30 bg-success-surface/40 text-foreground"
                      : "border-danger/35 bg-danger-surface text-danger",
                  )}
                >
                  {check.passed ? (
                    <CheckCircle2
                      aria-label={t("Passed")}
                      className="mt-0.5 size-3.5 shrink-0 text-success"
                    />
                  ) : (
                    <XCircle
                      aria-label={t("Failed")}
                      className="mt-0.5 size-3.5 shrink-0 text-danger"
                    />
                  )}
                  <div className="min-w-0">
                    <code className="font-mono text-2xs">{check.code}</code>
                    <p className="text-xs [overflow-wrap:anywhere]">
                      {check.message}
                    </p>
                  </div>
                </li>
              ))}
            </ul>
          </div>
        ) : null}

        <div className="flex items-center justify-end gap-2 border-t border-border pt-3">
          <Button
            size="sm"
            variant="ghost"
            disabled={installing}
            onClick={() => onOpenChange(false)}
          >
            {t("Close")}
          </Button>
          <Button
            size="sm"
            variant="secondary"
            disabled={
              readOnly || validating || installing || path.trim().length === 0
            }
            onClick={() => void handleValidate()}
          >
            {validating ? <Spinner className="size-3.5" /> : null}
            {validating ? t("Validating…") : t("Validate")}
          </Button>
          <Button
            size="sm"
            disabled={
              readOnly ||
              installing ||
              !validation?.valid ||
              path.trim().length === 0
            }
            onClick={() => void handleInstall()}
          >
            {installing ? <Spinner className="size-3.5" /> : null}
            {installing ? t("Installing…") : t("Install and enable")}
          </Button>
        </div>
      </div>
    </Dialog>
  );
}

export function GrowthDialog({
  open,
  plugin,
  mode,
  busy,
  readOnly,
  onOpenChange,
  onConfirm,
}: {
  open: boolean;
  plugin: PluginGrowthSubject | null;
  mode: PluginGrowthMode | null;
  busy: boolean;
  readOnly: boolean;
  onOpenChange: (open: boolean) => void;
  onConfirm: () => void;
}) {
  const t = useT();
  const active = open && plugin !== null && mode !== null;
  const details = plugin && mode ? pluginGrowthDetails(plugin, mode) : null;
  const versionLine =
    plugin && mode
      ? mode === "update"
        ? `v${plugin.version} → v${plugin.latest_version ?? plugin.version}`
        : `v${plugin.latest_version ?? plugin.version}`
      : "";
  return (
    <Dialog
      open={active}
      onOpenChange={(next) => {
        if (!next && busy) {
          return;
        }
        onOpenChange(next);
      }}
      title={t("Confirm permission and execution tier changes")}
      description={t(
        "Review access and execution tier changes before applying this plugin action.",
      )}
      className="w-[min(520px,calc(100vw-2rem))]"
    >
      {active && plugin && mode && details ? (
        <div className="flex flex-col gap-3">
          <div className="flex flex-col gap-2 rounded-lg border border-border bg-surface p-3 text-xs">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <span className="font-medium text-foreground">{plugin.name}</span>
              <span className="font-mono text-muted-foreground">
                {versionLine}
              </span>
            </div>
            <div className="flex items-center justify-between gap-2">
              <span className="text-muted-foreground">
                {t("Execution tier")}
              </span>
              <span className="text-foreground">
                {details.executionChanged ? (
                  <>
                    {t(pluginExecutionMetadata(details.currentExecution).label)}
                    <span aria-hidden="true"> → </span>
                    <span className="font-semibold text-warning">
                      {t(pluginExecutionMetadata(details.nextExecution).label)}
                    </span>
                  </>
                ) : (
                  t(pluginExecutionMetadata(details.nextExecution).label)
                )}
              </span>
            </div>
            <div className="flex items-center justify-between gap-2">
              <span className="text-muted-foreground">{t("Capabilities")}</span>
              <span className="font-mono text-foreground">
                {details.previousCapabilityCount} →{" "}
                {details.nextCapabilityCount}
              </span>
            </div>
          </div>

          {details.addedCapabilities.length > 0 ? (
            <div className="flex flex-col gap-1.5">
              <span className="text-2xs font-semibold tracking-[0.06em] text-muted-foreground uppercase">
                {t("Added capabilities")}
              </span>
              <ul className="flex flex-col gap-1">
                {details.addedCapabilities.map((capability) => (
                  <li
                    key={capability}
                    className="flex items-start justify-between gap-2 rounded-md border border-warning/30 bg-warning-surface px-2.5 py-1.5 text-xs text-warning"
                  >
                    <span className="min-w-0">
                      {t(pluginCapabilityDescription(capability))}
                    </span>
                    <code className="shrink-0 font-mono text-2xs">
                      {capability}
                    </code>
                  </li>
                ))}
              </ul>
            </div>
          ) : null}

          <p className="flex items-start gap-2 rounded-md border border-warning/35 bg-warning-surface px-3 py-2 text-xs text-warning">
            <AlertTriangle
              aria-hidden="true"
              className="mt-0.5 size-3.5 shrink-0"
            />
            <span>
              {mode === "update"
                ? t(
                    "This update expands access to host data or capabilities. Confirm only if you trust this plugin source.",
                  )
                : t(
                    "This plugin requests access to host data or capabilities. Confirm only if you trust this plugin source.",
                  )}
            </span>
          </p>

          <div className="flex items-center justify-end gap-2 border-t border-border pt-3">
            <Button
              size="sm"
              variant="ghost"
              disabled={busy}
              onClick={() => onOpenChange(false)}
            >
              {t("Cancel")}
            </Button>
            <Button size="sm" disabled={readOnly || busy} onClick={onConfirm}>
              {busy ? <Spinner className="size-3.5" /> : null}
              {mode === "update"
                ? t("Confirm and update")
                : t("Confirm and install")}
            </Button>
          </div>
        </div>
      ) : null}
    </Dialog>
  );
}

export function UninstallDialog({
  target,
  busy,
  readOnly,
  purgeData,
  onPurgeDataChange,
  onOpenChange,
  onConfirm,
}: {
  target: PluginSummary | null;
  busy: boolean;
  readOnly: boolean;
  purgeData: boolean;
  onPurgeDataChange: (value: boolean) => void;
  onOpenChange: (open: boolean) => void;
  onConfirm: () => void;
}) {
  const t = useT();
  const checkboxId = useId();
  const open = target !== null;
  return (
    <Dialog
      open={open}
      onOpenChange={(next) => {
        if (!next && busy) {
          return;
        }
        onOpenChange(next);
      }}
      title={
        target ? t("Uninstall {name}?", { name: target.name }) : t("Uninstall")
      }
      className="w-[min(480px,calc(100vw-2rem))]"
    >
      <div className="flex flex-col gap-3">
        <p className="text-xs leading-relaxed text-muted-foreground">
          {t(
            "This removes the plugin from this host. Its commands, Skills, panels and settings stop loading immediately.",
          )}
        </p>
        <label
          htmlFor={checkboxId}
          className="flex items-center gap-2 text-xs text-muted-foreground"
        >
          <Checkbox
            id={checkboxId}
            checked={purgeData}
            disabled={readOnly || busy}
            aria-label={t("Also delete this plugin's local data")}
            onCheckedChange={(checked) => onPurgeDataChange(checked === true)}
          />
          {t("Also delete this plugin's local data")}
        </label>
        <div className="flex items-center justify-end gap-2 border-t border-border pt-3">
          <Button
            size="sm"
            variant="ghost"
            disabled={busy}
            onClick={() => onOpenChange(false)}
          >
            {t("Cancel")}
          </Button>
          <Button
            size="sm"
            variant="danger"
            disabled={readOnly || busy || target === null}
            onClick={onConfirm}
          >
            {busy ? (
              <Spinner className="size-3.5" />
            ) : (
              <Trash2 aria-hidden="true" className="size-3.5" />
            )}
            {t("Uninstall")}
          </Button>
        </div>
      </div>
    </Dialog>
  );
}
