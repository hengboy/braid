import { describe, expect, it } from "vitest";
import type { AppUpdateInfo } from "../types";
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
  updaterProxyConfig,
} from "../updater";

const info: AppUpdateInfo = {
  currentVersion: "0.1.0",
  version: "0.2.0",
  date: "2026-12-25T00:00:00.000Z",
  releaseNotes: "Fixes",
};

describe("desktop updater state machine", () => {
  it("fixes autoDownload and autoInstallOnAppQuit off", () => {
    expect(UPDATER_BEHAVIOR).toEqual({
      autoDownload: false,
      autoInstallOnAppQuit: false,
    });
  });

  it("moves idle -> checking -> up_to_date | available", () => {
    expect(initialUpdaterPhase()).toEqual({ kind: "idle" });
    expect(beginCheck()).toEqual({ kind: "checking" });
    expect(finishCheck(null)).toEqual({ kind: "up_to_date" });
    expect(finishCheck(info)).toEqual({ kind: "available", info });
  });

  it("tracks bounded download progress and reaches restart", () => {
    let phase = beginDownload(info);
    expect(phase.kind).toBe("downloading");
    phase = applyDownloadProgress(phase, {
      downloaded: 40,
      contentLength: 100,
    });
    phase = applyDownloadProgress(phase, {
      downloaded: 200,
      contentLength: 100,
    });
    expect(phase).toMatchObject({
      kind: "downloading",
      progress: { downloaded: 100, contentLength: 100 },
    });
    const restart = finishDownload(phase);
    expect(restart).toEqual({ kind: "restart", info });
  });

  it("records retryable errors for check and install phases", () => {
    expect(failUpdater("check", "offline")).toEqual({
      kind: "error",
      message: "offline",
      retry: "check",
    });
    expect(failUpdater("install", "disk", info)).toEqual({
      kind: "error",
      message: "disk",
      retry: "install",
      info,
    });
  });

  it("normalizes electron-updater metadata and proxy config", () => {
    expect(
      toAppUpdateInfo({
        currentVersion: "0.1.0",
        version: "0.2.0",
        releaseDate: "2026-12-25",
        releaseNotes: [{ note: "one" }, { note: "" }, { note: "two" }],
      }),
    ).toEqual({
      currentVersion: "0.1.0",
      version: "0.2.0",
      date: "2026-12-25",
      releaseNotes: "one\ntwo",
    });
    expect(updaterProxyConfig(null)).toBeNull();
    expect(updaterProxyConfig(" ")).toBeNull();
    expect(updaterProxyConfig("http://127.0.0.1:9")).toEqual({
      proxyRules: "http://127.0.0.1:9",
      proxyBypassRules: "<local>;localhost;127.0.0.1;[::1];::1",
    });
  });
});
