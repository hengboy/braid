// Shared helpers for the repository verification scripts.

import fs from "node:fs";
import path from "node:path";

/** Human-readable message for an unknown thrown value. */
export function messageOf(error) {
  return error instanceof Error ? error.message : String(error);
}

/** Current UTC calendar date as `YYYY-MM-DD`. */
export function utcToday() {
  return new Date().toISOString().slice(0, 10);
}

/** Whether a registry check is still inside its freeze window. */
export function isFrozen(check, today) {
  return typeof check.frozen_until === "string" && check.frozen_until >= today;
}

/** Sorted fixture directory names under `<root>/checks/fixtures`. */
export function listFixtureIds(root) {
  const directory = path.join(root, "checks", "fixtures");
  let entries;
  try {
    entries = fs.readdirSync(directory, { withFileTypes: true });
  } catch {
    return [];
  }
  return entries
    .filter((entry) => entry.isDirectory())
    .map((entry) => entry.name)
    .sort();
}
