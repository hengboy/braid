#!/usr/bin/env node
/**
 * Single-implementation rule.
 *
 * Two files carrying the same function body are two implementations of one
 * concept: the next change fixes one and silently leaves the other behind.
 * The repository already paid that price repeatedly (download headers, sandbox
 * error mapping, NUL-separated list parsing, forge status mapping, provider
 * fallback names and the client upsert helper), so a later change could drift
 * one copy at a time. This rule reports a function body of at least
 * MIN_BODY_CHARS that appears verbatim in two different product files, and the
 * finding names the module that should own it.
 *
 * Test helpers, generated declarations, provider adapters (which keep private
 * per-provider session tables by design) and `#[cfg(test)]` modules are out of
 * scope.
 */

import fs from "node:fs";
import path from "node:path";

export const FINDING_CODE = "duplicate-implementation";
export const MIN_BODY_CHARS = 180;

const SOURCE_ROOTS = ["crates", "src", "packages", "sidecars"];
const SOURCE_EXTENSIONS = new Set([".rs", ".ts", ".tsx"]);
const SKIPPED_DIRS = new Set([
  "node_modules",
  "target",
  "dist",
  "coverage",
  "tests",
  "__tests__",
  "fixtures",
  ".worktrees",
]);
// Provider adapters deliberately keep parallel private session tables so one
// provider's lifecycle cannot constrain another.
const SKIPPED_PATHS = ["crates/braid-adapters/", "packages/protocol-ts/src/"];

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
    if (!SOURCE_EXTENSIONS.has(path.extname(entry.name))) {
      continue;
    }
    if (
      /\.(?:test|spec)\.tsx?$/u.test(entry.name) ||
      /\.d\.ts$/u.test(entry.name)
    ) {
      continue;
    }
    if (SKIPPED_PATHS.some((prefix) => relative.startsWith(prefix))) {
      continue;
    }
    files.push(relative);
  }
}

/**
 * Returns a copy of the source with the same length, where comments and the
 * contents of string or character literals are blanked. Braces found in the
 * result are real code braces.
 */
function maskForBraces(text, language) {
  const chars = [...text];
  const blank = (from, to) => {
    for (let index = from; index < to && index < chars.length; index += 1) {
      if (chars[index] !== "\n") chars[index] = " ";
    }
  };
  let index = 0;
  while (index < text.length) {
    const char = text[index];
    const next = text[index + 1];
    if (char === "/" && next === "/") {
      const end = text.indexOf("\n", index);
      const stop = end === -1 ? text.length : end;
      blank(index, stop);
      index = stop;
      continue;
    }
    if (char === "/" && next === "*") {
      const end = text.indexOf("*/", index + 2);
      const stop = end === -1 ? text.length : end + 2;
      blank(index, stop);
      index = stop;
      continue;
    }
    if (language === "rust" && char === "r" && next === "#") {
      const match = /^r(#+)?"/u.exec(text.slice(index));
      if (match) {
        const terminator = `"${match[1] ?? ""}`;
        const open = index + match[0].length;
        const end = text.indexOf(terminator, open);
        const stop = end === -1 ? text.length : end + terminator.length;
        blank(open, stop - terminator.length);
        index = stop;
        continue;
      }
    }
    if (char === '"' || char === "`") {
      let cursor = index + 1;
      while (cursor < text.length) {
        if (text[cursor] === "\\") {
          cursor += 2;
          continue;
        }
        if (text[cursor] === char) break;
        cursor += 1;
      }
      blank(index + 1, cursor);
      index = cursor + 1;
      continue;
    }
    if (char === "'") {
      const charLiteral = /^'(?:\\.|[^'\\\n])'/u.exec(text.slice(index));
      if (charLiteral) {
        blank(index + 1, index + charLiteral[0].length - 1);
        index += charLiteral[0].length;
        continue;
      }
    }
    index += 1;
  }
  return chars.join("");
}

/**
 * Returns a copy of the source with comments blanked but literals intact, so
 * two bodies that differ only by a comment compare equal and a changed message
 * still counts as a change.
 */
function maskForBodies(text) {
  let result = "";
  let index = 0;
  while (index < text.length) {
    const char = text[index];
    const next = text[index + 1];
    if (char === "/" && next === "/") {
      const end = text.indexOf("\n", index);
      const stop = end === -1 ? text.length : end;
      result += " ".repeat(stop - index);
      index = stop;
      continue;
    }
    if (char === "/" && next === "*") {
      const end = text.indexOf("*/", index + 2);
      const stop = end === -1 ? text.length : end + 2;
      result += text.slice(index, stop).replace(/[^\n]/gu, " ");
      index = stop;
      continue;
    }
    if (char === '"' || char === "`" || char === "'") {
      let cursor = index + 1;
      while (cursor < text.length) {
        if (text[cursor] === "\\") {
          cursor += 2;
          continue;
        }
        if (text[cursor] === char) break;
        if (char !== "`" && text[cursor] === "\n") break;
        cursor += 1;
      }
      result += text.slice(index, Math.min(cursor + 1, text.length));
      index = cursor + 1;
      continue;
    }
    result += char;
    index += 1;
  }
  return result;
}

