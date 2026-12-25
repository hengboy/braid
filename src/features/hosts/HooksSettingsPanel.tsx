import type {
  HookConfigEntry,
  HooksConfigResponse,
} from "@braid/client-runtime";
import {
  AlertCircle,
  CheckCircle2,
  RefreshCw,
  RotateCw,
  Save,
} from "lucide-react";
import { useEffect, useId, useState } from "react";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Skeleton } from "@/components/ui/skeleton";
import { failureOr } from "@/lib/errors";
import { useT } from "@/lib/i18n";
import { cn } from "@/lib/utils";

export type HooksSettingsPanelProps = {
  /** Reads the active hooks and whether the host allows editing them. */
  loadHooks?: () => Promise<HooksConfigResponse>;
  /** Validates and activates a candidate hooks.toml document. */
  saveHooks?: (contents: string) => Promise<HooksConfigResponse>;
  /** Re-reads an operator-edited hooks.toml from disk. */
  reloadHooks?: () => Promise<HooksConfigResponse>;
};

type BusyAction = "save" | "reload";

type Feedback = { tone: "success" | "danger"; message: string };

function hookCommand(entry: HookConfigEntry): string {
  return [entry.command, ...entry.args].join(" ");
}

function FeedbackAlert({ feedback }: { feedback: Feedback }) {
  const t = useT();
  const danger = feedback.tone === "danger";
  return (
    <div
      role={danger ? "alert" : "status"}
      data-testid="hooks-feedback"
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
      <div className="min-w-0 [overflow-wrap:anywhere]">
        {t(feedback.message)}
      </div>
    </div>
  );
}

/**
 * Settings → Hosts → Hooks. It renders the active hook configuration returned
 * by `GET /api/hooks` and, only when the host reports `editable`, offers a
 * TOML editor saved through `PUT /api/hooks` plus a file reload through
 * `POST /api/hooks/reload`. `<data dir>/hooks.toml` stays the single source of
 * truth; the editor only submits a candidate document.
 */
