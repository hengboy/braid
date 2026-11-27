import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import runSuppressions, {
  evaluateSuppressions,
  extractBiomeExcludes,
  scanJsSuppressions,
  scanRustSuppressions,
} from "../rules/suppressions.js";

const REPO_ROOT = path.resolve(import.meta.dirname, "..", "..");
const TODAY = "2026-11-27";

function withTempRepo(files, callback) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "braid-suppressions-"));
  try {
    for (const [relative, content] of Object.entries(files)) {
      const target = path.join(dir, relative);
      fs.mkdirSync(path.dirname(target), { recursive: true });
      fs.writeFileSync(target, content);
    }
    return callback(dir);
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
}

function baseBiome(extraIncludes = []) {
  return JSON.stringify(
    {
      files: {
        includes: [
          "**/*.ts",
          "**/*.js",
          "!dist",
          "!node_modules",
          ...extraIncludes,
        ],
      },
    },
    null,
    2,
  );
}

function baseManifest(
  entries = [],
  biomeExcludes = ["!dist", "!node_modules"],
) {
  return JSON.stringify(
    {
      biome_excludes: biomeExcludes,
      entries,
    },
    null,
    2,
  );
}

test("repository baseline suppressions pass the rule", async () => {
  const result = await runSuppressions({ root: REPO_ROOT, today: TODAY });
  assert.deepEqual(result.findings, []);
  assert.equal(result.ok, true);
  assert.deepEqual(result.blindSpots, []);
});

test("budgeted suppressions pass while ignoring comments, strings and Rust .skip(1)", async () => {
  await withTempRepo(
    {
      "biome.json": baseBiome(),
      "checks/suppressions.json": baseManifest([
        {
          path: "crates/demo/src/lib.rs",
          kind: "rust-allow",
          max_count: 1,
          owner: "backend",
          reason: "Legacy constructor arguments.",
          expires_on: TODAY,
        },
        {
          path: "crates/demo/tests/smoke.rs",
          kind: "rust-ignore",
          max_count: 1,
          owner: "backend",
          reason: "Requires live CLI binaries.",
          expires_on: "2027-05-26",
        },
      ]),
      "crates/demo/src/lib.rs": [
        "// #[allow(dead_code)] inside line comment",
        "/* #[allow(unused)] /* nested #[ignore] */ */",
        'const DOC: &str = "#[allow(clippy::all)] #[ignore]";',
        'const RAW: &str = r#"#[allow(clippy::all)]"#;',
        "#[allow(clippy::too_many_arguments)]",
        "pub fn walk<'a>(items: &'a [i32]) -> Vec<&'a i32> {",
        "    let _quote = '\\'';",
        "    items.iter().skip(1).collect()",
        "}",
      ].join("\n"),
      "crates/demo/tests/smoke.rs": [
        "//! Every test here is `#[ignore]` in documentation.",
        "#[test]",
        '#[ignore = "opt-in live smoke"]',
        "fn live_smoke() {}",
      ].join("\n"),
      "src/app.ts": [
        'export const text = "biome-ignore @ts-ignore @ts-expect-error it.skip(";',
        "export const regex = /\\/\\/ biome-ignore/;",
        "export const skipped = [1, 2, 3].slice(1);",
      ].join("\n"),
    },
    async (root) => {
      const result = await runSuppressions({ root, today: TODAY });
      assert.deepEqual(result.findings, []);
      assert.equal(result.ok, true);
    },
  );
});

test("unbudgeted Rust #[allow(...)] and #![allow(...)] fail", async () => {
  await withTempRepo(
    {
      "biome.json": baseBiome(),
      "checks/suppressions.json": baseManifest(),
      "crates/demo/src/lib.rs": [
        "#![allow(dead_code)]",
        "#[allow(clippy::unwrap_used)]",
        "pub fn risky() {}",
      ].join("\n"),
    },
    async (root) => {
      const result = await runSuppressions({ root, today: TODAY });
      assert.equal(result.ok, false);
      assert.equal(result.findings.length, 2);
      assert.ok(
        result.findings.every((item) => item.code === "unbudgeted-suppression"),
      );
      assert.deepEqual(
        result.findings.map((item) => item.line),
        [1, 2],
      );
    },
  );
});

test("exceeding budgeted max_count fails on the excess occurrence", async () => {
  await withTempRepo(
    {
      "biome.json": baseBiome(),
      "checks/suppressions.json": baseManifest([
        {
          path: "crates/demo/tests/live.rs",
          kind: "rust-ignore",
          max_count: 1,
          owner: "backend",
          reason: "Single budgeted live test.",
          expires_on: "2027-05-26",
        },
      ]),
      "crates/demo/tests/live.rs": [
        "#[test]",
        "#[ignore]",
        "fn one() {}",
        "#[test]",
        '#[ignore = "unbudgeted second"]',
        "fn two() {}",
      ].join("\n"),
    },
    async (root) => {
      const result = await runSuppressions({ root, today: TODAY });
      assert.equal(result.ok, false);
      assert.equal(result.findings.length, 1);
      assert.equal(result.findings[0].code, "unbudgeted-suppression");
      assert.equal(result.findings[0].line, 5);
    },
  );
});

