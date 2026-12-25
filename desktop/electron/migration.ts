import fs from "node:fs";
import path from "node:path";

/** File the Tauri bridge release writes under `~/.braid`. */
export const UI_STATE_FILE = "desktop-ui-state.json";
/** Marker that records a completed one-time import. */
export const MIGRATION_MARKER_FILE = "desktop-ui-state.migrated.json";
const UI_STATE_PREFIX = "braid.";

export type MigrationFileStatus =
  | { status: "absent" }
  | { status: "corrupt"; reason: string }
  | { status: "valid"; entries: Record<string, string>; exportedAt: number };

export type ImportPlan = {
  imported: Record<string, string>;
  skipped: string[];
};

/** Parse and validate the exported UI-state JSON, preserving unknown braid.* keys. */
export function parseDesktopUiState(raw: string): MigrationFileStatus {
  let parsed: unknown;
  try {
    parsed = JSON.parse(raw);
  } catch (error) {
    return {
      status: "corrupt",
      reason: `not valid JSON: ${error instanceof Error ? error.message : String(error)}`,
    };
  }
  if (parsed === null || typeof parsed !== "object" || Array.isArray(parsed)) {
    return { status: "corrupt", reason: "root value must be an object" };
  }
  const record = parsed as Record<string, unknown>;
  if (record.schemaVersion !== 1) {
    return {
      status: "corrupt",
      reason: `unsupported schemaVersion ${String(record.schemaVersion)}`,
    };
  }
  if (typeof record.exportedAt !== "number") {
    return { status: "corrupt", reason: "exportedAt must be a number" };
  }
  const entries = record.entries;
  if (
    entries === null ||
    typeof entries !== "object" ||
    Array.isArray(entries)
  ) {
    return { status: "corrupt", reason: "entries must be an object" };
  }
  const result: Record<string, string> = {};
  for (const [key, value] of Object.entries(
    entries as Record<string, unknown>,
  )) {
    if (!key.startsWith(UI_STATE_PREFIX)) {
      return {
        status: "corrupt",
        reason: `entry \`${key}\` is outside the braid.* namespace`,
      };
    }
    if (typeof value !== "string") {
      return {
        status: "corrupt",
        reason: `entry \`${key}\` must be a string`,
      };
    }
    result[key] = value;
  }
  return { status: "valid", entries: result, exportedAt: record.exportedAt };
}

/**
 * Decide which migrated keys to write. Existing Electron values win; only
 * absent targets are imported so a pre-release Electron profile is never
 * overwritten by the old export.
 */
export function planUiStateImport(
  entries: Record<string, string>,
  existing: Record<string, string | null>,
): ImportPlan {
  const imported: Record<string, string> = {};
  const skipped: string[] = [];
  for (const key of Object.keys(entries).sort()) {
    if (existing[key] === null || existing[key] === undefined) {
      imported[key] = entries[key];
    } else {
      skipped.push(key);
    }
  }
  return { imported, skipped };
}

export function migrationFilePath(dataDir: string): string {
  return path.join(dataDir, UI_STATE_FILE);
}

export function migrationMarkerPath(dataDir: string): string {
  return path.join(dataDir, MIGRATION_MARKER_FILE);
}

/** Read the bridge export without throwing. */
export function readMigrationFile(dataDir: string): MigrationFileStatus {
  const file = migrationFilePath(dataDir);
  let raw: string;
  try {
    raw = fs.readFileSync(file, "utf8");
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === "ENOENT") {
      return { status: "absent" };
    }
    return {
      status: "corrupt",
      reason: error instanceof Error ? error.message : String(error),
    };
  }
  return parseDesktopUiState(raw);
}

export function hasCompletedMigration(dataDir: string): boolean {
  return fs.existsSync(migrationMarkerPath(dataDir));
}

/**
 * Record completion and delete the source export. The marker is written
 * before the source file is removed so a crash between the two steps never
 * re-imports over newer Electron data.
 */
export function completeMigration(
  dataDir: string,
  summary: { imported: string[]; skipped: string[] },
): void {
  fs.mkdirSync(dataDir, { recursive: true });
  const marker = migrationMarkerPath(dataDir);
  const temp = `${marker}.tmp`;
  const payload = {
    schemaVersion: 1,
    completedAt: Date.now(),
    imported: summary.imported,
    skipped: summary.skipped,
  };
  fs.writeFileSync(temp, `${JSON.stringify(payload, null, 2)}\n`, {
    mode: 0o600,
  });
  fs.renameSync(temp, marker);
  try {
    fs.unlinkSync(migrationFilePath(dataDir));
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code !== "ENOENT") {
      throw error;
    }
  }
}

/**
 * Whether the machine has old Braid host data but no bridge export and no
 * completion marker, which is the explicit "UI preferences were not migrated"
 * path when the bridge release was skipped.
 */
export function needsSkippedBridgeNotice(dataDir: string): boolean {
  return (
    fs.existsSync(path.join(dataDir, "braid.db")) &&
    !hasCompletedMigration(dataDir) &&
    readMigrationFile(dataDir).status === "absent"
  );
}

export type BootstrapResult = {
  status: "none" | "corrupt" | "valid";
  entries: Record<string, string>;
  reason?: string;
};

export type MigrationBootstrap = BootstrapResult;

export type MigrationCompletion = {
  imported: string[];
  skipped: string[];
};

/** Main-process side of the synchronous startup bootstrap requested by preload. */
export function bootstrapMigration(dataDir: string): BootstrapResult {
  const read = readMigrationFile(dataDir);
  if (read.status === "absent") {
    return { status: "none", entries: {} };
  }
  if (read.status === "corrupt") {
    return { status: "corrupt", entries: {}, reason: read.reason };
  }
  return { status: "valid", entries: read.entries };
}
