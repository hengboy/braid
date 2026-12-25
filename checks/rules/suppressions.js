#!/usr/bin/env node
/**
 * Suppression and test-skip governance rule.
 *
 * Audits Rust lint allows/ignored tests, TypeScript/JavaScript linter or
 * typechecker suppressions, skipped/todo JS tests and `biome.json` exclusion
 * globs against the budgeted allowlist in `checks/suppressions.json`.
 *
 * Intentionally scans product, package, script and rule sources only
 * (`crates`, `desktop-host/src`, `desktop-host/tests`, `src`, `packages`, `scripts`,
 * `checks/rules`). `checks/fixtures`, `checks/incidents` and `checks/tests` are
 * excluded because they store deliberate violation corpora and unit test
 * literals.
 *
 * Always runs across the whole repository regardless of `changedFiles`, so
 * expired budgets and newly introduced exclusions cannot hide behind a narrow
 * diff.
 */

import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

export const VALID_KINDS = new Set([
  "rust-allow",
  "rust-ignore",
  "biome-ignore",
  "ts-ignore",
  "ts-expect-error",
  "js-skip",
  "js-todo",
]);

export const VALID_OWNERS = new Set(["backend", "frontend", "documentation"]);

const SKIPPED_DIRS = new Set([
  "node_modules",
  "target",
  "dist",
  ".git",
  ".vitest",
]);

const RUST_SCAN_ROOTS = ["crates", "desktop-host/src", "desktop-host/tests"];
const RUST_EXTENSIONS = new Set([".rs"]);

const JS_SCAN_ROOTS = [
  { dir: "src", extensions: new Set([".ts", ".tsx", ".js", ".jsx"]) },
  { dir: "packages", extensions: new Set([".ts", ".tsx", ".js", ".jsx"]) },
  { dir: "scripts", extensions: new Set([".js", ".mjs"]) },
  { dir: "desktop/electron", extensions: new Set([".ts", ".cts"]) },
  { dir: "desktop/e2e", extensions: new Set([".mjs"]) },
  { dir: "desktop/scripts", extensions: new Set([".mjs", ".cjs"]) },
  { dir: "checks/rules", extensions: new Set([".js"]) },
];

const JS_REGEX_PRECEDING_KEYWORDS = new Set([
  "return",
  "case",
  "throw",
  "in",
  "of",
  "typeof",
  "void",
  "delete",
  "else",
  "do",
  "yield",
  "await",
  "new",
]);

function messageOf(error) {
  return error instanceof Error ? error.message : String(error);
}

function toPosix(relative) {
  return relative.split(path.sep).join("/");
}

export function utcToday() {
  return new Date().toISOString().slice(0, 10);
}

export function isIsoDate(value) {
  if (
    typeof value !== "string" ||
    !/^[0-9]{4}-[0-9]{2}-[0-9]{2}$/.test(value)
  ) {
    return false;
  }
  const parsed = new Date(`${value}T00:00:00Z`);
  return (
    !Number.isNaN(parsed.getTime()) &&
    parsed.toISOString().slice(0, 10) === value
  );
}

function lineIndex(text) {
  const starts = [0];
  for (let index = 0; index < text.length; index += 1) {
    if (text[index] === "\n") starts.push(index + 1);
  }
  return (offset) => {
    let low = 0;
    let high = starts.length - 1;
    while (low < high) {
      const middle = Math.ceil((low + high) / 2);
      if (starts[middle] <= offset) low = middle;
      else high = middle - 1;
    }
    return low + 1;
  };
}

function listFiles(directory, extensions) {
  let entries;
  try {
    entries = fs.readdirSync(directory, { withFileTypes: true });
  } catch (error) {
    if (error?.code === "ENOENT") return [];
    throw new Error(`cannot read directory ${directory}: ${messageOf(error)}`);
  }

  const files = [];
  for (const entry of entries.sort((left, right) =>
    left.name < right.name ? -1 : left.name > right.name ? 1 : 0,
  )) {
    const target = path.join(directory, entry.name);
    if (entry.isDirectory()) {
      if (SKIPPED_DIRS.has(entry.name)) continue;
      files.push(...listFiles(target, extensions));
    } else if (entry.isFile() && extensions.has(path.extname(entry.name))) {
      files.push(target);
    }
  }
  return files;
}

