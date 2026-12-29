#!/usr/bin/env node

const ACKNOWLEDGED_CAPABILITIES = [
  "agent:orchestrate",
  "settings:own",
  "providers:read",
];

const BUILTIN_AGENT_IDS = new Set([
  "scout",
  "implementer",
  "reviewer",
  "orchestrator",
]);
const BUILTIN_PLAYBOOK_IDS = new Set([
  "feature-flow",
  "review-gate",
  "parallel-implement",
]);
const RESERVED_AGENT_ID_PREFIXES = ["worker", "skill", "command"];
const EFFORT_OPTIONS = ["low", "medium", "high", "xhigh"];
const DEFAULT_POLICY = {
  max_concurrency: 4,
  review_rounds_limit: 2,
  auto_merge_if_clean: false,
  auto_feedback_to_lead: true,
};
const HOST_CALL_TIMEOUT_MS = 8000;
const UI_NODE_BUDGET = 496;
const AGENT_DETAIL_PREFIX = "agent-team-agent-";
const CREATE_FIELD_IDS = [
  "agent-team-create-agent-id",
  "agent-team-create-display-name",
  "agent-team-create-provider",
  "agent-team-create-model",
  "agent-team-create-effort",
  "agent-team-create-system-prompt",
];
const POLICY_FIELD_IDS = [
  "agent-team-policy-max-concurrency",
  "agent-team-policy-review-rounds",
  "agent-team-policy-auto-merge",
  "agent-team-policy-auto-feedback",
];
const AGENT_DETAIL_FIELD_SUFFIXES = [
  "provider",
  "model",
  "reasoning",
  "heterogeneous",
  "display-name",
  "prompt",
];
const GUARDED_ACTIONS = new Set([
  "agent_team.agent.create_open",
  "agent_team.agent.create_submit",
  "agent_team.agent.create_provider_changed",
  "agent_team.agent.create_model_changed",
  "agent_team.agent.create_draft_changed",
  "agent_team.agent.provider_changed",
  "agent_team.agent.model_changed",
  "agent_team.agent.draft_changed",
  "agent_team.agent.heterogeneous_changed",
  "agent_team.agent.reset_default",
  "agent_team.agent.undo",
  "agent_team.agent.save",
  "agent_team.agent.preview",
  "agent_team.agent.preview_back",
  "agent_team.agent.delete_open",
  "agent_team.agent.delete_confirm",
  "agent_team.agent.delete_cancel",
  "agent_team.policy.changed",
  "agent_team.policy.save",
  "agent-team.refresh_agents",
  "agent-team.edit_policy",
]);

const PLAYBOOK_ZH = {
  "feature-flow": {
    name: "标准需求研发闭环",
    description:
      "@scout 调研 → 人工确认 Spec/Plan → @implementer 实施与 Verification Gate → 异构 @reviewer 评审 → 人工确认合并。",
  },
  "review-gate": {
    name: "异构质量把关",
    description:
      "自动识别最近未合并的 Implementer Worktree 或当前工作区变更，派发异构 @reviewer 输出分级发现与 verdict，再进入人工合并门禁。",
  },
  "parallel-implement": {
    name: "多切片并行隔离实施",
    description:
      "按互不重叠的 write_scope 并行派发多个 @implementer 至独立 Worktree，汇总验收后进入评审与合并门禁。",
  },
};

const STAGE_TITLES_ZH = {
  scout: "调研",
  plan: "确认方案",
  implement: "实施",
  review: "评审",
  merge: "合并",
};

let nextCallbackId = 1;
const pendingCalls = new Map();

let providersCache = [];
let agentsCache = [];
let playbooksCache = [];
let savedPolicy = { ...DEFAULT_POLICY };
let policyDraft = null;
let agentSession = null;
let createSession = null;
let activeTab = "agents";
let successBanner = false;

function logStderr(message) {
  try {
    process.stderr.write(`agent-team-sidecar: ${message}\n`);
  } catch {
    // ignore stderr failures
  }
}

process.on("unhandledRejection", (reason) => {
  logStderr(`unhandled rejection: ${errorMessage(reason)}`);
});
process.on("uncaughtException", (error) => {
  logStderr(`uncaught exception: ${errorMessage(error)}`);
});
process.stdout.on("error", () => {});

function errorMessage(error) {
  if (error && typeof error === "object" && typeof error.message === "string") {
    return error.message;
  }
  if (typeof error === "string") {
    return error;
  }
  try {
    return String(error);
  } catch {
    return "unknown error";
  }
}

function sendLine(message) {
  process.stdout.write(`${JSON.stringify(message)}\n`);
}

function respond(id, result, after) {
  const payload = `${JSON.stringify({ jsonrpc: "2.0", id, result })}\n`;
  process.stdout.write(payload, () => {
    if (after) {
      after();
    }
  });
}

function respondError(id, code, message) {
  sendLine({ jsonrpc: "2.0", id, error: { code, message } });
}

function child(kind, fields = {}) {
  const node = {
    kind,
    children: Array.isArray(fields.children) ? fields.children : [],
  };
  for (const [key, value] of Object.entries(fields)) {
    if (key === "children" || key === "kind") {
      continue;
    }
    if (value !== undefined) {
      node[key] = value;
    }
  }
  return node;
}

function uiNodeCount(node) {
  let count = 1;
  for (const childNode of node.children ?? []) {
    count += uiNodeCount(childNode);
  }
  return count;
}

function countTreeNodes(nodes) {
  let total = 0;
  for (const node of nodes ?? []) {
    total += uiNodeCount(node);
  }
  return total;
}

function hostCall(method, params) {
  return new Promise((resolve, reject) => {
    const id = `s-${nextCallbackId++}`;
    const timer = setTimeout(() => {
      const entry = pendingCalls.get(id);
      if (!entry) {
        return;
      }
      pendingCalls.delete(id);
      reject(new Error(`host call ${method} timed out`));
    }, HOST_CALL_TIMEOUT_MS);
    pendingCalls.set(id, { resolve, reject, timer, method });
    try {
      sendLine({
        jsonrpc: "2.0",
        id,
        method,
        params: params === undefined ? {} : params,
      });
    } catch (error) {
      clearTimeout(timer);
      pendingCalls.delete(id);
      reject(error);
    }
  });
}

async function notifyUiInvalidated() {
  try {
    await hostCall("host.ui.invalidate", {});
  } catch {
    // Mutations already succeeded; invalidation is a best-effort refresh hint.
  }
}

function handleHostResponse(message) {
  const entry = pendingCalls.get(message.id);
  if (!entry) {
    return;
  }
  pendingCalls.delete(message.id);
  clearTimeout(entry.timer);
  if (message.error) {
    const error = new Error(
      typeof message.error.message === "string"
        ? message.error.message
        : "host call failed",
    );
    error.code = message.error.code;
    error.data = message.error.data;
    entry.reject(error);
    return;
  }
  entry.resolve(message.result);
}

function handleNotification() {
  // Agent Team plugin no longer reads declarative plugin settings; the global
  // collaboration policy is the single source for auto_feedback_to_lead.
}

// ---------------------------------------------------------------------------
// Locale, permissions and simulated UI states
// ---------------------------------------------------------------------------

function tr(locale, en, zh) {
  return locale === "zh" ? zh : en;
}

function localeFromContext(context) {
  const ctx = context && typeof context === "object" ? context : {};
  const raw = ctx.locale ?? ctx.language;
  if (typeof raw === "string" && raw.trim().toLowerCase().startsWith("zh")) {
    return "zh";
  }
  return "en";
}

function simulateStateOf(context) {
  const ctx = context && typeof context === "object" ? context : {};
  const raw = ctx.simulate_state ?? ctx.state;
  if (
    raw === "loading" ||
    raw === "error" ||
    raw === "no_permission" ||
    raw === "success" ||
    raw === "empty"
  ) {
    return raw;
  }
  return null;
}

function withoutSimulatedState(context) {
  if (!context || typeof context !== "object") {
    return context;
  }
  const copy = { ...context };
  delete copy.simulate_state;
  delete copy.state;
  return copy;
}

function isWritable(context) {
  const ctx = context && typeof context === "object" ? context : {};
  let writable = true;
  if (Array.isArray(ctx.capabilities)) {
    writable = writable && ctx.capabilities.includes("settings:own");
  }
  if (ctx.writable === false) {
    writable = false;
  }
  if (ctx.read_only === true) {
    writable = false;
  }
  if (ctx.permission === "read_only") {
    writable = false;
  }
  if (simulateStateOf(ctx) === "no_permission") {
    writable = false;
  }
  return writable;
}

function noPermissionMessage(locale) {
  return tr(
    locale,
    "This host does not allow changing Agent Team settings.",
    "当前主机不允许修改 Agent Team 设置。",
  );
}

function simulatedErrorMessage(context, locale) {
  const raw =
    context && typeof context === "object" ? context.simulate_error : undefined;
  if (typeof raw === "string" && raw.trim() !== "") {
    return raw;
  }
  return tr(locale, "Simulated host error.", "模拟的主机错误。");
}

function isGuardedAction(actionId) {
  return GUARDED_ACTIONS.has(actionId);
}

function normalizeTab(raw) {
  if (raw === "policy" || raw === "playbooks" || raw === "agents") {
    return raw;
  }
  return "agents";
}

// ---------------------------------------------------------------------------
// Value helpers
// ---------------------------------------------------------------------------

function asNumber(value, fallback) {
  if (typeof value === "number" && Number.isFinite(value)) {
    return value;
  }
  if (typeof value === "string" && value.trim() !== "") {
    const parsed = Number(value);
    if (Number.isFinite(parsed)) {
      return parsed;
    }
  }
  return fallback;
}

function clampInteger(raw, min, max, fallback) {
  const value = asNumber(raw, Number.NaN);
  if (!Number.isFinite(value)) {
    return fallback;
  }
  return Math.min(max, Math.max(min, Math.round(value)));
}

function payloadValues(payload) {
  if (
    payload &&
    typeof payload === "object" &&
    payload.form_values &&
    typeof payload.form_values === "object"
  ) {
    return payload.form_values;
  }
  if (payload && typeof payload === "object") {
    return payload;
  }
  return {};
}

function formBool(values, key, fallback = false) {
  const raw = values[key];
  if (typeof raw === "boolean") {
    return raw;
  }
  if (raw === "true") {
    return true;
  }
  if (raw === "false") {
    return false;
  }
  return fallback;
}

function parseBoolValue(raw, fallback = false) {
  if (typeof raw === "boolean") {
    return raw;
  }
  if (raw === "true") {
    return true;
  }
  if (raw === "false") {
    return false;
  }
  return fallback;
}

function agentIdFromFieldId(fieldId, suffix) {
  if (typeof fieldId !== "string") {
    return null;
  }
  const tail = `-${suffix}`;
  if (!fieldId.startsWith(AGENT_DETAIL_PREFIX) || !fieldId.endsWith(tail)) {
    return null;
  }
  const agentId = fieldId.slice(AGENT_DETAIL_PREFIX.length, fieldId.length - tail.length);
  return agentId.length > 0 ? agentId : null;
}

function onOff(locale, value) {
  return value ? tr(locale, "On", "开") : tr(locale, "Off", "关");
}

// ---------------------------------------------------------------------------
// Provider helpers
// ---------------------------------------------------------------------------

function extractAgents(result) {
  if (Array.isArray(result)) {
    return result;
  }
  if (result && typeof result === "object" && Array.isArray(result.agents)) {
    return result.agents;
  }
  return [];
}

function extractPlaybooks(result) {
  if (Array.isArray(result)) {
    return result;
  }
  if (result && typeof result === "object" && Array.isArray(result.playbooks)) {
    return result.playbooks;
  }
  return [];
}

function extractProviders(result) {
  if (Array.isArray(result)) {
    return result;
  }
  if (result && typeof result === "object" && Array.isArray(result.providers)) {
    return result.providers;
  }
  return null;
}

function providerIdOf(provider) {
  if (!provider || typeof provider !== "object") {
    return "";
  }
  const id = provider.provider_id ?? provider.providerId;
  return typeof id === "string"
    ? id
    : id === undefined || id === null
      ? ""
      : String(id);
}

function providerLabelOf(provider) {
  if (!provider || typeof provider !== "object") {
    return "";
  }
  const id = providerIdOf(provider);
  const display = provider.display_name ?? provider.displayName;
  if (typeof display === "string" && display.trim() !== "") {
    return display;
  }
  return id;
}

function providerModels(provider) {
  if (!provider || typeof provider !== "object" || !Array.isArray(provider.models)) {
    return [];
  }
  return provider.models;
}

function modelIdOf(model) {
  if (!model || typeof model !== "object") {
    return "";
  }
  const id = model.model_id ?? model.modelId;
  return typeof id === "string"
    ? id
    : id === undefined || id === null
      ? ""
      : String(id);
}

function modelLabelOf(model) {
  if (!model || typeof model !== "object") {
    return "";
  }
  const id = modelIdOf(model);
  const display = model.display_name ?? model.displayName;
  if (typeof display === "string" && display.trim() !== "") {
    return display;
  }
  return id;
}

function modelDefaultEffort(model) {
  if (!model || typeof model !== "object") {
    return "";
  }
  const effort = model.default_reasoning_effort ?? model.defaultReasoningEffort;
  return typeof effort === "string" ? effort : "";
}

