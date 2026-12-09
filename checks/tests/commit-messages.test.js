import assert from "node:assert/strict";
import test from "node:test";
import {
  evaluateSubjects,
  isChineseSubject,
  resolveGithubRange,
  subjectOf,
} from "../../scripts/check-commit-messages.js";

test("subjectOf returns the first non-comment line and stops at the scissors line", () => {
  const message = [
    "# Please enter the commit message for your changes.",
    "",
    "fix(core): 修正提交",
    "",
    "# ------------------------ >8 ------------------------",
    "feat(server): english body after scissors",
  ].join("\n");
  assert.equal(subjectOf(message), "fix(core): 修正提交");
});

test("subjectOf returns null for an empty or comment-only message", () => {
  assert.equal(subjectOf(""), null);
  assert.equal(subjectOf("# only a comment\n"), null);
});

test("a subject with Chinese text passes the rule", () => {
  assert.equal(isChineseSubject("feat(workbench): 新增面板"), true);
  assert.equal(
    evaluateSubjects([{ id: "abc", subject: "feat: 新增" }]).ok,
    true,
  );
});

test("an all-English subject is reported once per commit", () => {
  const result = evaluateSubjects([
    { id: "abc", subject: "feat(server): add sandboxed project creation" },
    { id: "def", subject: "fix(core): 修正路径" },
  ]);
  assert.equal(result.ok, false);
  assert.deepEqual(
    result.findings.map((finding) => finding.code),
    ["non-chinese-subject"],
  );
  assert.equal(result.findings[0].path, "abc");
});

test("a null subject is not reported because Git will reject the commit itself", () => {
  assert.equal(evaluateSubjects([{ id: "abc", subject: null }]).ok, true);
});

test("GitHub push, pull request and merge group events resolve a comparable range", () => {
  assert.equal(
    resolveGithubRange(
      { before: "a".repeat(40), after: "b".repeat(40) },
      "push",
    ),
    `${"a".repeat(40)}..${"b".repeat(40)}`,
  );
  assert.equal(
    resolveGithubRange(
      { before: "0".repeat(40), after: "b".repeat(40) },
      "push",
    ),
    `${"b".repeat(40)}^!`,
  );
  assert.equal(
    resolveGithubRange(
      {
        pull_request: {
          base: { sha: "a".repeat(40) },
          head: { sha: "b".repeat(40) },
        },
      },
      "pull_request",
    ),
    `${"a".repeat(40)}..${"b".repeat(40)}`,
  );
  assert.equal(
    resolveGithubRange(
      {
        merge_group: {
          base_sha: "a".repeat(40),
          head_sha: "b".repeat(40),
        },
      },
      "merge_group",
    ),
    `${"a".repeat(40)}..${"b".repeat(40)}`,
  );
  assert.equal(resolveGithubRange({}, "workflow_dispatch"), null);
  assert.equal(resolveGithubRange(null, "push"), null);
});
