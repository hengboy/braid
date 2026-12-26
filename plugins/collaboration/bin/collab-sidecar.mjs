#!/usr/bin/env node

const ACKNOWLEDGED_CAPABILITIES = [
  "role:orchestrate",
  "settings:own",
  "providers:read",
];

const BUILTIN_ROLES = [
  {
    roleId: "orchestrator",
    displayName: "Orchestrator",
    canDelegate: true,
    maxChildDepth: 1,
    summary: "Coordinates scoped delegation and synthesizes the final result.",
  },
  {
    roleId: "scout",
    displayName: "Scout",
    canDelegate: false,
    maxChildDepth: 0,
    summary: "Collects bounded, evidence-backed context.",
  },
  {
    roleId: "implementer",
    displayName: "Implementer",
    canDelegate: false,
    maxChildDepth: 0,
    summary: "Implements scoped changes and verifies them.",
  },
  {
    roleId: "reviewer",
    displayName: "Reviewer",
    canDelegate: false,
    maxChildDepth: 0,
    summary: "Reviews changes independently for gaps and regressions.",
  },
];

const BUILTIN_ROLE_IDS = new Set(BUILTIN_ROLES.map((role) => role.roleId));
const EFFORT_OPTIONS = ["low", "medium", "high", "xhigh"];
const PERMISSION_POLICIES = ["read_only", "auto_write", "isolated_write"];
const DEFAULT_POLICY = {
  max_concurrency: 4,
  auto_merge_if_clean: false,
  review_rounds_used: 0,
  review_rounds_limit: 2,
  auto_feedback_to_lead: true,
};
const HOST_CALL_TIMEOUT_MS = 8000;
const ROLE_ID_ERROR_MESSAGE =
  "role_id must be 2 to 32 characters matching [a-z0-9_-].";
const CREATE_FIELD_IDS = [
  "collab-create-role-id",
  "collab-create-display-name",
  "collab-create-provider",
  "collab-create-model",
  "collab-create-effort",
  "collab-create-policy",
  "collab-create-system-prompt",
];

const settings = {
  auto_feedback_to_lead: true,
  default_permission_policy: "isolated_write",
};

let activated = false;
let interactionCount = 0;
let lastAction = null;

let nextCallbackId = 1;
const pendingCalls = new Map();

let draftContextKey = null;
const roleDrafts = new Map();
let createValues = null;
let providersCache = [];
let rolesCache = { contextKey: null, roles: [] };
let policyCache = { threadId: null, policy: null };

