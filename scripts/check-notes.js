#!/usr/bin/env node
/**
 * Agent-note triplet guard.
 *
 * Every note under `.ai-workflow/notes/{lifecycle}/{class}/` is a three-file
 * sibling pair: the English body, the Chinese body and the `.i18n.yaml`
 * consistency record. The record stores each side's git blob hash at the last
 * confirmed-consistent state. Editing one body without re-recording the pair
 * leaves the hashes stale, which is the drift this check rejects.
 *
 * The check owns completeness and recorded hashes only. Whether both sides say
 * the same thing, and whether the prose is truthful, stays a review judgment
 * enforced by `ai-workflow notes validate` and the written note policy.
 */

import crypto from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { messageOf } from "./lib/check-util.js";

const GOVERNANCE_FILES = new Set(["AGENTS.md", "README.md", "README.zh.md"]);
const LIFECYCLES = new Set(["proposed", "implemented", "rejected", "archived"]);
const HASH_LINE = /^(\S+):\s*([0-9a-f]{40})\s*$/;

function toPosix(relative) {
  return relative.split(path.sep).join("/");
}

/**
 * Git's blob object hash: SHA-1 over `blob <byte length>\0<content>`.
 *
 * @param {string} content
 * @returns {string}
 */
export function gitBlobHash(content) {
  const buffer = Buffer.isBuffer(content) ? content : Buffer.from(content);
  return crypto
    .createHash("sha1")
    .update(`blob ${buffer.length}\0`)
    .update(buffer)
    .digest("hex");
}

function listFiles(directory) {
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
    if (entry.isDirectory()) files.push(...listFiles(target));
    else if (entry.isFile()) files.push(target);
  }
  return files;
}

/**
 * Read the two hash records from a consistency file. Blank and `#` comment
 * lines are ignored; every other line must be `<basename>: <40 hex chars>`.
 *
 * @param {string} text
 * @returns {Array<{ name: string, hash: string, line: number }> | null}
 */
export function parseConsistencyRecord(text) {
  const records = [];
  for (const [index, rawLine] of String(text ?? "")
    .split(/\r?\n/)
    .entries()) {
    const line = rawLine.trim();
    if (line.length === 0 || line.startsWith("#")) continue;
    const match = HASH_LINE.exec(line);
    if (match === null) return null;
    records.push({ name: match[1], hash: match[2], line: index + 1 });
  }
  return records;
}

/**
 * Validate every note triplet under a notes root.
 *
 * @param {string} notesRoot absolute path to `.ai-workflow/notes`
 * @param {string} projectRoot absolute path used for finding paths
 * @returns {{ ok: boolean, findings: Array<{ code: string, path: string, line: number, message: string }>, blindSpots: [] }}
 */