function findProvider(providerId) {
  if (providerId === undefined || providerId === null || providerId === "") {
    return null;
  }
  const target = String(providerId);
  return (
    providersCache.find((provider) => providerIdOf(provider) === target) ?? null
  );
}

async function refreshProviders() {
  try {
    const result = await hostCall("host.providers.list", {});
    const list = extractProviders(result);
    if (Array.isArray(list)) {
      providersCache = list;
    }
  } catch (error) {
    logStderr(`host.providers.list failed: ${errorMessage(error)}`);
  }
  return providersCache;
}

async function ensureProvider(providerId) {
  let provider = findProvider(providerId);
  if (!provider) {
    await refreshProviders();
    provider = findProvider(providerId);
  }
  return provider;
}

function effortOptionsFor(locale, current) {
  const options = [{ value: "", label: tr(locale, "Model default", "模型默认") }];
  for (const effort of EFFORT_OPTIONS) {
    options.push({ value: effort, label: effort });
  }
  const currentValue = typeof current === "string" ? current : "";
  if (
    currentValue.trim() !== "" &&
    !EFFORT_OPTIONS.includes(currentValue)
  ) {
    options.push({ value: currentValue, label: currentValue });
  }
  return options;
}

function providerOptionsFor(currentProvider) {
  const options = [];
  for (const provider of providersCache) {
    const value = providerIdOf(provider);
    if (!value) {
      continue;
    }
    options.push({ value, label: providerLabelOf(provider) });
  }
  if (
    currentProvider &&
    !options.some((option) => option.value === currentProvider)
  ) {
    options.push({ value: currentProvider, label: currentProvider });
  }
  return options;
}

function modelOptionsFor(providerId) {
  const provider = findProvider(providerId);
  return providerModels(provider)
    .map((model) => ({ value: modelIdOf(model), label: modelLabelOf(model) }))
    .filter((option) => option.value !== "");
}

function defaultAgentModelSelection() {
  const withModels = providersCache.filter(
    (provider) => providerModels(provider).length > 0,
  );
  const ready =
    withModels.find(
      (provider) => !provider.health || provider.health === "ready",
    ) ??
    withModels[0] ??
    null;
  const fallbackProvider = providersCache[0] ?? null;
  const providerId = ready
    ? providerIdOf(ready)
    : fallbackProvider
      ? providerIdOf(fallbackProvider)
      : "";
  const firstModel = ready ? (providerModels(ready)[0] ?? null) : null;
  return {
    provider: providerId,
    model: firstModel ? modelIdOf(firstModel) : "",
    reasoning_effort: firstModel ? modelDefaultEffort(firstModel) : "",
  };
}

// ---------------------------------------------------------------------------
// Policy helpers
// ---------------------------------------------------------------------------

function normalizePolicy(policy) {
  if (!policy || typeof policy !== "object") {
    return { ...DEFAULT_POLICY };
  }
  return {
    max_concurrency: clampInteger(
      policy.max_concurrency,
      1,
      16,
      DEFAULT_POLICY.max_concurrency,
    ),
    review_rounds_limit: clampInteger(
      policy.review_rounds_limit,
      1,
      10,
      DEFAULT_POLICY.review_rounds_limit,
    ),
    auto_merge_if_clean: policy.auto_merge_if_clean === true,
    auto_feedback_to_lead: policy.auto_feedback_to_lead !== false,
  };
}

function extractPolicy(result) {
  if (!result || typeof result !== "object") {
    return null;
  }
  if (result.policy && typeof result.policy === "object") {
    return result.policy;
  }
  if ("max_concurrency" in result || "review_rounds_limit" in result) {
    return result;
  }
  return null;
}

async function loadGlobalPolicy() {
  const result = await hostCall("host.agent_team.policy.get", {});
  savedPolicy = normalizePolicy(extractPolicy(result));
  return savedPolicy;
}

function policyEquals(left, right) {
  return (
    left.max_concurrency === right.max_concurrency &&
    left.review_rounds_limit === right.review_rounds_limit &&
    left.auto_merge_if_clean === right.auto_merge_if_clean &&
    left.auto_feedback_to_lead === right.auto_feedback_to_lead
  );
}

function effectivePolicy() {
  return policyDraft ? { ...policyDraft } : { ...savedPolicy };
}

function policyDirty() {
  return policyDraft !== null && !policyEquals(policyDraft, savedPolicy);
}

function mergePolicyFormInto(base, form) {
  const next = { ...base };
  if (form && typeof form === "object") {
    if ("agent-team-policy-max-concurrency" in form) {
      next.max_concurrency = asNumber(
        form["agent-team-policy-max-concurrency"],
        base.max_concurrency,
      );
    }
    if ("agent-team-policy-review-rounds" in form) {
      next.review_rounds_limit = asNumber(
        form["agent-team-policy-review-rounds"],
        base.review_rounds_limit,
      );
    }
    if ("agent-team-policy-auto-merge" in form) {
      next.auto_merge_if_clean = formBool(
        form,
        "agent-team-policy-auto-merge",
        base.auto_merge_if_clean === true,
      );
    }
    if ("agent-team-policy-auto-feedback" in form) {
      next.auto_feedback_to_lead = formBool(
        form,
        "agent-team-policy-auto-feedback",
        base.auto_feedback_to_lead !== false,
      );
    }
  }
  return next;
}

// ---------------------------------------------------------------------------
// Agent helpers
// ---------------------------------------------------------------------------

function agentIdOf(agent) {
  if (!agent || typeof agent !== "object") {
    return "";
  }
  const raw = agent.agent_id ?? agent.agentId;
  return typeof raw === "string"
    ? raw
    : raw === undefined || raw === null
      ? ""
      : String(raw);
}

function agentDisplayNameOf(agent) {
  const raw = agent?.display_name ?? agent?.displayName;
  if (typeof raw === "string" && raw.trim() !== "") {
    return raw;
  }
  return agentIdOf(agent);
}

function agentIsBuiltin(agent, agentId) {
  if (agent && typeof agent === "object" && typeof agent.builtin === "boolean") {
    return agent.builtin;
  }
  return BUILTIN_AGENT_IDS.has(String(agentId ?? agentIdOf(agent)));
}

function agentPromptOf(agent, builtin) {
  if (builtin) {
    return "";
  }
  return agent && typeof agent.system_prompt === "string"
    ? agent.system_prompt
    : "";
}

function initialOf(name) {
  const trimmed = String(name ?? "").trim();
  return trimmed.length > 0 ? trimmed.slice(0, 1).toUpperCase() : "?";
}

function maxDepthOf(agent) {
  return asNumber(agent?.max_child_depth ?? agent?.maxChildDepth, 0);
}

function canDelegateOf(agent) {
  return agent?.can_delegate === true || agent?.canDelegate === true;
}

function permissionPolicyOf(agent) {
  const raw =
    typeof agent?.permission_policy === "string" ? agent.permission_policy : "";
  return raw === "" ? "read_only" : raw;
}

function permissionLabelOf(agent, locale) {
  const raw = permissionPolicyOf(agent);
  if (raw === "auto_write") {
    return tr(locale, "Writable", "可写");
  }
  if (raw === "isolated_write") {
    return tr(
      locale,
      "Supervised → isolated_worktree",
      "Supervised → 隔离工作树 (isolated_worktree)",
    );
  }
  if (raw === "full_access") {
    return tr(locale, "Full access", "完全访问");
  }
  if (raw === "read_only") {
    return tr(locale, "Read-only", "只读");
  }
  return raw;
}

function permissionToneOf(agent) {
  const raw = permissionPolicyOf(agent);
  if (raw === "auto_write" || raw === "full_access") {
    return "success";
  }
  if (raw === "isolated_write") {
    return "warning";
  }
  return "neutral";
}

async function fetchAgentsList() {
  const result = await hostCall("host.agent_team.agents.list", {});
  const agents = extractAgents(result).filter(
    (agent) => agent && typeof agent === "object",
  );
  agentsCache = agents;
  return agents;
}

async function lookupAgent(agentId) {
  let agent = agentsCache.find((candidate) => agentIdOf(candidate) === agentId) ?? null;
  if (agent) {
    return agent;
  }
  try {
    const list = await fetchAgentsList();
    agent = list.find((candidate) => agentIdOf(candidate) === agentId) ?? null;
  } catch (error) {
    logStderr(`host.agent_team.agents.list failed: ${errorMessage(error)}`);
  }
  return agent;
}

function createAgentSession(agent) {
  const agentId = agentIdOf(agent);
  const builtin = agentIsBuiltin(agent, agentId);
  const displayName = agentDisplayNameOf(agent);
  const savedDraft = {
    provider: typeof agent.provider === "string" ? agent.provider : "",
    model: typeof agent.model === "string" ? agent.model : "",
    reasoning_effort:
      typeof agent.reasoning_effort === "string" ? agent.reasoning_effort : "",
    prefer_heterogeneous: agent.prefer_heterogeneous === true,
    display_name: displayName,
    system_prompt: agentPromptOf(agent, builtin),
  };
  return {
    agentId,
    builtin,
    agent,
    displayName,
    savedDisplayName: displayName,
    saved: { ...savedDraft },
    draft: { ...savedDraft },
  };
}

async function ensureAgentSession(agentId) {
  if (!agentId) {
    return null;
  }
  if (agentSession && agentSession.agentId === agentId) {
    return agentSession;
  }
  const agent = await lookupAgent(agentId);
  if (!agent) {
    return null;
  }
  agentSession = createAgentSession(agent);
  return agentSession;
}

function sessionCurrentDisplayName(session) {
  if (session.builtin) {
    return session.displayName || session.agentId;
  }
  const draft = String(session.draft.display_name ?? "").trim();
  return draft !== "" ? draft : session.agentId;
}

function sessionComparable(session, draft) {
  const result = {
    provider: typeof draft.provider === "string" ? draft.provider : "",
    model: typeof draft.model === "string" ? draft.model : "",
    reasoning_effort:
      typeof draft.reasoning_effort === "string" ? draft.reasoning_effort : "",
    prefer_heterogeneous: draft.prefer_heterogeneous === true,
  };
  if (!session.builtin) {
    result.display_name =
      typeof draft.display_name === "string" ? draft.display_name : "";
    result.system_prompt =
      typeof draft.system_prompt === "string" ? draft.system_prompt : "";
  }
  return result;
}

function agentSessionDirty(session) {
  return (
    JSON.stringify(sessionComparable(session, session.draft)) !==
    JSON.stringify(sessionComparable(session, session.saved))
  );
}

function applyAgentFormValues(draft, agentId, form) {
  if (!form || typeof form !== "object") {
    return;
  }
  const readString = (key) => (typeof form[key] === "string" ? form[key] : null);
  const provider = readString(`${AGENT_DETAIL_PREFIX}${agentId}-provider`);
  if (provider !== null) {
    draft.provider = provider;
  }
  const model = readString(`${AGENT_DETAIL_PREFIX}${agentId}-model`);
  if (model !== null) {
    draft.model = model;
  }
  const reasoning = readString(`${AGENT_DETAIL_PREFIX}${agentId}-reasoning`);
  if (reasoning !== null) {
    draft.reasoning_effort = reasoning;
  }
  const heterogeneousKey = `${AGENT_DETAIL_PREFIX}${agentId}-heterogeneous`;
  if (typeof form[heterogeneousKey] === "boolean") {
    draft.prefer_heterogeneous = form[heterogeneousKey];
  } else if (form[heterogeneousKey] === "true") {
    draft.prefer_heterogeneous = true;
  } else if (form[heterogeneousKey] === "false") {
    draft.prefer_heterogeneous = false;
  }
  const displayName = readString(`${AGENT_DETAIL_PREFIX}${agentId}-display-name`);
  if (displayName !== null) {
    draft.display_name = displayName;
  }
  const prompt = readString(`${AGENT_DETAIL_PREFIX}${agentId}-prompt`);
  if (prompt !== null) {
    draft.system_prompt = prompt;
  }
}

function applyAgentFieldPayload(draft, agentId, payload) {
  const fieldId = typeof payload.field_id === "string" ? payload.field_id : "";
  const value = payload.value;
  if (!fieldId) {
    return;
  }
  if (
    fieldId === `${AGENT_DETAIL_PREFIX}${agentId}-provider` &&
    typeof value === "string"
  ) {
    draft.provider = value;
  } else if (
    fieldId === `${AGENT_DETAIL_PREFIX}${agentId}-model` &&
    typeof value === "string"
  ) {
    draft.model = value;
  } else if (
    fieldId === `${AGENT_DETAIL_PREFIX}${agentId}-reasoning` &&
    typeof value === "string"
  ) {
    draft.reasoning_effort = value;
  } else if (
    fieldId === `${AGENT_DETAIL_PREFIX}${agentId}-display-name` &&
    typeof value === "string"
  ) {
    draft.display_name = value;
  } else if (
    fieldId === `${AGENT_DETAIL_PREFIX}${agentId}-prompt` &&
    typeof value === "string"
  ) {
    draft.system_prompt = value;
  } else if (fieldId === `${AGENT_DETAIL_PREFIX}${agentId}-heterogeneous`) {
    draft.prefer_heterogeneous = parseBoolValue(value, draft.prefer_heterogeneous);
  }
}

