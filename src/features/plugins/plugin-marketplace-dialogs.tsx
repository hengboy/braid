import type {
  PluginSummary,
  PluginValidateRequest,
  PluginValidationReport,
} from "@braid/protocol-ts";
import {
  AlertTriangle,
  CheckCircle2,
  Download,
  FolderPlus,
  ShieldCheck,
  Trash2,
  X,
  XCircle,
} from "lucide-react";
import { type ReactNode, useEffect, useId, useState } from "react";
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
import {
  PLUGIN_DANGER_BUTTON_CLASS,
  PLUGIN_PRIMARY_BUTTON_CLASS,
  PluginTileArt,
} from "./plugin-marketplace-shared";

export type LocalInstallClient = {
  validatePlugin: (
    request: PluginValidateRequest,
  ) => Promise<PluginValidationReport>;
};

function PluginDialogHeader({
  icon,
  title,
  subtitle,
  tone = "accent",
  closeDisabled,
  onClose,
}: {
  icon: ReactNode;
  title: string;
  subtitle?: ReactNode;
  tone?: "accent" | "danger";
  closeDisabled?: boolean;
  onClose: () => void;
}) {
  const t = useT();
  return (
    <div className="mb-3 flex items-start gap-2.5">
      <div
        className={cn(
          "flex size-[34px] shrink-0 items-center justify-center rounded-[10px] border",
          tone === "danger"
            ? "border-transparent bg-danger-surface text-danger"
            : "border-border bg-surface-muted text-accent",
        )}
      >
        {icon}
      </div>
      <div className="min-w-0 flex-1">
        <h2 className="text-[15px] leading-tight font-semibold text-foreground">
          {title}
        </h2>
        {subtitle ? (
          <div className="mt-1 text-[11.5px] leading-relaxed text-muted-foreground">
            {subtitle}
          </div>
        ) : null}
      </div>
      <button
        type="button"
        aria-label={t("Close")}
        title={t("Close")}
        disabled={closeDisabled}
        onClick={onClose}
        className="-mt-1 -mr-1 inline-flex size-7 shrink-0 cursor-pointer items-center justify-center rounded-[7px] text-muted-foreground transition-colors hover:bg-surface-muted hover:text-foreground focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus disabled:cursor-not-allowed disabled:opacity-45"
      >
        <X aria-hidden="true" className="size-4" />
      </button>
    </div>
  );
}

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

  const close = () => {
    if (installing) {
      return;
    }
    onOpenChange(false);
  };
  const execution = validation?.execution
    ? pluginExecutionMetadata(validation.execution)
    : null;
  const failedChecks = validation
    ? validation.checks.filter((check) => !check.passed).length
    : 0;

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
      bare
      className="w-[min(640px,calc(100vw-2rem))] rounded-2xl border border-border-strong bg-surface p-4 text-foreground shadow-2xl"
    >
      <div className="flex flex-col">
        <PluginDialogHeader
          icon={<FolderPlus aria-hidden="true" className="size-4" />}
          title={t("Local install")}
          subtitle={t(
            "Enter a local plugin package directory, validate with the same rules as braid plugin validate, then install and enable it on this host.",
          )}
          closeDisabled={installing}
          onClose={close}
        />

        {readOnly ? (
          <div className="mb-3 flex items-start gap-2 rounded-[10px] border border-warning/30 bg-warning-surface px-2.5 py-2 text-xs leading-relaxed text-warning">
            <AlertTriangle
              aria-hidden="true"
              className="mt-0.5 size-3.5 shrink-0"
            />
            <span>
              {t("Read-only: plugin changes are disabled on this host.")}
            </span>
          </div>
        ) : null}

        <label
          htmlFor={pathInputId}
          className="mb-1.5 block text-[11.5px] font-semibold text-foreground"
        >
          {t("Local plugin directory path")}
        </label>
        <Input
          id={pathInputId}
          placeholder="/path/to/my-plugin"
          value={path}
          disabled={readOnly || installing}
          aria-label={t("Local plugin directory path")}
          spellCheck={false}
          className="h-[34px] rounded-[9px] border-border bg-surface-muted px-2.5 font-mono text-[12.5px] focus-visible:border-accent/60 focus-visible:outline-none focus-visible:ring-3 focus-visible:ring-accent/15"
          onChange={(event) => {
            setPath(event.currentTarget.value);
            setValidation(null);
            setValidationError(null);
          }}
        />
        <p className="mt-1.5 text-[10.5px] leading-relaxed text-muted-foreground/75">
          {t(
            "A local directory containing braid-plugin.json at its root. You can also validate offline with braid plugin validate <path>.",
          )}
        </p>

        {validationError ? (
          <div
            role="alert"
            className="mt-3 rounded-[10px] border border-danger/35 bg-danger-surface px-2.5 py-2 text-xs leading-relaxed text-danger [overflow-wrap:anywhere]"
          >
            {validationError}
          </div>
        ) : null}

        {validating ? (
          <div className="mt-3 flex items-center gap-2 rounded-xl border border-border bg-surface-muted px-3 py-2.5 text-xs text-muted-foreground">
            <Spinner className="size-3.5" />
            <span>{t("Validating manifests and package integrity…")}</span>
          </div>
        ) : validation ? (
          <div
            className={cn(
              "mt-3 rounded-xl border p-2.5",
              validation.valid
                ? "border-success/30 bg-success-surface"
                : "border-danger/30 bg-danger-surface",
            )}
          >
            <div
              className={cn(
                "flex flex-wrap items-center gap-1.5 text-[12.5px] font-semibold",
                validation.valid ? "text-success" : "text-danger",
              )}
            >
              {validation.valid ? (
                <CheckCircle2 aria-hidden="true" className="size-4 shrink-0" />
              ) : (
                <XCircle aria-hidden="true" className="size-4 shrink-0" />
              )}
              <span>{validation.valid ? t("Valid") : t("Invalid")}</span>
              {validation.valid ? (
                <span className="font-normal">
                  · {t("Ready to install and enable.")}
                </span>
              ) : (
                <span className="font-normal">
                  · {t("{count} failed", { count: failedChecks })}
                </span>
              )}
            </div>
            <p className="mt-1 ml-6 text-[11px] leading-relaxed text-muted-foreground [overflow-wrap:anywhere]">
              {validation.valid
                ? [
                    validation.qualified_key,
                    validation.version ? `v${validation.version}` : null,
                    execution?.label,
                    validation.content_hash,
                  ]
                    .filter(Boolean)
                    .join(" · ")
                : t("Fix the failing checks before installing.")}
            </p>
            <ul className="mt-2.5 flex flex-col gap-1.5">
              {validation.checks.map((check, index) => (
                <li
                  key={`${check.code}-${index}`}
                  className="flex items-start gap-1.5 text-[11.5px] leading-relaxed"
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
                    <span className="font-semibold text-foreground">
                      {check.code}
                    </span>
                    <span className="ml-1.5 text-muted-foreground [overflow-wrap:anywhere]">
                      {check.message}
                    </span>
                  </div>
                </li>
              ))}
            </ul>
          </div>
        ) : null}

        <div className="mt-3.5 flex items-center justify-end gap-2 border-t border-border pt-3">
          <Button
            size="sm"
            variant="secondary"
            className="h-8 rounded-[9px] px-3 text-xs"
            disabled={installing}
            onClick={close}
          >
            {t("Cancel")}
          </Button>
          <Button
            size="sm"
            variant="secondary"
            className="h-8 rounded-[9px] px-3 text-xs"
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
            className={cn(
              "h-8 rounded-[9px] px-3 text-xs font-medium",
              PLUGIN_PRIMARY_BUTTON_CLASS,
            )}
            disabled={
              readOnly ||
              installing ||
              !validation?.valid ||
              path.trim().length === 0
            }
            onClick={() => void handleInstall()}
          >
            {installing ? (
              <Spinner className="size-3.5" />
            ) : (
              <Download aria-hidden="true" className="size-3.5" />
            )}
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
      ? mode === "update" && plugin.latest_version
        ? `v${plugin.version} → v${plugin.latest_version}`
        : `v${plugin.version}`
      : "";
  const currentExecution = details
    ? pluginExecutionMetadata(details.currentExecution)
    : null;
  const nextExecution = details
    ? pluginExecutionMetadata(details.nextExecution)
    : null;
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
      bare
      className="w-[min(640px,calc(100vw-2rem))] rounded-2xl border border-border-strong bg-surface p-4 text-foreground shadow-2xl"
    >
      {active && plugin && mode && details ? (
        <div className="flex flex-col">
          <PluginDialogHeader
            icon={
              <ShieldCheck
                aria-hidden="true"
                className="size-4"
                strokeWidth={1.8}
              />
            }
            title={t("Confirm permission and execution tier changes")}
            subtitle={
              <span className="inline-flex flex-wrap items-center gap-1.5">
                <span className="font-medium text-foreground">
                  {plugin.name}
                </span>
                <span aria-hidden="true">·</span>
                <span>
                  {t("Requires explicit confirmation before applying.")}
                </span>
              </span>
            }
            closeDisabled={busy}
            onClose={() => onOpenChange(false)}
          />

          <div className="mb-2 flex items-start gap-2 rounded-[10px] border border-warning/32 bg-warning-surface px-2.5 py-2 text-xs leading-relaxed text-warning">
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
          </div>

          <div className="flex flex-col gap-2">
            <div className="grid grid-cols-[84px_minmax(0,1fr)] items-start gap-2.5 rounded-[10px] border border-border bg-surface-muted px-2.5 py-2 text-xs">
              <span className="pt-px text-[11px] text-muted-foreground/75">
                {t("Version")}
              </span>
              <div className="flex min-w-0 flex-col gap-1.5 leading-relaxed">
                <span className="font-mono text-foreground">{versionLine}</span>
              </div>
            </div>
            <div className="grid grid-cols-[84px_minmax(0,1fr)] items-start gap-2.5 rounded-[10px] border border-border bg-surface-muted px-2.5 py-2 text-xs">
              <span className="pt-px text-[11px] text-muted-foreground/75">
                {t("Execution tier")}
              </span>
              <div className="flex min-w-0 flex-wrap items-center gap-1.5 leading-relaxed">
                {details.executionChanged &&
                currentExecution &&
                nextExecution ? (
                  <>
                    <span>{t(currentExecution.label)}</span>
                    <span
                      aria-hidden="true"
                      className="font-semibold text-warning"
                    >
                      →
                    </span>
                    <span className="font-semibold text-warning">
                      {t(nextExecution.label)}
                    </span>
                  </>
                ) : (
                  <span>
                    {nextExecution ? t(nextExecution.label) : plugin.execution}
                  </span>
                )}
              </div>
            </div>
            <div className="grid grid-cols-[84px_minmax(0,1fr)] items-start gap-2.5 rounded-[10px] border border-border bg-surface-muted px-2.5 py-2 text-xs">
              <span className="pt-px text-[11px] text-muted-foreground/75">
                {t("Capabilities")}
              </span>
              <div className="flex min-w-0 flex-col gap-1.5 leading-relaxed">
                <span className="font-mono text-foreground">
                  {details.previousCapabilityCount} →{" "}
                  {details.nextCapabilityCount}
                </span>
              </div>
            </div>
            <div className="grid grid-cols-[84px_minmax(0,1fr)] items-start gap-2.5 rounded-[10px] border border-border bg-surface-muted px-2.5 py-2 text-xs">
              <span className="pt-px text-[11px] text-muted-foreground/75">
                {t("Added capabilities")}
              </span>
              <div className="flex min-w-0 flex-col gap-1.5 leading-relaxed">
                {details.addedCapabilities.length > 0 ? (
                  details.addedCapabilities.map((capability) => (
                    <div key={capability} className="flex items-start gap-1.5">
                      <AlertTriangle
                        aria-hidden="true"
                        className="mt-1 size-3 shrink-0 text-warning"
                      />
                      <div className="min-w-0">
                        <b className="font-semibold text-foreground">
                          {t(pluginCapabilityDescription(capability))}
                        </b>{" "}
                        <code className="rounded-[5px] border border-border bg-surface px-1 py-px font-mono text-[10.5px] text-muted-foreground">
                          {capability}
                        </code>
                      </div>
                    </div>
                  ))
                ) : (
                  <span className="text-muted-foreground">
                    {t("No new host capabilities.")}
                  </span>
                )}
              </div>
            </div>
          </div>

          <p className="mt-2.5 text-[11px] leading-relaxed text-muted-foreground">
            {t(
              "This action will only be applied after you confirm. Nothing is changed while the dialog is open.",
            )}
          </p>

          <div className="mt-3.5 flex items-center justify-end gap-2 border-t border-border pt-3">
            <Button
              size="sm"
              variant="secondary"
              className="h-8 rounded-[9px] px-3 text-xs"
              disabled={busy}
              onClick={() => onOpenChange(false)}
            >
              {t("Cancel")}
            </Button>
            <Button
              size="sm"
              className={cn(
                "h-8 rounded-[9px] px-3 text-xs font-medium",
                PLUGIN_PRIMARY_BUTTON_CLASS,
              )}
              disabled={readOnly || busy}
              onClick={onConfirm}
            >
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
      bare
      className="w-[min(560px,calc(100vw-2rem))] rounded-2xl border border-border-strong bg-surface p-4 text-foreground shadow-2xl"
    >
      {target ? (
        <div className="flex flex-col">
          <PluginDialogHeader
            icon={<Trash2 aria-hidden="true" className="size-4" />}
            tone="danger"
            title={t("Uninstall {name}?", { name: target.name })}
            subtitle={t(
              "Uninstalls apply immediately without restarting Braid.",
            )}
            closeDisabled={busy}
            onClose={() => onOpenChange(false)}
          />
          <div className="flex items-center gap-2.5 rounded-xl border border-border bg-surface-muted px-2.5 py-2.5">
            <PluginTileArt plugin={target} size="sm" />
            <div className="min-w-0">
              <div className="text-[12.5px] font-semibold text-foreground">
                {target.name} v{target.version}
              </div>
              <div className="mt-0.5 font-mono text-[10.5px] text-muted-foreground/75">
                {target.qualified_key}
              </div>
            </div>
          </div>
          <p className="mt-3 mb-2.5 text-[11.5px] leading-relaxed text-muted-foreground">
            {t(
              "Uninstalling removes this plugin's panels, commands, mentions, roles and MCP servers from this host immediately; existing session history is unaffected. Settings and plugin storage are kept by default and remain available if you reinstall.",
            )}
          </p>
          <label
            htmlFor={checkboxId}
            className="flex cursor-pointer items-start gap-2 text-xs text-foreground"
          >
            <Checkbox
              id={checkboxId}
              checked={purgeData}
              disabled={readOnly || busy}
              className="mt-0.5"
              aria-label={t("Also delete this plugin's local data")}
              onCheckedChange={(checked) => onPurgeDataChange(checked === true)}
            />
            <span className="min-w-0">
              <b className="font-semibold">
                {t("Also delete this plugin's local data")}
              </b>
              <span className="mt-0.5 block text-[10.5px] leading-relaxed text-muted-foreground/75">
                {t(
                  "Includes plugin storage and settings. This cannot be undone.",
                )}
              </span>
            </span>
          </label>
          <div className="mt-3.5 flex items-center justify-end gap-2 border-t border-border pt-3">
            <Button
              size="sm"
              variant="secondary"
              className="h-8 rounded-[9px] px-3 text-xs"
              disabled={busy}
              onClick={() => onOpenChange(false)}
            >
              {t("Cancel")}
            </Button>
            <Button
              size="sm"
              variant="secondary"
              className={cn(
                "h-8 rounded-[9px] px-3 text-xs font-medium",
                PLUGIN_DANGER_BUTTON_CLASS,
              )}
              disabled={readOnly || busy}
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
      ) : null}
    </Dialog>
  );
}
