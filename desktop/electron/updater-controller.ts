import { app, session } from "electron";
import type { AppUpdater } from "electron-updater";
import { configureSessionProxy } from "./net-proxy";
import type { AppUpdateInfo, AppUpdateProgress } from "./types";
import {
  applyDownloadProgress,
  beginCheck,
  beginDownload,
  failUpdater,
  finishCheck,
  finishDownload,
  initialUpdaterPhase,
  toAppUpdateInfo,
  UPDATER_BEHAVIOR,
  type UpdaterPhase,
} from "./updater";

export type DesktopUpdaterOptions = {
  proxyUrl: string | null;
  log: (
    level: "info" | "warn" | "error",
    message: string,
    detail?: string,
  ) => void;
  /** Keep the sidecar alive and allow the pending quit through the guard. */
  prepareInstall: () => Promise<void>;
  /** Restore the shell quit guard when the updater rejects the install. */
  restoreQuitState?: () => void;
  onProgress?: (progress: AppUpdateProgress) => void;
};

function errorMessage(error: unknown): string {
  return error instanceof Error && error.message.length > 0
    ? error.message
    : String(error);
}

/**
 * electron-updater wrapper implementing the release update state machine:
 * check -> available -> download -> restart. autoDownload and
 * autoInstallOnAppQuit stay false; installation only happens from the user's
 * restart action after the sidecar is detached and kept alive for the next desktop process.
 */
export class DesktopUpdater {
  private readonly options: DesktopUpdaterOptions;
  private phase: UpdaterPhase = initialUpdaterPhase();
  private pendingInfo: AppUpdateInfo | null = null;
  private configured = false;
  private configuring: Promise<void> | null = null;
  private installing = false;

  constructor(options: DesktopUpdaterOptions) {
    this.options = options;
  }

  get currentPhase(): UpdaterPhase {
    return this.phase;
  }

  get isInstalling(): boolean {
    return this.installing;
  }

  private updater(): AppUpdater {
    const { autoUpdater } =
      require("electron-updater") as typeof import("electron-updater");
    return autoUpdater;
  }

  private configure(): Promise<void> {
    if (this.configured) {
      return Promise.resolve();
    }
    if (this.configuring) {
      return this.configuring;
    }
    this.configuring = (async () => {
      const updater = this.updater();
      updater.autoDownload = UPDATER_BEHAVIOR.autoDownload;
      updater.autoInstallOnAppQuit = UPDATER_BEHAVIOR.autoInstallOnAppQuit;
      updater.allowPrerelease = false;
      updater.logger = {
        info: (message?: unknown) =>
          this.options.log("info", `[updater] ${String(message ?? "")}`),
        warn: (message?: unknown) =>
          this.options.log("warn", `[updater] ${String(message ?? "")}`),
        error: (message?: unknown) =>
          this.options.log("error", `[updater] ${String(message ?? "")}`),
        debug: (message?: unknown) =>
          this.options.log("info", `[updater] ${String(message ?? "")}`),
      };
      updater.on("download-progress", (progress) => {
        this.phase = applyDownloadProgress(this.phase, {
          downloaded: progress.transferred,
          contentLength: progress.total,
        });
        if (this.phase.kind === "downloading") {
          this.options.onProgress?.(this.phase.progress);
        }
      });
      if (this.options.proxyUrl) {
        const updaterSession = session.fromPartition("electron-updater", {
          cache: false,
        });
        await configureSessionProxy(updaterSession, this.options.proxyUrl);
      }
      this.configured = true;
    })();
    return this.configuring;
  }

  async check(): Promise<AppUpdateInfo | null> {
    await this.configure();
    this.phase = beginCheck();
    try {
      const updater = this.updater();
      const result = await updater.checkForUpdates();
      const available =
        result !== null &&
        (result as unknown as { isUpdateAvailable?: boolean })
          .isUpdateAvailable !== false;
      if (!result || !available) {
        this.pendingInfo = null;
        this.phase = finishCheck(null);
        return null;
      }
      const info = toAppUpdateInfo({
        currentVersion: app.getVersion(),
        version: result.updateInfo.version,
        releaseDate:
          typeof result.updateInfo.releaseDate === "string"
            ? result.updateInfo.releaseDate
            : null,
        releaseNotes:
          (result.updateInfo.releaseNotes as string | null | undefined) ?? null,
      });
      this.pendingInfo = info;
      this.phase = finishCheck(info);
      return info;
    } catch (error) {
      this.phase = failUpdater("check", errorMessage(error));
      throw error;
    }
  }

  async download(): Promise<void> {
    await this.configure();
    const info = this.pendingInfo;
    if (!info) {
      throw new Error("no desktop update is available");
    }
    this.phase = beginDownload(info);
    try {
      await this.updater().downloadUpdate();
      this.phase = finishDownload(this.phase);
    } catch (error) {
      this.phase = failUpdater("install", errorMessage(error), info);
      throw error;
    }
  }

  async quitAndInstall(): Promise<void> {
    if (!this.pendingInfo) {
      throw new Error("no downloaded update is ready to install");
    }
    this.installing = true;
    try {
      await this.options.prepareInstall();
      this.updater().quitAndInstall(false, true);
    } catch (error) {
      this.installing = false;
      this.options.restoreQuitState?.();
      throw error;
    }
  }
}