function resolveDraftFieldAgentId(payload) {
  const fieldId = typeof payload.field_id === "string" ? payload.field_id : "";
  if (fieldId) {
    for (const suffix of AGENT_DETAIL_FIELD_SUFFIXES) {
      const agentId = agentIdFromFieldId(fieldId, suffix);
      if (agentId) {
        return agentId;
      }
    }
  }
  if (agentSession) {
    return agentSession.agentId;
  }
  return null;
}

// ---------------------------------------------------------------------------
// Playbook helpers
// ---------------------------------------------------------------------------

async function fetchPlaybooksList() {
  const result = await hostCall("host.agent_team.playbooks.list", {});
  const playbooks = extractPlaybooks(result).filter(
    (playbook) => playbook && typeof playbook === "object",
  );
  playbooksCache = playbooks;
  return playbooks;
}

function playbookName(playbook, locale) {
  const id = String(playbook?.playbook_id ?? "");
  if (locale === "zh" && PLAYBOOK_ZH[id]) {
    return PLAYBOOK_ZH[id].name;
  }
  const display = playbook?.display_name;
  return typeof display === "string" && display.trim() !== "" ? display : id;
}

function playbookDescription(playbook, locale) {
  const id = String(playbook?.playbook_id ?? "");
  if (locale === "zh" && PLAYBOOK_ZH[id]) {
    return PLAYBOOK_ZH[id].description;
  }
  const description = playbook?.description;
  return typeof description === "string" ? description : "";
}

function playbookStageTitle(stage, locale) {
  const stageId = String(stage?.stage_id ?? "");
  if (locale === "zh" && STAGE_TITLES_ZH[stageId]) {
    return STAGE_TITLES_ZH[stageId];
  }
  const title = stage?.title;
  return typeof title === "string" && title.trim() !== "" ? title : stageId;
}

function playbookGateLabel(gate, locale) {
  if (gate === "human_confirm") {
    return tr(locale, "Human confirm gate", "人工确认门禁");
  }
  if (gate === "human_merge") {
    return tr(locale, "Human merge gate", "人工合并门禁");
  }
  return tr(locale, "Automatic", "自动");
}

function playbookGateTone(gate) {
  if (gate === "human_confirm" || gate === "human_merge") {
    return "warning";
  }
  return "info";
}

// ---------------------------------------------------------------------------
// Shared node builders
// ---------------------------------------------------------------------------

function buildLoadingNodes(prefix, locale) {
  return [
    child("stack", {
      id: `${prefix}-loading`,
      children: [
        child("text", {
          id: `${prefix}-loading-text`,
          text: tr(locale, "Loading…", "加载中…"),
        }),
        child("callout", {
          id: `${prefix}-loading-skeleton-1`,
          tone: "neutral",
          text: "…",
        }),
        child("callout", {
          id: `${prefix}-loading-skeleton-2`,
          tone: "neutral",
          text: "…",
        }),
      ],
    }),
  ];
}

function buildErrorCallout(id, locale, message) {
  return child("callout", {
    id,
    tone: "danger",
    label: tr(
      locale,
      "Could not load Agent Team settings",
      "无法加载 Agent Team 设置",
    ),
    text: message,
    children: [
      child("button", {
        id: `${id}-retry`,
        label: tr(locale, "Retry", "重试"),
        action_id: "agent_team.retry",
      }),
    ],
  });
}

function buildReadonlyCallout(id, locale) {
  return child("callout", {
    id,
    tone: "warning",
    label: tr(
      locale,
      "This host does not allow changing Agent Team settings",
      "当前主机不允许修改 Agent Team 设置",
    ),
    text: tr(
      locale,
      "Missing settings:own permission.",
      "缺少 settings:own 权限。",
    ),
  });
}

function buildSuccessCallout(id, locale) {
  return child("callout", {
    id,
    tone: "success",
    text: tr(locale, "Settings saved", "设置已保存"),
  });
}

function buildAgentsEmptyState(locale, writable, idPrefix) {
  return child("empty_state", {
    id: `${idPrefix}-empty`,
    icon: "users",
    label: tr(locale, "No Team Agents yet", "还没有团队 Agent"),
    text: tr(
      locale,
      "Create a custom Agent and it will show up here alongside the built-in Team Agents.",
      "创建自定义 Agent 后，会和内置团队 Agent 一起显示在这里。",
    ),
    children: [
      child("button", {
        id: `${idPrefix}-empty-create`,
        label: tr(locale, "+ New custom Agent", "+ 新建自定义 Agent"),
        action_id: "agent_team.agent.create_open",
        tone: "info",
        disabled: !writable,
      }),
    ],
  });
}

// ---------------------------------------------------------------------------
// Settings panel builders
// ---------------------------------------------------------------------------

function buildSettingsHeaderNodes(locale, writable) {
  return [
    child("row", {
      id: "agent-team-settings-header",
      children: [
        child("stack", {
          id: "agent-team-settings-header-copy",
          children: [
            child("text", {
              id: "agent-team-settings-heading",
              text: "Agent Team",
            }),
            child("text", {
              id: "agent-team-settings-description",
              text: tr(
                locale,
                "Manage Team Agents, model overrides, collaboration policies and Playbooks.",
                "管理团队 Agent、模型覆盖、协作策略与 Playbooks。",
              ),
            }),
          ],
        }),
        child("button", {
          id: "agent-team-agent-create-open",
          label: tr(locale, "+ New custom Agent", "+ 新建自定义 Agent"),
          action_id: "agent_team.agent.create_open",
          tone: "info",
          disabled: !writable,
        }),
      ],
    }),
  ];
}

function agentCardSummary(agent, locale) {
  const provider =
    typeof agent.provider === "string" && agent.provider !== ""
      ? agent.provider
      : "—";
  const model =
    typeof agent.model === "string" && agent.model !== "" ? agent.model : "—";
  const effort =
    typeof agent.reasoning_effort === "string" && agent.reasoning_effort !== ""
      ? agent.reasoning_effort
      : tr(locale, "Model default", "模型默认");
  return `${provider} · ${model} · ${effort}`;
}

function buildAgentCard(agent, locale, writable) {
  const agentId = agentIdOf(agent);
  const displayName = agentDisplayNameOf(agent);
  const builtin = agentIsBuiltin(agent, agentId);
  const badges = [
    child("badge", {
      id: `${AGENT_DETAIL_PREFIX}type-${agentId}`,
      label: builtin
        ? tr(locale, "Built-in", "内置")
        : tr(locale, "Custom", "自定义"),
      tone: builtin ? "info" : "accent",
    }),
    child("badge", {
      id: `${AGENT_DETAIL_PREFIX}permission-${agentId}`,
      label: permissionLabelOf(agent, locale),
      tone: permissionToneOf(agent),
    }),
  ];
  if (canDelegateOf(agent)) {
    badges.push(
      child("badge", {
        id: `${AGENT_DETAIL_PREFIX}delegate-${agentId}`,
        label: tr(
          locale,
          `Delegable · depth ${maxDepthOf(agent)}`,
          `可委派 · 深度 ${maxDepthOf(agent)}`,
        ),
        tone: "accent",
      }),
    );
  }
  if (!builtin) {
    const configured =
      typeof agent.system_prompt === "string" && agent.system_prompt.trim() !== "";
    badges.push(
      child("badge", {
        id: `${AGENT_DETAIL_PREFIX}prompt-status-${agentId}`,
        label: configured
          ? tr(locale, "Configured prompt", "已配置提示词")
          : tr(locale, "Default prompt", "默认提示词"),
        tone: configured ? "info" : "neutral",
      }),
    );
  }
  return child("card", {
    id: `${AGENT_DETAIL_PREFIX}${agentId}`,
    label: displayName,
    action_id: `agent_team.agent.open.${agentId}`,
    children: [
      child("row", {
        id: `${AGENT_DETAIL_PREFIX}identity-${agentId}`,
        children: [
          child("badge", {
            id: `${AGENT_DETAIL_PREFIX}avatar-${agentId}`,
            label: initialOf(displayName),
            tone: builtin ? "info" : "accent",
          }),
          child("text", {
            id: `${AGENT_DETAIL_PREFIX}id-${agentId}`,
            text: `@${agentId}`,
            monospace: true,
          }),
        ],
      }),
      child("text", {
        id: `${AGENT_DETAIL_PREFIX}summary-${agentId}`,
        text: agentCardSummary(agent, locale),
      }),
      child("row", {
        id: `${AGENT_DETAIL_PREFIX}badges-${agentId}`,
        children: [
          ...badges,
          child("text", {
            id: `${AGENT_DETAIL_PREFIX}open-hint-${agentId}`,
            text: tr(locale, "View / edit →", "查看 / 编辑 →"),
          }),
        ],
      }),
      child("switch", {
        id: `${AGENT_DETAIL_PREFIX}${agentId}-heterogeneous`,
        label: tr(
          locale,
          "Heterogeneous avoidance (Upstream + Main)",
          "异构路由避让（Upstream + Main）",
        ),
        description: tr(
          locale,
          "Avoid upstream Agent Worker and Main Session providers when routing this Agent.",
          "调度该 Agent 时避开上游 Agent Worker 与主会话使用的 Provider。",
        ),
        checked: agent.prefer_heterogeneous === true,
        on_change_action_id: "agent_team.agent.heterogeneous_changed",
        disabled: !writable,
      }),
    ],
  });
}

function buildPolicyTab(locale, writable) {
  const saved = savedPolicy;
  const effective = effectivePolicy();
  const dirty = policyDirty();
  const children = [
    child("text", {
      id: "agent-team-policy-guide",
      text: tr(
        locale,
        "Concurrency, auto-merge and feedback settings for Agent Team live here and apply immediately after saving.",
        "Agent Team 的并发、自动合并与回传设置统一在这里维护，保存后立即生效。",
      ),
    }),
    child("row", {
      id: "agent-team-policy-summary",
      children: [
        child("badge", {
          id: "agent-team-policy-summary-max-concurrency",
          label: tr(
            locale,
            `Max concurrency ${saved.max_concurrency}`,
            `最大并发 ${saved.max_concurrency}`,
          ),
          tone: "neutral",
        }),
        child("badge", {
          id: "agent-team-policy-summary-review-rounds",
          label: tr(
            locale,
            `Review rounds limit ${saved.review_rounds_limit}`,
            `评审轮次上限 ${saved.review_rounds_limit}`,
          ),
          tone: "neutral",
        }),
        child("badge", {
          id: "agent-team-policy-summary-auto-merge",
          label: tr(
            locale,
            `Auto-merge worktrees: ${onOff(locale, saved.auto_merge_if_clean === true)}`,
            `自动合并工作树：${onOff(locale, saved.auto_merge_if_clean === true)}`,
          ),
          tone: "neutral",
        }),
        child("badge", {
          id: "agent-team-policy-summary-auto-feedback",
          label: tr(
            locale,
            `Auto-feedback to main session: ${onOff(locale, saved.auto_feedback_to_lead !== false)}`,
            `自动回传主会话：${onOff(locale, saved.auto_feedback_to_lead !== false)}`,
          ),
          tone: "neutral",
        }),
      ],
    }),
    child("input", {
      id: "agent-team-policy-max-concurrency",
      label: tr(
        locale,
        "Max concurrent Agent Worker slots",
        "最大并发 Agent Worker 槽位",
      ),
      input_type: "number",
      min: 1,
      max: 16,
      step: 1,
      value: String(effective.max_concurrency),
      description: tr(
        locale,
        "Range 1–16. New workers beyond the slot limit wait in a FIFO queue.",
        "范围 1–16；超出槽位的新 Worker 自动进入 FIFO 队列等待。",
      ),
      on_change_action_id: "agent_team.policy.changed",
      disabled: !writable,
    }),
    child("input", {
      id: "agent-team-policy-review-rounds",
      label: tr(
        locale,
        "Review rounds limit per session",
        "每会话评审轮次上限（review_rounds_limit）",
      ),
      input_type: "number",
      min: 1,
      max: 10,
      step: 1,
      value: String(effective.review_rounds_limit),
      description: tr(
        locale,
        "Controls the maximum review rounds for @reviewer → @implementer follow-up loops.",
        "控制 @reviewer → @implementer 返修闭环的最大评审轮数。",
      ),
      on_change_action_id: "agent_team.policy.changed",
      disabled: !writable,
    }),
    child("switch", {
      id: "agent-team-policy-auto-merge",
      label: tr(
        locale,
        "Auto-merge clean worktrees",
        "自动合并无冲突工作树",
      ),
      description: tr(
        locale,
        "Allow the main session to merge clean isolated worktrees directly while still creating a checkpoint; conflicts always pause.",
        "允许主会话在无冲突时直接合并隔离工作树，仍创建检查点；冲突时总是暂停。",
      ),
      checked: effective.auto_merge_if_clean === true,
      on_change_action_id: "agent_team.policy.changed",
      disabled: !writable,
    }),
    child("switch", {
      id: "agent-team-policy-auto-feedback",
      label: tr(
        locale,
        "Auto-feedback Agent Worker results to the Main Session",
        "Agent Worker 完成后自动回传主会话",
      ),
      description: tr(
        locale,
        "Automatically return finished Agent Worker results to the Main Session; if the Main Session already consumed the result via agent_team_wait, the redundant wake is suppressed.",
        "Agent Worker 完成后自动把结果回传主会话；若主会话已在 agent_team_wait 中消费结果，将自动去重避免重复唤醒。",
      ),
      checked: effective.auto_feedback_to_lead !== false,
      on_change_action_id: "agent_team.policy.changed",
      disabled: !writable,
    }),
  ];
  if (dirty) {
    children.push(
      child("text", {
        id: "agent-team-policy-unsaved",
        text: tr(locale, "Unsaved changes", "有未保存修改"),
      }),
    );
  }
  children.push(
    child("row", {
      id: "agent-team-policy-actions",
      children: [
        child("button", {
          id: "agent-team-policy-save",
          label: tr(locale, "Save policy", "保存策略"),
          action_id: "agent_team.policy.save",
          tone: "info",
          disabled: !writable || !dirty,
        }),
      ],
    }),
  );
  return child("stack", {
    id: "agent-team-policy-tab",
    value: "policy",
    children,
  });
}