function logStderr(message) {
  try {
    process.stderr.write(`collab-sidecar: ${message}\n`);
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

function mergeSettings(values) {
  if (!values || typeof values !== "object") {
    return;
  }
  for (const key of Object.keys(values)) {
    if (values[key] !== undefined) {
      settings[key] = values[key];
    }
  }
}

function handleNotification(method, params) {
  if (method === "settings.updated") {
    const args = params && typeof params === "object" ? params : {};
    mergeSettings(args.values);
  }
}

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

function normalizePermission(value) {
  return value === "auto_write" || value === "isolated_write"
    ? value
    : "read_only";
}

function normalizePolicy(policy) {
  const base = { ...DEFAULT_POLICY };
  if (!policy || typeof policy !== "object") {
    return base;
  }
  return {
    max_concurrency: asNumber(policy.max_concurrency, DEFAULT_POLICY.max_concurrency),
    auto_merge_if_clean: policy.auto_merge_if_clean === true,
    review_rounds_used: asNumber(policy.review_rounds_used, 0),
    review_rounds_limit: asNumber(
      policy.review_rounds_limit,
      DEFAULT_POLICY.review_rounds_limit,
    ),
    auto_feedback_to_lead: policy.auto_feedback_to_lead !== false,
  };
}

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
  return typeof id === "string" ? id : id === undefined || id === null ? "" : String(id);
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
  return typeof id === "string" ? id : id === undefined || id === null ? "" : String(id);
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

function permissionOptions() {
  return PERMISSION_POLICIES.map((policy) => ({ value: policy, label: policy }));
}

function effortOptionsFor(current) {
  const options = [{ value: "", label: "Model default" }];
  for (const effort of EFFORT_OPTIONS) {
    options.push({ value: effort, label: effort });
  }
  const currentValue = typeof current === "string" ? current : "";
  if (
    currentValue.trim() !== "" &&
    !EFFORT_OPTIONS.includes(currentValue) &&
    currentValue !== ""
  ) {
    options.push({ value: currentValue, label: currentValue });
  }
  return options;
}

// ---------------------------------------------------------------------------
// collab-overview panel
// ---------------------------------------------------------------------------

async function loadSettingsFromHost() {
  try {
    const result = await hostCall("host.settings.get", {});
    const values =
      result && typeof result === "object" && result.values &&
      typeof result.values === "object"
        ? result.values
        : null;
    if (values) {
      mergeSettings(values);
    }
    return true;
  } catch (error) {
    logStderr(`host.settings.get failed: ${errorMessage(error)}`);
    return false;
  }
}

function overviewRolesParams(context) {
  const ctx = context && typeof context === "object" ? context : {};
  return {
    project_id: ctx.project_id ?? null,
    thread_id: ctx.thread_id ?? null,
  };
}

async function loadOverviewRoles(context) {
  const result = await hostCall("host.collab.roles.list", overviewRolesParams(context));
  return extractRoles(result);
}

function buildOverviewNodes(roles) {
  const feedbackEnabled = settings.auto_feedback_to_lead !== false;
  const feedbackLabel = `Auto-feedback to lead: ${feedbackEnabled ? "enabled" : "disabled"}`;
  const roleNodes = roles
    .filter((role) => role && typeof role === "object")
    .map((role) => {
      const roleId = String(role.role_id ?? role.roleId ?? "");
      const displayName = String(role.display_name ?? role.displayName ?? roleId);
      const prompt =
        typeof role.system_prompt === "string"
          ? role.system_prompt
          : typeof role.summary === "string"
            ? role.summary
            : "";
      const canDelegate = role.can_delegate === true || role.canDelegate === true;
      const maxDepth = asNumber(
        role.max_child_depth ?? role.maxChildDepth,
        0,
      );
      const delegation = canDelegate
        ? `delegates up to depth ${maxDepth}`
        : "leaf role";
      return child("card", {
        id: `role-${roleId}`,
        label: displayName,
        children: [
          child("text", { text: prompt }),
          child("kv", { label: "Delegation", value: delegation }),
        ],
      });
    });

  return [
    child("stack", {
      id: "collab-overview-root",
      label: "Collaboration",
      children: [
        child("callout", {
          id: "collab-feedback",
          tone: feedbackEnabled ? "info" : "warning",
          text: feedbackLabel,
        }),
        child("kv", {
          id: "collab-policy",
          label: "Default child permission policy",
          value:
            typeof settings.default_permission_policy === "string"
              ? settings.default_permission_policy
              : "isolated_write",
        }),
        child("kv", {
          id: "collab-interactions",
          label: "Panel interactions",
          value: String(interactionCount),
        }),
        child("row", {
          id: "collab-actions",
          children: [
            child("button", {
              id: "collab-toggle-feedback",
              label: "Toggle auto-feedback",
              action_id: "collaboration.toggle_auto_feedback",
              tone: "info",
            }),
            child("button", {
              id: "collab-refresh-roles",
              label: "Refresh roles",
              action_id: "collaboration.refresh_roles",
            }),
          ],
        }),
        child("list", {
          id: "collab-roles",
          label: `Roles (${roles.length})`,
          children: roleNodes,
        }),
        child("code", {
          id: "collab-state",
          label: "Effective runtime state",
          text: JSON.stringify(
            {
              activated,
              settings,
              interaction_count: interactionCount,
              last_action: lastAction,
            },
            null,
            2,
          ),
        }),
      ],
    }),
  ];
}

async function loadOverview(context) {
  await loadSettingsFromHost();
  const roles = await loadOverviewRoles(context);
  return { roles, nodes: buildOverviewNodes(roles) };
}

async function renderOverviewNodes(context) {
  await loadSettingsFromHost();
  let roles;
  try {
    roles = await loadOverviewRoles(context);
  } catch (error) {
    const message = errorMessage(error);
    return [
      child("stack", {
        id: "collab-overview-root",
        label: "Collaboration",
        children: [
          child("callout", {
            id: "collab-feedback",
            tone: "danger",
            label: "Collaboration data unavailable",
            text: message,
          }),
        ],
      }),
    ];
  }
  return buildOverviewNodes(roles);
}

async function handleOverviewAction(params) {
  const payload =
    params.payload && typeof params.payload === "object" ? params.payload : {};
  const actionId = String(params.action_id ?? "");
  const context =
    params.context && typeof params.context === "object" ? params.context : {};
  interactionCount += 1;
  lastAction = actionId;

  if (actionId === "collaboration.toggle_auto_feedback") {
    const current = settings.auto_feedback_to_lead !== false;
    const next = !current;
    try {
      const result = await hostCall("host.settings.set", {
        values: { auto_feedback_to_lead: next },
      });
      const values =
        result && typeof result === "object" && result.values &&
        typeof result.values === "object"
          ? result.values
          : {};
      mergeSettings(values);
      if (!Object.prototype.hasOwnProperty.call(values, "auto_feedback_to_lead")) {
        settings.auto_feedback_to_lead = next;
      }
      await notifyUiInvalidated();
      const enabled = settings.auto_feedback_to_lead !== false;
      const nodes = await renderOverviewNodes(context);
      return {
        ok: true,
        message: `Auto-feedback is now ${enabled ? "enabled" : "disabled"}`,
        nodes,
      };
    } catch (error) {
      const message = errorMessage(error);
      const nodes = await renderOverviewNodes(context);
      return { ok: false, message, nodes };
    }
  }

  if (actionId === "collaboration.refresh_roles") {
    try {
      const { roles, nodes } = await loadOverview(context);
      return {
        ok: true,
        message: `Loaded ${roles.length} collaboration roles`,
        nodes,
      };
    } catch (error) {
      const message = errorMessage(error);
      const nodes = await renderOverviewNodes(context);
      return { ok: false, message, nodes };
    }
  }

  const nodes = await renderOverviewNodes(context);
  return {
    ok: false,
    message: `Unknown action: ${actionId}`,
    nodes,
  };
}

// ---------------------------------------------------------------------------
// collab-settings panel
// ---------------------------------------------------------------------------

function parseSettingsContext(context) {
  const ctx = context && typeof context === "object" ? context : {};
  const rawScope = typeof ctx.scope === "string" ? ctx.scope : "";
  const scope =
    rawScope === "global" || rawScope === "project" || rawScope === "thread"
      ? rawScope
      : "global";
  const projectId =
    typeof ctx.project_id === "string" && ctx.project_id.length > 0
      ? ctx.project_id
      : null;
  const threadId =
    typeof ctx.thread_id === "string" && ctx.thread_id.length > 0
      ? ctx.thread_id
      : null;
  const scopeId =
    scope === "project" ? projectId : scope === "thread" ? threadId : null;
  return { scope, projectId, threadId, scopeId };
}

function contextKeyFor(ctx) {
  return `${ctx.scope}|${ctx.projectId ?? ""}|${ctx.threadId ?? ""}`;
}

function prepareSettingsContext(ctx) {
  const key = contextKeyFor(ctx);
  if (draftContextKey !== key) {
    draftContextKey = key;
    roleDrafts.clear();
    createValues = null;
  }
  if (policyCache.threadId !== ctx.threadId) {
    policyCache = { threadId: ctx.threadId, policy: null };
  }
  return key;
}

function settingsRoleListParams(ctx) {
  if (ctx.scope === "project") {
    return { project_id: ctx.projectId };
  }
  if (ctx.scope === "thread") {
    return { project_id: ctx.projectId, thread_id: ctx.threadId };
  }
  return {};
}

async function fetchRolesList(ctx) {
  const result = await hostCall(
    "host.collab.roles.list",
    settingsRoleListParams(ctx),
  );
  return extractRoles(result);
}

async function loadThreadPolicy(threadId) {
  if (!threadId) {
    return { ...DEFAULT_POLICY };
  }
  try {
    const result = await hostCall("host.collab.policy.get", {
      thread_id: threadId,
    });
    let raw = null;
    if (result && typeof result === "object") {
      if (result.policy && typeof result.policy === "object") {
        raw = result.policy;
      } else if ("max_concurrency" in result) {
        raw = result;
      }
    }
    if (raw) {
      const normalized = normalizePolicy(raw);
      policyCache = { threadId, policy: normalized };
      return normalized;
    }
  } catch (error) {
    logStderr(`host.collab.policy.get failed: ${errorMessage(error)}`);
  }
  if (policyCache && policyCache.threadId === threadId && policyCache.policy) {
    return policyCache.policy;
  }
  return { ...DEFAULT_POLICY };
}

function buildSettingsHeaderNodes() {
  return [
    child("text", {
      id: "collab-settings-heading",
      text: "Collaboration roles",
    }),
    child("text", {
      id: "collab-settings-description",
      text: "Role models, prompts and permissions resolved across precedence layers.",
    }),
    child("button", {
      id: "collab-role-create-open",
      label: "+ Custom role",
      action_id: "collab.role.create_open",
    }),
    child("text", {
      id: "collab-inheritance-chain",
      text: "builtin <- global <- project <- thread",
    }),
  ];
}

function buildRoleCard(role) {
  const roleId = String(role.role_id ?? "");
  const displayName =
    typeof role.display_name === "string" && role.display_name.length > 0
      ? role.display_name
      : roleId;
  const builtin = role.builtin === true;
  const draft = roleDrafts.get(roleId) ?? null;

  const roleProvider = typeof role.provider === "string" ? role.provider : "";
  const roleModel = typeof role.model === "string" ? role.model : "";
  const roleReasoning =
    typeof role.reasoning_effort === "string" ? role.reasoning_effort : "";

  const currentProvider =
    draft && typeof draft.provider === "string"
      ? draft.provider
      : roleProvider;
  const currentModel =
    draft && typeof draft.model === "string" ? draft.model : roleModel;
  const currentReasoning =
    draft && typeof draft.reasoning_effort === "string"
      ? draft.reasoning_effort
      : roleReasoning;

  const providerOptions = [];
  for (const provider of providersCache) {
    const value = providerIdOf(provider);
    if (!value) {
      continue;
    }
    providerOptions.push({ value, label: providerLabelOf(provider) });
  }
  if (
    currentProvider &&
    !providerOptions.some((option) => option.value === currentProvider)
  ) {
    providerOptions.push({ value: currentProvider, label: currentProvider });
  }

  const providerObject = findProvider(currentProvider);
  const modelOptions = providerModels(providerObject)
    .map((model) => ({
      value: modelIdOf(model),
      label: modelLabelOf(model),
    }))
    .filter((option) => option.value !== "");

  const inherited =
    typeof role.inherited_from === "string" && role.inherited_from.length > 0
      ? role.inherited_from
      : "builtin";
  const promptSource =
    typeof role.prompt_source === "string" && role.prompt_source.length > 0
      ? role.prompt_source
      : "builtin";
  const maxDepth = asNumber(role.max_child_depth, 0);

  const children = [];
  children.push(
    child("text", {
      id: `collab-role-meta-${roleId}`,
      text: `${roleId} · ${builtin ? "Built-in" : "Custom role"}`,
    }),
  );
  children.push(
    child("badge", {
      id: `collab-role-inherited-${roleId}`,
      label: `inherited_from: ${inherited}`,
      tone: "neutral",
    }),
  );
  if (role.can_delegate === true) {
    children.push(
      child("badge", {
        id: `collab-role-delegate-${roleId}`,
        label: "Can delegate",
        tone: "info",
      }),
    );
  }
  if (maxDepth > 0) {
    children.push(
      child("badge", {
        id: `collab-role-depth-${roleId}`,
        label: `Max depth ${maxDepth}`,
        tone: "neutral",
      }),
    );
  }
  children.push(
    child("text", {
      id: `collab-role-prompt-source-${roleId}`,
      text: `prompt_source: ${promptSource}`,
    }),
  );

  if (!builtin) {
    children.push(
      child("input", {
        id: `collab-role-${roleId}-display-name`,
        label: "Display name",
        value: displayName,
      }),
    );
  }

  children.push(
    child("grid", {
      columns: 2,
      children: [
        child("select", {
          id: `collab-role-${roleId}-provider`,
          label: "Provider",
          value: currentProvider,
          options: providerOptions,
          on_change_action_id: "collab.role.provider_changed",
        }),
        child("select", {
          id: `collab-role-${roleId}-model`,
          label: "Model",
          value: currentModel,
          options: modelOptions,
          allow_custom: true,
          custom_placeholder: "Enter a model id",
          on_change_action_id: "collab.role.model_changed",
        }),
      ],
    }),
  );

  children.push(
    child("grid", {
      columns: 2,
      children: [
        child("select", {
          id: `collab-role-${roleId}-reasoning`,
          label: "Reasoning effort",
          value: currentReasoning,
          options: effortOptionsFor(currentReasoning),
          on_change_action_id: "collab.role.reasoning_changed",
        }),
        child("select", {
          id: `collab-role-${roleId}-permission`,
          label: "Permission policy",
          value: normalizePermission(role.permission_policy),
          options: permissionOptions(),
        }),
      ],
    }),
  );

  children.push(
    child("switch", {
      id: `collab-role-${roleId}-heterogeneous`,
      label: "prefer_heterogeneous",
      description:
        "Prefer a different provider from the lead session and the implementer.",
      checked: role.prefer_heterogeneous === true,
    }),
  );

  children.push(
    child("textarea", {
      id: `collab-role-${roleId}-prompt`,
      label: "System prompt",
      rows: 5,
      value: typeof role.system_prompt === "string" ? role.system_prompt : "",
    }),
  );

  const actionButtons = [
    child("button", {
      id: `collab-role-save-${roleId}`,
      label: "Save",
      action_id: `collab.role.save.${roleId}`,
      tone: "info",
    }),
    child("button", {
      id: `collab-role-reset-${roleId}`,
      label: "Reset",
      action_id: `collab.role.reset.${roleId}`,
    }),
    child("button", {
      id: `collab-role-preview-${roleId}`,
      label: "Preview effective prompt",
      action_id: `collab.role.preview.${roleId}`,
    }),
  ];
  if (!builtin) {
    actionButtons.push(
      child("button", {
        id: `collab-role-delete-${roleId}`,
        label: "Delete",
        tone: "danger",
        action_id: `collab.role.delete.${roleId}`,
        confirm: {
          title: "Delete this role?",
          message: `Delete custom role "${displayName}"? This cannot be undone.`,
          confirm_label: "Delete",
          cancel_label: "Cancel",
        },
      }),
    );
  }
  children.push(
    child("row", {
      id: `collab-role-actions-${roleId}`,
      children: actionButtons,
    }),
  );

  return child("card", {
    id: `collab-role-${roleId}`,
    label: displayName,
    children,
  });
}

function buildPolicySection(policy) {
  const base = normalizePolicy(policy);
  return child("section", {
    id: "collab-policy-section",
    label: "Current thread policy",
    description:
      "Concurrency, automatic merge and review round limits for this conversation.",
    children: [
      child("grid", {
        columns: 2,
        children: [
          child("input", {
            id: "collab-policy-max-concurrency",
            label: "max_concurrency",
            input_type: "number",
            value: String(base.max_concurrency),
            min: 1,
            max: 16,
            step: 1,
          }),
          child("text", { text: "1 to 16 concurrent child runs." }),
          child("input", {
            id: "collab-policy-review-rounds",
            label: "review_rounds_limit",
            input_type: "number",
            value: String(base.review_rounds_limit),
            min: 1,
            max: 10,
            step: 1,
          }),
          child("text", {
            id: "collab-policy-review-rounds-hint",
            text: `Used ${base.review_rounds_used} of ${base.review_rounds_limit} rounds.`,
          }),
        ],
      }),
      child("switch", {
        id: "collab-policy-auto-merge",
        label: "auto_merge_if_clean",
        description:
          "Allow lead agent (collab_merge_worktree) to merge clean isolated worktrees without asking first (still creates a checkpoint; conflicts always pause).",
        checked: base.auto_merge_if_clean === true,
      }),
      child("switch", {
        id: "collab-policy-auto-feedback",
        label: "Auto-feedback results to lead session",
        description:
          "Automatically return completed child run results to the main session and continue processing.",
        checked: base.auto_feedback_to_lead !== false,
      }),
      child("button", {
        id: "collab-policy-save",
        label: "Save policy",
        action_id: "collab.policy.save",
        tone: "info",
      }),
    ],
  });
}

async function renderSettingsNodes(context) {
  const ctx = parseSettingsContext(context);
  prepareSettingsContext(ctx);
  await refreshProviders();

  let roles = null;
  let rolesError = null;
  try {
    roles = await fetchRolesList(ctx);
  } catch (error) {
    rolesError = error;
  }

  let policy = null;
  if (ctx.scope === "thread" && ctx.threadId) {
    policy = await loadThreadPolicy(ctx.threadId);
  }

  if (rolesError !== null) {
    return [
      child("stack", {
        id: "collab-settings-root",
        children: [
          ...buildSettingsHeaderNodes(),
          child("callout", {
            id: "collab-settings-error",
            tone: "danger",
            label: "Could not load collaboration roles",
            text: errorMessage(rolesError),
          }),
        ],
      }),
    ];
  }

  rolesCache = { contextKey: contextKeyFor(ctx), roles };
  let usedNodes =
    1 +
    buildSettingsHeaderNodes().reduce(
      (sum, node) => sum + uiNodeCount(node),
      0,
    );
  const children = [...buildSettingsHeaderNodes()];
  const policyNode =
    ctx.scope === "thread" && ctx.threadId
      ? buildPolicySection(policy ?? DEFAULT_POLICY)
      : null;
  if (policyNode) {
    usedNodes += uiNodeCount(policyNode);
  }
  const ROLE_NODE_BUDGET = 470;
  let omittedRoles = 0;
  for (const role of roles) {
    if (!role || typeof role !== "object") {
      continue;
    }
    const roleId = String(role.role_id ?? "");
    if (!roleId) {
      continue;
    }
    const card = buildRoleCard(role);
    const cardNodes = uiNodeCount(card);
    if (usedNodes + cardNodes > ROLE_NODE_BUDGET) {
      omittedRoles += 1;
      continue;
    }
    usedNodes += cardNodes;
    children.push(card);
  }
  if (omittedRoles > 0) {
    children.push(
      child("callout", {
        id: "collab-roles-truncated",
        tone: "warning",
        label: "More roles hidden",
        text: `${omittedRoles} additional role(s) are omitted to stay within the host UI node limit. Remove unused custom roles to see them.`,
      }),
    );
  }
  if (policyNode) {
    children.push(policyNode);
  }
  return [
    child("stack", {
      id: "collab-settings-root",
      children,
    }),
  ];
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

function formString(values, key, fallback = "") {
  const raw = values[key];
  if (typeof raw === "string") {
    return raw;
  }
  if (typeof raw === "number") {
    return String(raw);
  }
  if (typeof raw === "boolean") {
    return raw ? "true" : "false";
  }
  return fallback;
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
  const prefix = "collab-role-";
  const tail = `-${suffix}`;
  if (!fieldId.startsWith(prefix) || !fieldId.endsWith(tail)) {
    return null;
  }
  const roleId = fieldId.slice(prefix.length, fieldId.length - tail.length);
  return roleId.length > 0 ? roleId : null;
}

function roleActionTarget(actionId, prefix) {
  if (!actionId.startsWith(prefix)) {
    return null;
  }
  const roleId = actionId.slice(prefix.length);
  return roleId.length > 0 ? roleId : null;
}

function lookupCachedRole(ctx, roleId) {
  if (rolesCache.contextKey !== contextKeyFor(ctx)) {
    return null;
  }
  return (
    rolesCache.roles.find(
      (role) => String(role.role_id ?? "") === roleId,
    ) ?? null
  );
}

async function lookupRoleWithFetch(ctx, roleId) {
  try {
    const roles = await fetchRolesList(ctx);
    rolesCache = { contextKey: contextKeyFor(ctx), roles };
    return (
      roles.find((role) => String(role.role_id ?? "") === roleId) ?? null
    );
  } catch {
    return null;
  }
}

function defaultCreateValues() {
  const firstProvider = providersCache[0] ?? null;
  const firstModel = providerModels(firstProvider)[0] ?? null;
  return {
    "collab-create-role-id": "",
    "collab-create-display-name": "",
    "collab-create-provider": firstProvider ? providerIdOf(firstProvider) : "",
    "collab-create-model": firstModel ? modelIdOf(firstModel) : "",
    "collab-create-effort": firstModel ? modelDefaultEffort(firstModel) : "",
    "collab-create-policy": "read_only",
    "collab-create-system-prompt": "",
  };
}

function mergeCreateForm(payload) {
  const form = payloadValues(payload);
  const base = createValues ? { ...createValues } : defaultCreateValues();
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
  return base;
}

function buildCreateDialog(values, errors = {}) {
  const providerId = values["collab-create-provider"] ?? "";
  const provider = findProvider(providerId);
  const providerOptions = [];
  for (const item of providersCache) {
    const value = providerIdOf(item);
    if (!value) {
      continue;
    }
    providerOptions.push({ value, label: providerLabelOf(item) });
  }
  if (
    providerId &&
    !providerOptions.some((option) => option.value === providerId)
  ) {
    providerOptions.push({ value: providerId, label: providerId });
  }
  const modelOptions = providerModels(provider)
    .map((model) => ({
      value: modelIdOf(model),
      label: modelLabelOf(model),
    }))
    .filter((option) => option.value !== "");

  const roleIdError = errors.roleId ?? null;
  const generalError = errors.general ?? null;

  const nodes = [
    child("grid", {
      columns: 2,
      children: [
        child("input", {
          id: "collab-create-role-id",
          label: "role_id",
          required: true,
          value: values["collab-create-role-id"] ?? "",
          error: roleIdError ?? undefined,
        }),
        child("input", {
          id: "collab-create-display-name",
          label: "display_name",
          value: values["collab-create-display-name"] ?? "",
        }),
      ],
    }),
    child("grid", {
      columns: 2,
      children: [
        child("select", {
          id: "collab-create-provider",
          label: "provider",
          value: providerId,
          options: providerOptions,
          on_change_action_id: "collab.create.provider_changed",
        }),
        child("select", {
          id: "collab-create-model",
          label: "model",
          value: values["collab-create-model"] ?? "",
          options: modelOptions,
          allow_custom: true,
          custom_placeholder: "Enter a model id",
          on_change_action_id: "collab.create.model_changed",
        }),
      ],
    }),
    child("grid", {
      columns: 2,
      children: [
        child("select", {
          id: "collab-create-effort",
          label: "reasoning_effort",
          value: values["collab-create-effort"] ?? "",
          options: effortOptionsFor(values["collab-create-effort"] ?? ""),
        }),
        child("select", {
          id: "collab-create-policy",
          label: "permission_policy",
          value: normalizePermission(values["collab-create-policy"]),
          options: permissionOptions(),
        }),
      ],
    }),
    child("textarea", {
      id: "collab-create-system-prompt",
      label: "system_prompt",
      rows: 5,
      value: values["collab-create-system-prompt"] ?? "",
    }),
  ];
  if (generalError) {
    nodes.push(
      child("callout", {
        id: "collab-create-error",
        tone: "danger",
        text: generalError,
      }),
    );
  }
  nodes.push(
    child("row", {
      id: "collab-create-actions",
      children: [
        child("button", {
          id: "collab-create-cancel",
          label: "Cancel",
          action_id: "collab.role.create_cancel",
        }),
        child("button", {
          id: "collab-create-submit",
          label: "Create role",
          action_id: "collab.role.create_submit",
          tone: "info",
        }),
      ],
    }),
  );
  return {
    id: "collab-create-role",
    title: "New custom role",
    description: "Create a role profile at the selected collaboration scope.",
    size: "lg",
    nodes,
  };
}

async function handleSettingsAction(params) {
  const actionId = String(params.action_id ?? "");
  const payload =
    params.payload && typeof params.payload === "object" ? params.payload : {};
  const context =
    params.context && typeof params.context === "object" ? params.context : {};
  const ctx = parseSettingsContext(context);
  prepareSettingsContext(ctx);

  if (actionId === "collab.role.create_open") {
    await refreshProviders();
    createValues = defaultCreateValues();
    return { ok: true, dialog: buildCreateDialog(createValues, {}) };
  }

  if (actionId === "collab.role.create_cancel") {
    createValues = null;
    return { ok: true, close_dialog: true };
  }

  if (actionId === "collab.role.create_submit") {
    const values = mergeCreateForm(payload);
    createValues = values;
    const roleId = (values["collab-create-role-id"] ?? "").trim();
    if (!/^[a-z0-9_-]{2,32}$/.test(roleId)) {
      return {
        ok: false,
        message: ROLE_ID_ERROR_MESSAGE,
        dialog: buildCreateDialog(values, {
          general: ROLE_ID_ERROR_MESSAGE,
          roleId: ROLE_ID_ERROR_MESSAGE,
        }),
      };
    }
    const displayName = (values["collab-create-display-name"] ?? "").trim();
    const providerValue = (values["collab-create-provider"] ?? "").trim();
    const modelValue = (values["collab-create-model"] ?? "").trim();
    const effortValue = (values["collab-create-effort"] ?? "").trim();
    const permission = normalizePermission(values["collab-create-policy"]);
    const systemPrompt =
      typeof values["collab-create-system-prompt"] === "string"
        ? values["collab-create-system-prompt"]
        : "";
    try {
      await hostCall("host.collab.roles.upsert", {
        input: {
          scope_kind: ctx.scope,
          scope_id: ctx.scopeId,
          role_id: roleId,
          display_name: displayName || roleId,
          provider: providerValue || null,
          model: modelValue || null,
          reasoning_effort: effortValue || null,
          permission_policy: permission,
          prefer_heterogeneous: false,
          system_prompt: systemPrompt,
        },
      });
      await notifyUiInvalidated();
      createValues = null;
      const nodes = await renderSettingsNodes(context);
      return {
        ok: true,
        close_dialog: true,
        toast: { tone: "success", message: "Role created." },
        nodes,
      };
    } catch (error) {
      const message = errorMessage(error);
      createValues = values;
      return {
        ok: false,
        message,
        dialog: buildCreateDialog(values, { general: message }),
      };
    }
  }

  if (actionId === "collab.create.provider_changed") {
    const form = payloadValues(payload);
    const next = mergeCreateForm(payload);
    const fieldId =
      typeof payload.field_id === "string" && payload.field_id.length > 0
        ? payload.field_id
        : "collab-create-provider";
    const value =
      typeof payload.value === "string"
        ? payload.value
        : formString(form, fieldId, next["collab-create-provider"] ?? "");
    const providerId = value || next["collab-create-provider"] || "";
    next["collab-create-provider"] = providerId;
    const provider = await ensureProvider(providerId);
    const firstModel = providerModels(provider)[0] ?? null;
    next["collab-create-model"] = firstModel ? modelIdOf(firstModel) : "";
    next["collab-create-effort"] = firstModel
      ? modelDefaultEffort(firstModel)
      : "";
    createValues = next;
    return { ok: true, dialog: buildCreateDialog(next, {}) };
  }

  if (actionId === "collab.create.model_changed") {
    const form = payloadValues(payload);
    const next = mergeCreateForm(payload);
    let providerId = next["collab-create-provider"] ?? "";
    if (!providerId) {
      providerId = providersCache[0] ? providerIdOf(providersCache[0]) : "";
      next["collab-create-provider"] = providerId;
    }
    const modelValue =
      typeof payload.value === "string"
        ? payload.value
        : formString(form, "collab-create-model", next["collab-create-model"] ?? "");
    next["collab-create-model"] = modelValue;
    let provider = findProvider(providerId);
    if (!provider) {
      await refreshProviders();
      provider = findProvider(providerId);
    }
    const selected =
      providerModels(provider).find(
        (model) => modelIdOf(model) === modelValue,
      ) ?? null;
    next["collab-create-effort"] = selected ? modelDefaultEffort(selected) : "";
    createValues = next;
    return { ok: true, dialog: buildCreateDialog(next, {}) };
  }

  if (actionId === "collab.role.provider_changed") {
    const fieldId = typeof payload.field_id === "string" ? payload.field_id : "";
    const roleId = roleIdFromFieldId(fieldId, "provider");
    if (!roleId) {
      const nodes = await renderSettingsNodes(context);
      return {
        ok: false,
        message: `Unknown role field: ${fieldId}`,
        nodes,
      };
    }
    const form = payloadValues(payload);
    const providerId =
      typeof payload.value === "string"
        ? payload.value
        : formString(form, fieldId, "");
    const provider = await ensureProvider(providerId);
    const firstModel = providerModels(provider)[0] ?? null;
    roleDrafts.set(roleId, {
      provider: providerId,
      model: firstModel ? modelIdOf(firstModel) : "",
      reasoning_effort: firstModel ? modelDefaultEffort(firstModel) : "",
    });
    return { ok: true, nodes: await renderSettingsNodes(context) };
  }

  if (actionId === "collab.role.model_changed") {
    const fieldId = typeof payload.field_id === "string" ? payload.field_id : "";
    const roleId = roleIdFromFieldId(fieldId, "model");
    if (!roleId) {
      const nodes = await renderSettingsNodes(context);
      return {
        ok: false,
        message: `Unknown role field: ${fieldId}`,
        nodes,
      };
    }
    const form = payloadValues(payload);
    const draft = roleDrafts.get(roleId) ?? null;
    if (providersCache.length === 0) {
      await refreshProviders();
    }
    let providerId =
      draft && typeof draft.provider === "string" ? draft.provider : "";
    if (!providerId) {
      providerId = formString(form, `collab-role-${roleId}-provider`, "");
    }
    if (!providerId && providersCache.length > 0) {
      providerId = providerIdOf(providersCache[0]);
    }
    const modelValue =
      typeof payload.value === "string"
        ? payload.value
        : formString(
            form,
            `collab-role-${roleId}-model`,
            draft && typeof draft.model === "string" ? draft.model : "",
          );
    const provider = findProvider(providerId);
    const selected =
      providerModels(provider).find(
        (model) => modelIdOf(model) === modelValue,
      ) ?? null;
    roleDrafts.set(roleId, {
      provider: providerId,
      model: modelValue,
      reasoning_effort: selected ? modelDefaultEffort(selected) : "",
    });
    return { ok: true, nodes: await renderSettingsNodes(context) };
  }

  if (actionId === "collab.role.reasoning_changed") {
    const fieldId = typeof payload.field_id === "string" ? payload.field_id : "";
    const roleId = roleIdFromFieldId(fieldId, "reasoning");
    if (!roleId) {
      const nodes = await renderSettingsNodes(context);
      return {
        ok: false,
        message: `Unknown role field: ${fieldId}`,
        nodes,
      };
    }
    const form = payloadValues(payload);
    const draft = roleDrafts.get(roleId) ?? null;
    if (providersCache.length === 0) {
      await refreshProviders();
    }
    let providerId =
      draft && typeof draft.provider === "string" ? draft.provider : "";
    if (!providerId) {
      providerId = formString(form, `collab-role-${roleId}-provider`, "");
    }
    if (!providerId && providersCache.length > 0) {
      providerId = providerIdOf(providersCache[0]);
    }
    const model =
      draft && typeof draft.model === "string"
        ? draft.model
        : formString(form, `collab-role-${roleId}-model`, "");
    const reasoning =
      typeof payload.value === "string"
        ? payload.value
        : formString(
            form,
            `collab-role-${roleId}-reasoning`,
            draft && typeof draft.reasoning_effort === "string"
              ? draft.reasoning_effort
              : "",
          );
    roleDrafts.set(roleId, {
      provider: providerId,
      model,
      reasoning_effort: reasoning,
    });
    return { ok: true, nodes: await renderSettingsNodes(context) };
  }

  if (actionId === "collab.dialog.close") {
    createValues = null;
    return { ok: true, close_dialog: true };
  }

  if (actionId === "collab.policy.save") {
    const form = payloadValues(payload);
    if (!ctx.threadId) {
      const nodes = await renderSettingsNodes(context);
      return {
        ok: false,
        message: "No thread selected for collaboration policy.",
        nodes,
      };
    }
    const basePolicy =
      policyCache.threadId === ctx.threadId && policyCache.policy
        ? policyCache.policy
        : DEFAULT_POLICY;
    const maxConcurrency = clampInteger(
      form["collab-policy-max-concurrency"],
      1,
      16,
      basePolicy.max_concurrency ?? DEFAULT_POLICY.max_concurrency,
    );
    const reviewRounds = clampInteger(
      form["collab-policy-review-rounds"],
      1,
      10,
      basePolicy.review_rounds_limit ?? DEFAULT_POLICY.review_rounds_limit,
    );
    const autoMerge = formBool(
      form,
      "collab-policy-auto-merge",
      basePolicy.auto_merge_if_clean === true,
    );
    const autoFeedback = formBool(
      form,
      "collab-policy-auto-feedback",
      basePolicy.auto_feedback_to_lead !== false,
    );
    try {
      const result = await hostCall("host.collab.policy.update", {
        thread_id: ctx.threadId,
        max_concurrency: maxConcurrency,
        auto_merge_if_clean: autoMerge,
        review_rounds_limit: reviewRounds,
        auto_feedback_to_lead: autoFeedback,
      });
      const returnedPolicy =
        result && typeof result === "object" && result.policy &&
        typeof result.policy === "object"
          ? result.policy
          : null;
      const nextPolicy = returnedPolicy
        ? normalizePolicy(returnedPolicy)
        : normalizePolicy({
            ...basePolicy,
            max_concurrency: maxConcurrency,
            auto_merge_if_clean: autoMerge,
            review_rounds_limit: reviewRounds,
            auto_feedback_to_lead: autoFeedback,
          });
      policyCache = { threadId: ctx.threadId, policy: nextPolicy };
      await notifyUiInvalidated();
      const nodes = await renderSettingsNodes(context);
      return {
        ok: true,
        message: "Collaboration policy saved.",
        toast: { tone: "success", message: "Collaboration policy saved." },
        nodes,
      };
    } catch (error) {
      const message = errorMessage(error);
      const nodes = await renderSettingsNodes(context);
      return { ok: false, message, nodes };
    }
  }

  const saveRoleId = roleActionTarget(actionId, "collab.role.save.");
  if (saveRoleId) {
    const form = payloadValues(payload);
    const draft = roleDrafts.get(saveRoleId) ?? null;
    let role = lookupCachedRole(ctx, saveRoleId);
    if (!role) {
      role = await lookupRoleWithFetch(ctx, saveRoleId);
    }
    const builtin = role
      ? role.builtin === true
      : BUILTIN_ROLE_IDS.has(saveRoleId);
    const roleDisplayName =
      role && typeof role.display_name === "string" && role.display_name
        ? role.display_name
        : saveRoleId;
    const providerValue = formString(
      form,
      `collab-role-${saveRoleId}-provider`,
      draft && typeof draft.provider === "string"
        ? draft.provider
        : typeof role?.provider === "string"
          ? role.provider
          : "",
    );
    const modelValue = formString(
      form,
      `collab-role-${saveRoleId}-model`,
      draft && typeof draft.model === "string"
        ? draft.model
        : typeof role?.model === "string"
          ? role.model
          : "",
    );
    const reasoningValue = formString(
      form,
      `collab-role-${saveRoleId}-reasoning`,
      draft && typeof draft.reasoning_effort === "string"
        ? draft.reasoning_effort
        : typeof role?.reasoning_effort === "string"
          ? role.reasoning_effort
          : "",
    );
    const permissionValue = normalizePermission(
      formString(
        form,
        `collab-role-${saveRoleId}-permission`,
        role?.permission_policy ?? "read_only",
      ),
    );
    const heterogeneous = formBool(
      form,
      `collab-role-${saveRoleId}-heterogeneous`,
      role?.prefer_heterogeneous === true,
    );
    const systemPrompt = formString(
      form,
      `collab-role-${saveRoleId}-prompt`,
      role && typeof role.system_prompt === "string" ? role.system_prompt : "",
    );
    const input = {
      scope_kind: ctx.scope,
      scope_id: ctx.scopeId,
      role_id: saveRoleId,
      provider: providerValue.trim() || null,
      model: modelValue.trim() || null,
      reasoning_effort: reasoningValue.trim() || null,
      permission_policy: permissionValue,
      prefer_heterogeneous: heterogeneous === true,
      system_prompt: systemPrompt,
    };
    if (!builtin) {
      const displayValue = formString(
        form,
        `collab-role-${saveRoleId}-display-name`,
        roleDisplayName,
      ).trim();
      input.display_name = displayValue || roleDisplayName;
    }
    try {
      await hostCall("host.collab.roles.upsert", { input });
      await notifyUiInvalidated();
      roleDrafts.delete(saveRoleId);
      const nodes = await renderSettingsNodes(context);
      return {
        ok: true,
        message: "Role saved.",
        toast: { tone: "success", message: "Role saved." },
        nodes,
      };
    } catch (error) {
      const message = errorMessage(error);
      const nodes = await renderSettingsNodes(context);
      return { ok: false, message, nodes };
    }
  }

  const resetRoleId = roleActionTarget(actionId, "collab.role.reset.");
  if (resetRoleId) {
    let role = lookupCachedRole(ctx, resetRoleId);
    if (!role) {
      role = await lookupRoleWithFetch(ctx, resetRoleId);
    }
    const builtin = role
      ? role.builtin === true
      : BUILTIN_ROLE_IDS.has(resetRoleId);
    try {
      await hostCall("host.collab.roles.reset", {
        scope_kind: ctx.scope,
        scope_id: ctx.scopeId,
        role_id: resetRoleId,
      });
      await notifyUiInvalidated();
      roleDrafts.delete(resetRoleId);
      const message = builtin
        ? "Role reset to default."
        : "Role override cleared.";
      const nodes = await renderSettingsNodes(context);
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

  const deleteRoleId = roleActionTarget(actionId, "collab.role.delete.");
  if (deleteRoleId) {
    try {
      await hostCall("host.collab.roles.delete", {
        scope_kind: ctx.scope,
        scope_id: ctx.scopeId,
        role_id: deleteRoleId,
      });
      await notifyUiInvalidated();
      roleDrafts.delete(deleteRoleId);
      const message = "Role deleted.";
      const nodes = await renderSettingsNodes(context);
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

  const previewRoleId = roleActionTarget(actionId, "collab.role.preview.");
  if (previewRoleId) {
    const form = payloadValues(payload);
    const role = lookupCachedRole(ctx, previewRoleId);
    const prompt = formString(
      form,
      `collab-role-${previewRoleId}-prompt`,
      role && typeof role.system_prompt === "string" ? role.system_prompt : "",
    );
    const permission = normalizePermission(
      formString(
        form,
        `collab-role-${previewRoleId}-permission`,
        role?.permission_policy ?? "read_only",
      ),
    );
    try {
      const result = await hostCall("host.collab.roles.preview_prompt", {
        project_id: ctx.scope === "global" ? null : ctx.projectId,
        thread_id: ctx.scope === "thread" ? ctx.threadId : null,
        role_id: previewRoleId,
        system_prompt_override: prompt,
        permission_policy_override: permission,
      });
      const data = result && typeof result === "object" ? result : {};
      const promptSource =
        typeof data.prompt_source === "string" && data.prompt_source
          ? data.prompt_source
          : "unknown";
      const hostGuardrails =
        typeof data.host_guardrails === "string" ? data.host_guardrails : "";
      const effectiveRolePrompt =
        typeof data.effective_role_prompt === "string"
          ? data.effective_role_prompt
          : "";
      const composedPrompt =
        typeof data.composed_prompt === "string" ? data.composed_prompt : "";
      const dialogId = `collab-preview-${previewRoleId}`;
      return {
        ok: true,
        dialog: {
          id: dialogId,
          title: "Effective prompt preview",
          description: `${previewRoleId} · ${promptSource}`,
          size: "lg",
          nodes: [
            child("stack", {
              id: dialogId,
              children: [
                child("section", {
                  id: `collab-preview-guardrails-${previewRoleId}`,
                  label: "Host guardrails",
                  children: [child("code", { text: hostGuardrails })],
                }),
                child("section", {
                  id: `collab-preview-role-${previewRoleId}`,
                  label: "Effective role prompt",
                  children: [child("code", { text: effectiveRolePrompt })],
                }),
                child("section", {
                  id: `collab-preview-composed-${previewRoleId}`,
                  label: "Composed prompt",
                  children: [
                    child("code", {
                      id: "collab-composed-prompt",
                      text: composedPrompt,
                    }),
                  ],
                }),
                child("row", {
                  id: `collab-preview-actions-${previewRoleId}`,
                  children: [
                    child("button", {
                      id: "collab-preview-close",
                      label: "Close",
                      action_id: "collab.dialog.close",
                    }),
                  ],
                }),
              ],
            }),
          ],
        },
      };
    } catch (error) {
      return { ok: false, message: errorMessage(error) };
    }
  }

  const nodes = await renderSettingsNodes(context);
  return { ok: false, message: `Unknown action: ${actionId}`, nodes };
}

// ---------------------------------------------------------------------------
// Host JSON-RPC request dispatch
// ---------------------------------------------------------------------------

async function renderPanel(params) {
  const panelId = String(params.panel_id ?? "");
  const context =
    params.context && typeof params.context === "object" ? params.context : {};
  if (panelId === "collab-overview") {
    return {
      title: "Collaboration",
      nodes: await renderOverviewNodes(context),
    };
  }
  if (panelId === "collab-settings") {
    return {
      title: "Collaboration",
      nodes: await renderSettingsNodes(context),
    };
  }
  return null;
}

async function panelAction(params) {
  const panelId = String(params.panel_id ?? "");
  if (panelId === "collab-overview") {
    return handleOverviewAction(params);
  }
  if (panelId === "collab-settings") {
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
    mergeSettings(params.settings);
    if (typeof settings.auto_feedback_to_lead !== "boolean") {
      settings.auto_feedback_to_lead = true;
    }
    if (typeof settings.default_permission_policy !== "string") {
      settings.default_permission_policy = "isolated_write";
    }
    activated = true;
    respond(id, { ok: true, capabilities_ack: [...ACKNOWLEDGED_CAPABILITIES] });
    return;
  }

  if (method === "deactivate") {
    activated = false;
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
    if (params.command_id === "collaboration.open_roles") {
      respond(id, {
        ok: true,
        result: {
          roles: BUILTIN_ROLES.map((role) => ({
            roleId: role.roleId,
            displayName: role.displayName,
            canDelegate: role.canDelegate,
            maxChildDepth: role.maxChildDepth,
          })),
          auto_feedback_to_lead: settings.auto_feedback_to_lead,
          default_permission_policy: settings.default_permission_policy,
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
