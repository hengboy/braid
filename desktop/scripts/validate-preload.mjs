// Guards the sandboxed preload contract: only relative or electron imports,
// no Node built-ins (Electron 45 removed Buffer/setImmediate/events/timers/url
// shims), and no direct `ipcRenderer` exposure.
import { readFileSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const desktopDir = path.resolve(
  path.dirname(fileURLToPath(import.meta.url)),
  "..",
);
const preloadPath = path.join(desktopDir, "dist", "preload.cjs");
const source = readFileSync(preloadPath, "utf8");

const forbiddenRequires = [
  "node:fs",
  "fs",
  "node:path",
  "path",
  "node:os",
  "os",
  "node:child_process",
  "child_process",
  "buffer",
  "events",
  "timers",
  "url",
  "setImmediate",
  "Buffer",
];
for (const token of forbiddenRequires) {
  const pattern = new RegExp(`require\\(["']${token}["']\\)`);
  if (pattern.test(source)) {
    console.error(
      `preload contract violation: sandboxed preload must not use ${token}`,
    );
    process.exit(1);
  }
}
if (/exposeInMainWorld\(\s*["']ipcRenderer["']/.test(source)) {
  console.error("preload contract violation: raw ipcRenderer must not be exposed");
  process.exit(1);
}
if (!/exposeInMainWorld\(\s*["']braidDesktop["']/.test(source)) {
  console.error("preload contract violation: braidDesktop bridge is missing");
  process.exit(1);
}
if (!/ipcRenderer/.test(source)) {
  console.error("preload contract violation: preload must use ipcRenderer inside the sandbox");
  process.exit(1);
}
console.log(`preload contract: OK (${path.relative(desktopDir, preloadPath)})`);