function buildPlaybookCard(playbook, locale) {
  const playbookId = String(playbook.playbook_id ?? "");
  const stages = Array.isArray(playbook.stages) ? playbook.stages : [];
  const stageNodes = stages.map((stage, index) => {
    const stageId = String(stage?.stage_id ?? `stage-${index + 1}`);
    const agentId =
      typeof stage?.agent_id === "string" && stage.agent_id !== ""
        ? stage.agent_id
        : null;
    const stageTitle = playbookStageTitle(stage, locale);
    const gate = String(stage?.gate ?? "automatic");
    const agentPart = agentId ? `@${agentId} ` : "";
    return child("row", {
      id: `agent-team-playbook-${playbookId}-stage-${stageId}`,
      children: [
        child("badge", {
          id: `agent-team-playbook-${playbookId}-stage-${stageId}-index`,
          label: String(index + 1),
          tone: "neutral",
        }),
        child("text", {
          id: `agent-team-playbook-${playbookId}-stage-${stageId}-title`,
          text: `${agentPart}${stageTitle}`,
        }),
        child("badge", {
          id: `agent-team-playbook-${playbookId}-stage-${stageId}-gate`,
          label: playbookGateLabel(gate, locale),
          tone: playbookGateTone(gate),
        }),
      ],
    });
  });
  const children = [
    child("row", {
      id: `agent-team-playbook-${playbookId}-badges`,
      children: [
        child("badge", {
          id: `agent-team-playbook-${playbookId}-token`,
          label: `@${playbookId}`,
          tone: "warning",
        }),
        child("badge", {
          id: `agent-team-playbook-${playbookId}-type`,
          label: playbook.builtin === false
            ? tr(locale, "Custom", "自定义")
            : tr(locale, "Built-in", "内置"),
          tone: playbook.builtin === false ? "accent" : "info",
        }),
      ],
    }),
    child("text", {
      id: `agent-team-playbook-${playbookId}-description`,
      text: playbookDescription(playbook, locale),
    }),
    child("stack", {
      id: `agent-team-playbook-${playbookId}-stages`,
      children: stageNodes,
    }),
    child("text", {
      id: `agent-team-playbook-${playbookId}-gate-note`,
      text: tr(
        locale,
        "Automatic stages advance in order; human confirm and human merge gates pause until the Main Session confirms.",
        "自动阶段按顺序推进；人工确认与人工合并门禁会暂停，等待主会话确认。",
      ),
    }),
  ];
  return child("card", {
    id: `agent-team-playbook-${playbookId}`,
    label: playbookName(playbook, locale),
    children,
  });
}

function buildPlaybooksTab(locale, playbooks) {
  const children = [
    child("text", {
      id: "agent-team-playbooks-guide",
      text: tr(
        locale,
        "Built-in Playbooks orchestrate Team Agents through explicit stages and human gates; mention them with @ in the Composer.",
        "内置 Playbooks 通过明确阶段与人工门禁编排团队 Agent；可在 Composer 中使用 @ 唤起。",
      ),
    }),
  ];
  if (playbooks.length === 0) {
    children.push(
      child("empty_state", {
        id: "agent-team-playbooks-empty",
        icon: "workflow",
        label: tr(locale, "No Playbooks available", "暂无可用 Playbook"),
        text: tr(
          locale,
          "The host did not report any Playbook definitions.",
          "宿主未返回任何 Playbook 定义。",
        ),
      }),
    );
  } else {
    children.push(
      child("stack", {
        id: "agent-team-playbooks-list",
        children: playbooks.map((playbook) => buildPlaybookCard(playbook, locale)),
      }),
    );
  }
  return child("stack", {
    id: "agent-team-playbooks-tab",
    value: "playbooks",
    children,
  });
}

async function renderSettingsNodes(context) {
  const locale = localeFromContext(context);
  const writable = isWritable(context);
  const state = simulateStateOf(context);
  const headerNodes = buildSettingsHeaderNodes(locale, writable);
  const makeRoot = (children) => [
    child("stack", { id: "agent-team-settings-root", children }),
  ];

  if (state === "loading") {
    return makeRoot([
      ...headerNodes,
      ...buildLoadingNodes("agent-team-settings", locale),
    ]);
  }
  if (state === "error") {
    return makeRoot([
      ...headerNodes,
      buildErrorCallout(
        "agent-team-settings-error",
        locale,
        simulatedErrorMessage(context, locale),
      ),
    ]);
  }

  let agents = [];
  let playbooks = [];
  let loadError = null;
  try {
    await refreshProviders();
    agents = await fetchAgentsList();
    playbooks = await fetchPlaybooksList();
    await loadGlobalPolicy();
  } catch (error) {
    loadError = error;
  }
  if (loadError !== null) {
    return makeRoot([
      ...headerNodes,
      buildErrorCallout(
        "agent-team-settings-error",
        locale,
        errorMessage(loadError),
      ),
    ]);
  }
  if (state === "empty") {
    agents = [];
  }

  const topNodes = [];
  if (!writable) {
    topNodes.push(buildReadonlyCallout("agent-team-settings-readonly", locale));
  }
  if (successBanner || state === "success") {
    topNodes.push(buildSuccessCallout("agent-team-settings-success", locale));
  }

  const guide = child("text", {
    id: "agent-team-agents-guide",
    text: tr(
      locale,
      "Built-in and custom Team Agents are shown together; click any card to view details and edit in a dialog.",
      "内置与自定义团队 Agent 统一展示；点击任意卡片，在弹窗中查看详情并编辑。",
    ),
  });
  const permissionNote = child("text", {
    id: "agent-team-agents-permission-note",
    text: tr(
      locale,
      "Permission matrix: Team Agents inherit the Main Session permission mode; @scout and @reviewer default to read-only under Supervised, @implementer defaults to Supervised → isolated_worktree, and merging requires confirmation.",
      "权限矩阵：团队 Agent 默认继承主会话权限模式；@scout 与 @reviewer 在 Supervised 下默认只读，@implementer 在 Supervised 模式下默认使用 isolated_worktree 在隔离工作树写入，合并前需人工确认。",
    ),
  });
  const heterogeneousNote = child("text", {
    id: "agent-team-agents-heterogeneous-note",
    text: tr(
      locale,
      "Heterogeneous avoidance switches away from Upstream Agent Worker and Main Session providers when a healthy alternative exists.",
      "异构路由避让开启后，将避开上游 Agent Worker 与主会话所用的 Provider；无可用备选时降级为默认 Provider。",
    ),
  });
  const policyTab = buildPolicyTab(locale, writable);
  const playbooksTab = buildPlaybooksTab(locale, playbooks);
  const agentsEmpty = agents.length === 0;

  const buildTabs = (cards, warningNodes) => {
    const agentsChildren = [guide, permissionNote, heterogeneousNote];
    if (agentsEmpty) {
      agentsChildren.push(
        buildAgentsEmptyState(locale, writable, "agent-team-agents"),
      );
    } else {
      agentsChildren.push(
        child("grid", {
          id: "agent-team-agents-grid",
          columns: 3,
          children: [...cards, ...warningNodes],
        }),
      );
    }
    const agentsTab = child("stack", {
      id: "agent-team-agents-tab",
      value: "agents",
      children: agentsChildren,
    });
    return child("tabs", {
      id: "agent-team-settings-tabs",
      label: "Agent Team",
      value: normalizeTab(activeTab),
      options: [
        {
          value: "agents",
          label: tr(
            locale,
            `Team Agents (${agents.length})`,
            `团队 Agent (${agents.length})`,
          ),
        },
        {
          value: "policy",
          label: tr(locale, "Collaboration Policy", "协作策略"),
        },
        {
          value: "playbooks",
          label: `Playbooks (${playbooks.length})`,
        },
      ],
      on_change_action_id: "agent_team.tab.changed",
      children: [agentsTab, policyTab, playbooksTab],
    });
  };

  if (agentsEmpty) {
    return makeRoot([...headerNodes, ...topNodes, buildTabs([], [])]);
  }

  const baseTree = makeRoot([...headerNodes, ...topNodes, buildTabs([], [])]);
  let used = countTreeNodes(baseTree);
  const entries = [];
  for (let index = 0; index < agents.length; index += 1) {
    const agent = agents[index];
    const agentId = agentIdOf(agent);
    if (!agentId) {
      continue;
    }
    const card = buildAgentCard(agent, locale, writable);
    entries.push({
      index,
      card,
      nodes: uiNodeCount(card),
      custom: !agentIsBuiltin(agent, agentId),
    });
  }
  let available = UI_NODE_BUDGET - used;
  let selected = entries;
  if (entries.reduce((sum, entry) => sum + entry.nodes, 0) > available) {
    selected = [];
    const prioritized = [
      ...entries.filter((entry) => entry.custom),
      ...entries.filter((entry) => !entry.custom),
    ];
    for (const entry of prioritized) {
      if (entry.nodes > available) {
        continue;
      }
      selected.push(entry);
      available -= entry.nodes;
    }
    selected.sort((left, right) => left.index - right.index);
  }
  const omitted = entries.length - selected.length;
  const cards = selected.map((entry) => entry.card);
  const warningNodes =
    omitted > 0
      ? [
          child("callout", {
            id: "agent-team-agents-truncated",
            tone: "warning",
            label: tr(locale, "More Team Agents hidden", "更多团队 Agent 已隐藏"),
            text: tr(
              locale,
              `${omitted} additional Agent(s) are omitted to stay within the host UI node limit.`,
              `为满足宿主 UI 节点上限，已省略 ${omitted} 个 Agent。`,
            ),
          }),
        ]
      : [];
  return makeRoot([
    ...headerNodes,
    ...topNodes,
    buildTabs(cards, warningNodes),
  ]);
}

// ---------------------------------------------------------------------------
// Dialog builders
// ---------------------------------------------------------------------------

function buildAgentDialogHeader(session, locale) {
  const agentId = session.agentId;
  const builtin = session.builtin;
  const displayName = sessionCurrentDisplayName(session);
  const badges = [
    child("badge", {
      id: `agent-team-agent-dialog-type-${agentId}`,
      label: builtin
        ? tr(locale, "Built-in", "内置")
        : tr(locale, "Custom", "自定义"),
      tone: builtin ? "info" : "accent",
    }),
    child("badge", {
      id: `agent-team-agent-dialog-permission-${agentId}`,
      label: permissionLabelOf(session.agent, locale),
      tone: permissionToneOf(session.agent),
    }),
  ];
  if (canDelegateOf(session.agent)) {
    badges.push(
      child("badge", {
        id: `agent-team-agent-dialog-delegate-${agentId}`,
        label: tr(
          locale,
          `Delegable · depth ${maxDepthOf(session.agent)}`,
          `可委派 · 深度 ${maxDepthOf(session.agent)}`,
        ),
        tone: "accent",
      }),
    );
  }
  return child("row", {
    id: `agent-team-agent-dialog-header-${agentId}`,
    children: [
      child("badge", {
        id: `agent-team-agent-dialog-avatar-${agentId}`,
        label: initialOf(displayName),
        tone: builtin ? "info" : "accent",
      }),
      child("stack", {
        id: `agent-team-agent-dialog-identity-${agentId}`,
        children: [
          child("text", {
            id: `agent-team-agent-dialog-name-${agentId}`,
            text: displayName,
          }),
          child("text", {
            id: `agent-team-agent-dialog-agent-id-${agentId}`,
            text: `@${agentId}`,
            monospace: true,
          }),
        ],
      }),
      ...badges,
      child("button", {
        id: `agent-team-agent-dialog-close-${agentId}`,
        label: tr(locale, "Close", "关闭"),
        action_id: "agent_team.dialog.close",
      }),
    ],
  });
}

