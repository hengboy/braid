#!/usr/bin/env node

const ACKNOWLEDGED_CAPABILITIES = [
  "role:orchestrate",
  "settings:own",
  "providers:read",
];

const BUILTIN_ROLE_IDS = new Set([
  "orchestrator",
  "scout",
  "implementer",
  "reviewer",
]);
const EFFORT_OPTIONS = ["low", "medium", "high", "xhigh"];
const DEFAULT_POLICY = {
  max_concurrency: 4,
  review_rounds_limit: 2,
  auto_merge_if_clean: false,
  auto_feedback_to_lead: true,
};
const HOST_CALL_TIMEOUT_MS = 8000;
const UI_NODE_BUDGET = 496;
const CREATE_FIELD_IDS = [
  "agent-team-create-role-id",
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
const ROLE_DETAIL_FIELD_SUFFIXES = [
  "provider",
  "model",
  "reasoning",
  "heterogeneous",
  "display-name",
  "prompt",
];
const GUARDED_ACTIONS = new Set([
  "agent_team.role.create_open",
  "agent_team.role.create_submit",
  "agent_team.create.provider_changed",
  "agent_team.create.model_changed",
  "agent_team.create.draft_changed",
  "agent_team.role.provider_changed",
  "agent_team.role.model_changed",
  "agent_team.role.draft_changed",
  "agent_team.role.reset_default",
  "agent_team.role.undo",
  "agent_team.role.save",
  "agent_team.role.preview",
  "agent_team.role.delete_open",
  "agent_team.role.delete_confirm",
  "agent_team.policy.changed",
  "agent_team.policy.save",
  "agent-team.refresh_roles",
  "agent-team.edit_policy",
]);

let nextCallbackId = 1;
const pendingCalls = new Map();

let providersCache = [];
let rolesCache = [];
let savedPolicy = { ...DEFAULT_POLICY };
let policyDraft = null;
let roleSession = null;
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

function roleIdFromFieldId(fieldId, suffix) {
  if (typeof fieldId !== "string") {
    return null;
  }
  const prefix = "agent-team-role-";
  const tail = `-${suffix}`;
  if (!fieldId.startsWith(prefix) || !fieldId.endsWith(tail)) {
    return null;
  }
  const roleId = fieldId.slice(prefix.length, fieldId.length - tail.length);
  return roleId.length > 0 ? roleId : null;
}

function onOff(locale, value) {
  return value ? tr(locale, "On", "开") : tr(locale, "Off", "关");
}

// ---------------------------------------------------------------------------
// Provider helpers
// ---------------------------------------------------------------------------

function extractRoles(result) {
  if (Array.isArray(result)) {
    return result;
  }
  if (result && typeof result === "object" && Array.isArray(result.roles)) {
    return result.roles;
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

function defaultRoleModelSelection() {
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
// Role helpers
// ---------------------------------------------------------------------------

function roleIdOf(role) {
  if (!role || typeof role !== "object") {
    return "";
  }
  const raw = role.role_id ?? role.roleId;
  return typeof raw === "string"
    ? raw
    : raw === undefined || raw === null
      ? ""
      : String(raw);
}

function roleDisplayNameOf(role) {
  const raw = role?.display_name ?? role?.displayName;
  if (typeof raw === "string" && raw.trim() !== "") {
    return raw;
  }
  return roleIdOf(role);
}

function roleIsBuiltin(role, roleId) {
  if (role && typeof role === "object" && typeof role.builtin === "boolean") {
    return role.builtin;
  }
  return BUILTIN_ROLE_IDS.has(String(roleId ?? roleIdOf(role)));
}

function rolePromptOf(role, builtin) {
  if (builtin) {
    return "";
  }
  return role && typeof role.system_prompt === "string"
    ? role.system_prompt
    : "";
}

function initialOf(name) {
  const trimmed = String(name ?? "").trim();
  return trimmed.length > 0 ? trimmed.slice(0, 1).toUpperCase() : "?";
}

function maxDepthOf(role) {
  return asNumber(role?.max_child_depth ?? role?.maxChildDepth, 0);
}

function canDelegateOf(role) {
  return role?.can_delegate === true || role?.canDelegate === true;
}

function permissionLabelOf(role, locale) {
  const raw =
    typeof role?.permission_policy === "string" ? role.permission_policy : "";
  if (raw === "auto_write") {
    return tr(locale, "Writable", "可写");
  }
  if (raw === "read_only" || raw === "") {
    return tr(locale, "Read-only", "只读");
  }
  return raw;
}

async function fetchRolesList() {
  const result = await hostCall("host.agent_team.roles.list", {});
  const roles = extractRoles(result).filter(
    (role) => role && typeof role === "object",
  );
  rolesCache = roles;
  return roles;
}

async function lookupRole(roleId) {
  let role = rolesCache.find((candidate) => roleIdOf(candidate) === roleId) ?? null;
  if (role) {
    return role;
  }
  try {
    const list = await fetchRolesList();
    role = list.find((candidate) => roleIdOf(candidate) === roleId) ?? null;
  } catch (error) {
    logStderr(`host.agent_team.roles.list failed: ${errorMessage(error)}`);
  }
  return role;
}

function createRoleSession(role) {
  const roleId = roleIdOf(role);
  const builtin = roleIsBuiltin(role, roleId);
  const displayName = roleDisplayNameOf(role);
  const savedDraft = {
    provider: typeof role.provider === "string" ? role.provider : "",
    model: typeof role.model === "string" ? role.model : "",
    reasoning_effort:
      typeof role.reasoning_effort === "string" ? role.reasoning_effort : "",
    prefer_heterogeneous: role.prefer_heterogeneous === true,
    display_name: displayName,
    system_prompt: rolePromptOf(role, builtin),
  };
  return {
    roleId,
    builtin,
    role,
    displayName,
    savedDisplayName: displayName,
    saved: { ...savedDraft },
    draft: { ...savedDraft },
  };
}

async function ensureRoleSession(roleId) {
  if (!roleId) {
    return null;
  }
  if (roleSession && roleSession.roleId === roleId) {
    return roleSession;
  }
  const role = await lookupRole(roleId);
  if (!role) {
    return null;
  }
  roleSession = createRoleSession(role);
  return roleSession;
}

function sessionCurrentDisplayName(session) {
  if (session.builtin) {
    return session.displayName || session.roleId;
  }
  const draft = String(session.draft.display_name ?? "").trim();
  return draft !== "" ? draft : session.roleId;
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

function roleSessionDirty(session) {
  return (
    JSON.stringify(sessionComparable(session, session.draft)) !==
    JSON.stringify(sessionComparable(session, session.saved))
  );
}

function applyRoleFormValues(draft, roleId, form) {
  if (!form || typeof form !== "object") {
    return;
  }
  const readString = (key) => (typeof form[key] === "string" ? form[key] : null);
  const provider = readString(`agent-team-role-${roleId}-provider`);
  if (provider !== null) {
    draft.provider = provider;
  }
  const model = readString(`agent-team-role-${roleId}-model`);
  if (model !== null) {
    draft.model = model;
  }
  const reasoning = readString(`agent-team-role-${roleId}-reasoning`);
  if (reasoning !== null) {
    draft.reasoning_effort = reasoning;
  }
  const heterogeneousKey = `agent-team-role-${roleId}-heterogeneous`;
  if (typeof form[heterogeneousKey] === "boolean") {
    draft.prefer_heterogeneous = form[heterogeneousKey];
  } else if (form[heterogeneousKey] === "true") {
    draft.prefer_heterogeneous = true;
  } else if (form[heterogeneousKey] === "false") {
    draft.prefer_heterogeneous = false;
  }
  const displayName = readString(`agent-team-role-${roleId}-display-name`);
  if (displayName !== null) {
    draft.display_name = displayName;
  }
  const prompt = readString(`agent-team-role-${roleId}-prompt`);
  if (prompt !== null) {
    draft.system_prompt = prompt;
  }
}

function applyRoleFieldPayload(draft, roleId, payload) {
  const fieldId = typeof payload.field_id === "string" ? payload.field_id : "";
  const value = payload.value;
  if (!fieldId) {
    return;
  }
  if (
    fieldId === `agent-team-role-${roleId}-provider` &&
    typeof value === "string"
  ) {
    draft.provider = value;
  } else if (
    fieldId === `agent-team-role-${roleId}-model` &&
    typeof value === "string"
  ) {
    draft.model = value;
  } else if (
    fieldId === `agent-team-role-${roleId}-reasoning` &&
    typeof value === "string"
  ) {
    draft.reasoning_effort = value;
  } else if (
    fieldId === `agent-team-role-${roleId}-display-name` &&
    typeof value === "string"
  ) {
    draft.display_name = value;
  } else if (
    fieldId === `agent-team-role-${roleId}-prompt` &&
    typeof value === "string"
  ) {
    draft.system_prompt = value;
  } else if (fieldId === `agent-team-role-${roleId}-heterogeneous`) {
    if (typeof value === "boolean") {
      draft.prefer_heterogeneous = value;
    } else if (value === "true") {
      draft.prefer_heterogeneous = true;
    } else if (value === "false") {
      draft.prefer_heterogeneous = false;
    }
  }
}

function resolveDraftFieldRoleId(payload) {
  const fieldId = typeof payload.field_id === "string" ? payload.field_id : "";
  if (fieldId) {
    for (const suffix of ROLE_DETAIL_FIELD_SUFFIXES) {
      const roleId = roleIdFromFieldId(fieldId, suffix);
      if (roleId) {
        return roleId;
      }
    }
  }
  if (roleSession) {
    return roleSession.roleId;
  }
  return null;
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
    label: tr(locale, "No Agents yet", "还没有 Agent"),
    text: tr(
      locale,
      "Create a custom Agent and it will show up here alongside the built-in Agents.",
      "创建自定义 Agent 后，会和内置 Agent 一起显示在这里。",
    ),
    children: [
      child("button", {
        id: `${idPrefix}-empty-create`,
        label: tr(locale, "+ New custom Agent", "+ 新建自定义 Agent"),
        action_id: "agent_team.role.create_open",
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
                "Manage all Agents, models and collaboration policies.",
                "管理所有 Agent 的模型配置，以及协作策略。",
              ),
            }),
          ],
        }),
        child("button", {
          id: "agent-team-role-create-open",
          label: tr(locale, "+ New custom Agent", "+ 新建自定义 Agent"),
          action_id: "agent_team.role.create_open",
          tone: "info",
          disabled: !writable,
        }),
      ],
    }),
  ];
}