/**
 * Skip a Rust raw string (`r"..."`, `r#"..."#`, `br#"..."#`, `cr#"..."#`) when
 * `start` points to the `r` prefix. Returns the index after the closing quote
 * and hashes, or `-1` if `start` is not a raw string literal.
 */
function skipRustRawString(text, start) {
  if (text[start] !== "r") return -1;
  let hashes = 0;
  let index = start + 1;
  while (text[index] === "#") {
    hashes += 1;
    index += 1;
  }
  if (text[index] !== '"') return -1;
  index += 1;
  const closing = `"${"#".repeat(hashes)}`;
  const end = text.indexOf(closing, index);
  return end === -1 ? text.length : end + closing.length;
}

/**
 * Skip a Rust char/byte literal (`'a'`, `'\n'`, `'\''`, `'\u{1f600}'`) while
 * leaving lifetimes (`'a`, `'static`) untouched. Returns the index after the
 * closing quote, or `-1` when `start` is not a character literal.
 */
function skipRustCharLiteral(text, start) {
  if (text[start] !== "'") return -1;
  if (start + 1 >= text.length) return -1;
  const next = text[start + 1];
  if (next === "\\" && start + 2 < text.length) {
    let index = start + 2;
    if (text[index] === "u" && text[index + 1] === "{") {
      const closeBrace = text.indexOf("}", index + 2);
      if (closeBrace !== -1 && text[closeBrace + 1] === "'") {
        return closeBrace + 2;
      }
      return -1;
    }
    if (text[index] === "x" && text[index + 3] === "'") {
      return index + 4;
    }
    index += 1;
    return text[index] === "'" ? index + 1 : -1;
  }
  if (next !== "'" && next !== "\n" && text[start + 2] === "'") {
    return start + 3;
  }
  return -1;
}

/**
 * Mask Rust comments and string/char literals with spaces while preserving
 * newlines so offsets and line numbers remain exact.
 */
function maskRustNonCode(text) {
  const out = new Array(text.length);
  let index = 0;
  while (index < text.length) {
    const ch = text[index];
    const next = text[index + 1];

    if (ch === "/" && next === "/") {
      while (index < text.length && text[index] !== "\n") {
        out[index] = " ";
        index += 1;
      }
      continue;
    }

    if (ch === "/" && next === "*") {
      let depth = 1;
      out[index] = " ";
      out[index + 1] = " ";
      index += 2;
      while (index < text.length && depth > 0) {
        if (text[index] === "/" && text[index + 1] === "*") {
          depth += 1;
          out[index] = " ";
          out[index + 1] = " ";
          index += 2;
          continue;
        }
        if (text[index] === "*" && text[index + 1] === "/") {
          depth -= 1;
          out[index] = " ";
          out[index + 1] = " ";
          index += 2;
          continue;
        }
        out[index] = text[index] === "\n" ? "\n" : " ";
        index += 1;
      }
      continue;
    }

    if (
      ch === "r" &&
      !/[A-Za-z0-9_]/.test(text[index - 1] ?? "") &&
      (next === '"' || next === "#")
    ) {
      const end = skipRustRawString(text, index);
      if (end !== -1) {
        for (; index < end; index += 1) {
          out[index] = text[index] === "\n" ? "\n" : " ";
        }
        continue;
      }
    }

    if (
      (ch === "b" || ch === "c") &&
      next === "r" &&
      !/[A-Za-z0-9_]/.test(text[index - 1] ?? "")
    ) {
      const end = skipRustRawString(text, index + 1);
      if (end !== -1) {
        out[index] = " ";
        index += 1;
        for (; index < end; index += 1) {
          out[index] = text[index] === "\n" ? "\n" : " ";
        }
        continue;
      }
    }

    if (ch === '"') {
      out[index] = " ";
      index += 1;
      while (index < text.length) {
        const current = text[index];
        if (current === "\\" && index + 1 < text.length) {
          out[index] = " ";
          out[index + 1] = text[index + 1] === "\n" ? "\n" : " ";
          index += 2;
          continue;
        }
        out[index] = current === "\n" ? "\n" : " ";
        index += 1;
        if (current === '"') break;
      }
      continue;
    }

    if (ch === "'") {
      const end = skipRustCharLiteral(text, index);
      if (end !== -1) {
        for (; index < end; index += 1) {
          out[index] = text[index] === "\n" ? "\n" : " ";
        }
        continue;
      }
    }

    out[index] = ch;
    index += 1;
  }
  return out.join("");
}

