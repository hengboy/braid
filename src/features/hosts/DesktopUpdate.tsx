import { CheckCircle2, Download, Loader2, TriangleAlert } from "lucide-react";
import {
  type ReactElement,
  type ReactNode,
  useEffect,
  useRef,
  useState,
} from "react";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { failureOr } from "@/lib/errors";
import { useT } from "@/lib/i18n";
import {
  type AppUpdateInfo,
  type AppUpdateProgress,
  getPlatform,
  type Platform,
  platformMode,
} from "@/platform";

const CHECK_FALLBACK =
  "Could not check for updates. Check your network and try again.";
const INSTALL_FALLBACK =
  "Could not install the update. Check your network and try again.";
const RESTART_FALLBACK = "Could not restart Braid.";

type UpdatePhase =
  | { kind: "idle" }
  | { kind: "checking" }
  | { kind: "up_to_date" }
  | { kind: "available"; info: AppUpdateInfo }
  | { kind: "downloading"; info: AppUpdateInfo; progress: AppUpdateProgress }
  | { kind: "restart"; info: AppUpdateInfo }
  | { kind: "error"; message: string };

function formatByteCount(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) {
    return "0 B";
  }
  if (bytes < 1024) {
    return `${Math.round(bytes)} B`;
  }
  const units = ["KB", "MB", "GB"];
  let value = bytes / 1024;
  let index = 0;
  while (value >= 1024 && index < units.length - 1) {
    value /= 1024;
    index += 1;
  }
  return `${value.toFixed(1)} ${units[index]}`;
}

function DownloadProgress({
  progress,
}: {
  progress: AppUpdateProgress;
}): ReactElement {
  const t = useT();
  const length = progress.contentLength;
  const known = length !== null && length > 0;
  const percent = known
    ? Math.min(
        100,
        Math.max(0, Math.round((progress.downloaded / (length ?? 1)) * 100)),
      )
    : null;
  const label =
    percent !== null ? `${percent}%` : formatByteCount(progress.downloaded);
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
export function DesktopUpdateCard(): ReactElement | null {
  const t = useT();
  const [platform, setPlatformState] = useState<Platform | null>(null);
  const [phase, setPhase] = useState<UpdatePhase>({ kind: "idle" });
  const [busy, setBusy] = useState(false);
  const mountedRef = useRef(true);
  const busyRef = useRef(false);

  useEffect(() => {
    mountedRef.current = true;
    let active = true;
    if (platformMode !== "tauri") {
      return () => {
        active = false;
        mountedRef.current = false;
      };
    }
    void getPlatform()
      .then((resolved) => {
        if (!active || !mountedRef.current) {
          return;
        }
        if (typeof resolved.checkAppUpdate === "function") {
          setPlatformState(resolved);
        }
      })
      .catch(() => {
        // An unavailable desktop bridge leaves the card hidden.
      });
    return () => {
      active = false;
      mountedRef.current = false;
    };
  }, []);

  const checkForUpdates = async (): Promise<void> => {
    const current = platform;
    const check = current?.checkAppUpdate;
    if (!current || typeof check !== "function" || busyRef.current) {
      return;
    }
    busyRef.current = true;
    setBusy(true);
    setPhase({ kind: "checking" });
    try {
      const info = await check.call(current);
      if (!mountedRef.current) {
        return;
      }
      setPhase(
        info === null ? { kind: "up_to_date" } : { kind: "available", info },
      );
    } catch (error) {
      if (!mountedRef.current) {
        return;
      }
      setPhase({ kind: "error", message: failureOr(error, t(CHECK_FALLBACK)) });
    } finally {
      busyRef.current = false;
      if (mountedRef.current) {
        setBusy(false);
      }
    }
  };

  const installUpdate = async (info: AppUpdateInfo): Promise<void> => {
    const current = platform;
    const install = current?.downloadAndInstallAppUpdate;
    if (!current || typeof install !== "function") {
      setPhase({
        kind: "error",
        message: t("This build cannot install desktop updates."),
      });
      return;
    }
    if (busyRef.current) {
      return;
    }
    busyRef.current = true;
    setBusy(true);
    setPhase({
      kind: "downloading",
      info,
      progress: { downloaded: 0, contentLength: null },
    });
    try {
      await install.call(current, (progress) => {
        if (!mountedRef.current) {
          return;
        }
        setPhase((currentPhase) =>
          currentPhase.kind === "downloading"
            ? { ...currentPhase, progress }
            : currentPhase,
        );
      });
      if (!mountedRef.current) {
        return;
      }
      setPhase({ kind: "restart", info });
    } catch (error) {
      if (!mountedRef.current) {
        return;
      }
      setPhase({
        kind: "error",
        message: failureOr(error, t(INSTALL_FALLBACK)),
      });
    } finally {
      busyRef.current = false;
      if (mountedRef.current) {
        setBusy(false);
      }
    }
  };

  const restartApp = async (): Promise<void> => {
    const current = platform;
    const relaunch = current?.relaunchApp;
    if (!current || typeof relaunch !== "function") {
      setPhase({ kind: "error", message: t(RESTART_FALLBACK) });
      return;
    }
    if (busyRef.current) {
      return;
    }
    busyRef.current = true;
    setBusy(true);
    try {
      await relaunch.call(current);
    } catch (error) {
      if (!mountedRef.current) {
        return;
      }
      setPhase({
        kind: "error",
        message: failureOr(error, t(RESTART_FALLBACK)),
      });
    } finally {
      busyRef.current = false;
      if (mountedRef.current) {
        setBusy(false);
      }
    }
  };

  if (!platform) {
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
              onClick={() => void checkForUpdates()}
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
              onClick={() => void checkForUpdates()}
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
              onClick={() => void installUpdate(phase.info)}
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
            <Button size="sm" disabled={busy} onClick={() => void restartApp()}>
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
              onClick={() => void checkForUpdates()}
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
