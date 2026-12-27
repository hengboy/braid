// Rebuild every packaged artifact from source before electron-builder packs:
// the renderer dist and the Tauri-free sidecar are never taken from stale output.
import { execFileSync } from "node:child_process";
import {
  chmodSync,
  copyFileSync,
  existsSync,
  mkdirSync,
  readdirSync,
  statSync,
} from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const desktopDir = path.resolve(
  path.dirname(fileURLToPath(import.meta.url)),
  "..",
);
const repoRoot = path.resolve(desktopDir, "..");

function run(command, args, options = {}) {
  console.log(`prepare-pack: ${command} ${args.join(" ")}`);
  execFileSync(command, args, {
    cwd: repoRoot,
    stdio: "inherit",
    ...options,
  });
}

function newestMtime(root, extensions) {
  let newest = 0;
  const walk = (dir) => {
    for (const entry of readdirSync(dir, { withFileTypes: true })) {
      if (["node_modules", "target", "dist", ".git"].includes(entry.name)) {
        continue;
      }
      const full = path.join(dir, entry.name);
      if (entry.isDirectory()) {
        walk(full);
      } else if (
        extensions.length === 0 ||
        extensions.some((ext) => entry.name.endsWith(ext))
      ) {
        newest = Math.max(newest, statSync(full).mtimeMs);
      }
    }
  };
  try {
    walk(root);
  } catch {
    // Missing sources never make a stale artifact look fresh.
  }
  return newest;
}

run("pnpm", ["build"]);
const distIndex = path.join(repoRoot, "dist", "index.html");
if (!existsSync(distIndex)) {
  throw new Error(`prepare-pack: missing built renderer ${distIndex}`);
}
const newestSource = newestMtime(path.join(repoRoot, "src"), [
  ".ts",
  ".tsx",
  ".css",
]);
if (newestSource > statSync(distIndex).mtimeMs) {
  throw new Error("prepare-pack: renderer dist is older than src/");
}

run("cargo", ["build", "--release", "-p", "braid-desktop-host", "--locked"]);
const exe = process.platform === "win32" ? ".exe" : "";
const builtSidecar = path.join(
  repoRoot,
  "target",
  "release",
  `braid-desktop-host${exe}`,
);
if (!existsSync(builtSidecar)) {
  throw new Error(`prepare-pack: missing sidecar ${builtSidecar}`);
}
const sidecarDir = path.join(desktopDir, "build", "sidecar");
mkdirSync(sidecarDir, { recursive: true });
const staged = path.join(sidecarDir, `braid-desktop-host${exe}`);
copyFileSync(builtSidecar, staged);
if (process.platform !== "win32") {
  chmodSync(staged, 0o755);
}
console.log(`prepare-pack: staged ${staged}`);

const pluginsDir = path.join(repoRoot, "plugins");
const catalogPath = path.join(pluginsDir, "catalog", "braid-catalog.json");
if (!existsSync(catalogPath)) {
  throw new Error(`prepare-pack: missing official plugin catalog ${catalogPath}`);
}
const agentTeamSidecar = path.join(
  pluginsDir,
  "agent-team",
  "bin",
  "agent-team-sidecar.mjs",
);
if (!existsSync(agentTeamSidecar)) {
  throw new Error(
    `prepare-pack: missing agent-team plugin sidecar ${agentTeamSidecar}`,
  );
}
if (process.platform !== "win32") {
  chmodSync(agentTeamSidecar, 0o755);
}
console.log(`prepare-pack: verified official plugins at ${pluginsDir}`);
