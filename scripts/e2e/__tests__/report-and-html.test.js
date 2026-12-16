// Contract and hardening tests for the offline HTML reporter.

import assert from "node:assert/strict";
import { existsSync } from "node:fs";
import { mkdir, mkdtemp, rm, writeFile } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { renderHtml, writeReport } from "../html-reporter.js";

// A real 1x1 transparent PNG so the reporter has bytes to inline.
const PNG_BYTES = Buffer.from(
  "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==",
  "base64",
);

const XSS_PAYLOAD =
  '</script><script>window.__pwned=1</script> " onmouseover="alert(1)';

function shotFileNames() {
  return ["S01-C01-S01.png", "S01-C01-S02.png"];
}

function buildReport({ failure = true } = {}) {
  const suiteTitle = "应用启动、同源配对与安全边界";
  const failedShot = {
    id: failure ? "FAIL-S01-C01-S02" : "S01-C01-S02",
    stepId: "S01-C01-S02",
    caseId: "S01-C01",
    suiteId: "S01",
    title: failure ? "FAILURE: 等待 PairDialog 出现" : "等待 PairDialog 出现",
    path: "screenshots/S01-C01-S02.png",
    viewport: { width: 1440, height: 900 },
    takenAt: "2026-12-16T10:19:44.000Z",
    status: failure ? "failed" : "passed",
    suiteTitle,
  };
  const suites = [
    {
      id: "S01",
      title: suiteTitle,
      description: "无 dist/ 嵌入式 SPA 加载",
      feature: "src/features/pairing",
      profile: "pure-browser",
      status: failure ? "failed" : "passed",
      durationMs: 8420,
      cases: [
        {
          id: "S01-C01",
          title: "无 dist/ 嵌入式 SPA 加载与 SPA Fallback",
          tags: ["bootstrap", "spa"],
          status: failure ? "failed" : "passed",
          durationMs: 8420,
          error: failure
            ? {
                message:
                  "TimeoutError: locator('[aria-label=\"PairDialog\"]').waitFor: Timeout 5000ms exceeded.",
                stack:
                  "TimeoutError: locator('[aria-label=\"PairDialog\"]').waitFor\n    at runStep (scripts/e2e/suite-context.js:84:19)",
                pageErrors: [
                  "Uncaught TypeError: cannot read properties of undefined",
                ],
                consoleErrors: [
                  "Failed to load resource: the server responded with a status of 500",
                ],
                failedRequests: ["GET /api/hosts — HTTP 500"],
                hostLogTail:
                  "2026-12-16T02:32:10.112Z INFO braid_core: server started",
              }
            : null,
          steps: [
            {
              id: "S01-C01-S01",
              title: "访问首页并等待 SPA 挂载",
              status: "passed",
              durationMs: 2180,
              startedAt: "2026-12-16T10:18:00.000Z",
              screenshot: "screenshots/S01-C01-S01.png",
              viewport: { width: 1440, height: 900 },
              assertions: [
                { message: "首页 HTTP 200 且返回 text/html", passed: true },
              ],
            },
            {
              id: "S01-C01-S02",
              title: "等待 PairDialog 出现",
              status: failure ? "failed" : "passed",
              durationMs: 6240,
              startedAt: "2026-12-16T10:18:02.000Z",
              screenshot: "screenshots/S01-C01-S02.png",
              viewport: { width: 1440, height: 900 },
              assertions: [
                { message: "出现 PairDialog", passed: !failure },
                { message: "配对码请求往返", passed: true },
              ],
            },
          ],
        },
      ],
      screenshots: [
        {
          id: "S01-C01-S01",
          stepId: "S01-C01-S01",
          caseId: "S01-C01",
          suiteId: "S01",
          title: "访问首页并等待 SPA 挂载",
          path: "screenshots/S01-C01-S01.png",
          viewport: { width: 1440, height: 900 },
          takenAt: "2026-12-16T10:18:02.000Z",
          status: "passed",
          suiteTitle,
        },
        failedShot,
      ],
    },
    {
      id: "S02",
      title: "项目管理与 e2e-repo 注册",
      description: "",
      feature: "src/features/projects",
      profile: "pure-browser",
      status: "passed",
      durationMs: 14600,
      cases: [
        {
          id: "S02-C01",
          title: "通过 RemoteDirectoryBrowser 注册独立 Git 项目",
          tags: ["e2e-repo"],
          status: "passed",
          durationMs: 14600,
          error: null,
          steps: [
            {
              id: "S02-C01-S01",
              title: "打开 Add project 弹窗",
              status: "passed",
              durationMs: 5300,
              startedAt: "2026-12-16T10:20:00.000Z",
              screenshot: null,
              viewport: { width: 1440, height: 900 },
              assertions: [{ message: "弹窗可见", passed: true }],
            },
          ],
        },
      ],
      screenshots: [],
    },
  ];
  const screenshots = suites.flatMap((suite) =>
    suite.screenshots.map((shot) => ({ ...shot })),
  );
  return {
    schema: "braid-e2e-report.v1",
    generatedAt: "2026-12-16T10:22:00.000Z",
    run: {
      id: "20261216-101800",
      startedAt: "2026-12-16T10:17:42.000Z",
      finishedAt: "2026-12-16T10:22:00.000Z",
      durationMs: 258000,
      status: failure ? "failed" : "passed",
      selfContained: false,
      counts: {
        suites: 2,
        failedSuites: failure ? 1 : 0,
        cases: 2,
        passedCases: failure ? 1 : 2,
        failedCases: failure ? 1 : 0,
        steps: 3,
        passedSteps: failure ? 2 : 3,
        failedSteps: failure ? 1 : 0,
        screenshots: 2,
      },
    },
    environment: {
      branch: "playwright_e2e_html_report",
      sha: "7f9a2c1",
      node: "26.0.0",
      chrome: "134.0.6998.35",
      playwright: "1.50.0",
      platform: "darwin",
      live: false,
      sandbox: {
        root: "/tmp/braid-e2e-run-20261216-a8f2",
        cleaned: true,
        kept: false,
      },
      reportDir: "/tmp/braid-e2e-run-20261216-a8f2/report",
      repoRoot: "/tmp/braid-e2e-run-20261216-a8f2/e2e-repo",
      artifacts: ["report.json"],
    },
    coverage: {
      manifestVersion: 4,
      features: [
        { feature: "src/features/pairing", suiteIds: ["S01"] },
        { feature: "src/features/tools", suiteIds: [] },
      ],
      total: 2,
      mapped: 1,
      missing: ["src/features/tools"],
    },
    suites,
    screenshots,
  };
}

