import assert from "node:assert/strict";
import test from "node:test";
import run, {
  collectInlineHostDescriptors,
  FINDING_CODE,
  FIXTURE_MODULE,
} from "../rules/inline-host-descriptor.js";

test("a full capability block is reported with its line", () => {
  const text = `function descriptor() {
  return {
    capabilities: {
      supports_pty: false,
      supports_steering: true,
      supports_sdk_bridge: false,
      max_attachment_bytes: 0,
    },
  };
}
`;
  const findings = collectInlineHostDescriptors(text);
  assert.equal(findings.length, 1);
  assert.equal(findings[0].line, 6);
});

test("a capability override is allowed", () => {
  const text = `const descriptor = makeHostDescriptor({
  capabilities: { supports_pty: true, max_attachment_bytes: 4 },
});
`;
  assert.deepEqual(collectInlineHostDescriptors(text), []);
});

test("a mutation is not a literal default block", () => {
  const text = `descriptor.capabilities.supports_sdk_bridge = true;
descriptor.capabilities.max_attachment_bytes = 4;
`;
  assert.deepEqual(collectInlineHostDescriptors(text), []);
});

test("the shared fixture module is the only allowed full block", async () => {
  const { mkdtemp, mkdir, writeFile, rm } = await import("node:fs/promises");
  const os = await import("node:os");
  const path = await import("node:path");
  const root = await mkdtemp(path.join(os.tmpdir(), "inline-descriptor-"));
  try {
    const target = path.join(root, FIXTURE_MODULE);
    await mkdir(path.dirname(target), { recursive: true });
    await writeFile(
      target,
      "export const defaults = { supports_sdk_bridge: false };\n",
    );
    const result = await run({ root });
    assert.deepEqual(result.findings, []);
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

test("a test file with an inline block fails with the fix in the message", async () => {
  const { mkdtemp, mkdir, writeFile, rm } = await import("node:fs/promises");
  const os = await import("node:os");
  const path = await import("node:path");
  const root = await mkdtemp(path.join(os.tmpdir(), "inline-descriptor-"));
  try {
    const target = path.join(root, "src/__tests__/host.test.tsx");
    await mkdir(path.dirname(target), { recursive: true });
    await writeFile(
      target,
      "const descriptor = { capabilities: { supports_sdk_bridge: false } };\n",
    );
    const result = await run({ root });
    assert.equal(result.ok, false);
    assert.equal(result.findings.length, 1);
    assert.equal(result.findings[0].code, FINDING_CODE);
    assert.match(result.findings[0].message, /makeHostDescriptor/u);
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});
