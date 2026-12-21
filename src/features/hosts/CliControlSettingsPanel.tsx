import type { CliControlStatus } from "@braid/protocol-ts";
import {
  AlertCircle,
  AlertTriangle,
  CheckCircle2,
  Link2,
  Loader2,
  Lock,
  ShieldAlert,
  Sparkles,
  Terminal,
} from "lucide-react";
import { useEffect, useState } from "react";
import { Badge, type BadgeTone } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { failureOr } from "@/lib/errors";
import { type Translate, useT } from "@/lib/i18n";
import { cn } from "@/lib/utils";

export type CliControlSettingsPanelProps = {
  loadStatus?: () => Promise<CliControlStatus>;
  setEnabled?: (enabled: boolean) => Promise<CliControlStatus>;
  installSkill?: () => Promise<CliControlStatus>;
};

type PendingAction = "enable" | "disable" | "install";

type Feedback = {
  tone: "success" | "danger";
  scope: "control" | "skill";
  message: string;
};

function targetInfo(
  target: string,
  t: Translate,
): { label: string; glyph: string } {
  switch (target) {
    case "claude":
      return { label: t("Claude"), glyph: "CL" };
    case "codex":
      return { label: t("Codex"), glyph: "CX" };
    case "opencode":
      return { label: t("OpenCode"), glyph: "OC" };
    default: {
      const raw = target || "cli";
      return {
        label: raw.charAt(0).toUpperCase() + raw.slice(1),
        glyph: raw.slice(0, 2).toUpperCase(),
      };
    }
  }
}

function targetTone(installed: boolean, upToDate: boolean): BadgeTone {
  if (installed && upToDate) {
    return "success";
  }
  return installed ? "warning" : "neutral";
}

function FeedbackAlert({ feedback }: { feedback: Feedback }) {
  const danger = feedback.tone === "danger";
  return (
    <div
      role={danger ? "alert" : "status"}
      className={cn(
        "flex items-start gap-2 rounded-lg border px-2.5 py-2 text-2xs leading-relaxed",
        danger
          ? "border-danger/35 bg-danger-surface text-danger"
          : "border-success/35 bg-success-surface text-success",
      )}
    >
      {danger ? (
        <AlertCircle aria-hidden="true" className="mt-0.5 size-3.5 shrink-0" />
      ) : (
        <CheckCircle2 aria-hidden="true" className="mt-0.5 size-3.5 shrink-0" />
      )}
      <div className="min-w-0">{feedback.message}</div>
    </div>
  );
}