function buildAgentDetailDialog(session, context) {
  const locale = localeFromContext(context);
  const writable = isWritable(context);
  const agentId = session.agentId;
  const builtin = session.builtin;
  const draft = session.draft;
  const dirty = agentSessionDirty(session);
  const fieldDisabled = !writable;

  const bodyChildren = [buildAgentDialogHeader(session, locale)];

  bodyChildren.push(
    child("select", {
      id: `${AGENT_DETAIL_PREFIX}${agentId}-provider`,
      label: tr(locale, "Provider", "Provider"),
      value: draft.provider ?? "",
      options: providerOptionsFor(draft.provider ?? ""),
      on_change_action_id: "agent_team.agent.provider_changed",
      disabled: fieldDisabled,
    }),
  );
  bodyChildren.push(
    child("select", {
      id: `${AGENT_DETAIL_PREFIX}${agentId}-model`,
      label: tr(locale, "Model", "模型"),
      value: draft.model ?? "",
      options: modelOptionsFor(draft.provider ?? ""),
      allow_custom: true,
      custom_placeholder: tr(locale, "Enter a model id", "输入模型 ID"),
      on_change_action_id: "agent_team.agent.model_changed",
      disabled: fieldDisabled,
    }),
  );
  bodyChildren.push(
    child("select", {
      id: `${AGENT_DETAIL_PREFIX}${agentId}-reasoning`,
      label: tr(locale, "Reasoning effort", "推理强度"),
      value: draft.reasoning_effort ?? "",
      options: effortOptionsFor(locale, draft.reasoning_effort ?? ""),
      on_change_action_id: "agent_team.agent.draft_changed",
      disabled: fieldDisabled,
    }),
  );
  bodyChildren.push(
    child("switch", {
      id: `${AGENT_DETAIL_PREFIX}${agentId}-heterogeneous`,
      label: tr(
        locale,
        "Heterogeneous avoidance (Upstream + Main)",
        "异构路由避让（Upstream + Main）",
      ),
      description: tr(
        locale,
        "Avoid upstream Agent Worker and Main Session providers; degrade to the configured provider when no healthy alternative exists.",
        "避开上游 Agent Worker 与主会话使用的 Provider；无可用备选时降级为默认 Provider。",
      ),
      checked: draft.prefer_heterogeneous === true,
      on_change_action_id: "agent_team.agent.draft_changed",
      disabled: fieldDisabled,
    }),
  );

  if (!builtin) {
    bodyChildren.push(
      child("input", {
        id: `${AGENT_DETAIL_PREFIX}${agentId}-display-name`,
        label: tr(locale, "Display name", "显示名称"),
        value: draft.display_name ?? "",
        on_change_action_id: "agent_team.agent.draft_changed",
        disabled: fieldDisabled,
      }),
    );
    bodyChildren.push(
      child("section", {
        id: `${AGENT_DETAIL_PREFIX}${agentId}-prompt-section`,
        label: tr(locale, "System prompt", "系统提示词"),
        children: [
          child("textarea", {
            id: `${AGENT_DETAIL_PREFIX}${agentId}-prompt`,
            rows: 6,
            value: draft.system_prompt ?? "",
            on_change_action_id: "agent_team.agent.draft_changed",
            disabled: fieldDisabled,
          }),
          child("row", {
            id: `${AGENT_DETAIL_PREFIX}${agentId}-prompt-actions`,
            children: [
              child("button", {
                id: `agent-team-agent-preview-${agentId}`,
                label: tr(locale, "Preview prompt", "预览提示词"),
                action_id: "agent_team.agent.preview",
                disabled: fieldDisabled,
              }),
            ],
          }),
          child("text", {
            id: `${AGENT_DETAIL_PREFIX}${agentId}-prompt-hint`,
            text: tr(
              locale,
              "Leave blank to use the default custom Agent prompt; preview the effective prompt before saving.",
              "留空时使用默认自定义 Agent 提示词；保存前可先预览生效内容。",
            ),
          }),
        ],
      }),
    );
  } else {
    bodyChildren.push(
      child("text", {
        id: `${AGENT_DETAIL_PREFIX}${agentId}-builtin-prompt-note`,
        text: tr(
          locale,
          "This built-in Agent prompt is maintained once in host core and cannot be edited here.",
          "该内置 Agent 的提示词由宿主核心统一维护，此处不可编辑。",
        ),
      }),
    );
  }

  const footerChildren = [];
  if (builtin) {
    footerChildren.push(
      child("button", {
        id: `agent-team-agent-reset-${agentId}`,
        label: tr(locale, "Reset to default", "重置为默认"),
        action_id: "agent_team.agent.reset_default",
        disabled: fieldDisabled,
      }),
    );
  } else {
    footerChildren.push(
      child("button", {
        id: `agent-team-agent-delete-${agentId}`,
        label: tr(locale, "Delete", "删除"),
        tone: "danger",
        action_id: "agent_team.agent.delete_open",
        disabled: fieldDisabled,
      }),
    );
    footerChildren.push(
      child("button", {
        id: `agent-team-agent-undo-${agentId}`,
        label: tr(locale, "Undo changes", "撤销修改"),
        action_id: "agent_team.agent.undo",
        disabled: fieldDisabled || !dirty,
      }),
    );
  }
  footerChildren.push(
    child("button", {
      id: `agent-team-agent-cancel-${agentId}`,
      label: tr(locale, "Cancel", "取消"),
      action_id: "agent_team.dialog.close",
    }),
  );
  footerChildren.push(
    child("button", {
      id: `agent-team-agent-save-${agentId}`,
      label: tr(locale, "Save", "保存"),
      action_id: "agent_team.agent.save",
      tone: "info",
      disabled: fieldDisabled || !dirty,
    }),
  );
  bodyChildren.push(
    child("row", {
      id: `agent-team-agent-dialog-actions-${agentId}`,
      children: footerChildren,
    }),
  );

  return {
    id: `agent-team-agent-dialog-${agentId}`,
    title: sessionCurrentDisplayName(session),
    description: `@${agentId}`,
    size: builtin ? "xl" : "lg",
    nodes: [
      child("stack", {
        id: `agent-team-agent-dialog-body-${agentId}`,
        children: bodyChildren,
      }),
    ],
  };
}

function buildPreviewDialog(data, locale, agentId) {
  return {
    id: `agent-team-preview-${agentId}`,
    title: tr(locale, "Prompt preview", "提示词预览"),
    description: `@${agentId}`,
    size: "lg",
    nodes: [
      child("section", {
        id: `agent-team-preview-guardrails-${agentId}`,
        label: tr(
          locale,
          "Host guardrails (read-only)",
          "宿主护栏（只读）",
        ),
        children: [
          child("code", {
            id: `agent-team-preview-guardrails-code-${agentId}`,
            text: data.host_guardrails,
          }),
        ],
      }),
      child("section", {
        id: `agent-team-preview-agent-${agentId}`,
        label: tr(locale, "Effective agent prompt", "生效 Agent 提示词"),
        children: [
          child("code", {
            id: `agent-team-preview-agent-code-${agentId}`,
            text: data.effective_agent_prompt,
          }),
        ],
      }),
      child("section", {
        id: `agent-team-preview-composed-${agentId}`,
        label: tr(locale, "Composed prompt", "组合后的提示词"),
        children: [
          child("code", {
            id: "agent-team-composed-prompt",
            text: data.composed_prompt,
          }),
        ],
      }),
      child("row", {
        id: `agent-team-preview-actions-${agentId}`,
        children: [
          child("button", {
            id: "agent-team-preview-back",
            label: tr(locale, "Back to edit", "返回编辑"),
            action_id: "agent_team.agent.preview_back",
          }),
          child("button", {
            id: "agent-team-preview-close",
            label: tr(locale, "Close", "关闭"),
            action_id: "agent_team.dialog.close",
          }),
        ],
      }),
    ],
  };
}

function buildDeleteConfirmDialog(session, locale) {
  const agentId = session.agentId;
  const displayName = session.savedDisplayName || agentId;
  return {
    id: `agent-team-delete-dialog-${agentId}`,
    title: tr(locale, "Delete custom Agent?", "删除自定义 Agent？"),
    description: tr(
      locale,
      `Delete "${displayName}"? This cannot be undone, and @${agentId} mentions will stop working.`,
      `删除「${displayName}」？此操作不可撤销，且 @${agentId} 提及将失效。`,
    ),
    nodes: [
      child("row", {
        id: `agent-team-delete-actions-${agentId}`,
        children: [
          child("button", {
            id: "agent-team-delete-cancel",
            label: tr(locale, "Cancel", "取消"),
            action_id: "agent_team.agent.delete_cancel",
          }),
          child("button", {
            id: "agent-team-delete-confirm",
            label: tr(locale, "Delete", "删除"),
            tone: "danger",
            action_id: "agent_team.agent.delete_confirm",
          }),
        ],
      }),
    ],
  };
}

function defaultCreateValues() {
  const selection = defaultAgentModelSelection();
  return {
    "agent-team-create-agent-id": "",
    "agent-team-create-display-name": "",
    "agent-team-create-provider": selection.provider,
    "agent-team-create-model": selection.model,
    "agent-team-create-effort": selection.reasoning_effort,
    "agent-team-create-system-prompt": "",
  };
}

function buildCreateDialog(values, errors, locale, writable) {
  const providerId = values["agent-team-create-provider"] ?? "";
  const agentIdError = errors && errors.agentId ? errors.agentId : null;
  const generalError = errors && errors.general ? errors.general : null;
  const disabled = !writable;
  const nodes = [
    child("input", {
      id: "agent-team-create-agent-id",
      label: tr(locale, "Agent ID *", "Agent ID *"),
      required: true,
      value: values["agent-team-create-agent-id"] ?? "",
      placeholder: tr(
        locale,
        "2–32 lowercase letters, digits, _ or -",
        "2–32 位小写字母、数字、下划线或连字符",
      ),
      error: agentIdError ?? undefined,
      on_change_action_id: "agent_team.agent.create_draft_changed",
      disabled,
    }),
    child("input", {
      id: "agent-team-create-display-name",
      label: tr(locale, "Display name", "显示名称"),
      value: values["agent-team-create-display-name"] ?? "",
      placeholder: tr(locale, "Defaults to agent_id", "默认为 agent_id"),
      on_change_action_id: "agent_team.agent.create_draft_changed",
      disabled,
    }),
    child("select", {
      id: "agent-team-create-provider",
      label: tr(locale, "Provider", "Provider"),
      value: providerId,
      options: providerOptionsFor(providerId),
      on_change_action_id: "agent_team.agent.create_provider_changed",
      disabled,
    }),
    child("select", {
      id: "agent-team-create-model",
      label: tr(locale, "Model", "模型"),
      value: values["agent-team-create-model"] ?? "",
      options: modelOptionsFor(providerId),
      allow_custom: true,
      custom_placeholder: tr(locale, "Enter a model id", "输入模型 ID"),
      on_change_action_id: "agent_team.agent.create_model_changed",
      disabled,
    }),
    child("select", {
      id: "agent-team-create-effort",
      label: tr(locale, "Reasoning effort", "推理强度"),
      value: values["agent-team-create-effort"] ?? "",
      options: effortOptionsFor(locale, values["agent-team-create-effort"] ?? ""),
      on_change_action_id: "agent_team.agent.create_draft_changed",
      disabled,
    }),
    child("textarea", {
      id: "agent-team-create-system-prompt",
      label: tr(locale, "System prompt", "系统提示词"),
      rows: 6,
      value: values["agent-team-create-system-prompt"] ?? "",
      on_change_action_id: "agent_team.agent.create_draft_changed",
      disabled,
    }),
  ];
  if (generalError) {
    nodes.push(
      child("callout", {
        id: "agent-team-create-error",
        tone: "danger",
        text: generalError,
      }),
    );
  }
  nodes.push(
    child("row", {
      id: "agent-team-create-actions",
      children: [
        child("button", {
          id: "agent-team-create-cancel",
          label: tr(locale, "Cancel", "取消"),
          action_id: "agent_team.agent.create_cancel",
        }),
        child("button", {
          id: "agent-team-create-submit",
          label: tr(locale, "Create Agent", "创建 Agent"),
          action_id: "agent_team.agent.create_submit",
          tone: "info",
          disabled,
        }),
      ],
    }),
  );
  return {
    id: "agent-team-create-agent",
    title: tr(locale, "New custom Agent", "新建自定义 Agent"),
    description: tr(
      locale,
      "Create a custom Agent with its own model and prompt.",
      "创建带独立模型与提示词的自定义 Agent。",
    ),
    size: "lg",
    nodes,
  };
}

// ---------------------------------------------------------------------------
// Overview panel builders
// ---------------------------------------------------------------------------

function buildOverviewHeader(locale, writable, subtitle) {
  return [
    child("row", {
      id: "agent-team-overview-header",
      children: [
        child("stack", {
          id: "agent-team-overview-heading",
          children: [
            child("text", {
              id: "agent-team-overview-title",
              text: "Agent Team",
            }),
            child("text", {
              id: "agent-team-overview-subtitle",
              text: subtitle,
            }),
          ],
        }),
        child("button", {
          id: "agent-team-overview-refresh",
          label: tr(locale, "Refresh", "刷新"),
          action_id: "agent-team.refresh_agents",
          disabled: !writable,
        }),
        child("button", {
          id: "agent-team-overview-open-settings",
          label: tr(locale, "Open settings", "打开设置"),
          action_id: "agent-team.open_settings",
          tone: "info",
        }),
      ],
    }),
  ];
}

function buildOverviewPolicyCard(locale, writable, policy) {
  return child("card", {
    id: "agent-team-overview-policy",
    label: tr(locale, "Collaboration Policy", "协作策略"),
    children: [
      child("row", {
        id: "agent-team-overview-policy-actions",
        children: [
          child("button", {
            id: "agent-team-overview-edit-policy",
            label: tr(locale, "Edit policy →", "编辑策略 →"),
            action_id: "agent-team.edit_policy",
            tone: "info",
            disabled: !writable,
          }),
        ],
      }),
      child("grid", {
        id: "agent-team-overview-policy-stats",
        columns: 2,
        children: [
          child("kv", {
            id: "agent-team-overview-stat-max-concurrency",
            label: tr(locale, "Max concurrency", "最大并发"),
            value: String(policy.max_concurrency),
          }),
          child("kv", {
            id: "agent-team-overview-stat-review-rounds",
            label: tr(locale, "Review rounds limit", "评审轮次上限"),
            value: String(policy.review_rounds_limit),
          }),
          child("kv", {
            id: "agent-team-overview-stat-auto-merge",
            label: tr(locale, "Auto-merge worktrees", "自动合并工作树"),
            value: onOff(locale, policy.auto_merge_if_clean === true),
          }),
          child("kv", {
            id: "agent-team-overview-stat-auto-feedback",
            label: tr(locale, "Auto-feedback to main session", "自动回传主会话"),
            value: onOff(locale, policy.auto_feedback_to_lead !== false),
          }),
        ],
      }),
    ],
  });
}