/**
 * Scan Rust source text for `#[allow(...)]` / `#![allow(...)]` and
 * `#[ignore]` / `#[ignore = ...]` attributes, ignoring comments and string
 * literals.
 *
 * @param {string} text
 * @returns {Array<{ kind: "rust-allow" | "rust-ignore", line: number }>}
 */
export function scanRustSuppressions(text) {
  const code = maskRustNonCode(text);
  const lineOf = lineIndex(text);
  const matches = [];

  for (const match of code.matchAll(/#!?\s*\[\s*allow\s*\(/g)) {
    matches.push({ kind: "rust-allow", line: lineOf(match.index) });
  }
  for (const match of code.matchAll(/#!?\s*\[\s*ignore\s*(?:=|])/g)) {
    matches.push({ kind: "rust-ignore", line: lineOf(match.index) });
  }

  return matches.sort((left, right) => left.line - right.line);
}

function canStartRegex(lastTokenType, lastIdentifier) {
  if (lastTokenType === "start" || lastTokenType === "operator") return true;
  if (lastTokenType === "identifier") {
    return JS_REGEX_PRECEDING_KEYWORDS.has(lastIdentifier);
  }
  return false;
}

/**
 * Split JS/TS source into masked code (comments, strings and regexes replaced
 * with spaces while keeping newlines) and extracted comments with offsets.
 */
function partitionJsSource(text) {
  const code = new Array(text.length);
  const comments = [];
  const templateBraceDepths = [];
  let index = 0;
  let lastTokenType = "start";
  let lastIdentifier = "";
  let lastNonSpaceChar = "";

  const maskRange = (from, to) => {
    for (let cursor = from; cursor < to; cursor += 1) {
      code[cursor] = text[cursor] === "\n" ? "\n" : " ";
    }
  };

  const scanTemplateSegment = (start) => {
    let cursor = start;
    while (cursor < text.length) {
      const current = text[cursor];
      if (current === "\\" && cursor + 1 < text.length) {
        cursor += 2;
        continue;
      }
      if (current === "`") {
        maskRange(start, cursor + 1);
        lastTokenType = "literal";
        lastIdentifier = "";
        lastNonSpaceChar = "`";
        return cursor + 1;
      }
      if (current === "$" && text[cursor + 1] === "{") {
        maskRange(start, cursor + 2);
        templateBraceDepths.push(0);
        lastTokenType = "operator";
        lastIdentifier = "";
        lastNonSpaceChar = "{";
        return cursor + 2;
      }
      cursor += 1;
    }
    maskRange(start, text.length);
    return text.length;
  };

  while (index < text.length) {
    const ch = text[index];
    const next = text[index + 1];

    if (ch === "/" && next === "/") {
      const start = index;
      const nl = text.indexOf("\n", index + 2);
      const end = nl === -1 ? text.length : nl;
      comments.push({ start, text: text.slice(start, end) });
      maskRange(start, end);
      index = end;
      continue;
    }

    if (ch === "/" && next === "*") {
      const start = index;
      const close = text.indexOf("*/", index + 2);
      const end = close === -1 ? text.length : close + 2;
      comments.push({ start, text: text.slice(start, end) });
      maskRange(start, end);
      index = end;
      continue;
    }

    if (ch === '"' || ch === "'") {
      const quote = ch;
      const start = index;
      index += 1;
      while (index < text.length) {
        const current = text[index];
        if (current === "\\" && index + 1 < text.length) {
          index += 2;
          continue;
        }
        index += 1;
        if (current === quote) break;
      }
      maskRange(start, index);
      lastTokenType = "literal";
      lastIdentifier = "";
      lastNonSpaceChar = quote;
      continue;
    }

    if (ch === "`") {
      code[index] = " ";
      index = scanTemplateSegment(index + 1);
      continue;
    }

    if (
      ch === "/" &&
      lastNonSpaceChar !== "<" &&
      canStartRegex(lastTokenType, lastIdentifier)
    ) {
      let cursor = index + 1;
      let inCharClass = false;
      let closed = false;
      while (cursor < text.length) {
        const current = text[cursor];
        if (current === "\\" && cursor + 1 < text.length) {
          if (text[cursor + 1] === "\n" || text[cursor + 1] === "\r") break;
          cursor += 2;
          continue;
        }
        if (current === "\n" || current === "\r") break;
        if (current === "[") inCharClass = true;
        else if (current === "]") inCharClass = false;
        else if (current === "/" && !inCharClass) {
          cursor += 1;
          while (cursor < text.length && /[A-Za-z]/.test(text[cursor])) {
            cursor += 1;
          }
          closed = true;
          break;
        }
        cursor += 1;
      }
      if (closed) {
        maskRange(index, cursor);
        index = cursor;
        lastTokenType = "literal";
        lastIdentifier = "";
        lastNonSpaceChar = "/";
        continue;
      }
    }

    if (ch === "{" && templateBraceDepths.length > 0) {
      templateBraceDepths[templateBraceDepths.length - 1] += 1;
      code[index] = ch;
      index += 1;
      lastTokenType = "operator";
      lastIdentifier = "";
      lastNonSpaceChar = ch;
      continue;
    }

    if (ch === "}" && templateBraceDepths.length > 0) {
      const depth = templateBraceDepths[templateBraceDepths.length - 1];
      if (depth === 0) {
        templateBraceDepths.pop();
        code[index] = " ";
        index = scanTemplateSegment(index + 1);
        continue;
      }
      templateBraceDepths[templateBraceDepths.length - 1] = depth - 1;
      code[index] = ch;
      index += 1;
      lastTokenType = "closing";
      lastIdentifier = "";
      lastNonSpaceChar = ch;
      continue;
    }

    if (/\s/.test(ch)) {
      code[index] = ch;
      index += 1;
      continue;
    }

    if (/[A-Za-z_$]/.test(ch)) {
      const start = index;
      while (index < text.length && /[A-Za-z0-9_$]/.test(text[index])) {
        code[index] = text[index];
        index += 1;
      }
      lastTokenType = "identifier";
      lastIdentifier = text.slice(start, index);
      lastNonSpaceChar = text[index - 1];
      continue;
    }

    if (/[0-9]/.test(ch)) {
      while (index < text.length && /[0-9A-Za-z_.]/.test(text[index])) {
        code[index] = text[index];
        index += 1;
      }
      lastTokenType = "literal";
      lastIdentifier = "";
      lastNonSpaceChar = text[index - 1];
      continue;
    }

    code[index] = ch;
    index += 1;
    lastTokenType =
      ch === ")" || ch === "]" || ch === "}" ? "closing" : "operator";
    lastIdentifier = "";
    lastNonSpaceChar = ch;
  }

  return { code: code.join(""), comments };
}

const COMMENT_DIRECTIVE_PATTERNS = [
  { kind: "biome-ignore", pattern: /\bbiome-ignore\b/g },
  { kind: "ts-ignore", pattern: /@ts-ignore\b/g },
  { kind: "ts-expect-error", pattern: /@ts-expect-error\b/g },
];

/**
 * Scan JS/TS source text for Biome and TypeScript comment suppression
 * directives as well as skipped or todo test invocations.
 *
 * @param {string} text
 * @returns {Array<{ kind: string, line: number }>}
 */
export function scanJsSuppressions(text) {
  const { code, comments } = partitionJsSource(text);
  const lineOf = lineIndex(text);
  const matches = [];

  for (const comment of comments) {
    for (const { kind, pattern } of COMMENT_DIRECTIVE_PATTERNS) {
      pattern.lastIndex = 0;
      for (const match of comment.text.matchAll(pattern)) {
        matches.push({ kind, line: lineOf(comment.start + match.index) });
      }
    }
  }

  const testControlPattern =
    /\b(?:it|test|describe)\.(skip|todo)(?:\.each)?\s*\(/g;
  for (const match of code.matchAll(testControlPattern)) {
    let cursor = match.index - 1;
    while (cursor >= 0 && /\s/.test(code[cursor])) cursor -= 1;
    if (cursor >= 0 && code[cursor] === ".") continue;
    const mode = match[1];
    matches.push({
      kind: mode === "skip" ? "js-skip" : "js-todo",
      line: lineOf(match.index),
    });
  }

  return matches.sort((left, right) => left.line - right.line);
}

/**
 * Extract every `!`-prefixed exclusion pattern from a parsed `biome.json`.
 *
 * @param {unknown} biomeConfig
 * @returns {string[]}
 */
export function extractBiomeExcludes(biomeConfig) {
  if (
    biomeConfig === null ||
    typeof biomeConfig !== "object" ||
    Array.isArray(biomeConfig)
  ) {
    return [];
  }
  const includes = biomeConfig.files?.includes;
  if (!Array.isArray(includes)) return [];
  return includes.filter(
    (entry) => typeof entry === "string" && entry.startsWith("!"),
  );
}

function compareFindings(left, right) {
  if (left.path !== right.path) return left.path < right.path ? -1 : 1;
  const leftLine = left.line ?? 0;
  const rightLine = right.line ?? 0;
  if (leftLine !== rightLine) return leftLine - rightLine;
  if (left.code !== right.code) return left.code < right.code ? -1 : 1;
  return left.message < right.message
    ? -1
    : left.message > right.message
      ? 1
      : 0;
}

function validateManifestEntry(entry, index, seenKeys, today, findings) {
  const label = `entries[${index}]`;
  if (entry === null || typeof entry !== "object" || Array.isArray(entry)) {
    findings.push({
      code: "invalid-suppression-entry",
      path: "checks/suppressions.json",
      line: 1,
      message: `${label} must be a JSON object`,
    });
    return null;
  }

  const problems = [];
  if (
    typeof entry.path !== "string" ||
    entry.path.trim().length === 0 ||
    entry.path.startsWith("/") ||
    entry.path.includes("..")
  ) {
    problems.push("path must be a repository-relative POSIX path");
  }
  if (!VALID_KINDS.has(entry.kind)) {
    problems.push(`kind must be one of ${[...VALID_KINDS].join(", ")}`);
  }
  if (!Number.isInteger(entry.max_count) || entry.max_count < 1) {
    problems.push("max_count must be a positive integer");
  }
  if (!VALID_OWNERS.has(entry.owner)) {
    problems.push(`owner must be one of ${[...VALID_OWNERS].join(", ")}`);
  }
  if (typeof entry.reason !== "string" || entry.reason.trim().length === 0) {
    problems.push("reason must be a non-empty string");
  }
  if (!isIsoDate(entry.expires_on)) {
    problems.push("expires_on must be a valid YYYY-MM-DD date");
  }

  if (problems.length > 0) {
    findings.push({
      code: "invalid-suppression-entry",
      path: "checks/suppressions.json",
      line: 1,
      message: `${label} (${String(entry.path ?? "unknown")}): ${problems.join("; ")}`,
    });
    return null;
  }

  const key = `${entry.path}\0${entry.kind}`;
  if (seenKeys.has(key)) {
    findings.push({
      code: "invalid-suppression-entry",
      path: "checks/suppressions.json",
      line: 1,
      message: `duplicate allowlist entry for ${entry.path} (${entry.kind})`,
    });
    return null;
  }
  seenKeys.add(key);

  if (entry.expires_on < today) {
    findings.push({
      code: "expired-suppression",
      path: entry.path,
      line: 1,
      message: `suppression allowlist for ${entry.path} (${entry.kind}) expired on ${entry.expires_on} (today is ${today})`,
    });
  }

  return entry;
}

/**
 * Pure comparison between the suppression allowlist, `biome.json` excludes and
 * scanned repository occurrences.
 *
 * @param {{
 *   manifest: unknown,
 *   biomeExcludes: string[],
 *   occurrences: Array<{ path: string, kind: string, line: number }>,
 *   today?: string,
 * }} input
 * @returns {{ ok: boolean, findings: Array<{ code: string, path: string, line: number, message: string }>, blindSpots: [] }}
 */
export function evaluateSuppressions({
  manifest,
  biomeExcludes,
  occurrences,
  today = utcToday(),
}) {
  const findings = [];

  if (!isIsoDate(today)) {
    throw new Error(`today must be a valid YYYY-MM-DD date, got "${today}"`);
  }

  if (
    manifest === null ||
    typeof manifest !== "object" ||
    Array.isArray(manifest)
  ) {
    findings.push({
      code: "invalid-suppression-entry",
      path: "checks/suppressions.json",
      line: 1,
      message: "suppressions manifest must be a JSON object",
    });
    return { ok: false, findings, blindSpots: [] };
  }

  if (
    !Array.isArray(manifest.biome_excludes) ||
    manifest.biome_excludes.some(
      (item) => typeof item !== "string" || !item.startsWith("!"),
    )
  ) {
    findings.push({
      code: "invalid-suppression-entry",
      path: "checks/suppressions.json",
      line: 1,
      message:
        'biome_excludes must be an array of "!"-prefixed exclusion patterns',
    });
  } else {
    const allowedCounts = new Map();
    for (const pattern of manifest.biome_excludes) {
      allowedCounts.set(pattern, (allowedCounts.get(pattern) ?? 0) + 1);
    }
    const seenCounts = new Map();
    for (const pattern of biomeExcludes) {
      const nextCount = (seenCounts.get(pattern) ?? 0) + 1;
      seenCounts.set(pattern, nextCount);
      const allowed = allowedCounts.get(pattern) ?? 0;
      if (nextCount > allowed) {
        findings.push({
          code: "unexpected-biome-exclude",
          path: "biome.json",
          line: 1,
          message: `biome.json excludes "${pattern}" which is not budgeted in checks/suppressions.json`,
        });
      }
    }
  }

  const budgets = new Map();
  if (!Array.isArray(manifest.entries)) {
    findings.push({
      code: "invalid-suppression-entry",
      path: "checks/suppressions.json",
      line: 1,
      message: 'suppressions manifest must contain an "entries" array',
    });
  } else {
    const seenKeys = new Set();
    for (const [index, entry] of manifest.entries.entries()) {
      const valid = validateManifestEntry(
        entry,
        index,
        seenKeys,
        today,
        findings,
      );
      if (valid !== null) {
        budgets.set(`${valid.path}\0${valid.kind}`, valid);
      }
    }
  }

  const grouped = new Map();
  for (const occurrence of occurrences) {
    const key = `${occurrence.path}\0${occurrence.kind}`;
    let list = grouped.get(key);
    if (list === undefined) {
      list = [];
      grouped.set(key, list);
    }
    list.push(occurrence);
  }

  for (const [key, list] of grouped.entries()) {
    list.sort((left, right) => left.line - right.line);
    const budget = budgets.get(key);
    const maxCount = budget?.max_count ?? 0;
    if (list.length <= maxCount) continue;

    for (let idx = maxCount; idx < list.length; idx += 1) {
      const item = list[idx];
      findings.push({
        code: "unbudgeted-suppression",
        path: item.path,
        line: item.line,
        message:
          maxCount === 0
            ? `unbudgeted ${item.kind} in ${item.path}:${item.line}`
            : `${item.kind} count (${list.length}) exceeds budget (${maxCount}) in ${item.path}:${item.line}`,
      });
    }
  }

  return {
    ok: findings.length === 0,
    findings: findings.sort(compareFindings),
    blindSpots: [],
  };
}

function readJsonFile(filePath, missingCode, relativePath) {
  let raw;
  try {
    raw = fs.readFileSync(filePath, "utf8");
  } catch (error) {
    return {
      ok: false,
      finding: {
        code: missingCode,
        path: relativePath,
        line: 1,
        message: `cannot read ${relativePath}: ${messageOf(error)}`,
      },
    };
  }

  try {
    return { ok: true, value: JSON.parse(raw) };
  } catch (error) {
    return {
      ok: false,
      finding: {
        code: missingCode,
        path: relativePath,
        line: 1,
        message: `${relativePath} is not valid JSON: ${messageOf(error)}`,
      },
    };
  }
}

export function scanRepositorySuppressions(root) {
  const occurrences = [];

  for (const scanRoot of RUST_SCAN_ROOTS) {
    const files = listFiles(path.join(root, scanRoot), RUST_EXTENSIONS);
    for (const file of files) {
      const relative = toPosix(path.relative(root, file));
      const text = fs.readFileSync(file, "utf8");
      for (const hit of scanRustSuppressions(text)) {
        occurrences.push({ path: relative, kind: hit.kind, line: hit.line });
      }
    }
  }

  for (const { dir, extensions } of JS_SCAN_ROOTS) {
    const files = listFiles(path.join(root, dir), extensions);
    for (const file of files) {
      const relative = toPosix(path.relative(root, file));
      const text = fs.readFileSync(file, "utf8");
      for (const hit of scanJsSuppressions(text)) {
        occurrences.push({ path: relative, kind: hit.kind, line: hit.line });
      }
    }
  }

  return occurrences;
}

export default async function run({
  root,
  changedFiles: _changedFiles,
  today = utcToday(),
} = {}) {
  const repoRoot = root ?? path.resolve(import.meta.dirname, "..", "..");
  const manifestRead = readJsonFile(
    path.join(repoRoot, "checks", "suppressions.json"),
    "invalid-suppression-entry",
    "checks/suppressions.json",
  );
  if (!manifestRead.ok) {
    return { ok: false, findings: [manifestRead.finding], blindSpots: [] };
  }

  const biomeRead = readJsonFile(
    path.join(repoRoot, "biome.json"),
    "unexpected-biome-exclude",
    "biome.json",
  );
  if (!biomeRead.ok) {
    return { ok: false, findings: [biomeRead.finding], blindSpots: [] };
  }

  const biomeExcludes = extractBiomeExcludes(biomeRead.value);
  const occurrences = scanRepositorySuppressions(repoRoot);
  return evaluateSuppressions({
    manifest: manifestRead.value,
    biomeExcludes,
    occurrences,
    today,
  });
}

function parseCliArgs(argv) {
  const options = {
    root: path.resolve(import.meta.dirname, "..", ".."),
    today: utcToday(),
  };
  for (let index = 0; index < argv.length; index += 1) {
    const arg = argv[index];
    if (arg === "--today") {
      const value = argv[++index];
      if (!value || !isIsoDate(value)) {
        throw new Error("--today requires a valid YYYY-MM-DD date");
      }
      options.today = value;
    } else if (arg === "--root") {
      const value = argv[++index];
      if (!value) throw new Error("--root requires a directory path");
      options.root = path.resolve(value);
    } else {
      throw new Error(`unknown argument: ${arg}`);
    }
  }
  return options;
}

const isDirectExecution =
  process.argv[1] !== undefined &&
  path.resolve(process.argv[1]) === fileURLToPath(import.meta.url);

if (isDirectExecution) {
  try {
    const options = parseCliArgs(process.argv.slice(2));
    const result = await run({ root: options.root, today: options.today });
    if (!result.ok) {
      for (const finding of result.findings) {
        console.error(
          `${finding.code}: ${finding.path}:${finding.line} ${finding.message}`,
        );
      }
      process.exitCode = 1;
    } else {
      console.log("suppressions: OK");
      process.exitCode = 0;
    }
  } catch (error) {
    console.error(`suppressions: ${messageOf(error)}`);
    process.exitCode = 2;
  }
}
