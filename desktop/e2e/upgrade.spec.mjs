import { spawn } from "node:child_process";
import { existsSync, readFileSync, writeFileSync } from "node:fs";
import path from "node:path";
import { waitForWorkbench } from "../../scripts/e2e/helpers.js";
import {
  appEnvironment,
  closeElectron,
  createSandbox,
  launchElectron,
} from "./harness.mjs";

function addCheck(checks, name, condition, detail = "") {
  checks.push({ name, ok: Boolean(condition), detail });
  if (!condition) {
    throw new Error(`${name}${detail ? `: ${detail}` : ""}`);
  }
}

function writeExport(sandbox, entries) {
  writeFileSync(
    path.join(sandbox.home, ".braid", "desktop-ui-state.json"),
    `${JSON.stringify({ schemaVersion: 1, exportedAt: Date.now(), entries }, null, 2)}\n`,
  );
}

async function launch(sandbox, artifacts) {
  return launchElectron(sandbox, artifacts);
}

export async function run({ appMain, sidecar, electronBinary, keepEnv }) {
  const checks = [];
  const artifacts = { appMain, sidecar, electronBinary };

  // Scenario 1: fresh Electron install imports the bridge export before page scripts.
  const fresh = await createSandbox({ keepEnv });
  let app;
  try {
    writeExport(fresh, {
      "braid.theme": "light",
      "braid.custom.unknown": "kept",
      "braid.composer-drafts": "{}",
    });
    const launched = await launch(fresh, artifacts);
    app = launched.app;
    const page = launched.page;
    await waitForWorkbench(page);
    const imported = await page.evaluate(() => ({
      theme: localStorage.getItem("braid.theme"),
      unknown: localStorage.getItem("braid.custom.unknown"),
      drafts: localStorage.getItem("braid.composer-drafts"),
      themeRoot: document.documentElement.dataset.theme ?? null,
    }));
    addCheck(
      checks,
      "bridge export imports into app://braid localStorage",
      imported.theme === "light" &&
        imported.unknown === "kept" &&
        imported.drafts === "{}",
      JSON.stringify(imported),
    );
    addCheck(
      checks,
      "theme value is visible to the page before React mounts",
      imported.themeRoot === "light",
      String(imported.themeRoot),
    );
    addCheck(
      checks,
      "source export is deleted after import",
      !existsSync(path.join(fresh.home, ".braid", "desktop-ui-state.json")),
    );
    const markerPath = path.join(
      fresh.home,
      ".braid",
      "desktop-ui-state.migrated.json",
    );
    const marker = JSON.parse(readFileSync(markerPath, "utf8"));
    addCheck(
      checks,
      "completion marker records imported keys",
      marker.imported.includes("braid.theme") &&
        marker.imported.includes("braid.custom.unknown") &&
        marker.skipped.length === 0,
      JSON.stringify(marker),
    );
    addCheck(
      checks,
      "no renderer page errors",
      launched.pageErrors.length === 0,
      launched.pageErrors.join(" | "),
    );
  } finally {
    await closeElectron(app);
    await fresh.cleanup();
  }

  // Scenario 2: pre-release Electron data wins over the old export.
  const existing = await createSandbox({ keepEnv });
  app = undefined;
  try {
    let launched = await launch(existing, artifacts);
    app = launched.app;
    await waitForWorkbench(launched.page);
    await launched.page.evaluate(() => {
      localStorage.setItem("braid.theme", "dark");
      localStorage.setItem("braid.preferences", "electron-value");
    });
    await closeElectron(app);
    app = undefined;

    // Confirm Chromium persisted localStorage under the fixed userData path.
    const localState = path.join(
      existing.home,
      ".braid",
      "electron",
      "Local Storage",
    );
    addCheck(
      checks,
      "Electron userData fixed under ~/.braid/electron",
      existsSync(localState),
      localState,
    );

    writeExport(existing, {
      "braid.theme": "light",
      "braid.preferences": "old-export",
      "braid.new-key": "imported",
    });
    launched = await launch(existing, artifacts);
    app = launched.app;
    await waitForWorkbench(launched.page);
    const merged = await launched.page.evaluate(() => ({
      theme: localStorage.getItem("braid.theme"),
      preferences: localStorage.getItem("braid.preferences"),
      fresh: localStorage.getItem("braid.new-key"),
    }));
    addCheck(
      checks,
      "existing Electron keys are never overwritten",
      merged.theme === "dark" &&
        merged.preferences !== "old-export" &&
        merged.preferences !== null,
      JSON.stringify(merged),
    );
    addCheck(
      checks,
      "absent keys from the export are still imported",
      merged.fresh === "imported",
      JSON.stringify(merged),
    );
    const marker = JSON.parse(
      readFileSync(
        path.join(
          existing.home,
          ".braid",
          "desktop-ui-state.migrated.json",
        ),
        "utf8",
      ),
    );
    addCheck(
      checks,
      "marker records skipped pre-existing keys",
      marker.imported.includes("braid.new-key") &&
        marker.skipped.includes("braid.theme") &&
        marker.skipped.includes("braid.preferences"),
      JSON.stringify(marker),
    );
    addCheck(
      checks,
      "source export is deleted after merged import",
      !existsSync(path.join(existing.home, ".braid", "desktop-ui-state.json")),
    );
    addCheck(
      checks,
      "no renderer page errors after relaunch",
      launched.pageErrors.length === 0,
      launched.pageErrors.join(" | "),
    );
  } finally {
    await closeElectron(app);
    await existing.cleanup();
  }
  // Scenario 3: a detached sidecar survives the old desktop process and the
  // replacement desktop app reattaches to the same live host and session token.
  const updated = await createSandbox({ keepEnv });
  app = undefined;
  let detachedSidecar = null;
  try {
    const child = spawn(sidecar, [], {
      env: appEnvironment(updated, sidecar),
      stdio: ["pipe", "pipe", "pipe"],
      windowsHide: true,
    });
    detachedSidecar = child;
    let buffer = "";
    const lines = [];
    child.stdout.setEncoding("utf8");
    child.stdout.on("data", (chunk) => {
      buffer += chunk;
      for (;;) {
        const newline = buffer.indexOf("\n");
        if (newline === -1) {
          break;
        }
        const line = buffer.slice(0, newline).trim();
        buffer = buffer.slice(newline + 1);
        if (line) {
          lines.push(JSON.parse(line));
        }
      }
    });
    const nextLine = async () => {
      const deadline = Date.now() + 45_000;
      while (lines.length === 0) {
        if (Date.now() > deadline) {
          throw new Error("detached sidecar did not answer within 45s");
        }
        if (child.exitCode !== null) {
          throw new Error(`detached sidecar exited early with ${child.exitCode}`);
        }
        await new Promise((resolve) => setTimeout(resolve, 50));
      }
      return lines.shift();
    };
    const ready = await nextLine();
    addCheck(
      checks,
      "detached sidecar announces its initial handshake",
      ready?.type === "ready",
      JSON.stringify(ready),
    );
    child.stdin.write(
      `${JSON.stringify({ id: 1, command: "detach_for_update" })}\n`,
    );
    const detached = await nextLine();
    addCheck(
      checks,
      "sidecar acknowledges detach for app update",
      detached?.ok === true && detached?.id === 1,
      JSON.stringify(detached),
    );
    const attachPath = path.join(
      updated.home,
      ".braid",
      "desktop-host-attach.json",
    );
    addCheck(
      checks,
      "detached sidecar publishes an attach record",
      existsSync(attachPath),
      attachPath,
    );
    child.stdin.end();
    await new Promise((resolve) => setTimeout(resolve, 300));
    addCheck(
      checks,
      "sidecar stays alive after the old desktop process closes stdin",
      child.exitCode === null,
      String(child.exitCode),
    );

    const relaunched = await launch(updated, artifacts);
    app = relaunched.app;
    await waitForWorkbench(relaunched.page);
    const attachedEndpoint = await relaunched.page.evaluate(() =>
      window.braidDesktop.getLocalHostEndpoint(),
    );
    addCheck(
      checks,
      "new desktop process reattaches to the same live host",
      attachedEndpoint.host_id === ready.endpoint.host_id &&
        attachedEndpoint.session_token === ready.endpoint.session_token,
      JSON.stringify({
        before: ready.endpoint.host_id,
        after: attachedEndpoint.host_id,
      }),
    );
    addCheck(
      checks,
      "attach record is consumed after the new desktop attaches",
      !existsSync(attachPath),
      attachPath,
    );
    addCheck(
      checks,
      "reattached sidecar process is still the original pid",
      child.exitCode === null,
      String(child.exitCode),
    );
    addCheck(
      checks,
      "no renderer page errors after attaching to the live host",
      relaunched.pageErrors.length === 0,
      relaunched.pageErrors.join(" | "),
    );
    const liveHostId = attachedEndpoint.host_id;
    const exitPromise = new Promise((resolve) => {
      child.once("exit", (code) => resolve(code));
    });
    await closeElectron(app);
    app = undefined;
    const exited =
      child.exitCode !== null
        ? child.exitCode
        : await Promise.race([
            exitPromise,
            new Promise((resolve) =>
              setTimeout(() => resolve("timeout"), 10_000),
            ),
          ]);
    addCheck(
      checks,
      "normal desktop exit still stops the reattached sidecar",
      exited === 0,
      String(exited),
    );
    addCheck(
      checks,
      "reattached host id stayed stable through the update handoff",
      liveHostId === ready.endpoint.host_id,
    );
  } finally {
    await closeElectron(app);
    if (detachedSidecar && detachedSidecar.exitCode === null) {
      detachedSidecar.kill("SIGTERM");
      await new Promise((resolve) =>
        detachedSidecar.once("exit", resolve),
      ).catch(() => undefined);
    }
    await updated.cleanup();
  }
  return checks;
}