function occurrences(haystack, needle) {
  return haystack.split(needle).length - 1;
}

async function withReportDir(run) {
  const dir = await mkdtemp(path.join(os.tmpdir(), "braid-e2e-html-"));
  try {
    await run(dir);
  } finally {
    await rm(dir, { recursive: true, force: true });
  }
}

async function writeScreenshots(dir) {
  await mkdir(path.join(dir, "screenshots"), { recursive: true });
  for (const fileName of shotFileNames()) {
    await writeFile(path.join(dir, "screenshots", fileName), PNG_BYTES);
  }
}

test("renderHtml emits one offline document with the three view hooks", () => {
  const html = renderHtml(buildReport());
  assert.ok(html.startsWith("<!DOCTYPE html>"));
  assert.ok(html.includes("braid-e2e-report.v1"));
  assert.doesNotMatch(html, /https?:\/\//i);
  assert.ok(!html.includes("<link"), "no external stylesheet reference");
  assert.ok(!html.includes("@import"), "no CSS import");
  assert.equal(occurrences(html, "<style>"), 1);
  assert.equal(occurrences(html, "<script"), 2);
  for (const id of [
    "view-overview",
    "view-inspector",
    "view-filmstrip",
    "triageSection",
    "envModal",
    "zoomModal",
    "treeList",
    "inspectorMain",
  ]) {
    assert.equal(occurrences(html, `id="${id}"`), 1, `expected one #${id}`);
  }
  assert.ok(html.includes('class="topbar"'));
  assert.ok(html.includes('loading="lazy"'));
  assert.ok(html.includes("4m 18s"));
  assert.ok(!html.includes("ALL PASSED"));
});

test("failure triage, badge, and diagnostics render only with failures", () => {
  const failed = renderHtml(buildReport({ failure: true }));
  const passed = renderHtml(buildReport({ failure: false }));

  assert.equal(occurrences(failed, 'id="triageSection"'), 1);
  assert.ok(failed.includes("FAILED (1)"));
  assert.ok(failed.includes("首屏失败分诊"));
  assert.ok(failed.includes("TimeoutError: locator("));
  assert.ok(failed.includes("[pageerror] Uncaught TypeError"));
  assert.ok(failed.includes("[request] GET /api/hosts — HTTP 500"));
  assert.ok(failed.includes("braid_core: server started"));

  assert.equal(occurrences(passed, 'id="triageSection"'), 0);
  assert.ok(passed.includes("ALL PASSED"));
  assert.ok(!passed.includes("FAILED (1)"));
  assert.ok(!passed.includes("失败诊断现场"));
});

test("overview matrix lists every suite and the coverage gate marks missing features", () => {
  const html = renderHtml(buildReport());
  assert.ok(html.includes("模块覆盖矩阵与耗时分布（2 个套件）"));
  assert.ok(html.includes("S02"));
  assert.ok(html.includes("1 / 2 已绑定"));
  assert.equal(occurrences(html, 'class="cov-row cov-missing"'), 1);
  assert.ok(html.includes("src/features/tools"));
  assert.ok(html.includes("e2e-repo"));
  assert.ok(html.includes("e2e-plain"));
  assert.ok(html.includes("deterministic-fake"));
  assert.ok(html.includes("已清理"));
});

test("writeReport writes index.html and references relative screenshots", async () => {
  await withReportDir(async (dir) => {
    await writeScreenshots(dir);
    const result = await writeReport(buildReport(), { reportDir: dir });
    assert.equal(result.indexPath, path.join(dir, "index.html"));
    assert.ok(existsSync(result.indexPath));
    assert.equal(result.selfContained, false);
    assert.equal(result.bytes, Buffer.byteLength(result.html, "utf8"));
    assert.match(result.html, /src="screenshots\/S01-C01-S01\.png"/);
    assert.match(result.html, /src="screenshots\/S01-C01-S02\.png"/);
    assert.ok(!result.html.includes("data:image/png;base64,"));
  });
});

test("self-contained mode inlines the PNG bytes and drops relative sources", async () => {
  await withReportDir(async (dir) => {
    await writeScreenshots(dir);
    const result = await writeReport(buildReport(), {
      reportDir: dir,
      selfContained: true,
    });
    assert.equal(result.selfContained, true);
    assert.ok(result.html.includes("data:image/png;base64,"));
    assert.ok(!/src="screenshots\//.test(result.html));
    assert.ok(
      !new RegExp(`src="[^"]*${"S01-C01-S01"}\\.png"`).test(result.html),
    );
  });
});

test("self-contained mode renders a placeholder for a missing PNG", async () => {
  await withReportDir(async (dir) => {
    const result = await writeReport(buildReport(), {
      reportDir: dir,
      selfContained: true,
    });
    assert.ok(result.html.includes("shot-frame shot-missing"));
    assert.ok(result.html.includes("缺少截图"));
    assert.ok(!result.html.includes("data:image/png;base64,"));
  });
});

test("hostile titles and errors cannot break out of the data block or the markup", () => {
  const report = buildReport({ failure: true });
  const testCase = report.suites[0].cases[0];
  testCase.title = XSS_PAYLOAD;
  testCase.error.message = XSS_PAYLOAD;
  testCase.error.stack = XSS_PAYLOAD;
  const html = renderHtml(report);

  assert.equal(occurrences(html, "</script><script>"), 0);
  assert.equal(occurrences(html, "</script>"), 2);
  assert.equal(occurrences(html, "<script"), 2);
  assert.ok(html.includes("&lt;/script&gt;&lt;script&gt;"));
  assert.ok(html.includes("&quot; onmouseover=&quot;"));
  assert.ok(!html.includes('onmouseover="alert(1)'));
  assert.ok(
    html.includes("\\u003c/script\\u003e"),
    "data block uses JSON escapes",
  );
});

test("an empty report renders every view without throwing", async () => {
  const html = renderHtml({});
  assert.ok(html.startsWith("<!DOCTYPE html>"));
  assert.equal(occurrences(html, 'id="view-overview"'), 1);
  assert.equal(occurrences(html, 'id="view-inspector"'), 1);
  assert.equal(occurrences(html, 'id="view-filmstrip"'), 1);
  assert.ok(!html.includes('id="triageSection"'));
  assert.ok(html.includes("本次运行没有套件记录"));
  assert.ok(html.includes("本次运行未采集任何截图"));
  assert.ok(html.includes("未提供覆盖清单"));
  assert.ok(html.includes("ALL PASSED"));

  await withReportDir(async (dir) => {
    const result = await writeReport({}, { reportDir: dir });
    assert.ok(existsSync(result.indexPath));
  });
});
