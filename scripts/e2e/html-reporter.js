// Offline single-file HTML reporter for the `braid-e2e-report.v1` document.
//
// renderHtml() turns the normalized report into one static document: CSS and
// JS inline, every screenshot referenced relatively (or inlined as a data URI
// when selfContained), so the file renders from `file://` with no network.
// writeReport() persists it as <reportDir>/index.html.

import { readFileSync } from "node:fs";
import { mkdir, writeFile } from "node:fs/promises";
import path from "node:path";

const DEFAULT_OPTIONS = {
  reportDir: ".",
  selfContained: false,
  title: "Braid E2E Report",
  screenshotsBase: "screenshots",
};

const HTML_ESCAPES = {
  "&": "&amp;",
  "<": "&lt;",
  ">": "&gt;",
  '"': "&quot;",
  "'": "&#39;",
};

function escapeHtml(value) {
  return String(value ?? "").replace(/[&<>"']/g, (char) => HTML_ESCAPES[char]);
}

// Escapes the report JSON so it can live inside a <script type="application/
// json"> block: `<`, `>`, `&`, U+2028 and U+2029 never reach the parser raw, so
// a title containing `</script><script>` cannot close the element.
const JSON_SCRIPT_ESCAPES = {
  "<": "\\u003c",
  ">": "\\u003e",
  "&": "\\u0026",
  "\u2028": "\\u2028",
  "\u2029": "\\u2029",
};

function escapeJsonForScript(json) {
  return json.replace(
    /[<>&\u2028\u2029]/g,
    (char) => JSON_SCRIPT_ESCAPES[char],
  );
}

function resolveOptions(options) {
  const merged = { ...DEFAULT_OPTIONS, ...options };
  return {
    reportDir: path.resolve(String(merged.reportDir)),
    selfContained: Boolean(merged.selfContained),
    title: String(merged.title),
    screenshotsBase: String(merged.screenshotsBase),
  };
}

function num(value, fallback = 0) {
  return typeof value === "number" && Number.isFinite(value) ? value : fallback;
}

function textOf(value) {
  if (Array.isArray(value)) return value.map((item) => String(item)).join("\n");
  if (typeof value === "string") return value;
  return "";
}

function formatDuration(ms) {
  const total = Math.max(0, num(ms));
  if (total < 1000) return `${Math.round(total)}ms`;
  if (total < 60_000) return `${(total / 1000).toFixed(1)}s`;
  const minutes = Math.floor(total / 60_000);
  const seconds = Math.round((total % 60_000) / 1000);
  return seconds === 60 ? `${minutes + 1}m 0s` : `${minutes}m ${seconds}s`;
}

function formatViewport(viewport) {
  if (
    !viewport ||
    typeof viewport.width !== "number" ||
    typeof viewport.height !== "number"
  ) {
    return "视口未知";
  }
  return `${viewport.width}×${viewport.height}`;
}

function readInlinePng(absolutePath) {
  try {
    const bytes = readFileSync(absolutePath);
    return `data:image/png;base64,${bytes.toString("base64")}`;
  } catch {
    return null;
  }
}

function flattenScreenshots(suites) {
  const shots = [];
  for (const suite of suites) {
    for (const shot of Array.isArray(suite?.screenshots)
      ? suite.screenshots
      : []) {
      shots.push({ suiteTitle: suite.title, ...shot });
    }
  }
  return shots;
}

function buildModel(report, options) {
  const suites = Array.isArray(report?.suites) ? report.suites : [];
  const cases = [];
  for (const suite of suites) {
    for (const testCase of Array.isArray(suite?.cases) ? suite.cases : []) {
      cases.push({
        ...testCase,
        suiteId: suite.id,
        suiteTitle: suite.title,
        profile: suite.profile ?? "unknown",
      });
    }
  }

  const declared = Array.isArray(report?.screenshots) ? report.screenshots : [];
  const screenshots =
    declared.length > 0
      ? declared.map((shot) => ({ ...shot }))
      : flattenScreenshots(suites);
  const suiteTitles = new Map(suites.map((suite) => [suite.id, suite.title]));
  for (const shot of screenshots) {
    if (!shot.suiteTitle) shot.suiteTitle = suiteTitles.get(shot.suiteId) ?? "";
  }

  const shotsByStepId = new Map();
  for (const shot of screenshots) {
    const list = shotsByStepId.get(shot.stepId) ?? [];
    list.push(shot);
    shotsByStepId.set(shot.stepId, list);
  }

  const failedCases = cases.filter((testCase) => testCase.status === "failed");
  const passedCases = cases.filter(
    (testCase) => testCase.status === "passed",
  ).length;
  let computedDuration = 0;
  for (const suite of suites) computedDuration += num(suite?.durationMs);

  const inline = new Map();
  if (options.selfContained) {
    for (const shot of screenshots) {
      if (typeof shot.path !== "string") continue;
      inline.set(
        shot.path,
        readInlinePng(path.join(options.reportDir, shot.path)),
      );
    }
  }

  let pageErrorCount = 0;
  for (const testCase of failedCases) {
    if (Array.isArray(testCase.error?.pageErrors)) {
      pageErrorCount += testCase.error.pageErrors.length;
    }
  }

  return {
    options,
    report,
    suites,
    cases,
    screenshots,
    shotsByStepId,
    failedCases,
    passedCases,
    durationMs: num(report?.run?.durationMs, computedDuration),
    runId: String(report?.run?.id ?? "run"),
    runStatus:
      report?.run?.status === "failed" || failedCases.length > 0
        ? "failed"
        : "passed",
    environment: report?.environment ?? {},
    coverage: report?.coverage ?? null,
    pageErrorCount,
    inline,
    selectedCaseId: failedCases[0]?.id ?? cases[0]?.id ?? null,
  };
}

function shotSource(model, shot) {
  if (!shot || typeof shot.path !== "string") return null;
  if (model.options.selfContained) return model.inline.get(shot.path) ?? null;
  const file = path.posix.basename(shot.path);
  const base = model.options.screenshotsBase.replace(/\/+$/u, "");
  return base ? `${base}/${file}` : file;
}

function shotForStep(model, step) {
  if (!step) return null;
  const candidates = model.shotsByStepId.get(step.id) ?? [];
  const match =
    candidates.find((shot) => shot.status === step.status) ?? candidates[0];
  if (match) return match;
  if (typeof step.screenshot === "string") {
    return {
      id: step.id,
      stepId: step.id,
      title: step.title,
      path: step.screenshot,
      viewport: step.viewport ?? null,
      status: step.status,
    };
  }
  return null;
}

function findStep(model, stepId) {
  for (const testCase of model.cases) {
    const steps = Array.isArray(testCase.steps) ? testCase.steps : [];
    const index = steps.findIndex((step) => step.id === stepId);
    if (index >= 0) return { testCase, step: steps[index], index };
  }
  return null;
}

function failedStepIndex(testCase) {
  const steps = Array.isArray(testCase?.steps) ? testCase.steps : [];
  const index = steps.findIndex((step) => step.status === "failed");
  return Math.max(index, 0);
}

function statusPill(status) {
  if (status === "failed") return '<span class="pill pill-fail">FAIL</span>';
  if (status === "skipped") return '<span class="pill pill-warn">SKIP</span>';
  return '<span class="pill pill-pass">PASS</span>';
}

function statusDot(status) {
  if (status === "failed") return '<span class="dot dot-fail"></span>';
  if (status === "skipped") return '<span class="dot dot-skip"></span>';
  return '<span class="dot dot-pass"></span>';
}

function renderShotFrame(model, shot, settings = {}) {
  const source = shotSource(model, shot);
  const label = escapeHtml(shot?.id ?? "无截图");
  const className = settings.className ? ` ${settings.className}` : "";
  const zoom = settings.zoomTitle
    ? ` data-zoom-title="${escapeHtml(settings.zoomTitle)}" data-zoom-meta="${escapeHtml(settings.zoomMeta ?? "")}"`
    : "";
  const fallback = `<span class="shot-fallback">缺少截图 · ${label}</span>`;
  if (!source) {
    return `<div class="shot-frame shot-missing${className}"${zoom}>${fallback}</div>`;
  }
  const alt = escapeHtml(settings.alt ?? shot?.title ?? shot?.id ?? "");
  return `<div class="shot-frame${className}"${zoom}><img class="shot-img" loading="lazy" alt="${alt}" src="${escapeHtml(source)}" />${fallback}</div>`;
}

function logBlock(label, text, tone = "") {
  const body = textOf(text).trim();
  const toneClass = tone ? ` log-${tone}` : "";
  const content = body.length > 0 ? escapeHtml(body) : "（无）";
  return `<div class="log-block${toneClass}"><strong>${escapeHtml(label)}</strong><pre class="mono">${content}</pre></div>`;
}

// ---------------------------------------------------------------------------
// Top bar
// ---------------------------------------------------------------------------

function renderTopbar(model) {
  const failedCount = model.failedCases.length;
  const conclusion =
    failedCount === 0
      ? '<span class="pill pill-pass">● ALL PASSED</span>'
      : `<span class="pill pill-fail">● FAILED (${failedCount})</span>`;
  const badge =
    failedCount > 0
      ? ` <span class="badge-dot" aria-hidden="true">${failedCount}</span>`
      : "";
  return `  <header class="topbar">
    <div class="topbar-left">
      ${conclusion}
      <span class="brand-title">${escapeHtml(model.options.title)}</span>
      <span class="chip-stat tabular"><strong>${model.passedCases}/${model.cases.length}</strong> 用例</span>
      <span class="chip-stat tabular"><strong>${model.screenshots.length}</strong> 截图</span>
      <span class="chip-stat tabular">总时长 <strong>${escapeHtml(formatDuration(model.durationMs))}</strong></span>
      <button id="envBtn" type="button" class="btn">环境与契约 ▾</button>
    </div>
    <nav class="nav-tabs" role="tablist" aria-label="报告主视图">
      <button type="button" class="nav-tab active" role="tab" data-view="overview" aria-selected="true">总览与分诊${badge}</button>
      <button type="button" class="nav-tab" role="tab" data-view="inspector" aria-selected="false">用例双栏检视</button>
      <button type="button" class="nav-tab" role="tab" data-view="filmstrip" aria-selected="false">视觉放映机画廊</button>
    </nav>
    <div class="topbar-right">
      <button id="themeBtn" type="button" class="btn">浅色模式</button>
    </div>
  </header>`;
}

// ---------------------------------------------------------------------------
// View 1: overview & triage
// ---------------------------------------------------------------------------

function renderTriage(model) {
  const firstFailure = model.failedCases[0];
  if (!firstFailure) return "";
  const stepIndex = failedStepIndex(firstFailure);
  const steps = Array.isArray(firstFailure.steps) ? firstFailure.steps : [];
  const failedStep = steps[stepIndex] ?? null;
  const shot = shotForStep(model, failedStep);
  const error = firstFailure.error ?? {};
  const browserLines = [
    ...(Array.isArray(error.pageErrors)
      ? error.pageErrors.map((line) => `[pageerror] ${line}`)
      : []),
    ...(Array.isArray(error.consoleErrors)
      ? error.consoleErrors.map((line) => `[console] ${line}`)
      : []),
    ...(Array.isArray(error.failedRequests)
      ? error.failedRequests.map((line) => `[request] ${line}`)
      : []),
  ].join("\n");
  const errorText = [textOf(error.message), textOf(error.stack)]
    .filter(Boolean)
    .join("\n\n");
  const pathLabel = shot?.path ?? failedStep?.screenshot ?? "无截图";
  const title = `[${escapeHtml(firstFailure.id)}] ${escapeHtml(failedStep?.title ?? firstFailure.title)}`;
  return `      <section id="triageSection" class="triage-card" aria-label="失败置顶分诊">
        <div class="triage-head">
          <div class="row wrap gap">
            <span class="pill pill-fail">首屏失败分诊</span>
            <strong class="mono">${escapeHtml(firstFailure.suiteId)} · ${escapeHtml(firstFailure.id)}</strong>
            <span class="triage-title">${escapeHtml(firstFailure.title)}</span>
          </div>
          <button type="button" class="btn btn-primary" data-jump-case="${escapeHtml(firstFailure.id)}" data-jump-step="${stepIndex}">在双栏检视器中定位 →</button>
        </div>
        <div class="triage-body">
          <div class="triage-shot">
            ${renderShotFrame(model, shot, { zoomTitle: title, zoomMeta: pathLabel })}
            <div class="triage-caption">
              <span class="mono">📷 ${escapeHtml(pathLabel)}</span>
              <span>点击放大</span>
            </div>
          </div>
          <div class="triage-logs">
            ${logBlock("Assertion / Error Stack", errorText, "error")}
            ${logBlock("Browser Console / PageError / Failed Request", browserLines)}
            ${logBlock("braid serve 后端日志尾部", error.hostLogTail)}
          </div>
        </div>
      </section>`;
}

function renderMatrixRows(model) {
  if (model.suites.length === 0) {
    return '              <tr><td colspan="7" class="empty-cell">本次运行没有套件记录</td></tr>';
  }
  let maxDuration = 0;
  for (const suite of model.suites)
    maxDuration = Math.max(maxDuration, num(suite?.durationMs));
  const rows = [];
  for (const suite of model.suites) {
    const cases = Array.isArray(suite?.cases) ? suite.cases : [];
    const passed = cases.filter(
      (testCase) => testCase.status === "passed",
    ).length;
    const failed = cases.filter(
      (testCase) => testCase.status === "failed",
    ).length;
    const shotCount = Array.isArray(suite?.screenshots)
      ? suite.screenshots.length
      : model.screenshots.filter((shot) => shot.suiteId === suite.id).length;
    const percent =
      maxDuration > 0
        ? Math.max(12, Math.round((num(suite?.durationMs) / maxDuration) * 100))
        : 0;
    const fill = failed > 0 ? "background:var(--error);" : "";
    const targetCase =
      cases.find((testCase) => testCase.status === "failed") ??
      cases[0] ??
      null;
    const jumpCase = targetCase ? escapeHtml(targetCase.id) : "";
    const jumpStep = targetCase ? failedStepIndex(targetCase) : 0;
    const caseCell =
      failed > 0
        ? `<span class="text-pass">${passed}</span> / <span class="text-fail">${failed} 败</span>`
        : `<span class="text-pass">${passed}</span> / ${cases.length}`;
    rows.push(`              <tr class="suite-row" tabindex="0" data-jump-case="${jumpCase}" data-jump-step="${jumpStep}">
                <td class="mono strong">${escapeHtml(suite.id ?? "")}</td>
                <td>${escapeHtml(suite.title ?? "")}</td>
                <td class="mono muted">${escapeHtml(suite.profile ?? "")}</td>
                <td class="tabular">${caseCell}</td>
                <td class="mono tabular muted">${shotCount}</td>
                <td>
                  <div class="dur-bar-wrap">
                    <div class="dur-track"><div class="dur-fill" style="width:${percent}%;${fill}"></div></div>
                    <span class="mono tabular muted">${escapeHtml(formatDuration(suite?.durationMs))}</span>
                  </div>
                </td>
                <td class="align-right">${statusPill(suite?.status)}</td>
              </tr>`);
  }
  return rows.join("\n");
}

function renderCoverage(model) {
  const coverage = model.coverage ?? {};
  const features = Array.isArray(coverage.features) ? coverage.features : [];
  const missing = Array.isArray(coverage.missing) ? coverage.missing : [];
  const total = num(coverage.total, features.length);
  const mapped = num(
    coverage.mapped,
    features.filter((entry) => (entry?.suiteIds ?? []).length > 0).length,
  );
  const gatePass =
    missing.length === 0 &&
    features.every((entry) => (entry?.suiteIds ?? []).length > 0);
  const gatePill =
    total === 0
      ? '<span class="pill pill-warn">未配置覆盖清单</span>'
      : `<span class="pill ${gatePass ? "pill-pass" : "pill-fail"}">${mapped} / ${total} 已绑定</span>`;

  const rows = [];
  for (const entry of features) {
    const suiteIds = Array.isArray(entry?.suiteIds) ? entry.suiteIds : [];
    const bound = suiteIds.length > 0;
    rows.push(`          <div class="cov-row${bound ? "" : " cov-missing"}">
            <code class="mono cov-feature">${escapeHtml(entry?.feature ?? "")}</code>
            ${
              bound
                ? `<span class="mono cov-suites">${escapeHtml(suiteIds.join(", "))}</span>`
                : '<span class="pill pill-fail">未绑定</span>'
            }
          </div>`);
  }
  const knownFeatures = new Set(features.map((entry) => entry?.feature));
  for (const feature of missing) {
    if (knownFeatures.has(feature)) continue;
    rows.push(`          <div class="cov-row cov-missing">
            <code class="mono cov-feature">${escapeHtml(feature)}</code>
            <span class="pill pill-fail">未绑定</span>
          </div>`);
  }
  const body =
    rows.length > 0
      ? rows.join("\n")
      : '          <div class="empty-state small">未提供覆盖清单（coverage-manifest.json 缺失）</div>';
  return `        <section class="card">
          <div class="card-head">
            <h2>防漏测映射门禁</h2>
            ${gatePill}
          </div>
          <div class="cov-list">
${body}
          </div>
        </section>`;
}

function renderEnvironmentSummary(model) {
  const environment = model.environment;
  const sandbox = environment?.sandbox ?? {};
  const providerMode = environment?.live ? "live" : "deterministic-fake";
  const sandboxState = sandbox.cleaned
    ? "已清理"
    : sandbox.kept
      ? "已保留"
      : "未知";
  const sandboxPill = sandbox.cleaned
    ? '<span class="pill pill-pass">已回收</span>'
    : '<span class="pill pill-warn">未回收</span>';
  const pageErrorTone = model.pageErrorCount === 0 ? "text-pass" : "text-fail";
  return `        <section class="card">
          <div class="card-head">
            <h2>独立新环境摘要</h2>
            ${sandboxPill}
          </div>
          <div class="cov-list">
            <div class="cov-row"><span>核心 Git 项目</span><code class="mono">e2e-repo</code></div>
            <div class="cov-row"><span>非 Git 对照项目</span><code class="mono">e2e-plain</code></div>
            <div class="cov-row"><span>Provider 驱动</span><code class="mono">${escapeHtml(providerMode)}</code></div>
            <div class="cov-row"><span>运行时 PageError</span><code class="mono ${pageErrorTone}">${model.pageErrorCount}</code></div>
            <div class="cov-row"><span>沙箱目录</span><code class="mono ellipsis">${escapeHtml(sandbox.root ?? "未知")} · ${escapeHtml(sandboxState)}</code></div>
          </div>
        </section>`;
}

function renderOverview(model) {
  return `  <main id="view-overview" class="view-panel active">
    <div class="overview-wrap">
${renderTriage(model)}
      <div class="overview-grid">
        <section class="card matrix-card">
          <div class="card-head">
            <h2>模块覆盖矩阵与耗时分布（${model.suites.length} 个套件）</h2>
            <span class="small muted">点击任意行 → 进入双栏检视器</span>
          </div>
          <div class="table-wrap">
            <table>
              <thead>
                <tr>
                  <th>ID</th>
                  <th>测试模块</th>
                  <th>Profile</th>
                  <th>用例</th>
                  <th>截图</th>
                  <th>耗时分布</th>
                  <th class="align-right">状态</th>
                </tr>
              </thead>
              <tbody>
${renderMatrixRows(model)}
              </tbody>
            </table>
          </div>
        </section>
        <aside class="overview-aside">
${renderCoverage(model)}
${renderEnvironmentSummary(model)}
        </aside>
      </div>
    </div>
  </main>`;
}

// ---------------------------------------------------------------------------
// View 2: master-detail inspector
// ---------------------------------------------------------------------------

function renderTree(model) {
  const groups = [];
  for (const suite of model.suites) {
    const cases = Array.isArray(suite?.cases) ? suite.cases : [];
    if (cases.length === 0) continue;
    const buttons = cases.map((testCase) => {
      const steps = Array.isArray(testCase?.steps) ? testCase.steps : [];
      const shotCount = model.screenshots.filter(
        (shot) => shot.caseId === testCase.id,
      ).length;
      const searchText = [
        suite.id,
        suite.title,
        testCase.id,
        testCase.title,
        ...(Array.isArray(testCase.tags) ? testCase.tags : []),
        ...steps.flatMap((step) => [
          step?.id,
          step?.title,
          ...(Array.isArray(step?.assertions)
            ? step.assertions.map(
                (assertion) => assertion?.message ?? assertion,
              )
            : []),
        ]),
      ]
        .join(" ")
        .toLowerCase();
      const selected = testCase.id === model.selectedCaseId ? " selected" : "";
      const stepLabel = `${steps.length} 步`;
      return `        <button type="button" class="tree-case-btn${selected}" data-case-select="${escapeHtml(testCase.id)}" data-status="${escapeHtml(testCase.status ?? "passed")}" data-search="${escapeHtml(searchText)}">
          <div class="tree-case-top">
            <span class="tree-case-id">${statusDot(testCase.status)}<strong class="mono">${escapeHtml(testCase.id)}</strong></span>
            <span class="mono tabular muted">${escapeHtml(formatDuration(testCase.durationMs))}</span>
          </div>
          <div class="tree-case-title">${escapeHtml(testCase.title ?? "")}</div>
          <div class="tree-case-meta mono">${stepLabel} · ${shotCount} 图</div>
        </button>`;
    });
    groups.push(`      <div class="tree-group" data-suite-id="${escapeHtml(suite.id)}">
        <div class="tree-group-head">
          <span class="ellipsis">${escapeHtml(suite.id)} · ${escapeHtml(suite.title ?? "")}</span>
          <span class="mono tree-group-count">${cases.length}</span>
        </div>
${buttons.join("\n")}
      </div>`);
  }
  if (groups.length === 0) {
    return '      <div class="empty-state small">本次运行没有可检视的用例</div>';
  }
  return groups.join("\n");
}

function renderCaseDiagnostics(testCase) {
  const error = testCase.error;
  if (testCase.status !== "failed" && !error) return "";
  const browserLines = [
    ...(Array.isArray(error?.pageErrors)
      ? error.pageErrors.map((line) => `[pageerror] ${line}`)
      : []),
    ...(Array.isArray(error?.consoleErrors)
      ? error.consoleErrors.map((line) => `[console] ${line}`)
      : []),
    ...(Array.isArray(error?.failedRequests)
      ? error.failedRequests.map((line) => `[request] ${line}`)
      : []),
  ].join("\n");
  const errorText = [textOf(error?.message), textOf(error?.stack)]
    .filter(Boolean)
    .join("\n\n");
  return `      <div class="triage-card diagnostics-card">
        <div class="triage-head">
          <strong class="text-fail">失败诊断现场（Error Stack + Console + Host Log）</strong>
          <span class="mono small muted">已关联本用例失败截图</span>
        </div>
        <div class="diagnostics-grid">
          ${logBlock("Error Stack", errorText, "error")}
          ${logBlock("Browser Console / PageError / Failed Request", browserLines)}
          ${logBlock("braid serve 后端日志尾部", error?.hostLogTail)}
        </div>
      </div>`;
}

function renderCaseSteps(model, testCase) {
  const steps = Array.isArray(testCase.steps) ? testCase.steps : [];
  if (steps.length === 0) {
    return `      <div class="step-stage-grid">
        <div class="card empty-state">此用例没有记录步骤</div>
      </div>`;
  }
  const defaultStep = failedStepIndex(testCase);
  const stepButtons = steps.map((step, index) => {
    const active = index === defaultStep ? " active" : "";
    const failed = step?.status === "failed" ? " failed" : "";
    const assertions = Array.isArray(step?.assertions) ? step.assertions : [];
    const assertionItems = assertions
      .map((assertion) => {
        const passed =
          typeof assertion === "object" && assertion !== null
            ? assertion.passed !== false
            : step?.status !== "failed";
        const message =
          typeof assertion === "object" && assertion !== null
            ? assertion.message
            : assertion;
        return `<li>${passed ? "✓" : "✗"} ${escapeHtml(message)}</li>`;
      })
      .join("");
    return `        <button type="button" class="step-btn${active}${failed}" data-step-index="${index}">
          <div class="row between small">
            <span class="row gap">${statusDot(step?.status)}<strong class="mono">Step ${index + 1} · ${escapeHtml(step?.id ?? "")}</strong></span>
            <span class="mono tabular muted">${escapeHtml(formatDuration(step?.durationMs))}</span>
          </div>
          <div class="step-title">${escapeHtml(step?.title ?? "")}</div>
          ${assertionItems ? `<ul class="step-assert-ul">${assertionItems}</ul>` : ""}
        </button>`;
  });

  const stages = steps.map((step, index) => {
    const active = index === defaultStep ? " active" : "";
    const shot = shotForStep(model, step);
    const pathLabel = shot?.path ?? "未采集截图";
    const assertions = Array.isArray(step?.assertions) ? step.assertions : [];
    const assertionPills = assertions
      .map((assertion) => {
        const passed =
          typeof assertion === "object" && assertion !== null
            ? assertion.passed !== false
            : step?.status !== "failed";
        const message =
          typeof assertion === "object" && assertion !== null
            ? assertion.message
            : assertion;
        return `<span class="pill ${passed ? "pill-pass" : "pill-fail"}">${passed ? "✓" : "✗"} ${escapeHtml(message)}</span>`;
      })
      .join("");
    const stageBody = shot
      ? renderShotFrame(model, shot, {
          zoomTitle: `[${testCase.id}] ${step?.title ?? ""}`,
          zoomMeta: pathLabel,
        })
      : '<div class="stage-empty">此步骤未采集截图</div>';
    return `          <div class="card stage-card${active}" data-step-index="${index}">
            <div class="stage-head">
              <span class="mono ellipsis">📷 ${escapeHtml(pathLabel)}</span>
              <span class="row gap">
                <button type="button" class="btn" data-step-delta="-1">← 上一步</button>
                <button type="button" class="btn" data-step-delta="1">下一步 →</button>
              </span>
            </div>
            <div class="stage-viewport">
              ${stageBody}
              <div class="row wrap gap">${assertionPills}</div>
            </div>
          </div>`;
  });

  return `      <div class="step-stage-grid">
        <div class="step-list">
${stepButtons.join("\n")}
        </div>
        <div class="stage-column">
${stages.join("\n")}
        </div>
      </div>`;
}

function renderCasePanes(model) {
  const panes = [];
  for (const testCase of model.cases) {
    const active = testCase.id === model.selectedCaseId ? " active" : "";
    const tags = Array.isArray(testCase.tags) ? testCase.tags : [];
    panes.push(`      <article class="case-pane${active}" data-case-id="${escapeHtml(testCase.id)}" data-default-step="${failedStepIndex(testCase)}" data-current-step="${failedStepIndex(testCase)}">
        <div class="card case-header-bar">
          <div>
            <div class="row wrap gap case-meta">
              ${statusPill(testCase.status)}
              <span class="tag mono">${escapeHtml(testCase.suiteId)} · ${escapeHtml(testCase.id)}</span>
              <span class="mono small muted">${escapeHtml(testCase.profile)}</span>
            </div>
            <h2 class="case-title">${escapeHtml(testCase.title ?? "")}</h2>
          </div>
          <div class="row wrap gap">
            ${tags.map((tag) => `<span class="tag mono">${escapeHtml(tag)}</span>`).join("")}
            <span class="chip-stat mono tabular">耗时 <strong>${escapeHtml(formatDuration(testCase.durationMs))}</strong></span>
          </div>
        </div>
${renderCaseDiagnostics(testCase)}
${renderCaseSteps(model, testCase)}
      </article>`);
  }
  if (panes.length === 0) {
    return '        <div class="card empty-state">本次运行没有用例。检查 suite 注册或运行日志。</div>';
  }
  return panes.join("\n");
}

function renderInspector(model) {
  return `  <section id="view-inspector" class="view-panel">
    <div class="inspector-shell">
      <aside class="inspector-sidebar">
        <div class="sidebar-controls">
          <input id="treeSearch" type="search" class="search-input" placeholder="搜索用例、步骤或断言…" aria-label="搜索用例" />
          <div class="seg-mini" role="group" aria-label="状态过滤">
            <button type="button" data-tf="all" class="active">全部</button>
            <button type="button" data-tf="failed">失败</button>
            <button type="button" data-tf="passed">通过</button>
          </div>
        </div>
        <div id="treeList" class="tree-scroll">
${renderTree(model)}
        </div>
      </aside>
      <div id="inspectorMain" class="inspector-main">
${renderCasePanes(model)}
      </div>
    </div>
  </section>`;
}

// ---------------------------------------------------------------------------
// View 3: filmstrip
// ---------------------------------------------------------------------------

function renderFilmToolbar(model) {
  const options = model.suites
    .filter((suite) =>
      model.screenshots.some((shot) => shot.suiteId === suite.id),
    )
    .map(
      (suite) =>
        `<option value="${escapeHtml(suite.id)}">${escapeHtml(suite.id)} · ${escapeHtml(suite.title ?? "")}</option>`,
    )
    .join("");
  const counter =
    model.screenshots.length > 0
      ? `1 / ${model.screenshots.length} 张截图`
      : "0 张";
  return `      <div class="card film-toolbar">
        <div class="row wrap gap">
          <div class="nav-tabs" role="group" aria-label="画廊浏览模式">
            <button type="button" class="nav-tab active" data-film-mode="projector">放映机模式（←/→ 连看）</button>
            <button type="button" class="nav-tab" data-film-mode="grid">网格总览模式</button>
          </div>
          <select id="filmSuiteFilter" class="btn" aria-label="按套件筛选截图">
            <option value="all">全部套件截图</option>
${options}
          </select>
        </div>
        <div class="row gap">
          <span id="filmCounter" class="mono tabular muted">${counter}</span>
          <button id="filmPrev" type="button" class="btn">← 上一张</button>
          <button id="filmNext" type="button" class="btn">下一张 →</button>
        </div>
      </div>`;
}

function renderProjectorSlide(model, shot, index) {
  const found = findStep(model, shot.stepId);
  const step = found?.step ?? null;
  const testCase = found?.testCase ?? null;
  const assertions = Array.isArray(step?.assertions) ? step.assertions : [];
  const jumpCase = testCase?.id ?? shot.caseId ?? "";
  const jumpStep = found?.index ?? 0;
  const pathLabel = shot.path ?? "未采集截图";
  const assertionRows = assertions
    .map((assertion) => {
      const passed =
        typeof assertion === "object" && assertion !== null
          ? assertion.passed !== false
          : step?.status !== "failed";
      const message =
        typeof assertion === "object" && assertion !== null
          ? assertion.message
          : assertion;
      return `            <div class="cov-row"><span>${passed ? "✓" : "✗"} ${escapeHtml(message)}</span></div>`;
    })
    .join("\n");
  const active = index === 0 ? " active" : "";
  return `        <article class="proj-slide${active}" data-shot-index="${index}" data-suite-id="${escapeHtml(shot.suiteId ?? "")}">
          <div class="card slide-main">
            <div class="stage-head">
              <span class="mono ellipsis">📷 ${escapeHtml(pathLabel)}</span>
              <span class="mono muted">${escapeHtml(formatViewport(shot.viewport))}</span>
            </div>
            <div class="stage-viewport">
              ${renderShotFrame(model, shot, {
                zoomTitle: `[${shot.caseId ?? "?"}] ${step?.title ?? shot.title ?? ""}`,
                zoomMeta: pathLabel,
              })}
            </div>
          </div>
          <div class="card slide-info">
            <div class="row between">
              ${statusPill(step?.status ?? shot.status)}
              <span class="mono muted small">${escapeHtml(formatViewport(shot.viewport))}</span>
            </div>
            <div>
              <div class="mono muted small">${escapeHtml(shot.suiteId ?? "")} · ${escapeHtml(shot.suiteTitle ?? "")}</div>
              <h3 class="slide-title">${escapeHtml(step?.title ?? shot.title ?? "")}</h3>
              <div class="muted small">所属用例：${escapeHtml(shot.caseId ?? "")} ${escapeHtml(testCase?.title ?? "")}</div>
            </div>
            <div class="slide-assertions">
              <div class="small muted strong">本步校验断言</div>
${assertionRows || '              <div class="empty-state small">此步骤没有记录断言</div>'}
            </div>
            <button type="button" class="btn btn-primary" data-jump-case="${escapeHtml(jumpCase)}" data-jump-step="${jumpStep}">跳转到双栏检视此用例 →</button>
          </div>
        </article>`;
}

function renderFilmstripBody(model) {
  if (model.screenshots.length === 0) {
    return '      <div class="card empty-state">本次运行未采集任何截图</div>';
  }
  const slides = model.screenshots
    .map((shot, index) => renderProjectorSlide(model, shot, index))
    .join("\n");
  const thumbs = model.screenshots
    .map((shot, index) => {
      const active = index === 0 ? " active" : "";
      const failed = shot.status === "failed" ? " failed" : "";
      return `            <button type="button" class="rail-thumb${active}${failed}" data-shot-index="${index}" data-suite-id="${escapeHtml(shot.suiteId ?? "")}">
              ${renderShotFrame(model, shot, { className: "rail-frame" })}
              <span class="mono ellipsis rail-label">${escapeHtml(shot.suiteId ?? "")} · ${escapeHtml(shot.stepId ?? shot.id ?? "")}</span>
            </button>`;
    })
    .join("\n");
  const cards = model.screenshots
    .map((shot, index) => {
      const failed = shot.status === "failed" ? " failed" : "";
      return `          <button type="button" class="grid-card${failed}" data-shot-index="${index}" data-suite-id="${escapeHtml(shot.suiteId ?? "")}">
            ${renderShotFrame(model, shot, { className: "grid-frame" })}
            <span class="grid-caption">
              <span class="row between small"><strong class="mono">${escapeHtml(shot.suiteId ?? "")}</strong><span class="mono muted ellipsis">${escapeHtml(path.posix.basename(shot.path ?? ""))}</span></span>
              <span class="ellipsis muted">${escapeHtml(shot.title ?? "")}</span>
            </span>
          </button>`;
    })
    .join("\n");
  return `      <div id="filmstripBody" class="film-mode-projector">
        <div class="film-projector">
          <div class="projector-slides">
${slides}
          </div>
          <div class="card rail-card">
            <div class="film-rail">
${thumbs}
            </div>
          </div>
        </div>
        <div class="film-grid">
          <div class="grid-gallery">
${cards}
          </div>
        </div>
      </div>`;
}

function renderFilmstrip(model) {
  const body =
    model.screenshots.length === 0
      ? `      <div class="card empty-state">本次运行未采集任何截图</div>`
      : renderFilmstripBody(model);
  return `  <section id="view-filmstrip" class="view-panel">
    <div class="filmstrip-wrap">
${renderFilmToolbar(model)}
${body}
    </div>
  </section>`;
}

// ---------------------------------------------------------------------------
// Modals and data block
// ---------------------------------------------------------------------------

function renderEnvModal(model) {
  const environment = model.environment;
  const sandbox = environment?.sandbox ?? {};
  const sandboxState = sandbox.cleaned
    ? "已清理"
    : sandbox.kept
      ? "已保留"
      : "未知";
  const counts = {
    suites: model.suites.length,
    failedSuites: model.suites.filter((suite) => suite?.status === "failed")
      .length,
    cases: model.cases.length,
    passedCases: model.passedCases,
    failedCases: model.failedCases.length,
    steps: model.cases.reduce(
      (total, testCase) =>
        total + (Array.isArray(testCase.steps) ? testCase.steps.length : 0),
      0,
    ),
    screenshots: model.screenshots.length,
  };
  const rawCounts = model.report?.run?.counts;
  const excerpt = {
    schema: model.report?.schema ?? "braid-e2e-report.v1",
    run: {
      id: model.runId,
      status: model.runStatus,
      durationMs: model.durationMs,
      counts: rawCounts && typeof rawCounts === "object" ? rawCounts : counts,
    },
    coverage: {
      manifestVersion: num(model.coverage?.manifestVersion),
      total: num(model.coverage?.total),
      mapped: num(model.coverage?.mapped),
      missing: Array.isArray(model.coverage?.missing)
        ? model.coverage.missing
        : [],
    },
  };
  const browser = [
    environment?.chrome && `Chrome ${environment.chrome}`,
    environment?.node && `Node ${environment.node}`,
    environment?.playwright && `playwright ${environment.playwright}`,
  ]
    .filter(Boolean)
    .join(" · ");
  const kv = (label, value) =>
    `<div class="kv-box"><div class="muted small">${escapeHtml(label)}</div><div class="mono ellipsis">${escapeHtml(value || "未知")}</div></div>`;
  return `  <div id="envModal" class="modal" role="dialog" aria-modal="true" aria-label="环境信息与 report.json 契约">
    <div class="modal-box">
      <div class="modal-head">
        <strong>运行环境详情与 <code class="mono">braid-e2e-report.v1</code> 契约</strong>
        <button id="closeEnvModal" type="button" class="btn">关闭 Esc</button>
      </div>
      <div class="modal-body">
        <div class="meta-kv-grid">
          ${kv("Run ID", model.runId)}
          ${kv("Git 分支 / SHA", `${environment?.branch ?? "unknown"} @ ${environment?.sha ?? "unknown"}`)}
          ${kv("浏览器 / 运行时", browser)}
          ${kv("独立沙箱目录", `${sandbox.root ?? "unknown"} (${sandboxState})`)}
        </div>
        <div class="card">
          <div class="card-head"><h2>report.json 样例摘录</h2><span class="tag mono">${escapeHtml(excerpt.schema)}</span></div>
          <pre class="mono contract-pre">${escapeHtml(JSON.stringify(excerpt, null, 2))}</pre>
        </div>
      </div>
    </div>
  </div>`;
}

function renderZoomModal() {
  return `  <div id="zoomModal" class="modal" role="dialog" aria-modal="true" aria-label="全屏截图查看">
    <div class="modal-box">
      <div class="modal-head">
        <div class="min-w-0">
          <strong id="zoomTitle"></strong>
          <div id="zoomMeta" class="mono small muted"></div>
        </div>
        <button id="closeZoom" type="button" class="btn">关闭 Esc</button>
      </div>
      <div class="modal-body zoom-body">
        <img id="zoomImg" class="zoom-img" alt="截图放大预览" />
      </div>
    </div>
  </div>`;
}

function renderDataBlock(report) {
  const json = JSON.stringify(report ?? {});
  return `  <script type="application/json" id="report-data">${escapeJsonForScript(json)}</script>`;
}

// ---------------------------------------------------------------------------
// Styles and behavior
// ---------------------------------------------------------------------------

const STYLES = `
  :root, html[data-theme="dark"] {
    --bg: #0b0d12;
    --surface: #13161f;
    --surface-alt: #1a1e2a;
    --surface-hover: #212636;
    --border: #262c3d;
    --border-soft: #1d2230;
    --fg: #eef1f8;
    --muted: #8f9bb3;
    --primary: #3b82f6;
    --primary-soft: rgba(59, 130, 246, 0.14);
    --primary-fg: #ffffff;
    --success: #22c55e;
    --success-bg: rgba(34, 197, 94, 0.12);
    --success-border: rgba(34, 197, 94, 0.35);
    --error: #ef4444;
    --error-bg: rgba(239, 68, 68, 0.11);
    --error-border: rgba(239, 68, 68, 0.42);
    --warn: #f59e0b;
    --warn-bg: rgba(245, 158, 11, 0.12);
    --warn-border: rgba(245, 158, 11, 0.38);
    --code-fg: #93c5fd;
  }
  html[data-theme="light"] {
    --bg: #f5f7fb;
    --surface: #ffffff;
    --surface-alt: #f0f3f9;
    --surface-hover: #e7ecf6;
    --border: #d8dfec;
    --border-soft: #e7ecf4;
    --fg: #111827;
    --muted: #5a647a;
    --primary: #2563eb;
    --primary-soft: rgba(37, 99, 235, 0.1);
    --primary-fg: #ffffff;
    --success: #15803d;
    --success-bg: rgba(22, 163, 74, 0.1);
    --success-border: rgba(22, 163, 74, 0.32);
    --error: #dc2626;
    --error-bg: rgba(220, 38, 38, 0.08);
    --error-border: rgba(220, 38, 38, 0.35);
    --warn: #b45309;
    --warn-bg: rgba(217, 119, 6, 0.1);
    --warn-border: rgba(217, 119, 6, 0.35);
    --code-fg: #1d4ed8;
  }
  * { box-sizing: border-box; }
  html, body { margin: 0; }
  body {
    background: var(--bg);
    color: var(--fg);
    font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, "PingFang SC", "Hiragino Sans GB", "Microsoft YaHei", sans-serif;
    font-size: 13px;
    line-height: 1.5;
    -webkit-font-smoothing: antialiased;
  }
  code, pre, .mono { font-family: ui-monospace, SFMono-Regular, Menlo, Monaco, Consolas, monospace; }
  .tabular { font-variant-numeric: tabular-nums; }
  button, input, select { font-family: inherit; }
  .row { display: flex; align-items: center; gap: 6px; }
  .between { justify-content: space-between; }
  .wrap { flex-wrap: wrap; }
  .gap { gap: 8px; }
  .muted { color: var(--muted); }
  .small { font-size: 12px; }
  .strong { font-weight: 700; }
  .text-pass { color: var(--success); }
  .text-fail { color: var(--error); }
  .align-right { text-align: right; }
  .ellipsis { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .min-w-0 { min-width: 0; }

  /* Sticky top app bar */
  .topbar {
    position: sticky;
    top: 0;
    z-index: 30;
    min-height: 54px;
    padding: 8px 16px;
    background: var(--surface);
    border-bottom: 1px solid var(--border);
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: space-between;
    gap: 10px;
  }
  .topbar-left, .topbar-right {
    display: flex;
    align-items: center;
    gap: 8px;
    flex-wrap: wrap;
    min-width: 0;
  }
  .brand-title { font-size: 14px; font-weight: 650; letter-spacing: -0.01em; }
  .chip-stat {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    padding: 3px 9px;
    border-radius: 7px;
    background: var(--surface-alt);
    border: 1px solid var(--border-soft);
    font-size: 12px;
    color: var(--muted);
  }
  .chip-stat strong { color: var(--fg); font-weight: 600; }

  /* Nav tabs */
  .nav-tabs {
    display: inline-flex;
    background: var(--surface-alt);
    border: 1px solid var(--border);
    border-radius: 9px;
    padding: 3px;
    gap: 2px;
  }
  .nav-tab {
    border: none;
    background: transparent;
    color: var(--muted);
    padding: 5px 12px;
    border-radius: 6px;
    font-size: 12px;
    font-weight: 550;
    cursor: pointer;
    display: inline-flex;
    align-items: center;
    gap: 6px;
    transition: background 120ms ease, color 120ms ease;
  }
  .nav-tab:hover { color: var(--fg); }
  .nav-tab.active {
    background: var(--surface);
    color: var(--fg);
    box-shadow: 0 1px 2px rgba(0, 0, 0, 0.18);
  }
  .badge-dot {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    min-width: 18px;
    height: 18px;
    padding: 0 5px;
    border-radius: 999px;
    font-size: 11px;
    font-weight: 700;
    background: var(--error);
    color: #ffffff;
  }

  /* Buttons and pills */
  .btn {
    border: 1px solid var(--border);
    background: var(--surface-alt);
    color: var(--fg);
    border-radius: 7px;
    padding: 5px 10px;
    font-size: 12px;
    font-weight: 500;
    cursor: pointer;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    gap: 5px;
    transition: border-color 120ms ease, background 120ms ease;
  }
  .btn:hover { border-color: var(--primary); background: var(--surface-hover); }
  .btn-primary { background: var(--primary); border-color: var(--primary); color: var(--primary-fg); }
  .btn-primary:hover { opacity: 0.92; background: var(--primary); }
  .btn[disabled] { opacity: 0.5; cursor: not-allowed; }
  .pill {
    display: inline-flex;
    align-items: center;
    gap: 5px;
    padding: 2px 9px;
    border-radius: 999px;
    font-size: 12px;
    font-weight: 600;
    border: 1px solid transparent;
    white-space: nowrap;
  }
  .pill-pass { color: var(--success); background: var(--success-bg); border-color: var(--success-border); }
  .pill-fail { color: var(--error); background: var(--error-bg); border-color: var(--error-border); }
  .pill-warn { color: var(--warn); background: var(--warn-bg); border-color: var(--warn-border); }
  .tag {
    display: inline-block;
    padding: 1px 7px;
    border-radius: 5px;
    background: var(--surface-alt);
    border: 1px solid var(--border);
    color: var(--muted);
    font-size: 12px;
  }
  .card { background: var(--surface); border: 1px solid var(--border); border-radius: 12px; }
  .empty-state {
    padding: 32px;
    text-align: center;
    color: var(--muted);
    background: var(--surface);
    border: 1px dashed var(--border);
    border-radius: 12px;
  }
  .empty-cell { padding: 24px; text-align: center; color: var(--muted); }
  .view-panel { display: none; }
  .view-panel.active { display: block; }

  /* View 1: overview and triage */
  .overview-wrap {
    max-width: 1320px;
    margin: 0 auto;
    padding: 18px 20px 36px;
    display: flex;
    flex-direction: column;
    gap: 16px;
  }
  .triage-card {
    border: 1px solid var(--error-border);
    background: linear-gradient(180deg, var(--error-bg), var(--surface) 70%);
    border-radius: 12px;
    overflow: hidden;
  }
  .triage-head {
    padding: 12px 16px;
    border-bottom: 1px solid var(--error-border);
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
  }
  .triage-title { font-weight: 600; }
  .triage-body {
    padding: 16px;
    display: grid;
    grid-template-columns: minmax(0, 1.05fr) minmax(0, 1.25fr);
    gap: 16px;
    align-items: start;
  }
  .triage-shot { min-width: 0; }
  .triage-caption {
    padding: 8px 12px;
    font-size: 12px;
    color: var(--muted);
    border-top: 1px solid var(--border-soft);
    display: flex;
    justify-content: space-between;
    gap: 8px;
  }
  .triage-logs { display: flex; flex-direction: column; gap: 10px; min-width: 0; }
  .log-block {
    background: var(--bg);
    border: 1px solid var(--border);
    border-radius: 8px;
    padding: 10px 12px;
    font-size: 12px;
    overflow-x: auto;
  }
  .log-block strong { display: block; font-size: 12px; }
  .log-block pre {
    margin: 4px 0 0;
    white-space: pre-wrap;
    word-break: break-word;
    font-size: 12px;
  }
  .log-block.log-error strong, .log-block.log-error pre { color: var(--error); }
  .diagnostics-card { background: var(--surface); }
  .diagnostics-grid {
    padding: 12px 16px;
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(260px, 1fr));
    gap: 10px;
  }
  .overview-grid {
    display: grid;
    grid-template-columns: minmax(0, 1.9fr) minmax(300px, 0.9fr);
    gap: 16px;
    align-items: start;
  }
  .overview-aside { display: flex; flex-direction: column; gap: 14px; }
  .matrix-card { overflow: hidden; }
  .card-head {
    padding: 12px 16px;
    border-bottom: 1px solid var(--border-soft);
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
  }
  .card-head h2 { margin: 0; font-size: 14px; font-weight: 600; }
  .table-wrap { overflow-x: auto; }
  table { width: 100%; border-collapse: collapse; font-size: 12px; text-align: left; }
  th {
    padding: 9px 14px;
    background: var(--surface-alt);
    color: var(--muted);
    font-weight: 600;
    border-bottom: 1px solid var(--border-soft);
    white-space: nowrap;
  }
  td { padding: 9px 14px; border-bottom: 1px solid var(--border-soft); white-space: nowrap; }
  tbody tr { cursor: pointer; transition: background 100ms ease; }
  tbody tr:hover { background: var(--surface-alt); }
  tbody tr:last-child td { border-bottom: none; }
  .dur-bar-wrap { display: inline-flex; align-items: center; gap: 8px; min-width: 110px; }
  .dur-track { width: 64px; height: 6px; border-radius: 999px; background: var(--surface-alt); overflow: hidden; }
  .dur-fill { height: 100%; border-radius: 999px; background: var(--primary); }
  .cov-list { padding: 12px 16px; display: flex; flex-direction: column; gap: 8px; }
  .cov-row {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    padding: 7px 10px;
    border-radius: 8px;
    background: var(--surface-alt);
    border: 1px solid var(--border-soft);
    font-size: 12px;
    min-width: 0;
  }
  .cov-row.cov-missing { border-color: var(--error-border); background: var(--error-bg); }
  .cov-feature { color: var(--fg); overflow: hidden; text-overflow: ellipsis; }
  .cov-suites { color: var(--success); white-space: nowrap; }
  .cov-row.cov-missing .cov-feature { color: var(--error); }

  /* Screenshot frames */
  .shot-frame {
    position: relative;
    border: 1px solid var(--border);
    border-radius: 10px;
    overflow: hidden;
    background: var(--bg);
    min-width: 0;
  }
  .shot-frame img { display: block; width: 100%; height: auto; }
  .shot-frame[data-zoom-title] { cursor: zoom-in; }
  .shot-fallback {
    display: none;
    align-items: center;
    justify-content: center;
    min-height: 180px;
    padding: 24px;
    color: var(--muted);
    font-family: ui-monospace, SFMono-Regular, Menlo, Monaco, Consolas, monospace;
    font-size: 12px;
    text-align: center;
    background: repeating-linear-gradient(45deg, var(--surface-alt), var(--surface-alt) 10px, var(--surface) 10px, var(--surface) 20px);
    border: 1px dashed var(--border);
    border-radius: 8px;
  }
  .shot-frame.shot-missing img { display: none; }
  .shot-frame.shot-missing .shot-fallback { display: flex; }

  /* View 2: inspector */
  .inspector-shell {
    display: grid;
    grid-template-columns: 340px minmax(0, 1fr);
    height: calc(100vh - 55px);
    overflow: hidden;
  }
  .inspector-sidebar {
    border-right: 1px solid var(--border);
    background: var(--surface);
    display: flex;
    flex-direction: column;
    min-height: 0;
  }
  .sidebar-controls {
    padding: 10px 12px;
    border-bottom: 1px solid var(--border-soft);
    display: flex;
    flex-direction: column;
    gap: 8px;
  }
  .search-input {
    width: 100%;
    padding: 7px 10px;
    border-radius: 8px;
    border: 1px solid var(--border);
    background: var(--surface-alt);
    color: var(--fg);
    font-size: 12px;
    outline: none;
  }
  .search-input:focus { border-color: var(--primary); }
  .seg-mini {
    display: grid;
    grid-template-columns: repeat(3, 1fr);
    gap: 2px;
    background: var(--surface-alt);
    border: 1px solid var(--border);
    border-radius: 7px;
    padding: 2px;
  }
  .seg-mini button {
    border: none;
    background: transparent;
    color: var(--muted);
    padding: 4px 6px;
    border-radius: 5px;
    font-size: 12px;
    cursor: pointer;
  }
  .seg-mini button.active { background: var(--primary); color: var(--primary-fg); font-weight: 600; }
  .tree-scroll {
    flex: 1;
    overflow-y: auto;
    padding: 8px;
    display: flex;
    flex-direction: column;
    gap: 10px;
  }
  .tree-group { display: flex; flex-direction: column; gap: 2px; }
  .tree-group-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    padding: 4px 8px;
    font-size: 12px;
    color: var(--muted);
    font-weight: 600;
    min-width: 0;
  }
  .tree-case-btn {
    width: 100%;
    border: 1px solid transparent;
    background: transparent;
    color: var(--fg);
    border-radius: 8px;
    padding: 8px 10px;
    text-align: left;
    cursor: pointer;
    display: flex;
    flex-direction: column;
    gap: 3px;
    transition: background 100ms ease, border-color 100ms ease;
  }
  .tree-case-btn:hover { background: var(--surface-alt); }
  .tree-case-btn.selected { background: var(--primary-soft); border-color: var(--primary); }
  .tree-case-btn.filtered-out, .tree-group.filtered-out { display: none; }
  .tree-case-top {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 6px;
    font-size: 12px;
  }
  .tree-case-id { display: inline-flex; align-items: center; gap: 6px; }
  .tree-case-title { font-size: 12px; color: var(--muted); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .tree-case-meta { font-size: 11px; color: var(--muted); }
  .dot { width: 8px; height: 8px; border-radius: 999px; display: inline-block; flex-shrink: 0; }
  .dot-pass { background: var(--success); }
  .dot-fail { background: var(--error); }
  .dot-skip { background: var(--warn); }
  .inspector-main {
    overflow-y: auto;
    padding: 16px 20px 32px;
    display: flex;
    flex-direction: column;
    gap: 14px;
    min-width: 0;
  }
  .case-pane { display: none; flex-direction: column; gap: 14px; }
  .case-pane.active { display: flex; }
  .case-header-bar {
    padding: 14px 16px;
    display: flex;
    flex-wrap: wrap;
    align-items: flex-start;
    justify-content: space-between;
    gap: 12px;
  }
  .case-meta { margin-bottom: 4px; }
  .case-title { margin: 0; font-size: 16px; }
  .step-stage-grid {
    display: grid;
    grid-template-columns: minmax(280px, 0.92fr) minmax(0, 1.38fr);
    gap: 14px;
    align-items: start;
  }
  .step-list { display: flex; flex-direction: column; gap: 8px; }
  .step-btn {
    width: 100%;
    text-align: left;
    border: 1px solid var(--border);
    background: var(--surface);
    color: var(--fg);
    border-radius: 10px;
    padding: 11px 12px;
    cursor: pointer;
    display: flex;
    flex-direction: column;
    gap: 6px;
    transition: border-color 120ms ease, background 120ms ease;
  }
  .step-btn:hover { background: var(--surface-alt); }
  .step-btn.active { border-color: var(--primary); background: var(--primary-soft); }
  .step-btn.failed { border-color: var(--error-border); background: var(--error-bg); }
  .step-title { font-size: 13px; font-weight: 500; }
  .step-assert-ul { margin: 0; padding-left: 16px; color: var(--muted); font-size: 12px; }
  .stage-column { position: sticky; top: 0; display: flex; flex-direction: column; gap: 14px; min-width: 0; }
  .stage-card { display: none; overflow: hidden; }
  .stage-card.active { display: flex; flex-direction: column; }
  .stage-head {
    padding: 10px 14px;
    border-bottom: 1px solid var(--border-soft);
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    background: var(--surface-alt);
    font-size: 12px;
  }
  .stage-viewport { padding: 14px; background: var(--bg); display: flex; flex-direction: column; gap: 10px; }
  .stage-empty {
    padding: 48px;
    text-align: center;
    color: var(--muted);
    border: 1px dashed var(--border);
    border-radius: 10px;
  }

  /* View 3: filmstrip */
  .filmstrip-wrap {
    max-width: 1360px;
    margin: 0 auto;
    padding: 16px 20px 36px;
    display: flex;
    flex-direction: column;
    gap: 14px;
  }
  .film-toolbar {
    padding: 10px 14px;
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: space-between;
    gap: 10px;
    font-size: 12px;
  }
  .film-mode-projector .film-grid { display: none; }
  .film-mode-grid .film-projector { display: none; }
  .film-projector { display: flex; flex-direction: column; gap: 12px; }
  .film-grid { display: block; }
  .proj-slide {
    display: none;
    grid-template-columns: minmax(0, 1.7fr) minmax(290px, 0.85fr);
    gap: 14px;
    align-items: start;
  }
  .proj-slide.active { display: grid; }
  .slide-main { overflow: hidden; }
  .slide-info { padding: 16px; display: flex; flex-direction: column; gap: 12px; min-width: 0; }
  .slide-title { margin: 4px 0 0; font-size: 15px; }
  .slide-assertions { border-top: 1px solid var(--border-soft); padding-top: 10px; display: flex; flex-direction: column; gap: 6px; }
  .rail-card { overflow: hidden; }
  .film-rail { display: flex; gap: 8px; overflow-x: auto; padding: 10px 12px; }
  .rail-thumb {
    flex: 0 0 132px;
    border: 2px solid var(--border);
    border-radius: 8px;
    overflow: hidden;
    background: var(--bg);
    padding: 0;
    cursor: pointer;
    text-align: left;
    color: var(--fg);
  }
  .rail-thumb.active { border-color: var(--primary); }
  .rail-thumb.failed { border-color: var(--error); }
  .rail-frame { border: none; border-radius: 0; }
  .rail-frame .shot-fallback { min-height: 72px; padding: 8px; }
  .rail-label { display: block; padding: 4px 6px; font-size: 11px; color: var(--muted); }
  .grid-gallery { display: grid; grid-template-columns: repeat(4, minmax(0, 1fr)); gap: 12px; }
  .grid-card {
    border: 1px solid var(--border);
    border-radius: 10px;
    overflow: hidden;
    background: var(--surface);
    padding: 0;
    text-align: left;
    cursor: pointer;
    color: var(--fg);
    transition: transform 120ms ease, border-color 120ms ease;
  }
  .grid-card:hover { transform: translateY(-2px); border-color: var(--primary); }
  .grid-card.failed { border-color: var(--error-border); }
  .grid-card .grid-frame { border: none; border-radius: 0; }
  .grid-caption {
    display: flex;
    flex-direction: column;
    gap: 2px;
    padding: 8px 10px;
    border-top: 1px solid var(--border-soft);
    font-size: 12px;
    min-width: 0;
  }

  /* Modals */
  .modal {
    position: fixed;
    inset: 0;
    z-index: 60;
    display: none;
    align-items: center;
    justify-content: center;
    padding: 16px;
    background: rgba(8, 10, 15, 0.82);
  }
  .modal.open { display: flex; }
  .modal-box {
    width: 100%;
    max-width: 980px;
    max-height: 92vh;
    background: var(--surface);
    border: 1px solid var(--border);
    border-radius: 14px;
    overflow: hidden;
    display: flex;
    flex-direction: column;
  }
  .modal-head {
    padding: 12px 16px;
    border-bottom: 1px solid var(--border-soft);
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 10px;
  }
  .modal-body { padding: 16px; overflow: auto; background: var(--bg); }
  .meta-kv-grid {
    display: grid;
    grid-template-columns: repeat(2, minmax(0, 1fr));
    gap: 10px;
    margin-bottom: 14px;
  }
  .kv-box { background: var(--surface); border: 1px solid var(--border); border-radius: 8px; padding: 10px 12px; font-size: 12px; }
  .contract-pre { margin: 0; padding: 14px; font-size: 12px; color: var(--code-fg); overflow: auto; }
  .zoom-body { display: flex; flex-direction: column; align-items: center; gap: 12px; }
  .zoom-img { display: block; max-width: 100%; height: auto; border: 1px solid var(--border); border-radius: 10px; background: var(--bg); }

  @media (max-width: 1080px) {
    .triage-body, .overview-grid, .step-stage-grid, .proj-slide { grid-template-columns: 1fr; }
    .inspector-shell { grid-template-columns: 1fr; height: auto; overflow: visible; }
    .inspector-sidebar { max-height: 360px; border-right: none; border-bottom: 1px solid var(--border); }
    .grid-gallery { grid-template-columns: repeat(2, minmax(0, 1fr)); }
    .stage-column { position: static; }
  }
  @media (max-width: 640px) {
    .grid-gallery, .meta-kv-grid { grid-template-columns: 1fr; }
  }
  @media print {
    .topbar, .film-toolbar, .sidebar-controls { display: none !important; }
    .view-panel { display: block !important; }
    .inspector-shell { display: block; height: auto; }
    .inspector-sidebar { display: none; }
    .case-pane, .stage-card { display: block !important; }
    .proj-slide { display: none !important; }
    .film-mode-grid .film-grid, .film-grid { display: block !important; }
    .card, .triage-card, .log-block, .grid-card { break-inside: avoid; page-break-inside: avoid; }
    .shot-frame img { max-height: 480px; object-fit: contain; }
  }
`;

const SCRIPT = `
  (() => {
    "use strict";
    const THEME_KEY = "braid-e2e-theme";
    const root = document.documentElement;
    const themeBtn = document.getElementById("themeBtn");
    const viewButtons = Array.from(document.querySelectorAll(".nav-tab[data-view]"));
    const viewPanels = Array.from(document.querySelectorAll(".view-panel"));
    const casePanes = Array.from(document.querySelectorAll(".case-pane"));

    function readTheme() {
      try {
        const stored = window.localStorage.getItem(THEME_KEY);
        return stored === "light" || stored === "dark" ? stored : "dark";
      } catch {
        return "dark";
      }
    }

    function applyTheme(theme) {
      root.dataset.theme = theme;
      if (themeBtn) themeBtn.textContent = theme === "dark" ? "浅色模式" : "深色模式";
    }

    applyTheme(readTheme());

    if (themeBtn) {
      themeBtn.addEventListener("click", () => {
        const next = root.dataset.theme === "dark" ? "light" : "dark";
        applyTheme(next);
        try {
          window.localStorage.setItem(THEME_KEY, next);
        } catch {
          // A file:// origin may refuse storage; the theme still applies.
        }
      });
    }

    function setView(name) {
      document.body.dataset.view = name;
      for (const button of viewButtons) {
        const active = button.dataset.view === name;
        button.classList.toggle("active", active);
        button.setAttribute("aria-selected", active ? "true" : "false");
      }
      for (const panel of viewPanels) {
        panel.classList.toggle("active", panel.id === "view-" + name);
      }
    }

    for (const button of viewButtons) {
      button.addEventListener("click", () => setView(button.dataset.view));
    }

    function paneFor(caseId) {
      return casePanes.find((pane) => pane.dataset.caseId === caseId) || null;
    }

    function selectStep(pane, index) {
      const steps = Array.from(pane.querySelectorAll(".step-btn"));
      if (steps.length === 0) return;
      const target = ((index % steps.length) + steps.length) % steps.length;
      for (const step of steps) {
        step.classList.toggle("active", Number(step.dataset.stepIndex) === target);
      }
      for (const stage of pane.querySelectorAll(".stage-card")) {
        stage.classList.toggle("active", Number(stage.dataset.stepIndex) === target);
      }
      pane.dataset.currentStep = String(target);
    }

    function selectCase(caseId, stepIndex) {
      for (const pane of casePanes) pane.classList.toggle("active", pane.dataset.caseId === caseId);
      for (const button of document.querySelectorAll(".tree-case-btn")) {
        button.classList.toggle("selected", button.dataset.caseSelect === caseId);
      }
      const pane = paneFor(caseId);
      if (!pane) return;
      const requested = Number(stepIndex);
      const fallback = Number(pane.dataset.currentStep || pane.dataset.defaultStep || 0);
      selectStep(pane, Number.isFinite(requested) ? requested : fallback);
      const main = document.getElementById("inspectorMain");
      if (main) main.scrollTop = 0;
    }

    function openInspector(caseId, stepIndex) {
      setView("inspector");
      selectCase(caseId, Number(stepIndex));
    }

    const searchInput = document.getElementById("treeSearch");
    const filterButtons = Array.from(document.querySelectorAll(".seg-mini button[data-tf]"));
    let treeStatus = "all";

    function applyTreeFilter() {
      const query = (searchInput && searchInput.value ? searchInput.value : "").trim().toLowerCase();
      for (const group of document.querySelectorAll(".tree-group")) {
        let visible = 0;
        for (const button of group.querySelectorAll(".tree-case-btn")) {
          const statusOk = treeStatus === "all" || button.dataset.status === treeStatus;
          const queryOk = query === "" || (button.dataset.search || "").indexOf(query) >= 0;
          const show = statusOk && queryOk;
          button.classList.toggle("filtered-out", !show);
          if (show) visible += 1;
        }
        const count = group.querySelector(".tree-group-count");
        if (count) count.textContent = String(visible);
        group.classList.toggle("filtered-out", visible === 0);
      }
    }

    if (searchInput) searchInput.addEventListener("input", applyTreeFilter);
    for (const button of filterButtons) {
      button.addEventListener("click", () => {
        treeStatus = button.dataset.tf;
        for (const other of filterButtons) other.classList.toggle("active", other === button);
        applyTreeFilter();
      });
    }

    const filmShots = Array.from(document.querySelectorAll(".proj-slide"));
    const filmCounter = document.getElementById("filmCounter");
    const filmSelect = document.getElementById("filmSuiteFilter");
    const filmstripBody = document.getElementById("filmstripBody");
    const filmPrev = document.getElementById("filmPrev");
    const filmNext = document.getElementById("filmNext");
    let filmMode = "projector";

    function visibleFilmShots() {
      const suite = filmSelect ? filmSelect.value : "all";
      return filmShots.filter((shot) => suite === "all" || shot.dataset.suiteId === suite);
    }

    function activeShot() {
      return filmShots.find((shot) => shot.classList.contains("active")) || null;
    }

    function showShot(shot) {
      if (!shot) return;
      for (const item of filmShots) item.classList.toggle("active", item === shot);
      const index = shot.dataset.shotIndex;
      for (const thumb of document.querySelectorAll(".rail-thumb, .grid-card")) {
        thumb.classList.toggle("active", thumb.dataset.shotIndex === index);
      }
      const visible = visibleFilmShots();
      if (filmCounter) {
        const position = visible.indexOf(shot);
        filmCounter.textContent =
          visible.length === 0
            ? "0 张"
            : (position >= 0 ? position + 1 : 1) + " / " + visible.length + " 张截图";
      }
    }

    function stepShot(delta) {
      const visible = visibleFilmShots();
      if (visible.length === 0) return;
      const current = activeShot();
      const position = current ? visible.indexOf(current) : -1;
      const next = position < 0 ? 0 : (position + delta + visible.length) % visible.length;
      showShot(visible[next]);
    }

    function setFilmMode(mode) {
      filmMode = mode;
      if (filmstripBody) {
        filmstripBody.classList.toggle("film-mode-projector", mode === "projector");
        filmstripBody.classList.toggle("film-mode-grid", mode === "grid");
      }
      for (const button of document.querySelectorAll("[data-film-mode]")) {
        button.classList.toggle("active", button.dataset.filmMode === mode);
      }
    }

    for (const button of document.querySelectorAll("[data-film-mode]")) {
      button.addEventListener("click", () => setFilmMode(button.dataset.filmMode));
    }
    if (filmPrev) filmPrev.addEventListener("click", () => stepShot(-1));
    if (filmNext) filmNext.addEventListener("click", () => stepShot(1));
    if (filmSelect) {
      filmSelect.addEventListener("change", () => {
        const visible = visibleFilmShots();
        const current = activeShot();
        showShot(current && visible.indexOf(current) >= 0 ? current : visible[0] || null);
      });
    }

    const envModal = document.getElementById("envModal");
    const zoomModal = document.getElementById("zoomModal");
    const zoomImg = document.getElementById("zoomImg");
    const zoomTitle = document.getElementById("zoomTitle");
    const zoomMeta = document.getElementById("zoomMeta");
    const envBtn = document.getElementById("envBtn");
    const closeEnv = document.getElementById("closeEnvModal");
    const closeZoom = document.getElementById("closeZoom");

    if (envBtn && envModal) envBtn.addEventListener("click", () => envModal.classList.add("open"));
    if (closeEnv && envModal) closeEnv.addEventListener("click", () => envModal.classList.remove("open"));
    if (envModal) {
      envModal.addEventListener("click", (event) => {
        if (event.target === envModal) envModal.classList.remove("open");
      });
    }
    if (closeZoom && zoomModal) closeZoom.addEventListener("click", () => zoomModal.classList.remove("open"));
    if (zoomModal) {
      zoomModal.addEventListener("click", (event) => {
        if (event.target === zoomModal) zoomModal.classList.remove("open");
      });
    }

    function openZoom(frame) {
      const image = frame.querySelector("img");
      if (!image || !zoomModal || !zoomImg) return;
      zoomImg.setAttribute("src", image.getAttribute("src") || "");
      zoomImg.setAttribute("alt", image.getAttribute("alt") || "截图放大预览");
      if (zoomTitle) zoomTitle.textContent = frame.dataset.zoomTitle || image.getAttribute("alt") || "";
      if (zoomMeta) zoomMeta.textContent = frame.dataset.zoomMeta || "";
      zoomModal.classList.add("open");
    }

    document.addEventListener("click", (event) => {
      const target = event.target;
      if (!(target instanceof Element)) return;

      const jump = target.closest("[data-jump-case]");
      if (jump) {
        openInspector(jump.dataset.jumpCase, Number(jump.dataset.jumpStep || "0"));
        return;
      }

      const frame = target.closest(".shot-frame[data-zoom-title]");
      if (frame) {
        openZoom(frame);
        return;
      }

      const caseButton = target.closest("[data-case-select]");
      if (caseButton) {
        selectCase(caseButton.dataset.caseSelect);
        return;
      }

      const stepButton = target.closest(".step-btn[data-step-index]");
      if (stepButton) {
        const pane = stepButton.closest(".case-pane");
        if (pane) selectStep(pane, Number(stepButton.dataset.stepIndex));
        return;
      }

      const deltaButton = target.closest("[data-step-delta]");
      if (deltaButton) {
        const pane = deltaButton.closest(".case-pane");
        if (pane) selectStep(pane, Number(pane.dataset.currentStep || "0") + Number(deltaButton.dataset.stepDelta));
        return;
      }

      const thumb = target.closest(".rail-thumb, .grid-card");
      if (thumb) {
        const shot = filmShots.find((item) => item.dataset.shotIndex === thumb.dataset.shotIndex);
        if (shot) {
          setFilmMode("projector");
          showShot(shot);
        }
        return;
      }

      const modeButton = target.closest("[data-film-mode]");
      if (modeButton) {
        setFilmMode(modeButton.dataset.filmMode);
      }
    });

    for (const row of document.querySelectorAll(".suite-row")) {
      row.addEventListener("keydown", (event) => {
        if (event.key === "Enter" || event.key === " ") {
          event.preventDefault();
          openInspector(row.dataset.jumpCase, Number(row.dataset.jumpStep || "0"));
        }
      });
    }

    document.addEventListener("keydown", (event) => {
      if (event.key === "Escape") {
        if (envModal) envModal.classList.remove("open");
        if (zoomModal) zoomModal.classList.remove("open");
        return;
      }
      const modalOpen =
        (envModal && envModal.classList.contains("open")) ||
        (zoomModal && zoomModal.classList.contains("open"));
      if (modalOpen) return;
      if (document.body.dataset.view === "filmstrip" && filmMode === "projector") {
        if (event.key === "ArrowLeft") {
          event.preventDefault();
          stepShot(-1);
        } else if (event.key === "ArrowRight") {
          event.preventDefault();
          stepShot(1);
        }
      }
    });

    document.addEventListener(
      "error",
      (event) => {
        const image = event.target;
        if (!(image instanceof HTMLImageElement)) return;
        const frame = image.closest(".shot-frame");
        if (frame) frame.classList.add("shot-missing");
      },
      true,
    );

    setFilmMode("projector");
    applyTreeFilter();
    setView("overview");
    if (filmShots.length > 0) showShot(activeShot() || visibleFilmShots()[0] || filmShots[0]);
  })();
`;

// ---------------------------------------------------------------------------
// Public API
// ---------------------------------------------------------------------------

/** Renders the complete offline HTML document for one report. */
export function renderHtml(report, options = {}) {
  const settings = resolveOptions(options);
  const model = buildModel(report ?? {}, settings);
  const titleParts = [settings.title, model.runId]
    .filter(Boolean)
    .map(escapeHtml);
  return [
    "<!DOCTYPE html>",
    '<html lang="zh-CN" data-theme="dark">',
    "  <head>",
    '    <meta charset="UTF-8" />',
    '    <meta name="viewport" content="width=device-width, initial-scale=1.0" />',
    '    <meta name="color-scheme" content="dark light" />',
    `    <title>${titleParts.join(" · ")}</title>`,
    `    <style>${STYLES}</style>`,
    "  </head>",
    "  <body>",
    renderTopbar(model),
    renderOverview(model),
    renderInspector(model),
    renderFilmstrip(model),
    renderEnvModal(model),
    renderZoomModal(),
    renderDataBlock(report ?? {}),
    `  <script>${SCRIPT}</script>`,
    "  </body>",
    "</html>",
    "",
  ].join("\n");
}

/** Writes index.html into `options.reportDir` and reports what it produced. */
export async function writeReport(report, options = {}) {
  const settings = resolveOptions(options);
  const html = renderHtml(report ?? {}, settings);
  await mkdir(settings.reportDir, { recursive: true });
  const indexPath = path.join(settings.reportDir, "index.html");
  await writeFile(indexPath, html, "utf8");
  return {
    indexPath,
    html,
    bytes: Buffer.byteLength(html, "utf8"),
    selfContained: settings.selfContained,
  };
}