function buildOverviewAgentRow(agent, locale) {
  const agentId = agentIdOf(agent);
  const displayName = agentDisplayNameOf(agent);
  const builtin = agentIsBuiltin(agent, agentId);
  const model =
    typeof agent.model === "string" && agent.model !== "" ? agent.model : "—";
  const effort =
    typeof agent.reasoning_effort === "string" && agent.reasoning_effort !== ""
      ? agent.reasoning_effort
      : tr(locale, "Model default", "模型默认");
  const badges = [
    child("badge", {
      id: `agent-team-overview-agent-type-${agentId}`,
      label: builtin
        ? tr(locale, "Built-in", "内置")
        : tr(locale, "Custom", "自定义"),
      tone: builtin ? "info" : "accent",
    }),
    child("badge", {
      id: `agent-team-overview-agent-permission-${agentId}`,
      label: permissionLabelOf(agent, locale),
      tone: permissionToneOf(agent),
    }),
  ];
  if (canDelegateOf(agent)) {
    badges.push(
      child("badge", {
        id: `agent-team-overview-agent-delegate-${agentId}`,
        label: tr(
          locale,
          `Delegable · depth ${maxDepthOf(agent)}`,
          `可委派 · 深度 ${maxDepthOf(agent)}`,
        ),
        tone: "accent",
      }),
    );
  }
  if (agent.prefer_heterogeneous === true) {
    badges.push(
      child("badge", {
        id: `agent-team-overview-agent-heterogeneous-${agentId}`,
        label: tr(
          locale,
          "Heterogeneous · Upstream + Main",
          "异构避让 · Upstream + Main",
        ),
        tone: "info",
      }),
    );
  }
  return child("row", {
    id: `agent-team-overview-agent-${agentId}`,
    children: [
      child("badge", {
        id: `agent-team-overview-agent-avatar-${agentId}`,
        label: initialOf(displayName),
        tone: builtin ? "info" : "accent",
      }),
      child("text", {
        id: `agent-team-overview-agent-name-${agentId}`,
        text: displayName,
      }),
      child("text", {
        id: `agent-team-overview-agent-model-${agentId}`,
        text: `${model} · ${effort}`,
      }),
      ...badges,
    ],
  });
}

async function buildOverview(context) {
  const locale = localeFromContext(context);
  const writable = isWritable(context);
  const state = simulateStateOf(context);
  const fallbackSubtitle = tr(
    locale,
    "Global collaboration policy and Team Agents",
    "全局协作策略与团队 Agent 列表",
  );

  if (state === "loading") {
    return {
      error: null,
      nodes: [
        child("stack", {
          id: "agent-team-overview-root",
          children: [
            ...buildOverviewHeader(locale, writable, fallbackSubtitle),
            ...buildLoadingNodes("agent-team-overview", locale),
          ],
        }),
      ],
    };
  }
  if (state === "error") {
    const message = simulatedErrorMessage(context, locale);
    return {
      error: new Error(message),
      nodes: [
        child("stack", {
          id: "agent-team-overview-root",
          children: [
            ...buildOverviewHeader(locale, writable, fallbackSubtitle),
            buildErrorCallout("agent-team-overview-error", locale, message),
          ],
        }),
      ],
    };
  }

  let agents = [];
  let loadError = null;
  try {
    agents = await fetchAgentsList();
    await loadGlobalPolicy();
  } catch (error) {
    loadError = error;
  }
  if (loadError !== null) {
    const message = errorMessage(loadError);
    return {
      error: loadError,
      nodes: [
        child("stack", {
          id: "agent-team-overview-root",
          children: [
            ...buildOverviewHeader(locale, writable, fallbackSubtitle),
            buildErrorCallout("agent-team-overview-error", locale, message),
          ],
        }),
      ],
    };
  }
  if (state === "empty") {
    agents = [];
  }

  const policy = { ...savedPolicy };
  const subtitle = tr(
    locale,
    `${agents.length} Team Agents · Max concurrency ${policy.max_concurrency} · Review rounds limit ${policy.review_rounds_limit}`,
    `${agents.length} 个团队 Agent · 最大并发 ${policy.max_concurrency} · 评审轮次上限 ${policy.review_rounds_limit}`,
  );
  const header = buildOverviewHeader(locale, writable, subtitle);
  const topNodes = [];
  if (!writable) {
    topNodes.push(buildReadonlyCallout("agent-team-overview-readonly", locale));
  }
  if (successBanner || state === "success") {
    topNodes.push(buildSuccessCallout("agent-team-overview-success", locale));
  }
  const policyCard = buildOverviewPolicyCard(locale, writable, policy);
  const footer = child("text", {
    id: "agent-team-overview-footer",
    text: tr(
      locale,
      "This overview only summarizes Team Agents and the global collaboration policy; open settings to edit.",
      "概览仅展示团队 Agent 与全局协作策略摘要，如需编辑请打开设置。",
    ),
  });

  const agentsEmpty = agents.length === 0;
  const buildAgentsSection = (rows, warningNodes) =>
    child("section", {
      id: "agent-team-overview-agents",
      label: tr(
        locale,
        `Team Agents (${agents.length})`,
        `团队 Agent (${agents.length})`,
      ),
      children: agentsEmpty
        ? [buildAgentsEmptyState(locale, writable, "agent-team-overview-agents")]
        : [
            child("stack", {
              id: "agent-team-overview-agents-list",
              children: [...rows, ...warningNodes],
            }),
          ],
    });

  if (agentsEmpty) {
    return {
      error: null,
      nodes: [
        child("stack", {
          id: "agent-team-overview-root",
          children: [
            ...header,
            ...topNodes,
            policyCard,
            buildAgentsSection([], []),
            footer,
          ],
        }),
      ],
    };
  }

  const baseNodes = [
    child("stack", {
      id: "agent-team-overview-root",
      children: [
        ...header,
        ...topNodes,
        policyCard,
        buildAgentsSection([], []),
        footer,
      ],
    }),
  ];
  let used = countTreeNodes(baseNodes);
  const entries = [];
  for (let index = 0; index < agents.length; index += 1) {
    const agent = agents[index];
    const agentId = agentIdOf(agent);
    if (!agentId) {
      continue;
    }
    const row = buildOverviewAgentRow(agent, locale);
    entries.push({
      index,
      row,
      nodes: uiNodeCount(row),
      custom: !agentIsBuiltin(agent, agentId),
    });
  }
  let available = UI_NODE_BUDGET - used;
  let selected = entries;
  if (entries.reduce((sum, entry) => sum + entry.nodes, 0) > available) {
    selected = [];
    const prioritized = [
      ...entries.filter((entry) => entry.custom),
      ...entries.filter((entry) => !entry.custom),
    ];
    for (const entry of prioritized) {
      if (entry.nodes > available) {
        continue;
      }
      selected.push(entry);
      available -= entry.nodes;
    }
    selected.sort((left, right) => left.index - right.index);
  }
  const omitted = entries.length - selected.length;
  const rows = selected.map((entry) => entry.row);
  const warningNodes =
    omitted > 0
      ? [
          child("callout", {
            id: "agent-team-overview-agents-truncated",
            tone: "warning",
            text: tr(
              locale,
              `${omitted} additional Agent(s) are omitted to stay within the host UI node limit.`,
              `为满足宿主 UI 节点上限，已省略 ${omitted} 个 Agent。`,
            ),
          }),
        ]
      : [];
  return {
    error: null,
    nodes: [
      child("stack", {
        id: "agent-team-overview-root",
        children: [
          ...header,
          ...topNodes,
          policyCard,
          buildAgentsSection(rows, warningNodes),
          footer,
        ],
      }),
    ],
  };
}

// ---------------------------------------------------------------------------
// Create dialog handlers (shared between settings and overview)
// ---------------------------------------------------------------------------

function mergeCreateForm(payload) {
  const form = payloadValues(payload);
  const base = createSession
    ? { ...createSession.values }
    : defaultCreateValues();
  for (const fieldId of CREATE_FIELD_IDS) {
    const raw = form[fieldId];
    if (typeof raw === "string") {
      base[fieldId] = raw;
    } else if (typeof raw === "boolean") {
      base[fieldId] = raw ? "true" : "false";
    } else if (typeof raw === "number") {
      base[fieldId] = String(raw);
    }
  }
  const fieldId = typeof payload.field_id === "string" ? payload.field_id : "";
  if (fieldId && CREATE_FIELD_IDS.includes(fieldId)) {
    const raw = payload.value;
    if (typeof raw === "string") {
      base[fieldId] = raw;
    } else if (typeof raw === "boolean") {
      base[fieldId] = raw ? "true" : "false";
    } else if (typeof raw === "number") {
      base[fieldId] = String(raw);
    }
  }
  return base;
}

async function handleCreateOpen(context, panelId) {
  const locale = localeFromContext(context);
  if (!isWritable(context)) {
    return { ok: false, message: noPermissionMessage(locale) };
  }
  await refreshProviders();
  createSession = {
    values: defaultCreateValues(),
    errors: {},
    originPanel: panelId,
  };
  agentSession = null;
  return {
    ok: true,
    dialog: buildCreateDialog(createSession.values, {}, locale, true),
  };
}

async function handleCreateFieldChange(actionId, context, payload) {
  const locale = localeFromContext(context);
  if (!isWritable(context)) {
    return { ok: false, message: noPermissionMessage(locale) };
  }
  const originPanel = createSession?.originPanel ?? "agent-team-settings";
  const next = mergeCreateForm(payload);
  if (
    createSession &&
    Object.keys(createSession.errors ?? {}).length > 0 &&
    CREATE_FIELD_IDS.every(
      (fieldId) =>
        String(next[fieldId] ?? "") ===
        String(createSession.values?.[fieldId] ?? ""),
    )
  ) {
    return {
      ok: true,
      dialog: buildCreateDialog(
        createSession.values,
        createSession.errors,
        locale,
        true,
      ),
    };
  }
  if (actionId === "agent_team.agent.create_provider_changed") {
    const providerId = String(next["agent-team-create-provider"] ?? "").trim();
    if (providersCache.length === 0) {
      await refreshProviders();
    }
    const provider = (await ensureProvider(providerId)) ?? findProvider(providerId);
    const firstModel = providerModels(provider)[0] ?? null;
    next["agent-team-create-provider"] = providerId;
    next["agent-team-create-model"] = firstModel ? modelIdOf(firstModel) : "";
    next["agent-team-create-effort"] = firstModel
      ? modelDefaultEffort(firstModel)
      : "";
  } else if (actionId === "agent_team.agent.create_model_changed") {
    let providerId = String(next["agent-team-create-provider"] ?? "").trim();
    if (!providerId) {
      providerId = providersCache[0] ? providerIdOf(providersCache[0]) : "";
      next["agent-team-create-provider"] = providerId;
    }
    if (!findProvider(providerId)) {
      await refreshProviders();
    }
    const provider = findProvider(providerId);
    const modelValue = String(next["agent-team-create-model"] ?? "").trim();
    const selected =
      providerModels(provider).find((model) => modelIdOf(model) === modelValue) ??
      null;
    next["agent-team-create-effort"] = selected
      ? modelDefaultEffort(selected)
      : "";
  }
  createSession = { values: next, errors: {}, originPanel };
  return { ok: true, dialog: buildCreateDialog(next, {}, locale, true) };
}

