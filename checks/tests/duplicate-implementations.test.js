import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import run, {
  collectImplementations,
  FINDING_CODE,
  findDuplicateImplementations,
} from "../rules/duplicate-implementations.js";

const BODY =
  'let mut headers = HeaderMap::new(); headers.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff")); headers.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static("sandbox")); headers.insert(header::CONTENT_DISPOSITION, agreement(&record.filename)); Ok(response)';

function rust(name, body = BODY) {
  return `fn ${name}() {\n    ${body}\n}\n`;
}

test("the same body in two product files is reported once", () => {
  const entries = collectImplementations([
    {
      path: "crates/braid-server/src/api_attachments.rs",
      text: rust("attachment_headers"),
    },
    {
      path: "crates/braid-server/src/api_files.rs",
      text: rust("download_headers"),
    },
  ]);
  const findings = findDuplicateImplementations(entries);
  assert.equal(findings.length, 1);
  assert.equal(findings[0].code, FINDING_CODE);
  assert.equal(findings[0].path, "crates/braid-server/src/api_attachments.rs");
  assert.deepEqual(findings[0].paths, [
    "crates/braid-server/src/api_attachments.rs:1",
    "crates/braid-server/src/api_files.rs:1",
  ]);
  assert.match(
    findings[0].message,
    /keep one implementation in the module that owns the concept/u,
  );
});

test("different bodies are independent implementations", () => {
  const entries = collectImplementations([
    { path: "crates/a/src/one.rs", text: rust("one") },
    {
      path: "crates/a/src/two.rs",
      text: rust("two", BODY.replace("sandbox", "no-referrer")),
    },
  ]);
  assert.deepEqual(findDuplicateImplementations(entries), []);
});

test("a duplicate inside one file is not a second implementation", () => {
  const entries = collectImplementations([
    {
      path: "crates/a/src/one.rs",
      text: `${rust("one")}\n${rust("one_again")}`,
    },
  ]);
  assert.deepEqual(findDuplicateImplementations(entries), []);
});

test("a body below the size floor is not reported", () => {
  const entries = collectImplementations([
    { path: "crates/a/src/one.rs", text: "fn one() { 1 + 1 }\n" },
    { path: "crates/a/src/two.rs", text: "fn two() { 1 + 1 }\n" },
  ]);
  assert.deepEqual(findDuplicateImplementations(entries), []);
});

test("comments do not make two copies different", () => {
  const entries = collectImplementations([
    {
      path: "crates/a/src/one.rs",
      text: `fn one() {\n  // first copy\n  ${BODY}\n}\n`,
    },
    {
      path: "crates/a/src/two.rs",
      text: `fn two() {\n  /* second copy */\n  ${BODY}\n}\n`,
    },
  ]);
  assert.equal(findDuplicateImplementations(entries).length, 1);
});

test("a changed string literal keeps the copies distinct", () => {
  const entries = collectImplementations([
    {
      path: "crates/a/src/one.rs",
      text: rust("one", BODY.replace("sandbox", "sandbox-2")),
    },
    { path: "crates/a/src/two.rs", text: rust("two") },
  ]);
  assert.deepEqual(findDuplicateImplementations(entries), []);
});

test("cfg(test) helpers never count as product implementations", () => {
  const text = `#[cfg(test)]
mod tests {
    fn helper() {
        ${BODY}
    }
}
`;
  assert.deepEqual(
    collectImplementations([
      { path: "crates/a/src/one.rs", text },
      { path: "crates/a/src/two.rs", text: text.replace("helper", "helper2") },
    ]),
    [],
  );
});

test("identical TypeScript functions are reported", () => {
  const body = `switch (providerId) {
    case "codex": return "Codex";
    case "claude": return "Claude Code";
    case "claude_sdk": return "Claude SDK";
    case "opencode": return "OpenCode";
    default: return providerId;
  }`;
  const entries = collectImplementations([
    {
      path: "src/features/a.ts",
      text: `function fallbackName(providerId: string): string {\n  ${body}\n}\n`,
    },
    {
      path: "src/features/b.ts",
      text: `function otherName(providerId: string): string {\n  ${body}\n}\n`,
    },
  ]);
  assert.equal(findDuplicateImplementations(entries).length, 1);
});

test("the whole-repository run reports a planted duplicate and names both paths", async () => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "duplicate-rule-"));
  try {
    for (const file of ["api_attachments.rs", "api_files.rs"]) {
      const target = path.join(root, "crates/braid-server/src", file);
      fs.mkdirSync(path.dirname(target), { recursive: true });
      fs.writeFileSync(target, rust(file.replace(".rs", "_headers")));
    }
    const result = await run({ root });
    assert.equal(result.ok, false);
    assert.equal(result.findings.length, 1);
    assert.equal(result.findings[0].code, FINDING_CODE);
    assert.equal(result.findings[0].paths.length, 2);
  } finally {
    fs.rmSync(root, { recursive: true, force: true });
  }
});
