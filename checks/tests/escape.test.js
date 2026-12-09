import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import run, {
  collectEscapeListeners,
  FINDING_CODE,
  SHARED_MODULE,
} from "../rules/escape-dismissal.js";

test("named Escape handler on a global listener is reported", () => {
  const text = `import { useEffect } from "react";
export function Panel() {
  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") close();
    };
    document.addEventListener("keydown", onKeyDown);
  }, []);
  return null;
}
`;
  const result = collectEscapeListeners(text);
  assert.equal(result.listeners.length, 1);
  assert.deepEqual(result.blindSpots, []);
});

test("global listener without Escape is not reported", () => {
  const text = `const onKeyDown = (event) => {
  if (event.key === "k") openPalette();
};
window.addEventListener("keydown", onKeyDown);
`;
  const result = collectEscapeListeners(text);
  assert.deepEqual(result.listeners, []);
  assert.deepEqual(result.blindSpots, []);
});

test("inline arrow Escape handler is reported", () => {
  const text = `document.addEventListener("keydown", (event) => {
  if (event.key === "Escape") close();
});
`;
  const result = collectEscapeListeners(text);
  assert.equal(result.listeners.length, 1);
});

test("an unresolvable handler is a blind spot", () => {
  const text = `document.addEventListener("keydown", importedHandler);
`;
  const result = collectEscapeListeners(text);
  assert.deepEqual(result.listeners, []);
  assert.equal(result.blindSpots.length, 1);
});

test("the shared escape layer module is never reported", async () => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "escape-rule-"));
  try {
    const modulePath = path.join(root, SHARED_MODULE);
    fs.mkdirSync(path.dirname(modulePath), { recursive: true });
    fs.writeFileSync(
      modulePath,
      `document.addEventListener("keydown", (event) => {
  if (event.key === "Escape") dismissTopmost();
});
`,
    );
    const result = await run({ root, changedFiles: null });
    assert.deepEqual(result.findings, []);
    assert.equal(result.ok, true);
  } finally {
    fs.rmSync(root, { recursive: true, force: true });
  }
});

test("an empty changed-file list yields no findings", async () => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "escape-rule-"));
  try {
    const file = path.join(root, "src/features/example/Panel.tsx");
    fs.mkdirSync(path.dirname(file), { recursive: true });
    fs.writeFileSync(
      file,
      `document.addEventListener("keydown", (event) => {
  if (event.key === "Escape") close();
});
`,
    );
    const scoped = await run({ root, changedFiles: [] });
    assert.deepEqual(scoped.findings, []);

    const whole = await run({ root, changedFiles: null });
    assert.equal(whole.findings.length, 1);
    assert.equal(whole.findings[0].code, FINDING_CODE);
    assert.equal(whole.findings[0].path, "src/features/example/Panel.tsx");
  } finally {
    fs.rmSync(root, { recursive: true, force: true });
  }
});
