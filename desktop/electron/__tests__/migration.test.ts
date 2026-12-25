import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import {
  bootstrapMigration,
  completeMigration,
  hasCompletedMigration,
  needsSkippedBridgeNotice,
  parseDesktopUiState,
  planUiStateImport,
  readMigrationFile,
  UI_STATE_FILE,
} from "../migration";

const tempDirs: string[] = [];

function tempDir(): string {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "braid-migration-test-"));
  tempDirs.push(dir);
  return dir;
}

afterEach(() => {
  for (const dir of tempDirs.splice(0)) {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

describe("desktop UI state migration", () => {
  it("validates exported state and preserves unknown braid.* keys", () => {
    const valid = parseDesktopUiState(
      JSON.stringify({
        schemaVersion: 1,
        exportedAt: 12,
        entries: {
          "braid.preferences": "{}",
          "braid.custom.unknown": "kept",
        },
      }),
    );
    expect(valid).toEqual({
      status: "valid",
      exportedAt: 12,
      entries: { "braid.custom.unknown": "kept", "braid.preferences": "{}" },
    });
    for (const raw of [
      "{not json",
      "[]",
      JSON.stringify({ schemaVersion: 2, exportedAt: 1, entries: {} }),
      JSON.stringify({ schemaVersion: 1, exportedAt: "now", entries: {} }),
      JSON.stringify({ schemaVersion: 1, exportedAt: 1, entries: [] }),
      JSON.stringify({
        schemaVersion: 1,
        exportedAt: 1,
        entries: { other: "x" },
      }),
      JSON.stringify({
        schemaVersion: 1,
        exportedAt: 1,
        entries: { "braid.x": 1 },
      }),
    ]) {
      expect(parseDesktopUiState(raw).status).toBe("corrupt");
    }
  });

  it("imports only absent keys and never overwrites Electron values", () => {
    expect(
      planUiStateImport(
        {
          "braid.preferences": "old",
          "braid.theme": "dark",
          "braid.composer-drafts": "{}",
        },
        {
          "braid.preferences": "new",
          "braid.theme": null,
          "braid.composer-drafts": "",
        },
      ),
    ).toEqual({
      imported: { "braid.theme": "dark" },
      skipped: ["braid.composer-drafts", "braid.preferences"],
    });
  });

  it("records completion and deletes the source export", () => {
    const dir = tempDir();
    fs.writeFileSync(
      path.join(dir, UI_STATE_FILE),
      JSON.stringify({
        schemaVersion: 1,
        exportedAt: 1,
        entries: { "braid.theme": "dark" },
      }),
    );
    expect(readMigrationFile(dir).status).toBe("valid");
    expect(bootstrapMigration(dir)).toEqual({
      status: "valid",
      entries: { "braid.theme": "dark" },
    });
    expect(hasCompletedMigration(dir)).toBe(false);
    completeMigration(dir, { imported: ["braid.theme"], skipped: [] });
    expect(hasCompletedMigration(dir)).toBe(true);
    expect(fs.existsSync(path.join(dir, UI_STATE_FILE))).toBe(false);
    expect(readMigrationFile(dir).status).toBe("absent");
  });

  it("distinguishes fresh installs from skipped bridge upgrades", () => {
    const fresh = tempDir();
    expect(needsSkippedBridgeNotice(fresh)).toBe(false);
    const skipped = tempDir();
    fs.writeFileSync(path.join(skipped, "braid.db"), "sqlite");
    expect(needsSkippedBridgeNotice(skipped)).toBe(true);
    completeMigration(skipped, { imported: [], skipped: [] });
    expect(needsSkippedBridgeNotice(skipped)).toBe(false);
  });
});