test("unbudgeted JS/TS suppressions and skipped/todo tests fail", async () => {
  await withTempRepo(
    {
      "biome.json": baseBiome(),
      "checks/suppressions.json": baseManifest(),
      "src/example.ts": [
        "// biome-ignore lint/suspicious/noExplicitAny: bypass",
        "export const a: any = 1;",
        "// @ts-ignore",
        "export const b = 2;",
        "/* @ts-expect-error temporary */",
        "export const c = 3;",
      ].join("\n"),
      "src/example.test.ts": [
        'it.skip("skipped", () => {});',
        'test.todo("unfinished");',
        'describe.skip("suite", () => {});',
      ].join("\n"),
    },
    async (root) => {
      const result = await runSuppressions({ root, today: TODAY });
      assert.equal(result.ok, false);
      assert.equal(result.findings.length, 6);
      assert.ok(
        result.findings.every((item) => item.code === "unbudgeted-suppression"),
      );
    },
  );
});

test("expired allowlist entry fails even when changedFiles is empty", async () => {
  await withTempRepo(
    {
      "biome.json": baseBiome(),
      "checks/suppressions.json": baseManifest([
        {
          path: "crates/demo/src/lib.rs",
          kind: "rust-allow",
          max_count: 1,
          owner: "backend",
          reason: "Temporary migration allowance.",
          expires_on: "2026-11-26",
        },
      ]),
      "crates/demo/src/lib.rs":
        "#[allow(clippy::too_many_arguments)]\npub fn f() {}\n",
    },
    async (root) => {
      const result = await runSuppressions({
        root,
        changedFiles: [],
        today: TODAY,
      });
      assert.equal(result.ok, false);
      assert.equal(result.findings.length, 1);
      assert.equal(result.findings[0].code, "expired-suppression");
    },
  );
});

test("invalid allowlist metadata fails with invalid-suppression-entry", () => {
  const result = evaluateSuppressions({
    manifest: {
      biome_excludes: ["!dist"],
      entries: [
        {
          path: "src/app.ts",
          kind: "biome-ignore",
          max_count: 1,
          owner: "unknown-team",
          reason: "",
          expires_on: "2027-02-30",
        },
      ],
    },
    biomeExcludes: ["!dist"],
    occurrences: [],
    today: TODAY,
  });
  assert.equal(result.ok, false);
  assert.equal(result.findings[0].code, "invalid-suppression-entry");
});

test("unexpected biome.json exclude fails with unexpected-biome-exclude", async () => {
  await withTempRepo(
    {
      "biome.json": baseBiome(["!src/bypass"]),
      "checks/suppressions.json": baseManifest(),
      "src/app.ts": "export const ok = true;\n",
    },
    async (root) => {
      const result = await runSuppressions({ root, today: TODAY });
      assert.equal(result.ok, false);
      assert.equal(result.findings.length, 1);
      assert.equal(result.findings[0].code, "unexpected-biome-exclude");
      assert.equal(result.findings[0].path, "biome.json");
    },
  );
});

test("pure scanners distinguish Rust iterator skip and JS member skip", () => {
  const rustHits = scanRustSuppressions(
    [
      "pub fn main() {",
      "  let _ = std::env::args().skip(1).collect::<Vec<_>>();",
      "}",
    ].join("\n"),
  );
  assert.deepEqual(rustHits, []);

  const jsHits = scanJsSuppressions(
    [
      "const stream = { it: { skip: (n) => n } };",
      "stream.it.skip(1);",
      'const literal = `it.skip("in template")`;',
      'it.skip("real skip", () => {});',
    ].join("\n"),
  );
  assert.deepEqual(jsHits, [{ kind: "js-skip", line: 4 }]);

  assert.deepEqual(
    extractBiomeExcludes({
      files: { includes: ["**/*.ts", "!dist", "!target"] },
    }),
    ["!dist", "!target"],
  );
});

test("JSX closing tags and fragments do not hide same-line suppressions or skips", () => {
  assert.deepEqual(
    scanJsSuppressions(
      "export const View = () => <div>ok</div>; // @ts-ignore\n",
    ),
    [{ kind: "ts-ignore", line: 1 }],
  );
  assert.deepEqual(
    scanJsSuppressions(
      "export const View = () => <div>ok</div> /* biome-ignore lint/a: b */;\n",
    ),
    [{ kind: "biome-ignore", line: 1 }],
  );
  assert.deepEqual(
    scanJsSuppressions(
      'export const View = () => <div>ok</div>; it.skip("x", () => {});\n',
    ),
    [{ kind: "js-skip", line: 1 }],
  );
  assert.deepEqual(
    scanJsSuppressions(
      "export const Frag = () => <><span>a</span><span>b</span></>; // @ts-expect-error\n",
    ),
    [{ kind: "ts-expect-error", line: 1 }],
  );
});