async function handleCreateSubmit(context, payload, panelId) {
  const locale = localeFromContext(context);
  if (!isWritable(context)) {
    return { ok: false, message: noPermissionMessage(locale) };
  }
  const originPanel = createSession?.originPanel ?? panelId;
  const values = mergeCreateForm(payload);
  const fail = (errors) => {
    createSession = { values, errors, originPanel };
    return {
      ok: false,
      message: errors.general ?? errors.agentId ?? "",
      dialog: buildCreateDialog(values, errors, locale, true),
    };
  };
  const agentId = String(values["agent-team-create-agent-id"] ?? "").trim();
  if (!/^[a-z0-9_-]{2,32}$/.test(agentId)) {
    const message = tr(
      locale,
      "agent_id must be 2 to 32 lowercase letters, digits, underscores or hyphens.",
      "agent_id 必须为 2–32 位小写字母、数字、下划线或连字符。",
    );
    return fail({ agentId: message, general: message });
  }
  if (BUILTIN_PLAYBOOK_IDS.has(agentId)) {
    const message = tr(
      locale,
      `agent_id "${agentId}" conflicts with a built-in Playbook. Choose a different agent_id.`,
      `agent_id "${agentId}" 与内置 Playbook 冲突，请更换 agent_id。`,
    );
    return fail({ agentId: message, general: message });
  }
  if (
    RESERVED_AGENT_ID_PREFIXES.some((prefix) => agentId.startsWith(prefix))
  ) {
    const message = tr(
      locale,
      `agent_id "${agentId}" uses a reserved mention prefix (worker, skill, command).`,
      `agent_id "${agentId}" 使用了保留提及前缀（worker、skill、command）。`,
    );
    return fail({ agentId: message, general: message });
  }
  if (agentsCache.length === 0) {
    try {
      await fetchAgentsList();
    } catch (error) {
      logStderr(`host.agent_team.agents.list failed: ${errorMessage(error)}`);
    }
  }
  const duplicate =
    BUILTIN_AGENT_IDS.has(agentId) ||
    agentsCache.some((agent) => agentIdOf(agent) === agentId);
  if (duplicate) {
    const message = tr(
      locale,
      `agent_id "${agentId}" is already in use. Choose a different agent_id.`,
      `agent_id "${agentId}" 已被使用，请更换 agent_id。`,
    );
    return fail({ agentId: message, general: message });
  }
  const displayInput = String(values["agent-team-create-display-name"] ?? "").trim();
  const displayName = displayInput !== "" ? displayInput : agentId;
  const provider = String(values["agent-team-create-provider"] ?? "").trim();
  const model = String(values["agent-team-create-model"] ?? "").trim();
  const effort = String(values["agent-team-create-effort"] ?? "").trim();
  const systemPrompt =
    typeof values["agent-team-create-system-prompt"] === "string"
      ? values["agent-team-create-system-prompt"]
      : "";
  const input = {
    agent_id: agentId,
    display_name: displayName,
    provider: provider || null,
    model: model || null,
    reasoning_effort: effort || null,
    prefer_heterogeneous: false,
    system_prompt: systemPrompt,
  };
  try {
    await hostCall("host.agent_team.agents.upsert", { input });
    await notifyUiInvalidated();
    createSession = null;
    activeTab = "agents";
    successBanner = true;
    const message = tr(locale, "Custom Agent created", "自定义 Agent 已创建");
    const renderContext = withoutSimulatedState(context);
    const nodes =
      originPanel === "agent-team-overview"
        ? (await buildOverview(renderContext)).nodes
        : await renderSettingsNodes(renderContext);
    return {
      ok: true,
      close_dialog: true,
      message,
      toast: { tone: "success", message },
      nodes,
    };
  } catch (error) {
    const message = errorMessage(error);
    createSession = { values, errors: { general: message }, originPanel };
    return {
      ok: false,
      message,
      dialog: buildCreateDialog(values, { general: message }, locale, true),
    };
  }
}

// ---------------------------------------------------------------------------
// Agent dialog handlers
// ---------------------------------------------------------------------------

async function handleAgentOpen(agentId, context) {
  const locale = localeFromContext(context);
  const agent = await lookupAgent(agentId);
  if (!agent) {
    return {
      ok: false,
      message: tr(locale, `Unknown Agent: ${agentId}`, `未知的 Agent：${agentId}`),
    };
  }
  if (providersCache.length === 0) {
    await refreshProviders();
  }
  createSession = null;
  agentSession = createAgentSession(agent);
  return { ok: true, dialog: buildAgentDetailDialog(agentSession, context) };
}

async function handleAgentDraftChange(actionId, context, payload) {
  const locale = localeFromContext(context);
  const agentId = resolveDraftFieldAgentId(payload);
  if (!agentId) {
    const nodes = await renderSettingsNodes(context);
    return {
      ok: false,
      message: tr(
        locale,
        `Unknown Agent field: ${String(payload.field_id ?? "")}`,
        `未知的 Agent 字段：${String(payload.field_id ?? "")}`,
      ),
      nodes,
    };
  }
  const session = await ensureAgentSession(agentId);
  if (!session) {
    return {
      ok: false,
      message: tr(locale, `Unknown Agent: ${agentId}`, `未知的 Agent：${agentId}`),
    };
  }
  applyAgentFormValues(session.draft, agentId, payloadValues(payload));
  applyAgentFieldPayload(session.draft, agentId, payload);
  if (actionId === "agent_team.agent.provider_changed") {
    const providerId = String(session.draft.provider ?? "").trim();
    if (providersCache.length === 0) {
      await refreshProviders();
    }
    const provider =
      (await ensureProvider(providerId)) ?? findProvider(providerId);
    const firstModel = providerModels(provider)[0] ?? null;
    session.draft.provider = providerId;
    session.draft.model = firstModel ? modelIdOf(firstModel) : "";
    session.draft.reasoning_effort = firstModel
      ? modelDefaultEffort(firstModel)
      : "";
  } else if (actionId === "agent_team.agent.model_changed") {
    let providerId = String(session.draft.provider ?? "").trim();
    if (!providerId && providersCache.length > 0) {
      providerId = providerIdOf(providersCache[0]);
    }
    if (!findProvider(providerId)) {
      await refreshProviders();
    }
    const provider = findProvider(providerId);
    const modelValue = String(session.draft.model ?? "").trim();
    const selected =
      providerModels(provider).find((model) => modelIdOf(model) === modelValue) ??
      null;
    session.draft.provider = providerId;
    session.draft.reasoning_effort = selected
      ? modelDefaultEffort(selected)
      : "";
  }
  return { ok: true, dialog: buildAgentDetailDialog(session, context) };
}

async function handleAgentHeterogeneousToggle(context, payload) {
  const locale = localeFromContext(context);
  const fieldId = typeof payload.field_id === "string" ? payload.field_id : "";
  const formValues = payloadValues(payload);
  const agentId =
    (fieldId && agentIdFromFieldId(fieldId, "heterogeneous")) ||
    (typeof payload.agent_id === "string" ? payload.agent_id : null);
  if (!agentId) {
    return {
      ok: false,
      message: tr(locale, "Unknown Agent field.", "未知的 Agent 字段。"),
    };
  }
  const agent = await lookupAgent(agentId);
  if (!agent) {
    return {
      ok: false,
      message: tr(locale, `Unknown Agent: ${agentId}`, `未知的 Agent：${agentId}`),
    };
  }
  const key =
    fieldId || `${AGENT_DETAIL_PREFIX}${agentId}-heterogeneous`;
  const rawValue =
    "value" in payload ? payload.value : formValues[key];
  const next = parseBoolValue(rawValue, agent.prefer_heterogeneous === true);
  try {
    await hostCall("host.agent_team.agents.upsert", {
      input: { agent_id: agentId, prefer_heterogeneous: next },
    });
    await notifyUiInvalidated();
    await fetchAgentsList();
    successBanner = true;
    const message = tr(
      locale,
      "Heterogeneous routing avoidance updated",
      "已更新异构路由避让",
    );
    const nodes = await renderSettingsNodes(withoutSimulatedState(context));
    return {
      ok: true,
      message,
      toast: { tone: "success", message },
      nodes,
    };
  } catch (error) {
    const message = errorMessage(error);
    const nodes = await renderSettingsNodes(context);
    return { ok: false, message, nodes };
  }
}

async function handleAgentResetDefault(context) {
  const locale = localeFromContext(context);
  if (!agentSession) {
    return {
      ok: false,
      message: tr(locale, "No Agent dialog is open.", "没有打开的 Agent 弹窗。"),
    };
  }
  if (!agentSession.builtin) {
    return {
      ok: false,
      message: tr(
        locale,
        "Only built-in Agents can be reset to default.",
        "只有内置 Agent 支持重置为默认。",
      ),
    };
  }
  if (providersCache.length === 0) {
    await refreshProviders();
  }
  const selection = defaultAgentModelSelection();
  agentSession.draft.provider = selection.provider;
  agentSession.draft.model = selection.model;
  agentSession.draft.reasoning_effort = selection.reasoning_effort;
  agentSession.draft.prefer_heterogeneous = agentSession.agentId === "reviewer";
  return { ok: true, dialog: buildAgentDetailDialog(agentSession, context) };
}

function handleAgentUndo(context) {
  const locale = localeFromContext(context);
  if (!agentSession) {
    return {
      ok: false,
      message: tr(locale, "No Agent dialog is open.", "没有打开的 Agent 弹窗。"),
    };
  }
  agentSession.draft = { ...agentSession.saved };
  return { ok: true, dialog: buildAgentDetailDialog(agentSession, context) };
}

async function handleAgentSave(context, payload) {
  const locale = localeFromContext(context);
  if (!agentSession) {
    return {
      ok: false,
      message: tr(locale, "No Agent dialog is open.", "没有打开的 Agent 弹窗。"),
    };
  }
  const session = agentSession;
  applyAgentFormValues(session.draft, session.agentId, payloadValues(payload));
  applyAgentFieldPayload(session.draft, session.agentId, payload);
  const agentId = session.agentId;
  const draft = session.draft;
  const input = {
    agent_id: agentId,
    provider: String(draft.provider ?? "").trim() || null,
    model: String(draft.model ?? "").trim() || null,
    reasoning_effort: String(draft.reasoning_effort ?? "").trim() || null,
    prefer_heterogeneous: draft.prefer_heterogeneous === true,
  };
  if (!session.builtin) {
    input.display_name = String(draft.display_name ?? "").trim() || agentId;
    input.system_prompt =
      typeof draft.system_prompt === "string" ? draft.system_prompt : "";
  }
  try {
    await hostCall("host.agent_team.agents.upsert", { input });
    await notifyUiInvalidated();
    const displayName = session.builtin
      ? session.displayName || agentId
      : input.display_name;
    agentSession = null;
    createSession = null;
    activeTab = "agents";
    successBanner = true;
    const message = tr(
      locale,
      `Saved ${displayName} settings`,
      `已保存 ${displayName} 的配置`,
    );
    const nodes = await renderSettingsNodes(withoutSimulatedState(context));
    return {
      ok: true,
      close_dialog: true,
      message,
      toast: { tone: "success", message },
      nodes,
    };
  } catch (error) {
    return { ok: false, message: errorMessage(error) };
  }
}

async function handleAgentPreview(context, payload) {
  const locale = localeFromContext(context);
  if (!agentSession) {
    return {
      ok: false,
      message: tr(locale, "No Agent dialog is open.", "没有打开的 Agent 弹窗。"),
    };
  }
  const session = agentSession;
  if (session.builtin) {
    return {
      ok: false,
      message: tr(
        locale,
        "Prompt preview is only available for custom Agents.",
        "只有自定义 Agent 支持预览提示词。",
      ),
    };
  }
  applyAgentFormValues(session.draft, session.agentId, payloadValues(payload));
  applyAgentFieldPayload(session.draft, session.agentId, payload);
  try {
    const result = await hostCall("host.agent_team.agents.preview_prompt", {
      agent_id: session.agentId,
      system_prompt_override:
        typeof session.draft.system_prompt === "string"
          ? session.draft.system_prompt
          : "",
    });
    const data = result && typeof result === "object" ? result : {};
    return {
      ok: true,
      dialog: buildPreviewDialog(
        {
          host_guardrails:
            typeof data.host_guardrails === "string" ? data.host_guardrails : "",
          effective_agent_prompt:
            typeof data.effective_agent_prompt === "string"
              ? data.effective_agent_prompt
              : "",
          composed_prompt:
            typeof data.composed_prompt === "string" ? data.composed_prompt : "",
        },
        locale,
        session.agentId,
      ),
    };
  } catch (error) {
    return { ok: false, message: errorMessage(error) };
  }
}

async function handleAgentDeleteOpen(context, payload) {
  const locale = localeFromContext(context);
  if (!agentSession) {
    return {
      ok: false,
      message: tr(locale, "No Agent dialog is open.", "没有打开的 Agent 弹窗。"),
    };
  }
  const session = agentSession;
  if (session.builtin) {
    return {
      ok: false,
      message: tr(
        locale,
        "Built-in Agents cannot be deleted.",
        "内置 Agent 不可删除。",
      ),
    };
  }
  applyAgentFormValues(session.draft, session.agentId, payloadValues(payload));
  applyAgentFieldPayload(session.draft, session.agentId, payload);
  return { ok: true, dialog: buildDeleteConfirmDialog(session, locale) };
}

async function handleAgentDeleteConfirm(context) {
  const locale = localeFromContext(context);
  if (!agentSession) {
    return {
      ok: false,
      message: tr(locale, "No Agent dialog is open.", "没有打开的 Agent 弹窗。"),
    };
  }
  const session = agentSession;
  if (session.builtin) {
    return {
      ok: false,
      message: tr(
        locale,
        "Built-in Agents cannot be deleted.",
        "内置 Agent 不可删除。",
      ),
    };
  }
  const agentId = session.agentId;
  const displayName = session.savedDisplayName || agentId;
  try {
    await hostCall("host.agent_team.agents.delete", { agent_id: agentId });
    await notifyUiInvalidated();
    agentSession = null;
    createSession = null;
    activeTab = "agents";
    successBanner = true;
    const message = tr(locale, `Deleted ${displayName}`, `已删除 ${displayName}`);
    const nodes = await renderSettingsNodes(withoutSimulatedState(context));
    return {
      ok: true,
      close_dialog: true,
      message,
      toast: { tone: "success", message },
      nodes,
    };
  } catch (error) {
    return { ok: false, message: errorMessage(error) };
  }
}

// ---------------------------------------------------------------------------
// Policy handlers
// ---------------------------------------------------------------------------

async function handlePolicyChanged(context, payload) {
  let next = mergePolicyFormInto(effectivePolicy(), payloadValues(payload));
  const fieldId = typeof payload.field_id === "string" ? payload.field_id : "";
  if (fieldId && POLICY_FIELD_IDS.includes(fieldId)) {
    next = mergePolicyFormInto(next, { [fieldId]: payload.value });
  }
  policyDraft = policyEquals(next, savedPolicy) ? null : next;
  return { ok: true, nodes: await renderSettingsNodes(context) };
}

