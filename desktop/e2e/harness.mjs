// Shared sandbox, build and Electron launch helpers for the Electron E2E suites.

import { spawnSync } from "node:child_process";
import {
  chmodSync,
  copyFileSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  realpathSync,
  rmSync,
  statSync,
  writeFileSync,
} from "node:fs";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { _electron as electron } from "playwright-core";
import { createFakeProviders } from "../../scripts/e2e/fake-providers.js";

export const repoRoot = path.resolve(
  path.dirname(fileURLToPath(import.meta.url)),
  "..",
  "..",
);
export const desktopDir = path.join(repoRoot, "desktop");

function run(command, args, options = {}) {
  console.log(`[electron-e2e] ${command} ${args.join(" ")}`);
  const result = spawnSync(command, args, {
    cwd: repoRoot,
    stdio: "inherit",
    ...options,
  });
  if (result.status !== 0) {
    throw new Error(`${command} ${args.join(" ")} exited ${result.status}`);
  }
}

export function ensureBuild({ build = false } = {}) {
  const distIndex = path.join(repoRoot, "dist", "index.html");
  const appMain = path.join(desktopDir, "dist", "main.js");
  const preload = path.join(desktopDir, "dist", "preload.cjs");
  const sidecar = process.env.BRAID_DESKTOP_HOST_BIN
    ? process.env.BRAID_DESKTOP_HOST_BIN
    : path.join(
        repoRoot,
        "target",
        "debug",
        `braid-desktop-host${process.platform === "win32" ? ".exe" : ""}`,
      );
  if (build) {
    run("pnpm", ["build"]);
    run("cargo", ["build", "-p", "braid-desktop-host", "--locked"]);
    run("pnpm", ["--dir", "desktop", "build"]);
  }
  for (const [label, target] of [
    ["renderer dist", distIndex],
    ["Electron main", appMain],
    ["preload", preload],
    ["desktop host sidecar", sidecar],
  ]) {
    if (!existsSync(target)) {
      throw new Error(
        `Missing ${label}: ${target}. Build first or run with --build.`,
      );
    }
  }
  const requireDesktop = createRequire(path.join(desktopDir, "package.json"));
  const electronBinary = requireDesktop("electron");
  return { distIndex, appMain, preload, sidecar, electronBinary };
}

export function newestMtime(root, extensions) {
  let newest = 0;
  const walk = (dir) => {
    for (const entry of readdirSync(dir, { withFileTypes: true })) {
      if (["node_modules", "target", "dist", ".git"].includes(entry.name)) {
        continue;
      }
      const full = path.join(dir, entry.name);
      if (entry.isDirectory()) {
        walk(full);
      } else if (extensions.some((ext) => entry.name.endsWith(ext))) {
        newest = Math.max(newest, statSync(full).mtimeMs);
      }
    }
  };
  try {
    walk(root);
  } catch {
    // Missing sources are reported by the artifact checks.
  }
  return newest;
}

function git(args, cwd) {
  const result = spawnSync("git", ["-c", "commit.gpgsign=false", ...args], {
    cwd,
    encoding: "utf8",
  });
  if (result.status !== 0) {
    throw new Error(`git ${args.join(" ")} failed: ${result.stderr}`);
  }
}

function createE2eRepo(root) {
  mkdirSync(root, { recursive: true });
  git(["init", "-b", "main"], root);
  git(["config", "user.email", "e2e@example.test"], root);
  git(["config", "user.name", "Braid Electron E2E"], root);
  writeFileSync(path.join(root, "README.md"), "# e2e-repo\n");
  mkdirSync(path.join(root, "src"), { recursive: true });
  writeFileSync(path.join(root, "src", "app.ts"), "export const answer = 42;\n");
  git(["add", "."], root);
  git(["commit", "-m", "baseline"], root);
}

export async function createSandbox({ keepEnv = false } = {}) {
  const root = realpathSync(
    mkdtempSync(path.join(tmpdir(), "braid-electron-e2e-")),
  );
  const home = path.join(root, "home");
  const projectsRoot = path.join(root, "projects");
  const repoRootPath = path.join(projectsRoot, "e2e-repo");
  const binDir = path.join(root, "bin");
  const controlDir = path.join(root, "control");
  const logDir = path.join(root, "logs");
  for (const dir of [home, projectsRoot, binDir, controlDir, logDir]) {
    mkdirSync(dir, { recursive: true });
  }
  mkdirSync(path.join(home, ".braid"), { recursive: true });
  writeFileSync(
    path.join(home, ".braid", "config.toml"),
    [
      `projects_directory = ${JSON.stringify(projectsRoot)}`,
      "checkpoint_max_file_bytes = 1024",
      "",
    ].join("\n"),
  );
  createE2eRepo(repoRootPath);
  const providers = createFakeProviders({
    repoRoot,
    binDir,
    controlDir,
    logDir,
    live: false,
  });
  return {
    root,
    home,
    projectsRoot,
    repoRoot: repoRootPath,
    binDir,
    controlDir,
    logDir,
    providers,
    keepEnv,
    async cleanup() {
      await providers.cleanup?.();
      if (!keepEnv) {
        rmSync(root, { recursive: true, force: true });
      }
    },
  };
}

export function appEnvironment(sandbox, sidecar) {
  return {
    ...process.env,
    HOME: sandbox.home,
    PATH: sandbox.providers.childPath,
    BRAID_DESKTOP_HOST_BIN: sidecar,
    BRAID_E2E: "1",
  };
}

export async function launchElectron(
  sandbox,
  artifacts,
  extraLaunchOptions = {},
) {
  const env = appEnvironment(sandbox, artifacts.sidecar);
  const app = await electron.launch({
    executablePath: artifacts.electronBinary,
    args: [artifacts.appMain],
    env,
    timeout: 45_000,
    ...extraLaunchOptions,
  });
  const page = await app.firstWindow({ timeout: 45_000 });
  const pageErrors = [];
  const consoleErrors = [];
  page.on("pageerror", (error) => pageErrors.push(String(error?.message ?? error)));
  page.on("console", (message) => {
    if (message.type() === "error") {
      consoleErrors.push(message.text());
    }
  });
  return { app, page, pageErrors, consoleErrors };
}

export async function closeElectron(app) {
  if (!app) {
    return;
  }
  try {
    // Avoid the interactive quit guard modal: an explicit app.exit(0) is the
    // E2E teardown path, while the sidecar still sees stdin EOF and shuts down.
    await Promise.race([
      app.evaluate(({ app: electronApp }) => {
        setTimeout(() => electronApp.exit(0), 0);
      }),
      new Promise((resolve) => setTimeout(resolve, 1_000)),
    ]);
  } catch {
    // The app may already have exited.
  }
  await Promise.race([
    new Promise((resolve) => {
      app.once("close", resolve);
    }),
    new Promise((resolve) => setTimeout(resolve, 3_000)),
  ]);
  try {
    const child = app.process();
    if (child && child.exitCode === null) {
      child.kill("SIGTERM");
    }
  } catch {
    // Already gone.
  }
}

export function readText(file) {
  return readFileSync(file, "utf8");
}

export function copyFile(from, to) {
  copyFileSync(from, to);
  if (process.platform !== "win32") {
    chmodSync(to, 0o755);
  }
}
