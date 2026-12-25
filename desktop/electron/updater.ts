import type { AppUpdateInfo, AppUpdateProgress } from "./types";

export type UpdaterPhase =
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

/** electron-updater flags fixed by the release contract. */
export const UPDATER_BEHAVIOR = {
  autoDownload: false,
  autoInstallOnAppQuit: false,
} as const;

export function initialUpdaterPhase(): UpdaterPhase {
  return { kind: "idle" };
}

export function beginCheck(): UpdaterPhase {
  return { kind: "checking" };
}

export function finishCheck(info: AppUpdateInfo | null): UpdaterPhase {
  return info ? { kind: "available", info } : { kind: "up_to_date" };
}

export function beginDownload(info: AppUpdateInfo): UpdaterPhase {
  return {
    kind: "downloading",
    info,
    progress: { downloaded: 0, contentLength: null },
  };
}

export function applyDownloadProgress(
  phase: UpdaterPhase,
  incoming: AppUpdateProgress,
): UpdaterPhase {
  if (phase.kind !== "downloading") {
    return phase;
  }
  const total =
    typeof incoming.contentLength === "number" &&
    Number.isFinite(incoming.contentLength) &&
    incoming.contentLength > 0
      ? incoming.contentLength
      : null;
  const downloaded =
    typeof incoming.downloaded === "number" &&
    Number.isFinite(incoming.downloaded) &&
    incoming.downloaded >= 0
      ? Math.trunc(incoming.downloaded)
      : 0;
  return {
    ...phase,
    progress: {
      downloaded: total !== null ? Math.min(downloaded, total) : downloaded,
      contentLength: total,
    },
  };
}

export function finishDownload(phase: UpdaterPhase): UpdaterPhase {
  if (phase.kind !== "downloading") {
    return phase;
  }
  const total = phase.progress.contentLength;
  return { kind: "restart", info: phase.info };
}

export function failUpdater(
  retry: "check" | "install",
  message: string,
  info?: AppUpdateInfo,
): UpdaterPhase {
  return { kind: "error", message, retry, ...(info ? { info } : {}) };
}

/** Map an electron-updater update-check result into the UI info shape. */
export function toAppUpdateInfo(raw: {
  currentVersion?: string;
  version: string;
  releaseDate?: string | null;
  releaseNotes?: string | Array<{ note?: string | null }> | null;
}): AppUpdateInfo {
  let releaseNotes: string | null = null;
  if (typeof raw.releaseNotes === "string") {
    releaseNotes = raw.releaseNotes;
  } else if (Array.isArray(raw.releaseNotes)) {
    releaseNotes =
      raw.releaseNotes
        .map((entry) => entry.note ?? "")
        .filter((note) => note.length > 0)
        .join("\n") || null;
  }
  return {
    currentVersion: raw.currentVersion ?? "",
    version: raw.version,
    date: raw.releaseDate ?? null,
    releaseNotes,
  };
}

/** Proxy options for electron-updater's dedicated session; null disables proxy. */
export function updaterProxyConfig(
  proxyUrl: string | null | undefined,
): { proxyRules: string; proxyBypassRules: string } | null {
  if (!proxyUrl || proxyUrl.trim().length === 0) {
    return null;
  }
  return {
    proxyRules: proxyUrl,
    proxyBypassRules: "<local>;localhost;127.0.0.1;[::1];::1",
  };
}
