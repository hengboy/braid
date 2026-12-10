#!/usr/bin/env node
/**
 * Host-descriptor fixture ownership rule.
 *
 * A test that spells out the full host capability object has to be edited
 * again every time the protocol adds a capability field; a previous protocol
 * change had to patch three fixtures and still left the next field to repeat
 * the same hunt. `src/__tests__/host-fixtures.ts` owns the neutral defaults,
 * and its `satisfies` clause makes a new field a single compile error there.
 * This rule rejects a full capability block anywhere else under the root
 * Vitest tree.
 */

import fs from "node:fs";
import path from "node:path";

export const FINDING_CODE = "inline-host-descriptor";
export const FIXTURE_MODULE = "src/__tests__/host-fixtures.ts";

// `supports_sdk_bridge` appears only on HostCapabilities, and a full literal
// carries it. Tests may still override individual capabilities inside
// makeHostDescriptor({ capabilities: { ... } }).
const FULL_CAPABILITY_MARKER = /\bsupports_sdk_bridge\s*:/gu;

const SCAN_ROOT = "src/__tests__";
const EXTENSIONS = new Set([".ts", ".tsx"]);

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
      walk(relative, root, files);
      continue;
    }
    if (EXTENSIONS.has(path.extname(entry.name))) {
      files.push(relative);
    }
  }
}

export function collectInlineHostDescriptors(text) {
  const findings = [];
  for (const match of text.matchAll(FULL_CAPABILITY_MARKER)) {
    findings.push({
      line: text.slice(0, match.index).split("\n").length,
    });
  }
  return findings;
}

export default function run({ root }) {
  const findings = [];
  const blindSpots = [];
  const files = [];
  walk(SCAN_ROOT, root, files);
  for (const file of files.sort()) {
    if (file === FIXTURE_MODULE) {
      continue;
    }
    let text;
    try {
      text = fs.readFileSync(path.join(root, file), "utf8");
    } catch {
      blindSpots.push({ path: file, reason: "file could not be read" });
      continue;
    }
    for (const match of collectInlineHostDescriptors(text)) {
      findings.push({
        code: FINDING_CODE,
        path: file,
        line: match.line,
        message:
          "a test spells out a full HostCapabilities object; import makeHostDescriptor from src/__tests__/host-fixtures.ts and pass only the overrides this test observes",
      });
    }
  }
  return { ok: findings.length === 0, findings, blindSpots };
}