async function handlePolicySave(context, payload) {
  const locale = localeFromContext(context);
  let merged = mergePolicyFormInto(effectivePolicy(), payloadValues(payload));
  const fieldId = typeof payload.field_id === "string" ? payload.field_id : "";
  if (fieldId && POLICY_FIELD_IDS.includes(fieldId)) {
    merged = mergePolicyFormInto(merged, { [fieldId]: payload.value });
  }
  const maxConcurrency = clampInteger(
    merged.max_concurrency,
    1,
    16,
    savedPolicy.max_concurrency ?? DEFAULT_POLICY.max_concurrency,
  );
  const reviewRounds = clampInteger(
    merged.review_rounds_limit,
    1,
    10,
    savedPolicy.review_rounds_limit ?? DEFAULT_POLICY.review_rounds_limit,
  );
  const autoMerge = merged.auto_merge_if_clean === true;
  const autoFeedback = merged.auto_feedback_to_lead !== false;
  const params = {
    max_concurrency: maxConcurrency,
    auto_merge_if_clean: autoMerge,
    review_rounds_limit: reviewRounds,
    auto_feedback_to_lead: autoFeedback,
  };
  try {
    const result = await hostCall("host.agent_team.policy.update", params);
    const returned = extractPolicy(result);
    savedPolicy = returned
      ? normalizePolicy(returned)
      : normalizePolicy(params);
    policyDraft = null;
    await notifyUiInvalidated();
    activeTab = "policy";
    successBanner = true;
    const message = tr(
      locale,
      "Collaboration policy saved",
      "协作策略已保存",
    );
    const nodes = await renderSettingsNodes(withoutSimulatedState(context));
    return {
      ok: true,
      message,
      toast: { tone: "success", message },
      nodes,
    };
  } catch (error) {
    const message = errorMessage(error);
    const nodes = await renderSettingsNodes(context);
    return { ok: false, message, nodes };
  }
}

async function handleSettingsRefresh(context) {
  const locale = localeFromContext(context);
  successBanner = false;
  const renderContext = withoutSimulatedState(context);
  const nodes = await renderSettingsNodes(renderContext);
  const message = tr(locale, "Agent Team data refreshed", "已刷新 Agent Team 数据");
  return {
    ok: true,
    message,
    toast: { tone: "success", message },
    nodes,
  };
}

// ---------------------------------------------------------------------------
// Panel action handlers
// ---------------------------------------------------------------------------

async function handleOverviewAction(params) {
  const actionId = String(params.action_id ?? "");
  const payload =
    params.payload && typeof params.payload === "object" ? params.payload : {};
  const context =
    params.context && typeof params.context === "object" ? params.context : {};
  const locale = localeFromContext(context);
  const writable = isWritable(context);

  if (actionId === "agent-team.open_settings") {
    return {
      ok: true,
      navigation: {
        kind: "open_settings_section",
        section_id: "agent-team",
        tab: "agents",
      },
    };
  }
  if (actionId === "agent-team.edit_policy") {
    return {
      ok: true,
      navigation: {
        kind: "open_settings_section",
        section_id: "agent-team",
        tab: "policy",
      },
    };
  }
  if (actionId === "agent_team.retry") {
    successBanner = false;
    const result = await buildOverview(withoutSimulatedState(context));
    return { ok: true, nodes: result.nodes };
  }
  if (isGuardedAction(actionId) && !writable) {
    return { ok: false, message: noPermissionMessage(locale) };
  }
  if (actionId === "agent-team.refresh_agents") {
    successBanner = false;
    const result = await buildOverview(withoutSimulatedState(context));
    if (result.error) {
      return {
        ok: false,
        message: errorMessage(result.error),
        nodes: result.nodes,
      };
    }
    const message = tr(
      locale,
      "Agent Team data refreshed",
      "已刷新 Agent Team 数据",
    );
    return {
      ok: true,
      message,
      toast: { tone: "success", message },
      nodes: result.nodes,
    };
  }
  if (actionId === "agent_team.dialog.close") {
    createSession = null;
    agentSession = null;
    return { ok: true, close_dialog: true };
  }
  if (actionId === "agent_team.agent.create_open") {
    return handleCreateOpen(context, "agent-team-overview");
  }
  if (actionId === "agent_team.agent.create_cancel") {
    createSession = null;
    return { ok: true, close_dialog: true };
  }
  if (actionId === "agent_team.agent.create_submit") {
    return handleCreateSubmit(context, payload, "agent-team-overview");
  }
  if (
    actionId === "agent_team.agent.create_provider_changed" ||
    actionId === "agent_team.agent.create_model_changed" ||
    actionId === "agent_team.agent.create_draft_changed"
  ) {
    return handleCreateFieldChange(actionId, context, payload);
  }
  const result = await buildOverview(withoutSimulatedState(context));
  return {
    ok: false,
    message: tr(
      locale,
      `Unknown action: ${actionId}`,
      `未知操作：${actionId}`,
    ),
    nodes: result.nodes,
  };
}

async function handleSettingsAction(params) {
  const actionId = String(params.action_id ?? "");
  const payload =
    params.payload && typeof params.payload === "object" ? params.payload : {};
  const context =
    params.context && typeof params.context === "object" ? params.context : {};
  const locale = localeFromContext(context);
  const writable = isWritable(context);

  if (actionId === "agent_team.tab.changed") {
    const form = payloadValues(payload);
    let nextTab = null;
    if (typeof form["agent-team-settings-tabs"] === "string") {
      nextTab = form["agent-team-settings-tabs"];
    } else if (typeof payload.value === "string") {
      nextTab = payload.value;
    }
    if (nextTab === "policy" || nextTab === "playbooks" || nextTab === "agents") {
      activeTab = nextTab;
    }
    return { ok: true, nodes: await renderSettingsNodes(context) };
  }
  if (actionId === "agent_team.retry") {
    successBanner = false;
    return {
      ok: true,
      nodes: await renderSettingsNodes(withoutSimulatedState(context)),
    };
  }
  if (isGuardedAction(actionId) && !writable) {
    return { ok: false, message: noPermissionMessage(locale) };
  }
  if (actionId === "agent_team.dialog.close") {
    agentSession = null;
    createSession = null;
    return { ok: true, close_dialog: true };
  }
  if (actionId === "agent_team.agent.preview_back") {
    if (!agentSession) {
      return {
        ok: false,
        message: tr(
          locale,
          "No Agent dialog to return to.",
          "没有可返回的 Agent 弹窗。",
        ),
      };
    }
    return { ok: true, dialog: buildAgentDetailDialog(agentSession, context) };
  }
  if (actionId === "agent_team.agent.delete_cancel") {
    if (!agentSession) {
      return { ok: true, close_dialog: true };
    }
    return { ok: true, dialog: buildAgentDetailDialog(agentSession, context) };
  }
  if (actionId.startsWith("agent_team.agent.open.")) {
    const agentId = actionId.slice("agent_team.agent.open.".length);
    return handleAgentOpen(agentId, context);
  }
  if (actionId === "agent_team.agent.create_open") {
    return handleCreateOpen(context, "agent-team-settings");
  }
  if (actionId === "agent_team.agent.create_cancel") {
    createSession = null;
    return { ok: true, close_dialog: true };
  }
  if (actionId === "agent_team.agent.create_submit") {
    return handleCreateSubmit(context, payload, "agent-team-settings");
  }
  if (
    actionId === "agent_team.agent.create_provider_changed" ||
    actionId === "agent_team.agent.create_model_changed" ||
    actionId === "agent_team.agent.create_draft_changed"
  ) {
    return handleCreateFieldChange(actionId, context, payload);
  }
  if (actionId === "agent_team.agent.heterogeneous_changed") {
    return handleAgentHeterogeneousToggle(context, payload);
  }
  if (
    actionId === "agent_team.agent.provider_changed" ||
    actionId === "agent_team.agent.model_changed" ||
    actionId === "agent_team.agent.draft_changed"
  ) {
    return handleAgentDraftChange(actionId, context, payload);
  }
  if (actionId === "agent_team.agent.reset_default") {
    return handleAgentResetDefault(context);
  }
  if (actionId === "agent_team.agent.undo") {
    return handleAgentUndo(context);
  }
  if (actionId === "agent_team.agent.save") {
    return handleAgentSave(context, payload);
  }
  if (actionId === "agent_team.agent.preview") {
    return handleAgentPreview(context, payload);
  }
  if (actionId === "agent_team.agent.delete_open") {
    return handleAgentDeleteOpen(context, payload);
  }
  if (actionId === "agent_team.agent.delete_confirm") {
    return handleAgentDeleteConfirm(context);
  }
  if (actionId === "agent_team.policy.changed") {
    return handlePolicyChanged(context, payload);
  }
  if (actionId === "agent_team.policy.save") {
    return handlePolicySave(context, payload);
  }
  if (actionId === "agent-team.refresh_agents") {
    return handleSettingsRefresh(context);
  }
  if (actionId === "agent-team.open_settings") {
    return {
      ok: true,
      navigation: {
        kind: "open_settings_section",
        section_id: "agent-team",
        tab: "agents",
      },
    };
  }
  const nodes = await renderSettingsNodes(withoutSimulatedState(context));
  return {
    ok: false,
    message: tr(locale, `Unknown action: ${actionId}`, `未知操作：${actionId}`),
    nodes,
  };
}

// ---------------------------------------------------------------------------
// Host JSON-RPC request dispatch
// ---------------------------------------------------------------------------

async function renderPanel(params) {
  const panelId = String(params.panel_id ?? "");
  const context =
    params.context && typeof params.context === "object" ? params.context : {};
  if (panelId === "agent-team-overview") {
    const result = await buildOverview(context);
    return {
      title: "Agent Team",
      nodes: result.nodes,
    };
  }
  if (panelId === "agent-team-settings") {
    activeTab = normalizeTab(context.tab);
    return {
      title: "Agent Team",
      nodes: await renderSettingsNodes(context),
    };
  }
  return null;
}

async function panelAction(params) {
  const panelId = String(params.panel_id ?? "");
  if (panelId === "agent-team-overview") {
    return handleOverviewAction(params);
  }
  if (panelId === "agent-team-settings") {
    return handleSettingsAction(params);
  }
  return null;
}

async function handleRequest(message) {
  const id = message.id;
  const method = message.method;
  const params =
    message.params && typeof message.params === "object" ? message.params : {};

  if (typeof method !== "string") {
    respondError(id, -32600, "Invalid request: method must be a string");
    return;
  }

  if (method === "activate") {
    successBanner = false;
    respond(id, { ok: true, capabilities_ack: [...ACKNOWLEDGED_CAPABILITIES] });
    return;
  }

  if (method === "deactivate") {
    respond(id, { ok: true }, () => process.exit(0));
    return;
  }

  if (method === "panel.render") {
    const result = await renderPanel(params);
    if (!result) {
      respondError(id, -32602, `Unknown panel: ${String(params.panel_id)}`);
      return;
    }
    respond(id, result);
    return;
  }

  if (method === "panel.action") {
    const result = await panelAction(params);
    if (!result) {
      respondError(id, -32602, `Unknown panel: ${String(params.panel_id)}`);
      return;
    }
    respond(id, result);
    return;
  }

  if (method === "command.invoke") {
    if (params.command_id === "agent-team.open_settings") {
      respond(id, {
        ok: true,
        result: {
          agents: agentsCache.map((agent) => ({
            agentId: agentIdOf(agent),
            displayName: agentDisplayNameOf(agent),
          })),
        },
      });
      return;
    }
    respond(id, {
      ok: false,
      message: `Unknown command: ${String(params.command_id)}`,
      result: null,
    });
    return;
  }

  respondError(id, -32601, `Method not found: ${method}`);
}

function dispatchRequest(message) {
  Promise.resolve()
    .then(() => handleRequest(message))
    .catch((error) => {
      logStderr(`request handler failed: ${errorMessage(error)}`);
      try {
        respondError(message.id, -32000, errorMessage(error));
      } catch {
        // ignore
      }
    });
}

function handleLine(line) {
  let message;
  try {
    message = JSON.parse(line);
  } catch (error) {
    logStderr(`parse error: ${errorMessage(error)}`);
    return;
  }
  if (!message || typeof message !== "object") {
    logStderr("ignoring non-object JSON message");
    return;
  }
  const hasMethod = typeof message.method === "string";
  const hasId = message.id !== undefined && message.id !== null;
  if (hasMethod && hasId) {
    dispatchRequest(message);
    return;
  }
  if (hasMethod) {
    handleNotification(message.method, message.params ?? {});
    return;
  }
  if (hasId) {
    handleHostResponse(message);
    return;
  }
  logStderr("ignoring message without method or id");
}

let buffer = "";
process.stdin.setEncoding("utf8");
process.stdin.on("data", (chunk) => {
  buffer += chunk;
  let newline = buffer.indexOf("\n");
  while (newline !== -1) {
    const line = buffer.slice(0, newline).trim();
    buffer = buffer.slice(newline + 1);
    if (line.length > 0) {
      handleLine(line);
    }
    newline = buffer.indexOf("\n");
  }
});

process.stdin.on("end", () => {
  process.exit(0);
});