export function HooksSettingsPanel({
  loadHooks,
  saveHooks,
  reloadHooks,
}: HooksSettingsPanelProps) {
  const t = useT();
  const editorId = useId();
  const [config, setConfig] = useState<HooksConfigResponse | null>(null);
  const [loading, setLoading] = useState(true);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [retryTick, setRetryTick] = useState(0);
  const [contents, setContents] = useState("");
  const [busy, setBusy] = useState<BusyAction | null>(null);
  const [feedback, setFeedback] = useState<Feedback | null>(null);

  useEffect(() => {
    let cancelled = false;
    setLoading(true);
    setLoadError(null);
    if (!loadHooks) {
      setConfig(null);
      setLoading(false);
      return;
    }
    void loadHooks()
      .then((next) => {
        if (cancelled) {
          return;
        }
        setConfig(next);
        setLoading(false);
      })
      .catch((caught: unknown) => {
        if (cancelled) {
          return;
        }
        setLoadError(
          failureOr(caught, t("Could not load hooks configuration.")),
        );
        setConfig(null);
        setLoading(false);
      });
    return () => {
      cancelled = true;
    };
  }, [loadHooks, retryTick, t]);

  if (!loadHooks) {
    return (
      <section
        role="status"
        data-testid="hooks-settings"
        className="flex flex-col gap-3"
      >
        <h3 className="text-xs font-semibold tracking-wide text-foreground uppercase">
          {t("Hooks")}
        </h3>
        <div className="rounded-md border border-dashed border-border-strong bg-surface/50 px-3 py-4 text-xs text-muted-foreground">
          {t("Hooks configuration is unavailable on this host version.")}
        </div>
      </section>
    );
  }

  if (loading && !config) {
    return (
      <section
        aria-busy="true"
        data-testid="hooks-settings"
        className="flex flex-col gap-3"
      >
        <h3 className="text-xs font-semibold tracking-wide text-foreground uppercase">
          {t("Hooks")}
        </h3>
        <span className="sr-only">{t("Loading hooks configuration…")}</span>
        <Skeleton className="h-[92px] rounded-card border border-border bg-surface-muted" />
      </section>
    );
  }

  if (!config && loadError) {
    return (
      <section
        role="alert"
        data-testid="hooks-settings"
        className="flex flex-col gap-3 rounded-card border border-danger/35 bg-danger-surface/40 p-3"
      >
        <h3 className="text-xs font-semibold tracking-wide text-foreground uppercase">
          {t("Hooks")}
        </h3>
        <div className="flex items-start gap-2 text-xs text-danger">
          <AlertCircle aria-hidden="true" className="mt-0.5 size-4 shrink-0" />
          <div className="flex min-w-0 flex-col gap-1">
            <span className="font-medium">
              {t("Could not load hooks configuration.")}
            </span>
            <span className="[overflow-wrap:anywhere]">{loadError}</span>
          </div>
        </div>
        <div>
          <Button
            data-testid="hooks-retry"
            size="sm"
            variant="outline"
            onClick={() => setRetryTick((tick) => tick + 1)}
          >
            <RefreshCw aria-hidden="true" className="size-3.5" />
            {t("Retry")}
          </Button>
        </div>
      </section>
    );
  }

  if (!config) {
    return null;
  }

  const editable = config.editable;
  const canSave =
    editable &&
    Boolean(saveHooks) &&
    busy === null &&
    contents.trim().length > 0;
  const save = async () => {
    if (!saveHooks || !canSave) {
      return;
    }
    setBusy("save");
    setFeedback(null);
    try {
      const next = await saveHooks(contents);
      setConfig(next);
      setContents("");
      setFeedback({
        tone: "success",
        message: t("Hooks configuration saved."),
      });
    } catch (caught) {
      setFeedback({
        tone: "danger",
        message: failureOr(caught, t("Could not save hooks configuration.")),
      });
    } finally {
      setBusy(null);
    }
  };

  const reload = async () => {
    if (!reloadHooks || !editable || busy !== null) {
      return;
    }
    setBusy("reload");
    setFeedback(null);
    try {
      const next = await reloadHooks();
      setConfig(next);
      setFeedback({
        tone: "success",
        message: t("Hooks reloaded from hooks.toml."),
      });
    } catch (caught) {
      setFeedback({
        tone: "danger",
        message: failureOr(caught, t("Could not reload hooks configuration.")),
      });
    } finally {
      setBusy(null);
    }
  };

  return (
    <section data-testid="hooks-settings" className="flex flex-col gap-3">
      <div className="flex items-center justify-between gap-2">
        <h3 className="text-xs font-semibold tracking-wide text-foreground uppercase">
          {t("Hooks")}
        </h3>
        <span className="text-xs text-muted-foreground">
          {config.hooks.length === 1
            ? t("{count} hook", { count: config.hooks.length })
            : t("{count} hooks", { count: config.hooks.length })}
        </span>
      </div>
      <p className="text-xs text-muted-foreground">
        {t("Session hook commands from the host's hooks.toml.")}
      </p>
      {!editable ? (
        <div
          data-testid="hooks-readonly"
          className="rounded-md border border-accent/30 bg-accent/10 px-3 py-2 text-xs text-foreground"
        >
          <p>
            {t(
              "Read-only — hook commands can only be edited on the local embedded host.",
            )}
          </p>
        </div>
      ) : null}
      {feedback ? <FeedbackAlert feedback={feedback} /> : null}
      <section aria-label={t("Active hooks")} className="flex flex-col gap-2">
        <h4 className="text-[10px] font-semibold tracking-widest text-muted-foreground uppercase">
          {t("Active hooks")}
        </h4>
        {config.hooks.length === 0 ? (
          <p
            data-testid="hooks-empty"
            className="rounded-md border border-dashed border-border bg-surface p-3 text-xs text-muted-foreground"
          >
            {t("No hooks configured.")}
          </p>
        ) : (
          <ul
            data-testid="hooks-list"
            className="flex flex-col overflow-hidden rounded-md border border-border bg-surface"
          >
            {config.hooks.map((entry, index) => (
              <li
                key={entry.id}
                data-testid={`hook-row-${entry.id}`}
                className={cn(
                  "flex flex-col gap-1 px-3 py-2",
                  index > 0 && "border-t border-border",
                )}
              >
                <div className="flex items-center justify-between gap-2">
                  <span className="min-w-0 truncate text-sm font-medium text-foreground">
                    {entry.id}
                  </span>
                  <div className="flex shrink-0 items-center gap-1.5">
                    <Badge tone="info">{entry.event}</Badge>
                    <Badge tone={entry.enabled ? "success" : "neutral"}>
                      {entry.enabled ? t("Enabled") : t("Disabled")}
                    </Badge>
                  </div>
                </div>
                <span className="font-mono text-xs break-all text-muted-foreground">
                  {hookCommand(entry)}
                </span>
                <span className="text-[11px] text-muted-foreground">
                  {t("When")}: {entry.when} · {t("CWD")}: {entry.cwd} ·{" "}
                  {t("Timeout")}: {entry.timeout_secs}s
                </span>
              </li>
            ))}
          </ul>
        )}
      </section>
      <section className="flex flex-col gap-2">
        <label
          htmlFor={editorId}
          className="text-[10px] font-semibold tracking-widest text-muted-foreground uppercase"
        >
          {t("hooks.toml contents")}
        </label>
        <textarea
          id={editorId}
          data-testid="hooks-editor"
          aria-label={t("hooks.toml contents")}
          value={contents}
          onChange={(event) => {
            setContents(event.target.value);
            setFeedback(null);
          }}
          disabled={!editable}
          readOnly={!editable}
          spellCheck={false}
          placeholder={
            editable
              ? t("Paste or edit hooks.toml TOML here.")
              : t("Editing is read-only on this host.")
          }
          className="min-h-[120px] w-full resize-y rounded-md border border-border bg-surface px-2.5 py-2 font-mono text-xs text-foreground placeholder:text-muted-foreground/60 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus disabled:cursor-not-allowed disabled:opacity-55"
        />
        <div className="flex items-center justify-end gap-2">
          <Button
            data-testid="hooks-reload"
            size="sm"
            variant="outline"
            disabled={!editable || !reloadHooks || busy !== null}
            onClick={() => void reload()}
          >
            <RotateCw aria-hidden="true" className="size-3.5" />
            {busy === "reload" ? t("Reloading…") : t("Reload from file")}
          </Button>
          <Button
            data-testid="hooks-save"
            size="sm"
            disabled={!canSave}
            onClick={() => void save()}
          >
            <Save aria-hidden="true" className="size-3.5" />
            {busy === "save" ? t("Saving…") : t("Save hooks")}
          </Button>
        </div>
      </section>
    </section>
  );
}