export function validateNotesTree(notesRoot, projectRoot) {
  const files = listFiles(notesRoot);
  const byPath = new Map(
    files.map((file) => [toPosix(path.relative(projectRoot, file)), file]),
  );
  const findings = [];
  const add = (code, file, line, message) => {
    findings.push({
      code,
      path: toPosix(path.relative(projectRoot, file)),
      line,
      message,
    });
  };

  const bodies = files.filter((file) => {
    const name = path.basename(file);
    if (GOVERNANCE_FILES.has(name)) return false;
    return name.endsWith(".md") && !name.endsWith(".zh.md");
  });

  const bodyBases = new Set();
  for (const body of bodies) {
    const base = body.slice(0, -3);
    bodyBases.add(base);
    const zh = `${base}.zh.md`;
    const record = `${base}.i18n.yaml`;
    if (!byPath.has(toPosix(path.relative(projectRoot, zh)))) {
      add(
        "missing-note-translation",
        body,
        1,
        "note has no Chinese sibling body",
      );
    }
    if (!byPath.has(toPosix(path.relative(projectRoot, record)))) {
      add(
        "missing-consistency-record",
        body,
        1,
        "note has no .i18n.yaml consistency record",
      );
      continue;
    }
    const recordText = fs.readFileSync(record, "utf8");
    const parsed = parseConsistencyRecord(recordText);
    if (parsed === null) {
      add(
        "invalid-consistency-record",
        record,
        1,
        "every record line must be `<basename>: <40 hex chars>`",
      );
      continue;
    }
    const expected = new Set([
      path.basename(body),
      path.basename(`${base}.zh.md`),
    ]);
    const present = new Set(parsed.map((entry) => entry.name));
    if (
      parsed.length !== 2 ||
      present.size !== 2 ||
      [...present].some((name) => !expected.has(name))
    ) {
      add(
        "invalid-consistency-record",
        record,
        1,
        "record must name exactly the English and Chinese bodies",
      );
      continue;
    }
    for (const entry of parsed) {
      const sidePath = path.join(path.dirname(record), entry.name);
      const side = byPath.get(toPosix(path.relative(projectRoot, sidePath)));
      if (side === undefined) {
        add(
          "invalid-consistency-record",
          record,
          entry.line,
          `record names missing body ${entry.name}`,
        );
        continue;
      }
      const actual = gitBlobHash(fs.readFileSync(side));
      if (actual !== entry.hash) {
        add(
          "out-of-sync-note-pair",
          record,
          entry.line,
          `${entry.name} is ${actual} but the pair records ${entry.hash}; re-record the pair with ai-workflow notes pairing --write`,
        );
      }
    }
  }

  for (const file of files) {
    const name = path.basename(file);
    if (GOVERNANCE_FILES.has(name)) continue;
    let base = null;
    if (name.endsWith(".zh.md")) base = file.slice(0, -".zh.md".length);
    else if (name.endsWith(".i18n.yaml"))
      base = file.slice(0, -".i18n.yaml".length);
    if (base === null) continue;
    if (!bodyBases.has(base)) {
      add(
        "orphan-note-side",
        file,
        1,
        "translation or consistency record has no English body",
      );
    }
  }

  return {
    ok: findings.length === 0,
    findings: findings.sort((left, right) => {
      if (left.path !== right.path) return left.path < right.path ? -1 : 1;
      return left.line - right.line;
    }),
    blindSpots: [],
  };
}

function parseArgs(argv) {
  const options = {
    root: path.resolve(import.meta.dirname, ".."),
  };
  for (let index = 0; index < argv.length; index += 1) {
    const arg = argv[index];
    if (arg === "--root") {
      const value = argv[++index];
      if (value === undefined) throw new Error("--root requires a directory");
      options.root = path.resolve(value);
    } else {
      throw new Error(`unknown argument: ${arg}`);
    }
  }
  return options;
}

function main(argv) {
  const options = parseArgs(argv);
  const notesRoot = path.join(options.root, ".ai-workflow", "notes");
  let lifecycleFound = false;
  try {
    for (const entry of fs.readdirSync(notesRoot, { withFileTypes: true })) {
      if (entry.isDirectory() && LIFECYCLES.has(entry.name))
        lifecycleFound = true;
    }
  } catch (error) {
    if (error?.code === "ENOENT") {
      console.log("notes-pairing: skipped (.ai-workflow/notes not present)");
      return 0;
    }
    console.error(`notes-pairing: ${messageOf(error)}`);
    return 1;
  }
  if (!lifecycleFound) {
    console.error(
      `notes-pairing: ${toPosix(path.relative(options.root, notesRoot))} has no lifecycle directory`,
    );
    return 1;
  }

  const result = validateNotesTree(notesRoot, options.root);
  if (result.ok) {
    console.log("notes-pairing: OK");
    return 0;
  }
  for (const finding of result.findings) {
    console.error(
      `${finding.code}: ${finding.path}:${finding.line} ${finding.message}`,
    );
  }
  console.error(`notes-pairing: FAILED (${result.findings.length} finding(s))`);
  return 1;
}

const isDirectExecution =
  process.argv[1] !== undefined &&
  path.resolve(process.argv[1]) === fileURLToPath(import.meta.url);

if (isDirectExecution) {
  try {
    process.exitCode = main(process.argv.slice(2));
  } catch (error) {
    console.error(`notes-pairing: ${messageOf(error)}`);
    process.exitCode = 2;
  }
}
