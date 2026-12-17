import { CheckCircle2, Download, Loader2, TriangleAlert } from "lucide-react";
import type { ReactElement, ReactNode } from "react";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { useT } from "@/lib/i18n";
import type { AppUpdateProgress } from "@/platform";
import { downloadLabel, downloadPercent } from "./appUpdateProgress";
import {
  type DesktopUpdateController,
  useDesktopUpdate,
} from "./useDesktopUpdate";

function DownloadProgress({
  progress,
}: {
  progress: AppUpdateProgress;
}): ReactElement {
  const t = useT();
  const percent = downloadPercent(progress);
  const label = downloadLabel(progress);
  return (
    <div className="flex flex-col gap-2">
      <div
        role="progressbar"
        aria-label={t("Downloading Braid update")}
        aria-valuemin={0}
        aria-valuemax={100}
        aria-valuenow={percent ?? undefined}
        className="h-1.5 w-full overflow-hidden rounded-full bg-surface-muted"
      >
        <div
          className="h-full rounded-full bg-accent transition-all"
          style={{ width: `${percent ?? 0}%` }}
        />
      </div>
      <div className="flex justify-end">
        <Badge tone="info">{label}</Badge>
      </div>
    </div>
  );
}

/**
 * Desktop-only update surface inside Settings -> About & Diagnostics. It reads
 * the optional Tauri updater bridge lazily and hides completely in browser
 * mode or when the running adapter has no update methods.
 */
export function DesktopUpdateCard({
  update,
}: {
  update?: DesktopUpdateController;
}): ReactElement | null {
  if (update) {
    return <DesktopUpdateView update={update} />;
  }
  return <StandaloneDesktopUpdateCard />;
}

function StandaloneDesktopUpdateCard(): ReactElement | null {
  const update = useDesktopUpdate({ autoCheck: false });
  return <DesktopUpdateView update={update} />;
}