function buildRoleCard(role, locale) {
  const roleId = roleIdOf(role);
  const displayName = roleDisplayNameOf(role);
  const builtin = roleIsBuiltin(role, roleId);
  const provider =
    typeof role.provider === "string" && role.provider !== ""
      ? role.provider
      : "—";
  const model =
    typeof role.model === "string" && role.model !== "" ? role.model : "—";
  const effort =
    typeof role.reasoning_effort === "string" && role.reasoning_effort !== ""
      ? role.reasoning_effort
      : tr(locale, "Model default", "模型默认");

  const badges = [];
  if (builtin) {
    badges.push(
      child("badge", {
        id: `agent-team-role-type-${roleId}`,
        label: tr(locale, "Built-in", "内置"),
        tone: "info",
      }),
    );
    badges.push(
      child("badge", {
        id: `agent-team-role-permission-${roleId}`,
        label: permissionLabelOf(role, locale),
        tone: role.permission_policy === "auto_write" ? "success" : "neutral",
      }),
    );
    if (canDelegateOf(role)) {
      badges.push(
        child("badge", {
          id: `agent-team-role-delegate-${roleId}`,
          label: tr(
            locale,
            `Delegable · depth ${maxDepthOf(role)}`,
            `可委派 · 深度 ${maxDepthOf(role)}`,
          ),
          tone: "accent",
        }),
      );
    }
  } else {
    badges.push(
      child("badge", {
        id: `agent-team-role-type-${roleId}`,
        label: tr(locale, "Custom", "自定义"),
        tone: "accent",
      }),
    );
    const configured =
      typeof role.system_prompt === "string" && role.system_prompt.trim() !== "";
    badges.push(
      child("badge", {
        id: `agent-team-role-prompt-status-${roleId}`,
        label: configured
          ? tr(locale, "Configured prompt", "已配置提示词")
          : tr(locale, "Default prompt", "默认提示词"),
        tone: configured ? "info" : "neutral",
      }),
    );
  }

  return child("card", {
    id: `agent-team-role-${roleId}`,
    label: displayName,
    action_id: `agent_team.role.open.${roleId}`,
    children: [
      child("row", {
        id: `agent-team-role-identity-${roleId}`,
        children: [
          child("badge", {
            id: `agent-team-role-avatar-${roleId}`,
            label: initialOf(displayName),
            tone: builtin ? "info" : "accent",
          }),
          child("text", {
            id: `agent-team-role-id-${roleId}`,
            text: roleId,
            monospace: true,
          }),
        ],
      }),
      child("text", {
        id: `agent-team-role-summary-${roleId}`,
        text: `${provider} · ${model} · ${effort}`,
      }),
      child("row", {
        id: `agent-team-role-badges-${roleId}`,
        children: [
          ...badges,
          child("text", {
            id: `agent-team-role-open-hint-${roleId}`,
            text: tr(locale, "View / edit →", "查看 / 编辑 →"),
          }),
        ],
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
            `Review 轮数上限 ${saved.review_rounds_limit}`,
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
      label: tr(locale, "Max concurrent subtasks", "最大并发子任务数"),
      input_type: "number",
      min: 1,
      max: 16,
      step: 1,
      value: String(effective.max_concurrency),
      description: tr(locale, "Range 1–16.", "范围 1–16。"),
      on_change_action_id: "agent_team.policy.changed",
      disabled: !writable,
    }),
    child("input", {
      id: "agent-team-policy-review-rounds",
      label: tr(locale, "Review rounds limit", "Review 轮数上限"),
      input_type: "number",
      min: 1,
      max: 10,
      step: 1,
      value: String(effective.review_rounds_limit),
      description: tr(
        locale,
        "Automatic Review requests stop above this limit.",
        "超过上限停止自动发起 Review。",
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
        "Allow the lead agent to merge clean isolated worktrees directly, still creating a checkpoint; conflicts always pause.",
        "允许 lead agent 在无冲突时直接合并隔离工作树，仍创建检查点；冲突时总是暂停。",
      ),
      checked: effective.auto_merge_if_clean === true,
      on_change_action_id: "agent_team.policy.changed",
      disabled: !writable,
    }),
    child("switch", {
      id: "agent-team-policy-auto-feedback",
      label: tr(
        locale,
        "Auto-feedback subtask results to the main session",
        "子任务完成后自动回传主会话",
      ),
      description: tr(
        locale,
        "Automatically return finished subtask results to the main session and continue; this is the only place for this setting.",
        "子任务完成后自动把结果回传主会话并继续处理；这是该项唯一配置入口。",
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

  let roles = [];
  let loadError = null;
  try {
    await refreshProviders();
    roles = await fetchRolesList();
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
    roles = [];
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
      "Built-in and custom Agents are shown together; click any card to view details and edit in a dialog.",
      "内置与自定义 Agent 统一展示；点击任意卡片，在弹窗中查看详情并编辑。",
    ),
  });
  const policyTab = buildPolicyTab(locale, writable);
  const rolesEmpty = roles.length === 0;

  const buildTabs = (cards, warningNodes) => {
    const agentsChildren = [guide];
    if (rolesEmpty) {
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
      value: activeTab === "policy" ? "policy" : "agents",
      options: [
        { value: "agents", label: `Agents (${roles.length})` },
        { value: "policy", label: tr(locale, "Collaboration policy", "协作策略") },
      ],
      on_change_action_id: "agent_team.tab.changed",
      children: [agentsTab, policyTab],
    });
  };

  if (rolesEmpty) {
    return makeRoot([...headerNodes, ...topNodes, buildTabs([], [])]);
  }

  const baseTree = makeRoot([...headerNodes, ...topNodes, buildTabs([], [])]);
  let used = countTreeNodes(baseTree);
  const entries = [];
  for (let index = 0; index < roles.length; index += 1) {
    const role = roles[index];
    const roleId = roleIdOf(role);
    if (!roleId) {
      continue;
    }
    const card = buildRoleCard(role, locale);
    entries.push({
      index,
      card,
      nodes: uiNodeCount(card),
      custom: !roleIsBuiltin(role, roleId),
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
            id: "agent-team-roles-truncated",
            tone: "warning",
            label: tr(locale, "More Agents hidden", "更多 Agent 已隐藏"),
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

function buildRoleDialogHeader(session, locale) {
  const roleId = session.roleId;
  const builtin = session.builtin;
  const displayName = sessionCurrentDisplayName(session);
  const badges = [];
  if (builtin) {
    badges.push(
      child("badge", {
        id: `agent-team-role-dialog-type-${roleId}`,
        label: tr(locale, "Built-in", "内置"),
        tone: "info",
      }),
    );
    badges.push(
      child("badge", {
        id: `agent-team-role-dialog-permission-${roleId}`,
        label: permissionLabelOf(session.role, locale),
        tone:
          session.role && session.role.permission_policy === "auto_write"
            ? "success"
            : "neutral",
      }),
    );
    if (canDelegateOf(session.role)) {
      badges.push(
        child("badge", {
          id: `agent-team-role-dialog-delegate-${roleId}`,
          label: tr(
            locale,
            `Delegable · depth ${maxDepthOf(session.role)}`,
            `可委派 · 深度 ${maxDepthOf(session.role)}`,
          ),
          tone: "accent",
        }),
      );
    }
  } else {
    badges.push(
      child("badge", {
        id: `agent-team-role-dialog-type-${roleId}`,
        label: tr(locale, "Custom", "自定义"),
        tone: "accent",
      }),
    );
  }
  return child("row", {
    id: `agent-team-role-dialog-header-${roleId}`,
    children: [
      child("badge", {
        id: `agent-team-role-dialog-avatar-${roleId}`,
        label: initialOf(displayName),
        tone: builtin ? "info" : "accent",
      }),
      child("stack", {
        id: `agent-team-role-dialog-identity-${roleId}`,
        children: [
          child("text", {
            id: `agent-team-role-dialog-name-${roleId}`,
            text: displayName,
          }),
          child("text", {
            id: `agent-team-role-dialog-role-id-${roleId}`,
            text: roleId,
            monospace: true,
          }),
        ],
      }),
      ...badges,
      child("button", {
        id: `agent-team-role-dialog-close-${roleId}`,
        label: tr(locale, "Close", "关闭"),
        action_id: "agent_team.dialog.close",
      }),
    ],
  });
}

function buildRoleDetailDialog(session, context) {
  const locale = localeFromContext(context);
  const writable = isWritable(context);
  const roleId = session.roleId;
  const builtin = session.builtin;
  const draft = session.draft;
  const dirty = roleSessionDirty(session);
  const fieldDisabled = !writable;

  const bodyChildren = [buildRoleDialogHeader(session, locale)];

  bodyChildren.push(
    child("select", {
      id: `agent-team-role-${roleId}-provider`,
      label: tr(locale, "Provider", "供应商"),
      value: draft.provider ?? "",
      options: providerOptionsFor(draft.provider ?? ""),
      on_change_action_id: "agent_team.role.provider_changed",
      disabled: fieldDisabled,
    }),
  );
  bodyChildren.push(
    child("select", {
      id: `agent-team-role-${roleId}-model`,
      label: tr(locale, "Model", "模型"),
      value: draft.model ?? "",
      options: modelOptionsFor(draft.provider ?? ""),
      allow_custom: true,
      custom_placeholder: tr(locale, "Enter a model id", "输入模型 ID"),
      on_change_action_id: "agent_team.role.model_changed",
      disabled: fieldDisabled,
    }),
  );
  bodyChildren.push(
    child("select", {
      id: `agent-team-role-${roleId}-reasoning`,
      label: tr(locale, "Reasoning effort", "推理强度"),
      value: draft.reasoning_effort ?? "",
      options: effortOptionsFor(locale, draft.reasoning_effort ?? ""),
      on_change_action_id: "agent_team.role.draft_changed",
      disabled: fieldDisabled,
    }),
  );
  bodyChildren.push(
    child("switch", {
      id: `agent-team-role-${roleId}-heterogeneous`,
      label: tr(
        locale,
        "Prefer a different provider",
        "优先使用不同供应商",
      ),
      description: tr(
        locale,
        "Prefer a different provider from the lead session and the implementer.",
        "优先选择与主会话和 implementer 不同的供应商。",
      ),
      checked: draft.prefer_heterogeneous === true,
      on_change_action_id: "agent_team.role.draft_changed",
      disabled: fieldDisabled,
    }),
  );

  if (!builtin) {
    bodyChildren.push(
      child("input", {
        id: `agent-team-role-${roleId}-display-name`,
        label: tr(locale, "Display name", "显示名称"),
        value: draft.display_name ?? "",
        on_change_action_id: "agent_team.role.draft_changed",
        disabled: fieldDisabled,
      }),
    );
    bodyChildren.push(
      child("section", {
        id: `agent-team-role-${roleId}-prompt-section`,
        label: "System prompt",
        children: [
          child("textarea", {
            id: `agent-team-role-${roleId}-prompt`,
            rows: 6,
            value: draft.system_prompt ?? "",
            on_change_action_id: "agent_team.role.draft_changed",
            disabled: fieldDisabled,
          }),
          child("row", {
            id: `agent-team-role-${roleId}-prompt-actions`,
            children: [
              child("button", {
                id: `agent-team-role-preview-${roleId}`,
                label: tr(locale, "Preview prompt", "预览提示词"),
                action_id: "agent_team.role.preview",
                disabled: fieldDisabled,
              }),
            ],
          }),
          child("text", {
            id: `agent-team-role-${roleId}-prompt-hint`,
            text: tr(
              locale,
              "Leave blank to use the default custom Agent prompt; preview the effective prompt before saving.",
              "留空时使用默认自定义 Agent 提示词；保存前可先预览生效内容。",
            ),
          }),
        ],
      }),
    );
  }

  const footerChildren = [];
  if (builtin) {
    footerChildren.push(
      child("button", {
        id: `agent-team-role-reset-${roleId}`,
        label: tr(locale, "Reset to default", "重置为默认"),
        action_id: "agent_team.role.reset_default",
        disabled: fieldDisabled,
      }),
    );
  } else {
    footerChildren.push(
      child("button", {
        id: `agent-team-role-delete-${roleId}`,
        label: tr(locale, "Delete", "删除"),
        tone: "danger",
        action_id: "agent_team.role.delete_open",
        disabled: fieldDisabled,
      }),
    );
    footerChildren.push(
      child("button", {
        id: `agent-team-role-undo-${roleId}`,
        label: tr(locale, "Undo changes", "撤销修改"),
        action_id: "agent_team.role.undo",
        disabled: fieldDisabled || !dirty,
      }),
    );
  }
  footerChildren.push(
    child("button", {
      id: `agent-team-role-cancel-${roleId}`,
      label: tr(locale, "Cancel", "取消"),
      action_id: "agent_team.dialog.close",
    }),
  );
  footerChildren.push(
    child("button", {
      id: `agent-team-role-save-${roleId}`,
      label: tr(locale, "Save", "保存"),
      action_id: "agent_team.role.save",
      tone: "info",
      disabled: fieldDisabled || !dirty,
    }),
  );
  bodyChildren.push(
    child("row", {
      id: `agent-team-role-dialog-actions-${roleId}`,
      children: footerChildren,
    }),
  );

  return {
    id: `agent-team-role-dialog-${roleId}`,
    title: sessionCurrentDisplayName(session),
    description: roleId,
    size: builtin ? "xl" : "lg",
    nodes: [
      child("stack", {
        id: `agent-team-role-dialog-body-${roleId}`,
        children: bodyChildren,
      }),
    ],
  };
}

function buildPreviewDialog(data, locale, roleId) {
  return {
    id: `agent-team-preview-${roleId}`,
    title: tr(locale, "Prompt preview", "提示词预览"),
    description: roleId,
    size: "lg",
    nodes: [
      child("section", {
        id: `agent-team-preview-guardrails-${roleId}`,
        label: tr(
          locale,
          "Host guardrails (read-only)",
          "Host guardrails（不可修改）",
        ),
        children: [
          child("code", {
            id: `agent-team-preview-guardrails-code-${roleId}`,
            text: data.host_guardrails,
          }),
        ],
      }),
      child("section", {
        id: `agent-team-preview-role-${roleId}`,
        label: "Effective role prompt",
        children: [
          child("code", {
            id: `agent-team-preview-role-code-${roleId}`,
            text: data.effective_role_prompt,
          }),
        ],
      }),
      child("section", {
        id: `agent-team-preview-composed-${roleId}`,
        label: "Composed prompt",
        children: [
          child("code", {
            id: "agent-team-composed-prompt",
            text: data.composed_prompt,
          }),
        ],
      }),
      child("row", {
        id: `agent-team-preview-actions-${roleId}`,
        children: [
          child("button", {
            id: "agent-team-preview-back",
            label: tr(locale, "Back to edit", "返回编辑"),
            action_id: "agent_team.role.preview_back",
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
  const roleId = session.roleId;
  const displayName = session.savedDisplayName || roleId;
  return {
    id: `agent-team-delete-dialog-${roleId}`,
    title: tr(locale, "Delete custom Agent?", "删除自定义 Agent？"),
    description: tr(
      locale,
      `Delete "${displayName}"? This cannot be undone, and @role:${roleId} mentions will stop working.`,
      `删除「${displayName}」？此操作不可撤销，且 @role:${roleId} 提及将失效。`,
    ),
    nodes: [
      child("row", {
        id: `agent-team-delete-actions-${roleId}`,
        children: [
          child("button", {
            id: "agent-team-delete-cancel",
            label: tr(locale, "Cancel", "取消"),
            action_id: "agent_team.role.delete_cancel",
          }),
          child("button", {
            id: "agent-team-delete-confirm",
            label: tr(locale, "Delete", "删除"),
            tone: "danger",
            action_id: "agent_team.role.delete_confirm",
          }),
        ],
      }),
    ],
  };
}

function defaultCreateValues() {
  const selection = defaultRoleModelSelection();
  return {
    "agent-team-create-role-id": "",
    "agent-team-create-display-name": "",
    "agent-team-create-provider": selection.provider,
    "agent-team-create-model": selection.model,
    "agent-team-create-effort": selection.reasoning_effort,
    "agent-team-create-system-prompt": "",
  };
}

function buildCreateDialog(values, errors, locale, writable) {
  const providerId = values["agent-team-create-provider"] ?? "";
  const roleIdError = errors && errors.roleId ? errors.roleId : null;
  const generalError = errors && errors.general ? errors.general : null;
  const disabled = !writable;
  const nodes = [
    child("input", {
      id: "agent-team-create-role-id",
      label: "role_id *",
      required: true,
      value: values["agent-team-create-role-id"] ?? "",
      placeholder: tr(
        locale,
        "2–32 lowercase letters, digits, _ or -",
        "2–32 位小写字母、数字、下划线或连字符",
      ),
      error: roleIdError ?? undefined,
      on_change_action_id: "agent_team.create.draft_changed",
      disabled,
    }),
    child("input", {
      id: "agent-team-create-display-name",
      label: tr(locale, "Display name", "显示名称"),
      value: values["agent-team-create-display-name"] ?? "",
      placeholder: tr(locale, "Defaults to role_id", "默认为 role_id"),
      on_change_action_id: "agent_team.create.draft_changed",
      disabled,
    }),
    child("select", {
      id: "agent-team-create-provider",
      label: tr(locale, "Provider", "供应商"),
      value: providerId,
      options: providerOptionsFor(providerId),
      on_change_action_id: "agent_team.create.provider_changed",
      disabled,
    }),
    child("select", {
      id: "agent-team-create-model",
      label: tr(locale, "Model", "模型"),
      value: values["agent-team-create-model"] ?? "",
      options: modelOptionsFor(providerId),
      allow_custom: true,
      custom_placeholder: tr(locale, "Enter a model id", "输入模型 ID"),
      on_change_action_id: "agent_team.create.model_changed",
      disabled,
    }),
    child("select", {
      id: "agent-team-create-effort",
      label: tr(locale, "Reasoning effort", "推理强度"),
      value: values["agent-team-create-effort"] ?? "",
      options: effortOptionsFor(locale, values["agent-team-create-effort"] ?? ""),
      on_change_action_id: "agent_team.create.draft_changed",
      disabled,
    }),
    child("textarea", {
      id: "agent-team-create-system-prompt",
      label: "System prompt",
      rows: 6,
      value: values["agent-team-create-system-prompt"] ?? "",
      on_change_action_id: "agent_team.create.draft_changed",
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
          action_id: "agent_team.role.create_cancel",
        }),
        child("button", {
          id: "agent-team-create-submit",
          label: tr(locale, "Create role", "创建角色"),
          action_id: "agent_team.role.create_submit",
          tone: "info",
          disabled,
        }),
      ],
    }),
  );
  return {
    id: "agent-team-create-role",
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
          action_id: "agent-team.refresh_roles",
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
    label: tr(locale, "Collaboration policy", "协作策略"),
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
            label: tr(locale, "Review rounds limit", "Review 轮数上限"),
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

function buildOverviewRoleRow(role, locale) {
  const roleId = roleIdOf(role);
  const displayName = roleDisplayNameOf(role);
  const builtin = roleIsBuiltin(role, roleId);
  const model =
    typeof role.model === "string" && role.model !== "" ? role.model : "—";
  const effort =
    typeof role.reasoning_effort === "string" && role.reasoning_effort !== ""
      ? role.reasoning_effort
      : tr(locale, "Model default", "模型默认");
  const badges = [];
  if (builtin) {
    badges.push(
      child("badge", {
        id: `agent-team-overview-role-type-${roleId}`,
        label: tr(locale, "Built-in", "内置"),
        tone: "info",
      }),
    );
    badges.push(
      child("badge", {
        id: `agent-team-overview-role-permission-${roleId}`,
        label: permissionLabelOf(role, locale),
        tone: role.permission_policy === "auto_write" ? "success" : "neutral",
      }),
    );
    if (canDelegateOf(role)) {
      badges.push(
        child("badge", {
          id: `agent-team-overview-role-delegate-${roleId}`,
          label: tr(
            locale,
            `Delegable · depth ${maxDepthOf(role)}`,
            `可委派 · 深度 ${maxDepthOf(role)}`,
          ),
          tone: "accent",
        }),
      );
    }
  } else {
    badges.push(
      child("badge", {
        id: `agent-team-overview-role-type-${roleId}`,
        label: tr(locale, "Custom", "自定义"),
        tone: "accent",
      }),
    );
  }
  return child("row", {
    id: `agent-team-overview-role-${roleId}`,
    children: [
      child("badge", {
        id: `agent-team-overview-role-avatar-${roleId}`,
        label: initialOf(displayName),
        tone: builtin ? "info" : "accent",
      }),
      child("text", {
        id: `agent-team-overview-role-name-${roleId}`,
        text: displayName,
      }),
      child("text", {
        id: `agent-team-overview-role-model-${roleId}`,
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
    "Global collaboration policy and Agents",
    "全局协作策略与 Agent 列表",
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

  let roles = [];
  let loadError = null;
  try {
    roles = await fetchRolesList();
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
    roles = [];
  }

  const policy = { ...savedPolicy };
  const subtitle = tr(
    locale,
    `${roles.length} Agents · Max concurrency ${policy.max_concurrency} · Review rounds limit ${policy.review_rounds_limit}`,
    `${roles.length} 个 Agent · 最大并发 ${policy.max_concurrency} · Review 轮数上限 ${policy.review_rounds_limit}`,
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
      "This overview only summarizes Agents and the global collaboration policy; open settings to edit.",
      "概览仅展示 Agent 角色与全局协作策略摘要，如需编辑请打开设置。",
    ),
  });

  const rolesEmpty = roles.length === 0;
  const buildAgentsSection = (rows, warningNodes) =>
    child("section", {
      id: "agent-team-overview-agents",
      label: `Agents (${roles.length})`,
      children: rolesEmpty
        ? [buildAgentsEmptyState(locale, writable, "agent-team-overview-agents")]
        : [
            child("stack", {
              id: "agent-team-overview-agents-list",
              children: [...rows, ...warningNodes],
            }),
          ],
    });

  if (rolesEmpty) {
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
  for (let index = 0; index < roles.length; index += 1) {
    const role = roles[index];
    const roleId = roleIdOf(role);
    if (!roleId) {
      continue;
    }
    const row = buildOverviewRoleRow(role, locale);
    entries.push({
      index,
      row,
      nodes: uiNodeCount(row),
      custom: !roleIsBuiltin(role, roleId),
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
            id: "agent-team-overview-roles-truncated",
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
  roleSession = null;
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
  if (actionId === "agent_team.create.provider_changed") {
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
  } else if (actionId === "agent_team.create.model_changed") {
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
      message: errors.general ?? errors.roleId ?? "",
      dialog: buildCreateDialog(values, errors, locale, true),
    };
  };
  const roleId = String(values["agent-team-create-role-id"] ?? "").trim();
  if (!/^[a-z0-9_-]{2,32}$/.test(roleId)) {
    const message = tr(
      locale,
      "role_id must be 2 to 32 lowercase letters, digits, underscores or hyphens.",
      "role_id 必须为 2–32 位小写字母、数字、下划线或连字符。",
    );
    return fail({ roleId: message, general: message });
  }
  if (rolesCache.length === 0) {
    try {
      await fetchRolesList();
    } catch (error) {
      logStderr(`host.agent_team.roles.list failed: ${errorMessage(error)}`);
    }
  }
  const duplicate =
    BUILTIN_ROLE_IDS.has(roleId) ||
    rolesCache.some((role) => roleIdOf(role) === roleId);
  if (duplicate) {
    const message = tr(
      locale,
      `role_id "${roleId}" is already in use. Choose a different role_id.`,
      `role_id "${roleId}" 已被使用，请更换 role_id。`,
    );
    return fail({ roleId: message, general: message });
  }
  const displayInput = String(values["agent-team-create-display-name"] ?? "").trim();
  const displayName = displayInput !== "" ? displayInput : roleId;
  const provider = String(values["agent-team-create-provider"] ?? "").trim();
  const model = String(values["agent-team-create-model"] ?? "").trim();
  const effort = String(values["agent-team-create-effort"] ?? "").trim();
  const systemPrompt =
    typeof values["agent-team-create-system-prompt"] === "string"
      ? values["agent-team-create-system-prompt"]
      : "";
  const input = {
    role_id: roleId,
    display_name: displayName,
    provider: provider || null,
    model: model || null,
    reasoning_effort: effort || null,
    prefer_heterogeneous: false,
    system_prompt: systemPrompt,
  };
  try {
    await hostCall("host.agent_team.roles.upsert", { input });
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
// Role dialog handlers
// ---------------------------------------------------------------------------

async function handleRoleOpen(roleId, context) {
  const locale = localeFromContext(context);
  const role = await lookupRole(roleId);
  if (!role) {
    return {
      ok: false,
      message: tr(locale, `Unknown Agent: ${roleId}`, `未知的 Agent：${roleId}`),
    };
  }
  if (providersCache.length === 0) {
    await refreshProviders();
  }
  createSession = null;
  roleSession = createRoleSession(role);
  return { ok: true, dialog: buildRoleDetailDialog(roleSession, context) };
}

async function handleRoleDraftChange(actionId, context, payload) {
  const locale = localeFromContext(context);
  const roleId = resolveDraftFieldRoleId(payload);
  if (!roleId) {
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
  const session = await ensureRoleSession(roleId);
  if (!session) {
    return {
      ok: false,
      message: tr(locale, `Unknown Agent: ${roleId}`, `未知的 Agent：${roleId}`),
    };
  }
  applyRoleFormValues(session.draft, roleId, payloadValues(payload));
  applyRoleFieldPayload(session.draft, roleId, payload);
  if (actionId === "agent_team.role.provider_changed") {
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
  } else if (actionId === "agent_team.role.model_changed") {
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
  return { ok: true, dialog: buildRoleDetailDialog(session, context) };
}

async function handleRoleResetDefault(context) {
  const locale = localeFromContext(context);
  if (!roleSession) {
    return {
      ok: false,
      message: tr(locale, "No Agent dialog is open.", "没有打开的 Agent 弹窗。"),
    };
  }
  if (!roleSession.builtin) {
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
  const selection = defaultRoleModelSelection();
  roleSession.draft.provider = selection.provider;
  roleSession.draft.model = selection.model;
  roleSession.draft.reasoning_effort = selection.reasoning_effort;
  roleSession.draft.prefer_heterogeneous = roleSession.roleId === "reviewer";
  return { ok: true, dialog: buildRoleDetailDialog(roleSession, context) };
}

function handleRoleUndo(context) {
  const locale = localeFromContext(context);
  if (!roleSession) {
    return {
      ok: false,
      message: tr(locale, "No Agent dialog is open.", "没有打开的 Agent 弹窗。"),
    };
  }
  roleSession.draft = { ...roleSession.saved };
  return { ok: true, dialog: buildRoleDetailDialog(roleSession, context) };
}

async function handleRoleSave(context, payload) {
  const locale = localeFromContext(context);
  if (!roleSession) {
    return {
      ok: false,
      message: tr(locale, "No Agent dialog is open.", "没有打开的 Agent 弹窗。"),
    };
  }
  const session = roleSession;
  applyRoleFormValues(session.draft, session.roleId, payloadValues(payload));
  applyRoleFieldPayload(session.draft, session.roleId, payload);
  const roleId = session.roleId;
  const draft = session.draft;
  const input = {
    role_id: roleId,
    provider: String(draft.provider ?? "").trim() || null,
    model: String(draft.model ?? "").trim() || null,
    reasoning_effort: String(draft.reasoning_effort ?? "").trim() || null,
    prefer_heterogeneous: draft.prefer_heterogeneous === true,
  };
  if (!session.builtin) {
    input.display_name = String(draft.display_name ?? "").trim() || roleId;
    input.system_prompt =
      typeof draft.system_prompt === "string" ? draft.system_prompt : "";
  }
  try {
    await hostCall("host.agent_team.roles.upsert", { input });
    await notifyUiInvalidated();
    const displayName = session.builtin
      ? session.displayName || roleId
      : input.display_name;
    roleSession = null;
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

async function handleRolePreview(context, payload) {
  const locale = localeFromContext(context);
  if (!roleSession) {
    return {
      ok: false,
      message: tr(locale, "No Agent dialog is open.", "没有打开的 Agent 弹窗。"),
    };
  }
  const session = roleSession;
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
  applyRoleFormValues(session.draft, session.roleId, payloadValues(payload));
  applyRoleFieldPayload(session.draft, session.roleId, payload);
  try {
    const result = await hostCall("host.agent_team.roles.preview_prompt", {
      role_id: session.roleId,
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
          effective_role_prompt:
            typeof data.effective_role_prompt === "string"
              ? data.effective_role_prompt
              : "",
          composed_prompt:
            typeof data.composed_prompt === "string" ? data.composed_prompt : "",
        },
        locale,
        session.roleId,
      ),
    };
  } catch (error) {
    return { ok: false, message: errorMessage(error) };
  }
}

async function handleRoleDeleteOpen(context, payload) {
  const locale = localeFromContext(context);
  if (!roleSession) {
    return {
      ok: false,
      message: tr(locale, "No Agent dialog is open.", "没有打开的 Agent 弹窗。"),
    };
  }
  const session = roleSession;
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
  applyRoleFormValues(session.draft, session.roleId, payloadValues(payload));
  applyRoleFieldPayload(session.draft, session.roleId, payload);
  return { ok: true, dialog: buildDeleteConfirmDialog(session, locale) };
}

async function handleRoleDeleteConfirm(context) {
  const locale = localeFromContext(context);
  if (!roleSession) {
    return {
      ok: false,
      message: tr(locale, "No Agent dialog is open.", "没有打开的 Agent 弹窗。"),
    };
  }
  const session = roleSession;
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
  const roleId = session.roleId;
  const displayName = session.savedDisplayName || roleId;
  try {
    await hostCall("host.agent_team.roles.delete", { role_id: roleId });
    await notifyUiInvalidated();
    roleSession = null;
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
  if (actionId === "agent_team.retry") {
    successBanner = false;
    const result = await buildOverview(withoutSimulatedState(context));
    return { ok: true, nodes: result.nodes };
  }
  if (isGuardedAction(actionId) && !writable) {
    return { ok: false, message: noPermissionMessage(locale) };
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
  if (actionId === "agent-team.refresh_roles") {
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
    return { ok: true, close_dialog: true };
  }
  if (actionId === "agent_team.role.create_open") {
    return handleCreateOpen(context, "agent-team-overview");
  }
  if (actionId === "agent_team.role.create_cancel") {
    createSession = null;
    return { ok: true, close_dialog: true };
  }
  if (actionId === "agent_team.role.create_submit") {
    return handleCreateSubmit(context, payload, "agent-team-overview");
  }
  if (
    actionId === "agent_team.create.provider_changed" ||
    actionId === "agent_team.create.model_changed" ||
    actionId === "agent_team.create.draft_changed"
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
    if (nextTab === "policy" || nextTab === "agents") {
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
    roleSession = null;
    createSession = null;
    return { ok: true, close_dialog: true };
  }
  if (actionId === "agent_team.role.preview_back") {
    if (!roleSession) {
      return {
        ok: false,
        message: tr(
          locale,
          "No Agent dialog to return to.",
          "没有可返回的 Agent 弹窗。",
        ),
      };
    }
    return { ok: true, dialog: buildRoleDetailDialog(roleSession, context) };
  }
  if (actionId === "agent_team.role.delete_cancel") {
    if (!roleSession) {
      return { ok: true, close_dialog: true };
    }
    return { ok: true, dialog: buildRoleDetailDialog(roleSession, context) };
  }
  if (actionId.startsWith("agent_team.role.open.")) {
    const roleId = actionId.slice("agent_team.role.open.".length);
    return handleRoleOpen(roleId, context);
  }
  if (actionId === "agent_team.role.create_open") {
    return handleCreateOpen(context, "agent-team-settings");
  }
  if (actionId === "agent_team.role.create_cancel") {
    createSession = null;
    return { ok: true, close_dialog: true };
  }
  if (actionId === "agent_team.role.create_submit") {
    return handleCreateSubmit(context, payload, "agent-team-settings");
  }
  if (
    actionId === "agent_team.create.provider_changed" ||
    actionId === "agent_team.create.model_changed" ||
    actionId === "agent_team.create.draft_changed"
  ) {
    return handleCreateFieldChange(actionId, context, payload);
  }
  if (
    actionId === "agent_team.role.provider_changed" ||
    actionId === "agent_team.role.model_changed" ||
    actionId === "agent_team.role.draft_changed"
  ) {
    return handleRoleDraftChange(actionId, context, payload);
  }
  if (actionId === "agent_team.role.reset_default") {
    return handleRoleResetDefault(context);
  }
  if (actionId === "agent_team.role.undo") {
    return handleRoleUndo(context);
  }
  if (actionId === "agent_team.role.save") {
    return handleRoleSave(context, payload);
  }
  if (actionId === "agent_team.role.preview") {
    return handleRolePreview(context, payload);
  }
  if (actionId === "agent_team.role.delete_open") {
    return handleRoleDeleteOpen(context, payload);
  }
  if (actionId === "agent_team.role.delete_confirm") {
    return handleRoleDeleteConfirm(context);
  }
  if (actionId === "agent_team.policy.changed") {
    return handlePolicyChanged(context, payload);
  }
  if (actionId === "agent_team.policy.save") {
    return handlePolicySave(context, payload);
  }
  if (actionId === "agent-team.refresh_roles") {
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
    activeTab = context.tab === "policy" ? "policy" : "agents";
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
    if (params.command_id === "agent-team.open_roles") {
      respond(id, {
        ok: true,
        result: {
          roles: rolesCache.map((role) => ({
            roleId: roleIdOf(role),
            displayName: roleDisplayNameOf(role),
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
