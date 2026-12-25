import { useCallback, useEffect, useRef, useState } from "react";
import { failureOr } from "@/lib/errors";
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

export type DesktopUpdatePhase =
  | { kind: "idle" }
  | { kind: "checking" }
  | { kind: "up_to_date" }
  | { kind: "available"; info: AppUpdateInfo }
  | { kind: "downloading"; info: AppUpdateInfo; progress: AppUpdateProgress }
  | { kind: "restart"; info: AppUpdateInfo }
  | {
      kind: "error";
      message: string;
      retry: "check" | "install";
      info?: AppUpdateInfo;
    };

export type DesktopUpdateController = {
  /** True only on desktop when the resolved platform exposes checkAppUpdate. */
  supported: boolean;
  phase: DesktopUpdatePhase;
  busy: boolean;
  checkForUpdates: () => Promise<void>;
  installUpdate: (info: AppUpdateInfo) => Promise<void>;
  restartApp: () => Promise<void>;
  retry: () => Promise<void>;
};

/**
 * Desktop (Electron) Braid app-update state machine shared by the sidebar update
 * center and Settings -> About. Resolves the optional updater bridge lazily
 * and stays unsupported in browser mode or without update methods.
 */
export function useDesktopUpdate(
  options: { autoCheck?: boolean } = {},
): DesktopUpdateController {
  const { autoCheck = true } = options;
  const [platform, setPlatform] = useState<Platform | null>(null);
  const [phase, setPhase] = useState<DesktopUpdatePhase>({ kind: "idle" });
  const [busy, setBusy] = useState(false);
  const mountedRef = useRef(true);
  const busyRef = useRef(false);
  const phaseRef = useRef<DesktopUpdatePhase>(phase);
  const autoCheckedRef = useRef(false);
  phaseRef.current = phase;

  useEffect(() => {
    mountedRef.current = true;
    let active = true;
    if (platformMode !== "desktop") {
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
          setPlatform(resolved);
        }
      })
      .catch(() => {
        // An unavailable desktop bridge leaves update surfaces hidden.
      });
    return () => {
      active = false;
      mountedRef.current = false;
    };
  }, []);

  const checkForUpdates = useCallback(async (): Promise<void> => {
    const current = platform;
    const check = current?.checkAppUpdate;
    if (!current || typeof check !== "function" || busyRef.current) {
      return;
    }
    if (phaseRef.current.kind === "restart") {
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
      setPhase({
        kind: "error",
        message: failureOr(error, CHECK_FALLBACK),
        retry: "check",
      });
    } finally {
      busyRef.current = false;
      if (mountedRef.current) {
        setBusy(false);
      }
    }
  }, [platform]);

  const installUpdate = useCallback(
    async (info: AppUpdateInfo): Promise<void> => {
      const current = platform;
      const install = current?.downloadAndInstallAppUpdate;
      if (!current || typeof install !== "function") {
        setPhase({
          kind: "error",
          message: "This build cannot install desktop updates.",
          retry: "check",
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
          message: failureOr(error, INSTALL_FALLBACK),
          retry: "install",
          info,
        });
      } finally {
        busyRef.current = false;
        if (mountedRef.current) {
          setBusy(false);
        }
      }
    },
    [platform],
  );

  const restartApp = useCallback(async (): Promise<void> => {
    const current = platform;
    const relaunch = current?.relaunchApp;
    if (!current || typeof relaunch !== "function") {
      setPhase({
        kind: "error",
        message: RESTART_FALLBACK,
        retry: "check",
      });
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
        message: failureOr(error, RESTART_FALLBACK),
        retry: "check",
      });
    } finally {
      busyRef.current = false;
      if (mountedRef.current) {
        setBusy(false);
      }
    }
  }, [platform]);

  const retry = useCallback(async (): Promise<void> => {
    if (phase.kind !== "error") {
      return;
    }
    if (phase.retry === "install" && phase.info) {
      await installUpdate(phase.info);
      return;
    }
    await checkForUpdates();
  }, [phase, installUpdate, checkForUpdates]);

  useEffect(() => {
    if (!autoCheck || !platform || autoCheckedRef.current) {
      return;
    }
    if (phase.kind !== "idle") {
      return;
    }
    autoCheckedRef.current = true;
    void checkForUpdates();
  }, [autoCheck, platform, phase.kind, checkForUpdates]);

  return {
    supported: platform !== null,
    phase,
    busy,
    checkForUpdates,
    installUpdate,
    restartApp,
    retry,
  };
}