function DesktopUpdateView({
  update,
}: {
  update: DesktopUpdateController;
}): ReactElement | null {
  const t = useT();
  const { phase, busy } = update;
  if (!update.supported) {
    return null;
  }

  let body: ReactNode;
  switch (phase.kind) {
    case "idle":
      body = (
        <div className="flex flex-col gap-2 rounded-md border border-border bg-surface p-3">
          <div className="flex min-w-0 items-start gap-2">
            <Download
              aria-hidden="true"
              className="mt-0.5 size-4 shrink-0 text-muted-foreground"
            />
            <div className="flex min-w-0 flex-col gap-0.5">
              <span className="text-sm font-medium text-foreground">
                {t("Braid updates")}
              </span>
              <span className="text-xs text-muted-foreground">
                {t("Check the signed release feed for a newer desktop build.")}
              </span>
            </div>
          </div>
          <div className="flex justify-end">
            <Button
              size="sm"
              variant="secondary"
              disabled={busy}
              onClick={() => void update.checkForUpdates()}
            >
              {t("Check for updates")}
            </Button>
          </div>
        </div>
      );
      break;
    case "checking":
      body = (
        <div className="flex items-center justify-between gap-2 rounded-md border border-border bg-surface p-3">
          <div className="flex items-center gap-2 text-xs text-muted-foreground">
            <Loader2 aria-hidden="true" className="size-4 animate-spin" />
            <span>{t("Checking for updates…")}</span>
          </div>
          <Badge tone="neutral">{t("Checking")}</Badge>
        </div>
      );
      break;
    case "up_to_date":
      body = (
        <div className="flex flex-col gap-2 rounded-md border border-border bg-surface p-3">
          <div className="flex items-start justify-between gap-2">
            <div className="flex min-w-0 items-start gap-2">
              <CheckCircle2
                aria-hidden="true"
                className="mt-0.5 size-4 shrink-0 text-success"
              />
              <span className="text-sm font-medium text-foreground">
                {t("Braid is up to date")}
              </span>
            </div>
            <Badge tone="success">{t("Up to date")}</Badge>
          </div>
          <p className="text-xs text-muted-foreground">
            {t("No newer desktop build is available.")}
          </p>
          <div className="flex justify-end">
            <Button
              size="sm"
              variant="secondary"
              disabled={busy}
              onClick={() => void update.checkForUpdates()}
            >
              {t("Check again")}
            </Button>
          </div>
        </div>
      );
      break;
    case "available":
      body = (
        <div className="flex flex-col gap-2 rounded-md border border-border bg-surface p-3">
          <div className="flex items-start justify-between gap-2">
            <div className="flex min-w-0 flex-col gap-1">
              <span className="text-sm font-medium text-foreground">
                {t("Braid {version} is available", {
                  version: phase.info.version,
                })}
              </span>
              {phase.info.releaseNotes ? (
                <p className="text-xs whitespace-pre-wrap text-muted-foreground">
                  {phase.info.releaseNotes}
                </p>
              ) : null}
            </div>
            <Badge tone="info">{t("Update available")}</Badge>
          </div>
          <div className="flex flex-wrap items-center justify-between gap-2">
            <span className="text-xs text-muted-foreground">
              {t("Installs the signed update, then asks you to restart.")}
            </span>
            <Button
              size="sm"
              disabled={busy}
              onClick={() => void update.installUpdate(phase.info)}
            >
              {t("Install update")}
            </Button>
          </div>
        </div>
      );
      break;
    case "downloading":
      body = (
        <div className="flex flex-col gap-2 rounded-md border border-border bg-surface p-3">
          <div className="flex items-start justify-between gap-2">
            <div className="flex min-w-0 items-center gap-2">
              <Loader2
                aria-hidden="true"
                className="size-4 shrink-0 animate-spin text-muted-foreground"
              />
              <span className="truncate text-sm font-medium text-foreground">
                {t("Downloading Braid {version}…", {
                  version: phase.info.version,
                })}
              </span>
            </div>
          </div>
          <DownloadProgress progress={phase.progress} />
        </div>
      );
      break;
    case "restart":
      body = (
        <div className="flex flex-col gap-2 rounded-md border border-border bg-surface p-3">
          <div className="flex items-start justify-between gap-2">
            <div className="flex min-w-0 items-start gap-2">
              <CheckCircle2
                aria-hidden="true"
                className="mt-0.5 size-4 shrink-0 text-success"
              />
              <span className="text-sm font-medium text-foreground">
                {t("Braid {version} is ready to install", {
                  version: phase.info.version,
                })}
              </span>
            </div>
            <Badge tone="success">{t("Downloaded")}</Badge>
          </div>
          <p className="text-xs text-muted-foreground">
            {t("Restart Braid to finish installing.")}
          </p>
          <div className="flex justify-end">
            <Button
              size="sm"
              disabled={busy}
              onClick={() => void update.restartApp()}
            >
              {t("Restart Braid")}
            </Button>
          </div>
        </div>
      );
      break;
    case "error":
      body = (
        <div className="flex flex-col gap-2 rounded-md border border-border bg-surface p-3">
          <div
            role="alert"
            className="flex items-start gap-2 rounded-md border border-danger/60 bg-danger-surface px-2.5 py-2 text-xs text-danger"
          >
            <TriangleAlert
              aria-hidden="true"
              className="mt-0.5 size-3.5 shrink-0"
            />
            <p>{phase.message}</p>
          </div>
          <div className="flex justify-end">
            <Button
              size="sm"
              variant="secondary"
              disabled={busy}
              onClick={() => void update.retry()}
            >
              {t("Try again")}
            </Button>
          </div>
        </div>
      );
      break;
  }

  return (
    <section className="flex flex-col gap-2">
      <div className="flex items-center justify-between gap-2">
        <h3 className="text-xs font-semibold tracking-wide text-foreground uppercase">
          {t("Desktop update")}
        </h3>
        <Badge tone="neutral">{t("Desktop only")}</Badge>
      </div>
      {body}
    </section>
  );
}
