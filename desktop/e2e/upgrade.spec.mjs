import { existsSync, readFileSync, writeFileSync } from "node:fs";
import path from "node:path";
import { waitForWorkbench } from "../../scripts/e2e/helpers.js";
import {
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
  return checks;
}