export function CliControlSettingsPanel({
  loadStatus,
  setEnabled,
  installSkill,
}: CliControlSettingsPanelProps) {
  const t = useT();
  const [status, setStatus] = useState<CliControlStatus | null>(null);
  const [loading, setLoading] = useState(true);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [pendingAction, setPendingAction] = useState<PendingAction | null>(
    null,
  );
  const [confirming, setConfirming] = useState(false);
  const [feedback, setFeedback] = useState<Feedback | null>(null);

  useEffect(() => {
    let cancelled = false;
    setLoading(true);
    setLoadError(null);
    if (!loadStatus) {
      setStatus(null);
      setLoading(false);
      return;
    }
    void loadStatus()
      .then((next) => {
        if (!cancelled) {
          setStatus(next);
          setLoadError(null);
          setLoading(false);
        }
      })
      .catch((caught: unknown) => {
        if (!cancelled) {
          setLoadError(failureOr(caught, t("Could not read CLI settings.")));
          setStatus(null);
          setLoading(false);
        }
      });
    return () => {
      cancelled = true;
    };
  }, [loadStatus, t]);

  const apply = async (
    kind: PendingAction,
    action: () => Promise<CliControlStatus>,
    successMessage: (next: CliControlStatus) => string,
  ) => {
    if (busy) {
      return;
    }
    setBusy(true);
    setPendingAction(kind);
    setFeedback(null);
    try {
      const next = await action();
      setStatus(next);
      setConfirming(false);
      setFeedback({
        tone: "success",
        scope: kind === "install" ? "skill" : "control",
        message: successMessage(next),
      });
    } catch (caught) {
      setFeedback({
        tone: "danger",
        scope: kind === "install" ? "skill" : "control",
        message: failureOr(caught, t("The CLI setting could not be updated.")),
      });
    } finally {
      setBusy(false);
      setPendingAction(null);
    }
  };

  if (loading) {
    return (
      <div aria-busy="true" className="flex flex-col gap-3">
        <span className="sr-only">{t("Loading CLI settings…")}</span>
        <div className="h-[58px] animate-pulse rounded-card border border-border bg-surface-muted" />
        <div className="flex animate-pulse flex-col gap-2.5 rounded-card border border-border bg-surface p-3.5">
          <div className="h-2.5 w-1/4 rounded bg-surface-muted" />
          <div className="h-2.5 w-3/4 rounded bg-surface-muted" />
          <div className="h-2.5 w-2/5 rounded bg-surface-muted" />
        </div>
        <div className="flex animate-pulse flex-col gap-2.5 rounded-card border border-border bg-surface p-3.5">
          <div className="h-2.5 w-1/4 rounded bg-surface-muted" />
          <div className="h-2.5 w-1/2 rounded bg-surface-muted" />
          <div className="h-2.5 w-3/4 rounded bg-surface-muted" />
          <div className="h-2.5 w-2/5 rounded bg-surface-muted" />
        </div>
      </div>
    );
  }
  if (!status && loadError) {
    return (
      <div
        role="alert"
        className="flex flex-col items-center justify-center gap-2 rounded-card border border-dashed border-border-strong bg-surface/50 px-5 py-10 text-center"
      >
        <div
          aria-hidden="true"
          className="mb-1 grid size-10 place-items-center rounded-xl border border-danger/35 bg-danger-surface text-danger"
        >
          <AlertTriangle className="size-5" />
        </div>
        <h3 className="text-xs font-semibold text-foreground">
          {t("Could not read CLI settings.")}
        </h3>
        <p className="max-w-[380px] text-2xs leading-relaxed text-muted-foreground">
          {t(
            "The local CLI control status and Braid skill installation could not be read. Check the host connection and try again.",
          )}
        </p>
      </div>
    );
  }
  if (!status?.available) {
    return (
      <div
        role="status"
        className="flex flex-col items-center justify-center gap-2 rounded-card border border-dashed border-border-strong bg-surface/50 px-5 py-10 text-center"
      >
        <div
          aria-hidden="true"
          className="mb-1 grid size-10 place-items-center rounded-xl border border-border bg-surface-muted text-muted-foreground"
        >
          <Lock className="size-5" />
        </div>
        <h3 className="text-xs font-semibold text-foreground">
          {t("CLI and Skills settings unavailable")}
        </h3>
        <p className="max-w-[380px] text-2xs leading-relaxed text-muted-foreground">
          {t("CLI control settings are unavailable on this host version.")}
        </p>
      </div>
    );
  }

  const targets = status.skill_targets;
  const total = targets.length;
  const current = targets.filter(
    (target) => target.installed && target.up_to_date,
  ).length;
  const outdated = targets.filter(
    (target) => target.installed && !target.up_to_date,
  ).length;
  const missing = targets.filter((target) => !target.installed).length;
  const allCurrent = total > 0 && current === total;

  const skillDotClass = allCurrent
    ? "bg-success"
    : total > 0
      ? "bg-warning"
      : "bg-muted-foreground";

  let skillSummary = t("No installable CLI targets detected.");
  if (total > 0) {
    if (allCurrent) {
      skillSummary = t("All installed and up to date.");
    } else {
      const parts: string[] = [];
      if (outdated > 0) {
        parts.push(t("{count} update available", { count: outdated }));
      }
      if (missing > 0) {
        parts.push(t("{count} not installed", { count: missing }));
      }
      skillSummary = parts.join(" · ");
    }
  }

  const skillCountLabel =
    total === 0
      ? t("No targets")
      : t("{current} / {total} up to date", { current, total });

  return (
    <section data-testid="cli-control-settings" className="flex flex-col gap-3">
      <section className="grid grid-cols-1 divide-y divide-border overflow-hidden rounded-card border border-border bg-surface sm:grid-cols-[0.9fr_1.3fr] sm:divide-x sm:divide-y-0">
        <div className="flex min-w-0 items-center gap-2.5 px-3.5 py-2.5">
          <div
            aria-hidden="true"
            className="grid size-7 shrink-0 place-items-center rounded-lg bg-accent/12 text-accent"
          >
            <Terminal className="size-3.5" />
          </div>
          <div className="min-w-0">
            <div className="text-2xs leading-tight text-muted-foreground">
              {t("Local CLI control")}
            </div>
            <div className="mt-0.5 flex items-center gap-1.5 text-xs font-semibold whitespace-nowrap text-foreground">
              <span
                aria-hidden="true"
                className={cn(
                  "size-1.5 shrink-0 rounded-full",
                  status.enabled ? "bg-success" : "bg-muted-foreground",
                )}
              />
              {status.enabled ? t("Enabled") : t("Not enabled")}
            </div>
            <div className="mt-0.5 truncate text-2xs leading-tight text-muted-foreground">
              {status.enabled
                ? t("Only processes by the same OS user can use it.")
                : t("Off by default, enable when needed.")}
            </div>
          </div>
        </div>
        <div className="flex min-w-0 items-center gap-2.5 px-3.5 py-2.5">
          <div
            aria-hidden="true"
            className="grid size-7 shrink-0 place-items-center rounded-lg bg-accent/12 text-accent"
          >
            <Sparkles className="size-3.5" />
          </div>
          <div className="min-w-0">
            <div className="text-2xs leading-tight text-muted-foreground">
              {t("Braid skill")}
            </div>
            <div className="mt-0.5 flex items-center gap-1.5 text-xs font-semibold whitespace-nowrap text-foreground">
              <span
                aria-hidden="true"
                className={cn("size-1.5 shrink-0 rounded-full", skillDotClass)}
              />
              {skillCountLabel}
            </div>
            <div className="mt-0.5 truncate text-2xs leading-tight text-muted-foreground">
              {skillSummary}
            </div>
          </div>
        </div>
      </section>

      <section className="flex flex-col gap-3 rounded-card border border-border bg-surface p-3.5">
        <div className="flex flex-wrap items-start gap-2.5">
          <div
            aria-hidden="true"
            className="grid size-8 shrink-0 place-items-center rounded-lg border border-border bg-surface-muted text-foreground"
          >
            <Terminal className="size-4" />
          </div>
          <div className="min-w-0 flex-1">
            <div className="flex flex-wrap items-center gap-2">
              <h3 className="text-xs font-semibold text-foreground">
                {t("CLI control channel")}
              </h3>
              <Badge tone={status.enabled ? "success" : "neutral"}>
                {status.enabled ? t("Enabled") : t("Off by default")}
              </Badge>
            </div>
            <p className="mt-0.5 text-2xs leading-relaxed text-muted-foreground">
              {t(
                "Braid-launched agents receive BRAID_* environment variables automatically. Enable this only to let your own terminal call the running desktop host.",
              )}
            </p>
          </div>
          <div className="ml-auto flex-none">
            {status.enabled ? (
              <Button
                size="sm"
                variant="outline"
                disabled={busy || !setEnabled}
                onClick={() =>
                  setEnabled
                    ? void apply(
                        "disable",
                        () => setEnabled(false),
                        () => t("Local CLI control disabled."),
                      )
                    : undefined
                }
              >
                {busy && pendingAction === "disable" ? (
                  <>
                    <Loader2
                      aria-hidden="true"
                      className="size-3.5 animate-spin"
                    />
                    {t("Disabling…")}
                  </>
                ) : (
                  t("Disable CLI control")
                )}
              </Button>
            ) : (
              <Button
                size="sm"
                data-testid="cli-control-enable"
                disabled={busy || !setEnabled || confirming}
                onClick={() => {
                  setFeedback(null);
                  setConfirming(true);
                }}
              >
                {busy && pendingAction === "enable" ? (
                  <>
                    <Loader2
                      aria-hidden="true"
                      className="size-3.5 animate-spin"
                    />
                    {t("Enabling…")}
                  </>
                ) : (
                  t("Enable local CLI control")
                )}
              </Button>
            )}
          </div>
        </div>

        {confirming && !status.enabled ? (
          <div className="flex items-start gap-2.5 rounded-lg border border-warning/35 bg-warning-surface p-2.5 text-foreground">
            <div
              aria-hidden="true"
              className="grid size-7 shrink-0 place-items-center rounded-md bg-warning/15 text-warning"
            >
              <ShieldAlert className="size-3.5" />
            </div>
            <div className="min-w-0 flex-1">
              <p className="text-xs font-semibold text-foreground">
                {t("Confirm enabling local CLI control?")}
              </p>
              <p className="mt-1 text-2xs leading-relaxed text-foreground/80">
                {t(
                  "Only processes running as the same OS user on this machine can use the local control file. They can read projects, threads and diffs, create threads/worktrees and send messages, but cannot approve tool permissions or read unpaired peer credentials.",
                )}
              </p>
              <div className="mt-2 flex flex-wrap items-center gap-2">
                <Button
                  size="sm"
                  data-testid="cli-control-confirm"
                  disabled={busy || !setEnabled}
                  onClick={() =>
                    setEnabled
                      ? void apply(
                          "enable",
                          () => setEnabled(true),
                          () => t("Local CLI control enabled."),
                        )
                      : undefined
                  }
                >
                  {busy && pendingAction === "enable" ? (
                    <>
                      <Loader2
                        aria-hidden="true"
                        className="size-3.5 animate-spin"
                      />
                      {t("Enabling…")}
                    </>
                  ) : (
                    t("Confirm enable")
                  )}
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
          </div>
        ) : null}

        {status.enabled && status.url ? (
          <div className="flex flex-wrap items-center justify-between gap-3 rounded-lg border border-border bg-surface-muted/40 px-3 py-2">
            <span className="flex items-center gap-1.5 text-2xs text-muted-foreground">
              <Link2 aria-hidden="true" className="size-3" />
              {t("Local control URL")}
            </span>
            <code className="rounded border border-border bg-surface px-1.5 py-0.5 font-mono text-2xs break-all text-foreground select-all">
              {status.url}
            </code>
          </div>
        ) : null}

        {feedback && feedback.scope === "control" ? (
          <FeedbackAlert feedback={feedback} />
        ) : null}
      </section>

      <section className="flex flex-col gap-3 rounded-card border border-border bg-surface p-3.5">
        <div className="flex flex-wrap items-start gap-2.5">
          <div
            aria-hidden="true"
            className="grid size-8 shrink-0 place-items-center rounded-lg border border-accent/30 bg-accent/10 text-accent"
          >
            <Sparkles className="size-4" />
          </div>
          <div className="min-w-0 flex-1">
            <div className="flex flex-wrap items-center gap-2">
              <h3 className="text-xs font-semibold text-foreground">
                {t("Braid skill")}
              </h3>
              <Badge tone={allCurrent ? "success" : "neutral"}>
                {skillCountLabel}
              </Badge>
            </div>
            <p className="mt-0.5 text-2xs leading-relaxed text-muted-foreground">
              {t(
                "Teaches agents when to call braid and how to create isolated worktrees safely.",
              )}
            </p>
          </div>
          <div className="ml-auto flex-none">
            <Button
              size="sm"
              variant={allCurrent ? "secondary" : "default"}
              data-testid="braid-skill-install"
              disabled={busy || !installSkill || total === 0}
              onClick={() =>
                installSkill
                  ? void apply("install", installSkill, (next) =>
                      t(
                        "Braid skill installed or refreshed: {count} targets are up to date.",
                        { count: next.skill_targets.length },
                      ),
                    )
                  : undefined
              }
            >
              {busy && pendingAction === "install" ? (
                <>
                  <Loader2
                    aria-hidden="true"
                    className="size-3.5 animate-spin"
                  />
                  {t("Installing…")}
                </>
              ) : (
                t("Install / refresh skill")
              )}
            </Button>
          </div>
        </div>

        {feedback && feedback.scope === "skill" ? (
          <FeedbackAlert feedback={feedback} />
        ) : null}

        <ul className="flex flex-col divide-y divide-border overflow-hidden rounded-lg border border-border bg-surface-muted/20">
          {targets.length === 0 ? (
            <li className="px-3 py-3.5 text-center text-2xs text-muted-foreground">
              {t("No installable CLI targets detected.")}
            </li>
          ) : (
            targets.map((target) => {
              const info = targetInfo(target.target, t);
              const tone = targetTone(target.installed, target.up_to_date);
              const dotClass =
                tone === "success"
                  ? "bg-success"
                  : tone === "warning"
                    ? "bg-warning"
                    : "bg-muted-foreground";
              return (
                <li
                  key={target.target}
                  className="flex min-w-0 items-center gap-2.5 px-3 py-2"
                >
                  <span
                    aria-hidden="true"
                    className="grid size-6 shrink-0 place-items-center rounded-md border border-border bg-surface-muted font-mono text-2xs font-bold tracking-wide text-muted-foreground"
                  >
                    {info.glyph}
                  </span>
                  <div className="min-w-0 flex-1">
                    <div className="text-xs leading-tight font-semibold text-foreground">
                      {info.label}
                    </div>
                    <div
                      title={target.path}
                      className="mt-0.5 truncate font-mono text-2xs leading-tight text-muted-foreground"
                    >
                      {target.path}
                    </div>
                  </div>
                  <Badge tone={tone} className="gap-1.5 text-2xs">
                    <span
                      aria-hidden="true"
                      className={cn("size-1.5 shrink-0 rounded-full", dotClass)}
                    />
                    {tone === "success"
                      ? t("Installed")
                      : tone === "warning"
                        ? t("Update available")
                        : t("Not installed")}
                  </Badge>
                </li>
              );
            })
          )}
        </ul>
      </section>
    </section>
  );
}
