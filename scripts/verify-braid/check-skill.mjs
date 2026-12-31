#!/usr/bin/env node
// Structural check for the project-local verify-braid skill and feature map.
//
// It validates the things prose alone cannot keep honest: skill frontmatter,
// README links, the four required H2 contract, suite-id references and the
// Claude Code discovery stub. It does not launch a browser or a host.

import { existsSync, readdirSync, readFileSync, statSync } from "node:fs";
import path from "node:path";
import process from "node:process";
import { fileURLToPath } from "node:url";

import { suites } from "../e2e/registry.js";

const HERE = path.dirname(fileURLToPath(import.meta.url));
export const DEFAULT_ROOT = path.resolve(HERE, "..", "..");

const REQUIRED_H2 = [
  "Sub-features",
  "How to get to it (user POV)",
  "Driving it with verify-braid",
  "Gotchas",
];

const EXEMPT_FROM_FEATURE_CONTRACT = new Set([
  "README.md",
  "multi-surface-journeys.md",
]);

function parseFrontmatter(text) {
  const match = /^---\r?\n([\s\S]*?)\r?\n---\r?\n/.exec(text);
  if (!match) return null;
  const fields = {};
  for (const line of match[1].split(/\r?\n/)) {
    const field = /^([A-Za-z0-9_-]+):\s*(.+)$/.exec(line.trim());
    if (field) fields[field[1]] = field[2].trim().replace(/^"|"$/g, "");
  }
  return fields;
}

