#!/usr/bin/env node
/**
 * Commit subject language rule.
 *
 * MEMORY requires every commit subject to be written in Chinese while the
 * Conventional Commits `type(scope):` prefix stays English. This module is the
 * single validator behind two entry points: the `.githooks/commit-msg` hook
 * checks the message Git is about to create, and the `commit-message` check
 * validates the commits in the current CI range (or HEAD locally).
 *
 * Only subjects are checked. A local merge commit reaches `--file` from the
 * hook and must still carry a Chinese subject; host-generated merge commits are
 * skipped in range mode because their subject is not agent-authored.
 */

import { spawnSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const CJK = /[\u3400-\u4dbf\u4e00-\u9fff\uf900-\ufaff]/;
const COMMENT_LINE = /^\s*#/;
const SCISSORS_LINE = /^\s*-{2,}\s*>\s*8\s*-{2,}\s*$/;
const ZERO_SHA = /^0+$/;

function messageOf(error) {
  return error instanceof Error ? error.message : String(error);
}

/**
 * Return the first non-comment, non-blank line of a commit message, or `null`
 * when the message has no subject. Git appends a scissors line and comments to
 * `COMMIT_EDITMSG`; both are ignored.
 *
 * @param {string} message
 * @returns {string | null}
 */
export function subjectOf(message) {
  for (const rawLine of String(message ?? "").split(/\r?\n/)) {
    if (SCISSORS_LINE.test(rawLine)) break;
    const line = rawLine.trim();
    if (line.length === 0) continue;
    if (COMMENT_LINE.test(rawLine)) continue;
    return line;
  }
  return null;
}

/**
 * Whether a subject contains at least one Chinese character. The conventional
 * prefix stays English, so the rule is about the natural-language remainder
 * rather than the whole conventional shape.
 *
 * @param {string} subject
 * @returns {boolean}
 */
export function isChineseSubject(subject) {
  return CJK.test(String(subject ?? ""));
}

/**
 * Evaluate commit subjects against the Chinese-subject rule.
 *
 * @param {Array<{ id: string, subject: string | null }>} entries
 * @returns {{ ok: boolean, findings: Array<{ code: string, path: string, line: number, message: string }>, blindSpots: [] }}
 */
export function evaluateSubjects(entries) {
  const findings = [];
  for (const entry of entries) {
    const subject = entry.subject;
    if (subject === null || subject === undefined) continue;
    if (isChineseSubject(subject)) continue;
    findings.push({
      code: "non-chinese-subject",
      path: entry.id,
      line: 1,
      message: `commit subject must be written in Chinese: ${subject}`,
    });
  }
  return { ok: findings.length === 0, findings, blindSpots: [] };
}

/**
 * Commits in `range` with id and subject. Returns `null` when the range or its
 * objects are unavailable, which happens in a shallow checkout. Merge commits
 * (more than one parent) are omitted because a host generates their subject.
 *
 * @param {string} range
 * @param {string} cwd
 * @returns {Array<{ id: string, subject: string }> | null}
 */
export function readCommits(range, cwd) {
  const result = spawnSync(
    "git",
    ["log", "--no-color", "--format=%H%x00%P%x00%s", range],
    { cwd, encoding: "utf8", maxBuffer: 64 * 1024 * 1024 },
  );
  if (result.error || result.status !== 0) return null;
  const commits = [];
  for (const line of result.stdout.split(/\r?\n/)) {
    if (line.length === 0) continue;
    const [id, parents, subject] = line.split("\u0000");
    if (typeof id !== "string" || typeof subject !== "string") continue;
    const parentCount =
      parents.trim().length === 0 ? 0 : parents.trim().split(/\s+/).length;
    if (parentCount > 1) continue;
    commits.push({ id, subject });
  }
  return commits;
}

/**
 * Resolve the commit range to validate from the GitHub Actions event payload.
 * Returns `null` outside CI or for an event without a known range.
 *
 * @param {Record<string, unknown> | null} event
 * @param {string | undefined} eventName
 * @returns {string | null}
 */
export function resolveGithubRange(event, eventName) {
  if (event === null || typeof event !== "object") return null;
  if (eventName === "pull_request") {
    const pull = event.pull_request;
    const base = pull?.base?.sha;
    const head = pull?.head?.sha;
    if (typeof base === "string" && typeof head === "string") {
      return `${base}..${head}`;
    }
    return null;
  }
  if (eventName === "merge_group") {
    const group = event.merge_group;
    const base = group?.base_sha;
    const head = group?.head_sha;
    if (typeof base === "string" && typeof head === "string") {
      return `${base}..${head}`;
    }
    return null;
  }
  if (eventName === "push") {
    const before = event.before;
    const after = event.after;
    if (typeof after !== "string" || after.length === 0) return null;
    if (
      typeof before !== "string" ||
      before.length === 0 ||
      ZERO_SHA.test(before)
    ) {
      return `${after}^!`;
    }
    return `${before}..${after}`;
  }
  return null;
}

function readEvent() {
  const eventPath = process.env.GITHUB_EVENT_PATH;
  if (!eventPath) return null;
  try {
    return JSON.parse(fs.readFileSync(eventPath, "utf8"));
  } catch {
    return null;
  }
}

function defaultRange() {
  const event = readEvent();
  const fromEvent = resolveGithubRange(event, process.env.GITHUB_EVENT_NAME);
  if (fromEvent !== null) return { range: fromEvent, source: "github-event" };
  return { range: "HEAD^!", source: "head" };
}

function parseArgs(argv) {
  const options = {
    file: null,
    subject: null,
    range: null,
    root: process.cwd(),
  };
  for (let index = 0; index < argv.length; index += 1) {
    const arg = argv[index];
    if (arg === "--file") {
      const value = argv[++index];
      if (value === undefined) throw new Error("--file requires a path");
      options.file = value;
    } else if (arg === "--subject") {
      const value = argv[++index];
      if (value === undefined) throw new Error("--subject requires text");
      options.subject = value;
    } else if (arg === "--range") {
      const value = argv[++index];
      if (value === undefined)
        throw new Error("--range requires a revision range");
      options.range = value;
    } else if (arg === "--root") {
      const value = argv[++index];
      if (value === undefined) throw new Error("--root requires a directory");
      options.root = path.resolve(value);
    } else {
      throw new Error(`unknown argument: ${arg}`);
    }
  }
  return options;
}

function report(result) {
  if (result.ok) {
    console.log("commit-message: OK");
    return 0;
  }
  for (const finding of result.findings) {
    console.error(`${finding.code}: ${finding.path} ${finding.message}`);
  }
  console.error(
    `commit-message: FAILED (${result.findings.length} subject(s))`,
  );
  return 1;
}

function main(argv) {
  const options = parseArgs(argv);

  if (options.subject !== null) {
    return report(
      evaluateSubjects([{ id: "<argument>", subject: options.subject }]),
    );
  }

  if (options.file !== null) {
    let message;
    try {
      message = fs.readFileSync(options.file, "utf8");
    } catch (error) {
      console.error(
        `commit-message: cannot read ${options.file}: ${messageOf(error)}`,
      );
      return 2;
    }
    return report(
      evaluateSubjects([{ id: options.file, subject: subjectOf(message) }]),
    );
  }

  const resolved =
    options.range !== null
      ? { range: options.range, source: "argument" }
      : defaultRange();
  const commits = readCommits(resolved.range, options.root);
  if (commits === null) {
    console.log(
      `commit-message: skipped (${resolved.source} range ${resolved.range} is unavailable; fetch full history)`,
    );
    return 0;
  }
  if (commits.length === 0) {
    console.log("commit-message: OK (no non-merge commit in range)");
    return 0;
  }
  return report(evaluateSubjects(commits));
}

const isDirectExecution =
  process.argv[1] !== undefined &&
  path.resolve(process.argv[1]) === fileURLToPath(import.meta.url);

if (isDirectExecution) {
  try {
    process.exitCode = main(process.argv.slice(2));
  } catch (error) {
    console.error(`commit-message: ${messageOf(error)}`);
    process.exitCode = 2;
  }
}
