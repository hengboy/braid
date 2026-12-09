#!/usr/bin/env node
/**
 * Escape dismissal ownership rule.
 *
 * Each non-modal surface must register with the shared escape layer
 * (`src/components/ui/escape-layer.ts`) instead of installing its own global
 * `keydown` listener that handles `Escape`. A per-surface listener makes
 * precedence depend on listener registration order, so adding one surface can
 * silently make one Escape dismiss two of them. The shared layer dismisses only
 * the topmost registered surface and yields to a modal that consumed the key.
 *
 * The rule scans product TypeScript under `src`, skips test files and the
 * shared module itself, and reports a handler it cannot resolve as a blind
 * spot so `max_blind_spots: 0` fails closed.
 */

import fs from "node:fs";
import path from "node:path";

export const SHARED_MODULE = "src/components/ui/escape-layer.ts";
export const FINDING_CODE = "raw-escape-listener";

const SCAN_ROOT = "src";
const EXTENSIONS = new Set([".ts", ".tsx"]);
const SKIPPED_DIRS = new Set([
  "node_modules",
  "dist",
  "target",
  "coverage",
  "__tests__",
]);

/** Reads one balanced `{...}` body, ignoring braces inside string literals. */
function readBalancedBrace(text, openIndex) {
  if (text[openIndex] !== "{") {
    return null;
  }
  let depth = 0;
  let quote = null;
  for (let index = openIndex; index < text.length; index += 1) {
    const char = text[index];
    if (quote !== null) {
      if (char === "\\") {
        index += 1;
      } else if (char === quote) {
        quote = null;
      }
      continue;
    }
    if (char === '"' || char === "'" || char === "`") {
      quote = char;
      continue;
    }
    if (char === "{") {
      depth += 1;
    } else if (char === "}") {
      depth -= 1;
      if (depth === 0) {
        return text.slice(openIndex, index + 1);
      }
    }
  }
  return null;
}

/** Reads the next declaration or inline function starting at `start`. */
function readFunctionBody(text, start) {
  let index = start;
  while (index < text.length && /\s/u.test(text[index])) {
    index += 1;
  }
  if (text.startsWith("async", index)) {
    index += "async".length;
    while (index < text.length && /\s/u.test(text[index])) {
      index += 1;
    }
  }

  if (text.startsWith("function", index)) {
    const open = text.indexOf("{", index);
    return open === -1 ? null : readBalancedBrace(text, open);
  }

  if (text[index] === "(") {
    let depth = 0;
    let quote = null;
    for (; index < text.length; index += 1) {
      const char = text[index];
      if (quote !== null) {
        if (char === "\\") {
          index += 1;
        } else if (char === quote) {
          quote = null;
        }
        continue;
      }
      if (char === '"' || char === "'" || char === "`") {
        quote = char;
        continue;
      }
      if (char === "(") {
        depth += 1;
      } else if (char === ")") {
        depth -= 1;
        if (depth === 0) {
          index += 1;
          break;
        }
      }
    }
    while (index < text.length && /\s/u.test(text[index])) {
      index += 1;
    }
    if (!text.startsWith("=>", index)) {
      return null;
    }
    index += 2;
    while (index < text.length && /\s/u.test(text[index])) {
      index += 1;
    }
    if (text[index] === "{") {
      return readBalancedBrace(text, index);
    }
    return null;
  }

  const name = /^[A-Za-z_$][\w$]*/u.exec(text.slice(index))?.[0];
  if (!name) {
    return null;
  }
  const escaped = name.replace(/[.*+?^${}()|[\]\\]/gu, "\\$&");
  const declaration = new RegExp(
    `(?:const|let|var)\\s+${escaped}\\s*(?::[^=]*)?=\\s*`,
    "gu",
  );
  let last = null;
  for (const candidate of text.slice(0, index).matchAll(declaration)) {
    last = candidate;
  }
  if (last === null) {
    return null;
  }
  return readFunctionBody(text, last.index + last[0].length);
}

/**
 * Collects global `keydown` listeners that handle `Escape` themselves.
 *
 * @returns {{listeners: Array<{line: number}>, blindSpots: Array<{line: number, reason: string}>}}
 */
export function collectEscapeListeners(text) {
  const listeners = [];
  const blindSpots = [];
  const driver = /addEventListener\s*\(\s*(["'])keydown\1\s*,\s*/gu;
  for (const match of text.matchAll(driver)) {
    const line = text.slice(0, match.index).split("\n").length;
    const body = readFunctionBody(text, match.index + match[0].length);
    if (body === null) {
      blindSpots.push({
        line,
        reason: "could not resolve the keydown handler body",
      });
      continue;
    }
    if (/\bEscape\b/u.test(body)) {
      listeners.push({ line });
    }
  }
  return { listeners, blindSpots };
}

function walk(directory, root, files) {
  let entries;
  try {
    entries = fs.readdirSync(path.join(root, directory), {
      withFileTypes: true,
    });
  } catch {
    return;
  }
  for (const entry of entries) {
    const relative = path.posix.join(directory, entry.name);
    if (entry.isDirectory()) {
      if (!SKIPPED_DIRS.has(entry.name)) {
        walk(relative, root, files);
      }
      continue;
    }
    if (!EXTENSIONS.has(path.extname(entry.name))) {
      continue;
    }
    if (/\.test\.tsx?$/u.test(entry.name)) {
      continue;
    }
    files.push(relative);
  }
}

function scopedFiles(root, changedFiles) {
  if (Array.isArray(changedFiles)) {
    return changedFiles.filter(
      (file) =>
        file.startsWith(`${SCAN_ROOT}/`) &&
        EXTENSIONS.has(path.extname(file)) &&
        !/\.test\.tsx?$/u.test(file) &&
        !file.includes("/__tests__/"),
    );
  }
  const files = [];
  walk(SCAN_ROOT, root, files);
  return files;
}

export default function run({ root, changedFiles }) {
  const findings = [];
  const blindSpots = [];
  for (const file of scopedFiles(root, changedFiles)) {
    if (file === SHARED_MODULE) {
      continue;
    }
    let text;
    try {
      text = fs.readFileSync(path.join(root, file), "utf8");
    } catch {
      blindSpots.push({ path: file, reason: "file could not be read" });
      continue;
    }
    const result = collectEscapeListeners(text);
    for (const listener of result.listeners) {
      findings.push({
        code: FINDING_CODE,
        path: file,
        line: listener.line,
        message:
          "a global keydown listener handles Escape; register the surface with useEscapeDismiss from src/components/ui/escape-layer.ts",
      });
    }
    for (const spot of result.blindSpots) {
      blindSpots.push({ path: file, ...spot });
    }
  }
  return {
    ok: findings.length === 0,
    findings,
    blindSpots,
  };
}
