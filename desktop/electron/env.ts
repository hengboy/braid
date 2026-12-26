import os from "node:os";
import path from "node:path";
import { app } from "electron";

export const APP_ID = "dev.braid.app";
export const PRODUCT_NAME = "Braid";
export const APP_ORIGIN = "app://braid";

/** Stable host data directory shared with the headless CLI and old Tauri app. */
export function dataDir(): string {
  return path.join(os.homedir(), ".braid");
}

/**
 * Fix the Chromium userData directory under `~/.braid` before `app.ready`.
 * `app://braid` and this directory form the localStorage namespace, so both
 * are immutable after release.
 */
export function configureAppPaths(): void {
  app.setName(PRODUCT_NAME);
  app.setAppUserModelId(APP_ID);
  app.setPath("userData", path.join(dataDir(), "electron"));
}

export function isDev(): boolean {
  return !app.isPackaged;
}

/** Renderer bundle directory: extraResources in packaged builds, repo dist in dev. */
export function rendererDir(): string {
  if (app.isPackaged) {
    return path.join(process.resourcesPath, "renderer");
  }
  return path.resolve(__dirname, "..", "..", "dist");
}

/** Official plugins directory: extraResources in packaged builds, repo plugins in dev. */
export function pluginsDir(): string {
  if (app.isPackaged) {
    return path.join(process.resourcesPath, "plugins");
  }
  return path.resolve(__dirname, "..", "..", "plugins");
}

/** Build the environment passed to `braid-desktop-host`, defaulting `BRAID_PLUGINS_DIR` to the bundled plugins directory unless explicitly overridden. */
export function buildSidecarEnv(
  baseEnv: NodeJS.ProcessEnv = process.env,
  bundledPluginsDir: string = pluginsDir(),
): NodeJS.ProcessEnv {
  if (baseEnv.BRAID_PLUGINS_DIR?.trim()) {
    return { ...baseEnv };
  }
  return {
    ...baseEnv,
    BRAID_PLUGINS_DIR: bundledPluginsDir,
  };
}

/** Development renderer URL override; production always uses app://braid. */
export function devRendererUrl(): string | null {
  if (app.isPackaged) {
    return null;
  }
  const value = process.env.BRAID_ELECTRON_DEV_URL?.trim();
  return value ? value : null;
}

export function rendererEntryUrl(): string {
  return devRendererUrl() ?? `${APP_ORIGIN}/index.html`;
}

/** Sidecar executable path: extraResources in packaged builds, target dir in dev. */
export function sidecarBinaryPath(): string {
  const exe = process.platform === "win32" ? ".exe" : "";
  if (app.isPackaged) {
    return path.join(process.resourcesPath, "bin", `braid-desktop-host${exe}`);
  }
  const override = process.env.BRAID_DESKTOP_HOST_BIN?.trim();
  if (override) {
    return override;
  }
  const profile = process.env.BRAID_DESKTOP_HOST_PROFILE?.trim() || "debug";
  return path.resolve(
    __dirname,
    "..",
    "..",
    "target",
    profile,
    `braid-desktop-host${exe}`,
  );
}

/** Development Vite origin allowed alongside the production app origin. */
export function devOrigin(): string | null {
  const url = devRendererUrl();
  if (!url) {
    return null;
  }
  try {
    return new URL(url).origin;
  } catch {
    return null;
  }
}

export function isAllowedRendererUrl(rawUrl: string): boolean {
  if (rawUrl.startsWith(`${APP_ORIGIN}/`) || rawUrl === APP_ORIGIN) {
    return true;
  }
  const dev = devOrigin();
  return dev !== null && (rawUrl === dev || rawUrl.startsWith(`${dev}/`));
}

export function isAllowedOrigin(origin: string): boolean {
  if (origin === APP_ORIGIN) {
    return true;
  }
  return devOrigin() === origin;
}