function h2Headings(text) {
  return [...text.matchAll(/^## (.+)$/gm)].map((match) => match[1].trim());
}

function sectionBodies(text) {
  const headings = h2Headings(text);
  const bodies = {};
  for (let index = 0; index < headings.length; index += 1) {
    const heading = headings[index];
    const marker = `## ${heading}`;
    const start = text.indexOf(marker);
    const nextMarker =
      index + 1 < headings.length ? `## ${headings[index + 1]}` : null;
    const end = nextMarker ? text.indexOf(nextMarker, start + marker.length) : text.length;
    const body = text
      .slice(start + marker.length, end === -1 ? text.length : end)
      .trim();
    bodies[heading] = body;
  }
  return bodies;
}

function markdownLinks(text) {
  const links = [];
  for (const match of text.matchAll(/\]\(([^)\s]+?\.md)(?:#[^)]*)?\)/g)) {
    links.push(match[1]);
  }
  return links;
}

/**
 * Validate the durable skill and feature map at `root`.
 *
 * @param {{ root?: string, expectedSuiteIds?: string[] }} [options]
 * @returns {{ ok: boolean, problems: string[] }}
 */
export function checkVerificationSkill(options = {}) {
  const root = path.resolve(options.root ?? DEFAULT_ROOT);
  const expectedSuiteIds =
    options.expectedSuiteIds ?? suites.map((suite) => suite.id);
  const problems = [];
  const skillDir = path.join(root, ".agents", "skills", "verify-braid");
  const skillFile = path.join(skillDir, "SKILL.md");

  if (!existsSync(skillFile)) {
    problems.push(`missing canonical skill: ${path.relative(root, skillFile)}`);
  } else {
    const text = readFileSync(skillFile, "utf8");
    const frontmatter = parseFrontmatter(text);
    if (!frontmatter) {
      problems.push("canonical SKILL.md has no YAML frontmatter");
    } else {
      if (frontmatter.name !== "verify-braid") {
        problems.push(
          `canonical SKILL.md frontmatter name is "${frontmatter.name}", expected "verify-braid"`,
        );
      }
      if (!frontmatter.description || frontmatter.description.trim().length < 20) {
        problems.push("canonical SKILL.md frontmatter description is missing or too short");
      }
    }
    if (!text.includes("control-braid.mjs")) {
      problems.push("canonical SKILL.md does not name control-braid.mjs");
    }
    if (!text.includes("references/features/README.md")) {
      problems.push("canonical SKILL.md does not link references/features/README.md");
    }
  }

  const claudeStub = path.join(root, ".claude", "skills", "verify-braid", "SKILL.md");
  if (!existsSync(claudeStub)) {
    problems.push(`missing Claude Code discovery stub: ${path.relative(root, claudeStub)}`);
  } else {
    const text = readFileSync(claudeStub, "utf8");
    const frontmatter = parseFrontmatter(text);
    if (frontmatter?.name !== "verify-braid") {
      problems.push("Claude Code stub frontmatter name must be verify-braid");
    }
    if (!text.includes(".agents/skills/verify-braid/SKILL.md")) {
      problems.push("Claude Code stub must point to .agents/skills/verify-braid/SKILL.md");
    }
  }

  const driver = path.join(root, "scripts", "verify-braid", "control-braid.mjs");
  if (!existsSync(driver)) {
    problems.push("missing driver: scripts/verify-braid/control-braid.mjs");
  } else {
    const text = readFileSync(driver, "utf8");
    if (!text.startsWith("#!/usr/bin/env node")) {
      problems.push("control-braid.mjs must keep its node shebang");
    }
    const mode = statSync(driver).mode;
    if (process.platform !== "win32" && (mode & 0o111) === 0) {
      problems.push("control-braid.mjs must be executable");
    }
  }

  const featuresDir = path.join(skillDir, "references", "features");
  const readmeFile = path.join(featuresDir, "README.md");
  if (!existsSync(readmeFile)) {
    problems.push("missing feature map README.md");
    return { ok: false, problems };
  }
  const markdownFiles = readdirSync(featuresDir)
    .filter((name) => name.endsWith(".md"))
    .sort();
  if (markdownFiles.length === 0) {
    problems.push("feature map directory has no markdown files");
    return { ok: false, problems };
  }
  const readmeText = readFileSync(readmeFile, "utf8");
  for (const heading of REQUIRED_H2) {
    if (!readmeText.includes(`\`${heading}\``)) {
      problems.push(`feature map README does not record the entry contract heading "${heading}"`);
    }
  }
  const linked = new Set();
  for (const link of markdownLinks(readmeText)) {
    if (/^[a-z]+:/i.test(link)) continue;
    const resolved = path.resolve(featuresDir, link);
    if (!existsSync(resolved)) {
      problems.push(`feature map README links missing file "${link}"`);
      continue;
    }
    linked.add(path.basename(resolved));
  }
  for (const name of markdownFiles) {
    if (name === "README.md") continue;
    if (!linked.has(name)) {
      problems.push(`feature file "${name}" is not linked from README.md`);
    }
  }

  for (const name of markdownFiles) {
    if (EXEMPT_FROM_FEATURE_CONTRACT.has(name)) continue;
    const file = path.join(featuresDir, name);
    const text = readFileSync(file, "utf8");
    if (!/^# .+/m.test(text)) {
      problems.push(`${name} is missing an H1 title`);
    }
    const headings = h2Headings(text);
    if (JSON.stringify(headings) !== JSON.stringify(REQUIRED_H2)) {
      problems.push(
        `${name} H2 contract mismatch: found ${JSON.stringify(headings)}, expected ${JSON.stringify(REQUIRED_H2)}`,
      );
      continue;
    }
    const bodies = sectionBodies(text);
    for (const heading of REQUIRED_H2) {
      if (!bodies[heading] || bodies[heading].trim().length === 0) {
        problems.push(`${name} has an empty "${heading}" section`);
      }
    }
  }

  const allText = [
    readmeText,
    ...markdownFiles
      .filter((name) => name !== "README.md")
      .map((name) => readFileSync(path.join(featuresDir, name), "utf8")),
  ].join("\n");
  const expected = new Set(expectedSuiteIds);
  const referenced = new Set(
    [...allText.matchAll(/\bS\d{2}\b/g)].map((match) => match[0]),
  );
  for (const id of referenced) {
    if (!expected.has(id)) {
      problems.push(`feature map references unknown suite id ${id}`);
    }
  }
  for (const id of expected) {
    if (!referenced.has(id)) {
      problems.push(`feature map does not reference suite id ${id}`);
    }
  }

  return { ok: problems.length === 0, problems };
}

function isDirectRun(entry) {
  if (entry === undefined) return false;
  try {
    return (
      statSync(fileURLToPath(import.meta.url)).isFile() &&
      fileURLToPath(import.meta.url) === entry
    );
  } catch {
    try {
      return fileURLToPath(import.meta.url) === entry;
    } catch {
      return false;
    }
  }
}

if (isDirectRun(process.argv[1])) {
  const json = process.argv.includes("--json");
  const result = checkVerificationSkill();
  if (json) {
    process.stdout.write(`${JSON.stringify(result, null, 2)}\n`);
  } else if (result.ok) {
    process.stdout.write("verify-braid skill check: OK\n");
  } else {
    process.stderr.write("verify-braid skill check: FAILED\n");
    for (const problem of result.problems) {
      process.stderr.write(`  - ${problem}\n`);
    }
  }
  process.exitCode = result.ok ? 0 : 1;
}