function matchingBrace(masked, open) {
  let depth = 0;
  for (let index = open; index < masked.length; index += 1) {
    if (masked[index] === "{") depth += 1;
    else if (masked[index] === "}") {
      depth -= 1;
      if (depth === 0) return index;
    }
  }
  return -1;
}

function nextOpenBrace(masked, from) {
  const open = masked.indexOf("{", from);
  if (open === -1) return -1;
  const semicolon = masked.indexOf(";", from);
  if (semicolon !== -1 && semicolon < open) return -1;
  return open;
}

function collectFunctions(file, text) {
  const rust = path.extname(file) === ".rs";
  const masked = maskForBraces(text, rust ? "rust" : "ts");
  const bodies = maskForBodies(text);
  const testRegions = rust ? cfgTestRegions(masked) : [];
  const functions = [];
  const patterns = rust
    ? [/\bfn\s+([A-Za-z_][A-Za-z0-9_]*)/gu]
    : [
        /\bfunction\s+([A-Za-z_$][\w$]*)/gu,
        /\bconst\s+([A-Za-z_$][\w$]*)\s*(?::[^=]+)?=\s*(?:async\s*)?(?:function\b|\([^)]*\)|[A-Za-z_$][\w$]*)\s*(?:=>)?\s*\{/gu,
      ];
  for (const pattern of patterns) {
    pattern.lastIndex = 0;
    for (const match of masked.matchAll(pattern)) {
      const name = match[1];
      const at = match.index;
      if (rust && insideTest(at, masked, testRegions)) continue;
      const open = nextOpenBrace(
        masked,
        at + match[0].length - (match[0].endsWith("{") ? 1 : 0),
      );
      if (open === -1) continue;
      const close = matchingBrace(masked, open);
      if (close === -1) continue;
      const body = bodies
        .slice(open + 1, close)
        .replace(/\s+/gu, " ")
        .trim();
      if (body.length < MIN_BODY_CHARS) continue;
      const line = text.slice(0, at).split("\n").length;
      functions.push({ path: file, name, line, body });
    }
  }
  return functions;
}

function cfgTestRegions(masked) {
  const regions = [];
  for (const match of masked.matchAll(/#\[cfg\(test\)\]/gu)) {
    const mod = masked.indexOf("mod", match.index + match[0].length);
    if (mod === -1) continue;
    const open = masked.indexOf("{", mod);
    if (open === -1) continue;
    const close = matchingBrace(masked, open);
    if (close !== -1) regions.push([match.index, close]);
  }
  return regions;
}

function insideTest(index, masked, regions) {
  if (regions.some(([start, end]) => index >= start && index <= end)) {
    return true;
  }
  const before = masked.slice(Math.max(0, index - 240), index);
  return /#\[(?:tokio::)?test\]/u.test(before);
}

export function findDuplicateImplementations(entries) {
  const groups = new Map();
  for (const entry of entries) {
    const key = entry.body;
    if (!groups.has(key)) groups.set(key, []);
    groups.get(key).push(entry);
  }
  const findings = [];
  for (const group of groups.values()) {
    const files = [...new Set(group.map((entry) => entry.path))];
    if (files.length < 2) continue;
    const ordered = [...group].sort(
      (left, right) =>
        left.path.localeCompare(right.path) || left.line - right.line,
    );
    const [owner] = ordered;
    findings.push({
      code: FINDING_CODE,
      path: owner.path,
      line: owner.line,
      paths: ordered.map((entry) => `${entry.path}:${entry.line}`),
      message: `${owner.name} is implemented in ${ordered
        .map((entry) => `${entry.path}:${entry.line}`)
        .join(
          " and ",
        )}; keep one implementation in the module that owns the concept and import it instead`,
    });
  }
  return findings.sort(
    (left, right) =>
      left.path.localeCompare(right.path) || left.line - right.line,
  );
}

export function collectImplementations(files) {
  const entries = [];
  for (const { path: file, text } of files) {
    entries.push(...collectFunctions(file, text));
  }
  return entries;
}

export default function run({ root }) {
  const files = [];
  for (const sourceRoot of SOURCE_ROOTS) {
    walk(sourceRoot, root, files);
  }
  const implementations = [];
  const blindSpots = [];
  for (const file of files.sort()) {
    let text;
    try {
      text = fs.readFileSync(path.join(root, file), "utf8");
    } catch {
      blindSpots.push({ path: file, reason: "file could not be read" });
      continue;
    }
    implementations.push(...collectFunctions(file, text));
  }
  const findings = findDuplicateImplementations(implementations);
  return { ok: findings.length === 0, findings, blindSpots };
}
