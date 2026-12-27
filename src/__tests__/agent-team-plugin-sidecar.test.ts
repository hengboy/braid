import { type ChildProcessWithoutNullStreams, spawn } from "node:child_process";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { afterEach, beforeEach, describe, expect, it } from "vitest";

type UiSelectOption = {
  value: string;
  label: string;
  description?: string | null;
};

type UiNode = {
  kind: string;
  id?: string | null;
  label?: string | null;
  text?: string | null;
  value?: string | null;
  action_id?: string | null;
  error?: string | null;
  checked?: boolean | null;
  on_change_action_id?: string | null;
  options?: UiSelectOption[] | null;
  confirm?: Record<string, unknown> | null;
  nodes?: UiNode[] | null;
  children?: UiNode[];
  [key: string]: unknown;
};

type RpcMessage = {
  jsonrpc?: string;
  id?: string | number;
  method?: string;
  params?: unknown;
  result?: unknown;
  error?: { code: number; message: string; data?: unknown };
};

type RoleProfile = {
  role_id: string;
  display_name: string;
  builtin: boolean;
  provider: string;
  model: string;
  reasoning_effort: string | null;
  permission_policy: string;
  prefer_heterogeneous: boolean;
  system_prompt: string;
  prompt_source: string;
  inherited_from: string;
  updated_at: number;
  can_delegate: boolean;
  max_child_depth: number;
};

type SettingsContext = {
  scope: string | null;
  project_id: string | null;
  thread_id: string | null;
  surface: string | null;
};

type HostCall = { method: string; params: Record<string, unknown> };

const repoRoot = resolve(dirname(fileURLToPath(import.meta.url)), "../..");
const sidecarPath = resolve(
  repoRoot,
  "plugins/agent-team/bin/agent-team-sidecar.mjs",
);
const TEST_TIMEOUT = 15_000;

function settingsContext(
  scope: string,
  overrides: Partial<SettingsContext> = {},
): SettingsContext {
  return {
    scope,
    project_id: "proj-1",
    thread_id: "thread-1",
    surface: "settings_section",
    ...overrides,
  };
}

function overviewContext(): SettingsContext {
  return {
    scope: null,
    project_id: "proj-1",
    thread_id: "thread-1",
    surface: "workbench_panel",
  };
}

function asRecord(value: unknown): Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : {};
}

function makeRole(overrides: Partial<RoleProfile> = {}): RoleProfile {
  return {
    role_id: "scout",
    display_name: "Scout",
    builtin: true,
    provider: "claude",
    model: "claude-sonnet",
    reasoning_effort: "high",
    permission_policy: "read_only",
    prefer_heterogeneous: false,
    system_prompt: "Scout the codebase.",
    prompt_source: "builtin",
    inherited_from: "builtin",
    updated_at: 1,
    can_delegate: false,
    max_child_depth: 0,
    ...overrides,
  };
}

function hostRoles(): RoleProfile[] {
  return [
    makeRole(),
    makeRole({
      role_id: "implementer",
      display_name: "Implementer",
      permission_policy: "auto_write",
      system_prompt: "Implement the change.",
    }),
    makeRole({
      role_id: "reviewer",
      display_name: "Reviewer",
      system_prompt: "Review the change.",
    }),
    makeRole({
      role_id: "docs",
      display_name: "Docs",
      builtin: false,
      provider: "claude",
      model: "claude-sonnet",
      reasoning_effort: "high",
      permission_policy: "read_only",
      system_prompt: "Write the docs.",
      prompt_source: "global",
      inherited_from: "global",
      updated_at: 5,
    }),
  ];
}

function hostProviders() {
  return [
    {
      provider_id: "claude",
      display_name: "Claude",
      version: "1.0.0",
      health: "ready",
      models: [
        {
          model_id: "claude-sonnet",
          display_name: "Claude Sonnet",
          reasoning_efforts: ["low", "medium", "high"],
          default_reasoning_effort: "high",
        },
      ],
    },
    {
      provider_id: "codex",
      display_name: "Codex",
      version: "1.0.0",
      health: "ready",
      models: [
        {
          model_id: "codex-max",
          display_name: "Codex Max",
          reasoning_efforts: ["low", "medium", "high", "xhigh"],
          default_reasoning_effort: "medium",
        },
      ],
    },
  ];
}

function findNode(
  nodes: readonly UiNode[] | null | undefined,
  id: string,
): UiNode | undefined {
  for (const node of nodes ?? []) {
    if (node.id === id) {
      return node;
    }
    const child = findNode(node.children ?? [], id);
    if (child) {
      return child;
    }
  }
  return undefined;
}

function findByAction(
  nodes: readonly UiNode[] | null | undefined,
  actionId: string,
): UiNode | undefined {
  for (const node of nodes ?? []) {
    if (node.action_id === actionId) {
      return node;
    }
    const child = findByAction(node.children ?? [], actionId);
    if (child) {
      return child;
    }
  }
  return undefined;
}

function collectActionIds(
  nodes: readonly UiNode[] | null | undefined,
): string[] {
  const ids: string[] = [];
  const visit = (list: readonly UiNode[] | null | undefined) => {
    for (const node of list ?? []) {
      if (typeof node.action_id === "string") {
        ids.push(node.action_id);
      }
      visit(node.children ?? []);
    }
  };
  visit(nodes);
  return ids;
}

function collectNodeText(nodes: readonly UiNode[] | null | undefined): string {
  const parts: string[] = [];
  const visit = (list: readonly UiNode[] | null | undefined) => {
    for (const node of list ?? []) {
      for (const value of [
        node.id,
        node.label,
        node.text,
        node.value,
        node.action_id,
        node.error,
      ]) {
        if (typeof value === "string" && value.length > 0) {
          parts.push(value);
        }
      }
      visit(node.children ?? []);
    }
  };
  visit(nodes);
  return parts.join("\n");
}

function scoutFormValues(
  overrides: Record<string, unknown> = {},
): Record<string, unknown> {
  return {
    "agent-team-role-scout-provider": "claude",
    "agent-team-role-scout-model": "claude-sonnet",
    "agent-team-role-scout-reasoning": "high",
    ...overrides,
  };
}

class AgentTeamSidecarHarness {
  private child: ChildProcessWithoutNullStreams;
  private buffer = "";
  private nextHostRequestId = 1;
  private pending = new Map<
    string,
    { resolve: (value: unknown) => void; reject: (error: Error) => void }
  >();
  public calls: HostCall[] = [];
  public notifications: { method: string; params: unknown }[] = [];
  public sidecarRequestIds: string[] = [];
  private closed = false;
  private stderr = "";

  private settings: Record<string, unknown> = {
    auto_feedback_to_lead: true,
  };
  private roles: RoleProfile[] = hostRoles();
  private policy = {
    max_concurrency: 4,
    auto_merge_if_clean: false,
    review_rounds_used: 1,
    review_rounds_limit: 2,
    auto_feedback_to_lead: true,
  };

  constructor() {
    this.child = spawn(process.execPath, [sidecarPath], {
      cwd: repoRoot,
      stdio: ["pipe", "pipe", "pipe"],
    });
    this.child.stdout.setEncoding("utf8");
    this.child.stderr.setEncoding("utf8");
    this.child.stderr.on("data", (chunk: string) => {
      this.stderr += chunk;
    });
    this.child.stdout.on("data", (chunk: string) => {
      this.buffer += chunk;
      let newline = this.buffer.indexOf("\n");
      while (newline !== -1) {
        const line = this.buffer.slice(0, newline).trim();
        this.buffer = this.buffer.slice(newline + 1);
        if (line.length > 0) {
          this.handleLine(line);
        }
        newline = this.buffer.indexOf("\n");
      }
    });
    this.child.on("exit", (code) => {
      for (const [, entry] of this.pending) {
        entry.reject(
          new Error(`sidecar exited with code ${String(code)}: ${this.stderr}`),
        );
      }
      this.pending.clear();
    });
  }

  get stderrOutput(): string {
    return this.stderr;
  }

  private write(message: unknown): void {
    if (!this.child.stdin.destroyed) {
      this.child.stdin.write(`${JSON.stringify(message)}\n`);
    }
  }

  private handleLine(line: string): void {
    let message: RpcMessage;
    try {
      message = JSON.parse(line) as RpcMessage;
    } catch {
      return;
    }
    if (typeof message.method === "string" && message.id !== undefined) {
      this.answerSidecarRequest(message);
      return;
    }
    if (typeof message.method === "string" && message.id === undefined) {
      this.notifications.push({
        method: message.method,
        params: message.params,
      });
      return;
    }
    if (message.id === undefined) {
      return;
    }
    const key = String(message.id);
    const entry = this.pending.get(key);
    if (!entry) {
      return;
    }
    this.pending.delete(key);
    if (message.error) {
      entry.reject(
        new Error(
          `${message.error.code}: ${message.error.message}${
            message.error.data !== undefined
              ? ` ${JSON.stringify(message.error.data)}`
              : ""
          }`,
        ),
      );
      return;
    }
    entry.resolve(message.result);
  }

  private answerSidecarRequest(message: RpcMessage): void {
    const id = message.id;
    const method = String(message.method);
    const params = asRecord(message.params);
    this.sidecarRequestIds.push(String(id));
    this.calls.push({ method, params });
    try {
      const result = this.dispatchHost(method, params);
      this.write({ jsonrpc: "2.0", id, result });
    } catch (error) {
      this.write({
        jsonrpc: "2.0",
        id,
        error: {
          code: -32601,
          message: error instanceof Error ? error.message : String(error),
        },
      });
    }
  }

  private dispatchHost(
    method: string,
    params: Record<string, unknown>,
  ): unknown {
    switch (method) {
      case "host.settings.get":
        return {
          plugin_key: "braid.agent-team",
          values: { ...this.settings },
        };
      case "host.settings.set": {
        const values = asRecord(params.values);
        this.settings = { ...this.settings, ...values };
        return {
          plugin_key: "braid.agent-team",
          values: { ...this.settings },
        };
      }
      case "host.providers.list":
        return { providers: hostProviders() };
      case "host.agent_team.roles.list":
        return { roles: this.roles.map((role) => ({ ...role })) };
      case "host.agent_team.roles.upsert": {
        const input = asRecord(params.input);
        const roleId = String(input.role_id ?? "");
        const existing = this.roles.find((role) => role.role_id === roleId);
        const scopeKind = String(input.scope_kind ?? "global");
        const updated: RoleProfile = {
          role_id: roleId,
          display_name: String(
            input.display_name ?? existing?.display_name ?? roleId,
          ),
          builtin: existing?.builtin ?? false,
          provider: String(input.provider ?? existing?.provider ?? "claude"),
          model: String(input.model ?? existing?.model ?? "claude-sonnet"),
          reasoning_effort:
            input.reasoning_effort === undefined
              ? (existing?.reasoning_effort ?? null)
              : input.reasoning_effort === null
                ? null
                : String(input.reasoning_effort),
          permission_policy: String(
            input.permission_policy ??
              existing?.permission_policy ??
              "read_only",
          ),
          prefer_heterogeneous:
            typeof input.prefer_heterogeneous === "boolean"
              ? input.prefer_heterogeneous
              : (existing?.prefer_heterogeneous ?? false),
          system_prompt: String(
            input.system_prompt ?? existing?.system_prompt ?? "",
          ),
          prompt_source: scopeKind,
          inherited_from: scopeKind,
          updated_at: Date.now(),
          can_delegate: existing?.can_delegate ?? false,
          max_child_depth: existing?.max_child_depth ?? 0,
        };
        this.roles = [
          ...this.roles.filter((role) => role.role_id !== roleId),
          updated,
        ];
        return { role: updated };
      }
      case "host.agent_team.roles.reset": {
        if (!params.role_id) {
          this.roles = hostRoles();
        }
        return { roles: this.roles.map((role) => ({ ...role })) };
      }
      case "host.agent_team.roles.delete": {
        const roleId = String(params.role_id ?? "");
        const before = this.roles.length;
        this.roles = this.roles.filter(
          (role) => role.role_id !== roleId || role.builtin,
        );
        return {
          role_id: roleId,
          deleted: this.roles.length !== before,
          deleted_count: before - this.roles.length,
        };
      }
      case "host.agent_team.roles.preview_prompt": {
        const roleId = String(params.role_id ?? "");
        const role = this.roles.find(
          (candidate) => candidate.role_id === roleId,
        );
        const effective =
          typeof params.system_prompt_override === "string"
            ? params.system_prompt_override
            : (role?.system_prompt ?? "Scout the codebase.");
        const guardrails = "Immutable host guardrails.";
        return {
          role_id: roleId,
          prompt_source: role?.prompt_source ?? "builtin",
          effective_role_prompt: effective,
          host_guardrails: guardrails,
          composed_prompt: `[Braid Host Guardrails]\n${guardrails}\n\n[Role System Prompt]\n${effective}\n\n[Task Packet]\nGoal: preview`,
        };
      }
      case "host.agent_team.policy.get":
        return {
          thread_id: String(params.thread_id ?? ""),
          policy: { ...this.policy },
        };
      case "host.agent_team.policy.update": {
        const maxConcurrency = Number(params.max_concurrency);
        const reviewRounds = Number(params.review_rounds_limit);
        this.policy = {
          ...this.policy,
          max_concurrency: Number.isFinite(maxConcurrency)
            ? Math.min(16, Math.max(1, Math.trunc(maxConcurrency)))
            : this.policy.max_concurrency,
          review_rounds_limit: Number.isFinite(reviewRounds)
            ? Math.min(10, Math.max(1, Math.trunc(reviewRounds)))
            : this.policy.review_rounds_limit,
          auto_merge_if_clean:
            typeof params.auto_merge_if_clean === "boolean"
              ? params.auto_merge_if_clean
              : this.policy.auto_merge_if_clean,
          auto_feedback_to_lead:
            typeof params.auto_feedback_to_lead === "boolean"
              ? params.auto_feedback_to_lead
              : this.policy.auto_feedback_to_lead,
        };
        return {
          thread_id: String(params.thread_id ?? ""),
          policy: { ...this.policy },
        };
      }
      case "host.ui.invalidate":
        return { invalidated: true };
      default:
        throw new Error(`method_not_found: ${method}`);
    }
  }

  request<T = Record<string, unknown>>(
    method: string,
    params: Record<string, unknown>,
  ): Promise<T> {
    const id = `h-${this.nextHostRequestId}`;
    this.nextHostRequestId += 1;
    return new Promise<T>((resolvePromise, rejectPromise) => {
      this.pending.set(id, {
        resolve: (value) => resolvePromise(value as T),
        reject: rejectPromise,
      });
      this.write({ jsonrpc: "2.0", id, method, params });
    });
  }

  async start(): Promise<void> {
    const result = await this.request<{
      ok?: boolean;
      capabilities_ack?: string[];
    }>("activate", {
      plugin_key: "braid.agent-team",
      version: "1.0.0",
      settings: { ...this.settings },
      data_dir: resolve(repoRoot, ".tmp-agent-team-sidecar-test"),
    });
    expect(result.ok).toBe(true);
    expect(result.capabilities_ack).toContain("providers:read");
    expect(result.capabilities_ack).toContain("role:orchestrate");
    expect(result.capabilities_ack).toContain("settings:own");
    expect(result.capabilities_ack).not.toContain("storage:own");
  }

  renderPanel(
    panelId: string,
    context: SettingsContext,
  ): Promise<{ title?: string; nodes: UiNode[] }> {
    return this.request("panel.render", {
      panel_id: panelId,
      context,
    });
  }

  panelAction(
    panelId: string,
    actionId: string,
    payload: Record<string, unknown>,
    context: SettingsContext,
  ): Promise<{
    ok?: boolean;
    message?: string | null;
    nodes?: UiNode[] | null;
    dialog?: { id?: string; title?: string; nodes?: UiNode[] } | null;
    close_dialog?: boolean;
    toast?: { tone?: string; message?: string } | null;
    navigation?: unknown;
  }> {
    return this.request("panel.action", {
      panel_id: panelId,
      action_id: actionId,
      payload,
      context,
    });
  }

  clearCalls(): void {
    this.calls = [];
  }

  callsFor(method: string): HostCall[] {
    return this.calls.filter((call) => call.method === method);
  }

  lastCall(method: string): HostCall | undefined {
    const matches = this.callsFor(method);
    return matches[matches.length - 1];
  }

  async close(): Promise<void> {
    if (this.closed) {
      return;
    }
    this.closed = true;
    try {
      await Promise.race([
        this.request("deactivate", {}),
        new Promise((resolvePromise) => setTimeout(resolvePromise, 300)),
      ]);
    } catch {
      // The sidecar may already be terminating.
    }
    if (!this.child.killed) {
      this.child.kill();
    }
  }
}

let harness: AgentTeamSidecarHarness;

beforeEach(async () => {
  harness = new AgentTeamSidecarHarness();
  await harness.start();
}, TEST_TIMEOUT);

afterEach(async () => {
  await harness.close();
});

describe("agent-team sidecar overview panel", () => {
  it(
    "renders host roles and settings, toggles auto-feedback and refreshes roles",
    async () => {
      const context = overviewContext();
      const rendered = await harness.renderPanel(
        "agent-team-overview",
        context,
      );
      expect(Array.isArray(rendered.nodes)).toBe(true);
      const text = collectNodeText(rendered.nodes).toLowerCase();
      expect(text).toContain("scout");
      expect(harness.callsFor("host.settings.get").length).toBeGreaterThan(0);
      expect(
        harness.callsFor("host.agent_team.roles.list").length,
      ).toBeGreaterThan(0);
      const actionIds = collectActionIds(rendered.nodes);
      expect(actionIds).toContain("agent-team.toggle_auto_feedback");
      expect(actionIds).toContain("agent-team.refresh_roles");

      const toggled = await harness.panelAction(
        "agent-team-overview",
        "agent-team.toggle_auto_feedback",
        {},
        context,
      );
      expect(toggled.ok).toBe(true);
      const settingsSet = harness.lastCall("host.settings.set");
      expect(settingsSet).toBeDefined();
      expect(asRecord(settingsSet?.params.values)).toMatchObject({
        auto_feedback_to_lead: false,
      });

      const rolesListBefore = harness.callsFor(
        "host.agent_team.roles.list",
      ).length;
      const refreshed = await harness.panelAction(
        "agent-team-overview",
        "agent-team.refresh_roles",
        {},
        context,
      );
      expect(refreshed.ok).toBe(true);
      expect(
        harness.callsFor("host.agent_team.roles.list").length,
      ).toBeGreaterThan(rolesListBefore);
    },
    TEST_TIMEOUT,
  );
});

describe("agent-team sidecar settings panel", () => {
  it(
    "renders role controls for global, project and thread scopes with context",
    async () => {
      const globalContext = settingsContext("global");
      harness.clearCalls();
      const globalRender = await harness.renderPanel(
        "agent-team-settings",
        globalContext,
      );
      expect(
        findNode(globalRender.nodes, "agent-team-settings-root"),
      ).toBeDefined();
      const inheritance = findNode(
        globalRender.nodes,
        "agent-team-inheritance-chain",
      );
      expect(inheritance?.text).toBe("builtin <- global <- project <- thread");
      expect(
        findNode(globalRender.nodes, "agent-team-role-scout"),
      ).toBeDefined();
      const provider = findNode(
        globalRender.nodes,
        "agent-team-role-scout-provider",
      );
      expect(provider?.kind).toBe("select");
      expect(provider?.on_change_action_id).toBe(
        "agent_team.role.provider_changed",
      );
      expect(provider?.value).toBe("claude");
      const model = findNode(globalRender.nodes, "agent-team-role-scout-model");
      expect(model?.on_change_action_id).toBe("agent_team.role.model_changed");
      expect(model?.value).toBe("claude-sonnet");
      const reasoning = findNode(
        globalRender.nodes,
        "agent-team-role-scout-reasoning",
      );
      expect(reasoning?.on_change_action_id).toBe(
        "agent_team.role.reasoning_changed",
      );
      expect(reasoning?.value).toBe("high");
      expect(
        findNode(globalRender.nodes, "agent-team-role-scout-permission"),
      ).toBeUndefined();

      const actionIds = collectActionIds(globalRender.nodes);
      expect(actionIds).toContain("agent_team.role.save.scout");
      expect(actionIds).toContain("agent_team.role.reset.scout");
      expect(actionIds).toContain("agent_team.role.preview.scout");
      expect(actionIds).toContain("agent_team.role.delete.docs");
      expect(actionIds).toContain("agent_team.role.create_open");
      const deleteButton = findByAction(
        globalRender.nodes,
        "agent_team.role.delete.docs",
      );
      expect(deleteButton?.confirm).toBeTruthy();
      expect(
        findNode(globalRender.nodes, "agent-team-policy-section"),
      ).toBeUndefined();
      const globalRolesList = harness.lastCall("host.agent_team.roles.list");
      expect(globalRolesList?.params.project_id ?? null).toBeNull();
      expect(globalRolesList?.params.thread_id ?? null).toBeNull();

      const projectContext = settingsContext("project");
      harness.clearCalls();
      const projectRender = await harness.renderPanel(
        "agent-team-settings",
        projectContext,
      );
      expect(
        findNode(projectRender.nodes, "agent-team-policy-section"),
      ).toBeUndefined();
      const projectRolesList = harness.lastCall("host.agent_team.roles.list");
      expect(projectRolesList?.params.project_id).toBe("proj-1");

      const threadContext = settingsContext("thread");
      harness.clearCalls();
      const threadRender = await harness.renderPanel(
        "agent-team-settings",
        threadContext,
      );
      const threadRolesList = harness.lastCall("host.agent_team.roles.list");
      expect(threadRolesList?.params.thread_id).toBe("thread-1");
      expect(
        findNode(threadRender.nodes, "agent-team-policy-section"),
      ).toBeDefined();
      expect(
        findNode(threadRender.nodes, "agent-team-policy-max-concurrency"),
      ).toBeDefined();
      expect(
        findNode(threadRender.nodes, "agent-team-policy-review-rounds"),
      ).toBeDefined();
      expect(
        findNode(threadRender.nodes, "agent-team-policy-auto-merge")?.checked,
      ).toBe(false);
      expect(
        findNode(threadRender.nodes, "agent-team-policy-auto-feedback")
          ?.checked,
      ).toBe(true);
      expect(collectActionIds(threadRender.nodes)).toContain(
        "agent_team.policy.save",
      );
      expect(
        harness.callsFor("host.agent_team.policy.get").length,
      ).toBeGreaterThan(0);
    },
    TEST_TIMEOUT,
  );

  it(
    "links a provider change to new model options and reasoning defaults",
    async () => {
      const context = settingsContext("global");
      const result = await harness.panelAction(
        "agent-team-settings",
        "agent_team.role.provider_changed",
        {
          field_id: "agent-team-role-scout-provider",
          value: "codex",
          form_values: scoutFormValues({
            "agent-team-role-scout-provider": "codex",
          }),
        },
        context,
      );
      expect(result.ok).toBe(true);
      const nodes = result.nodes ?? [];
      const model = findNode(nodes, "agent-team-role-scout-model");
      const modelValues = (model?.options ?? []).map((option) => option.value);
      expect(modelValues).toContain("codex-max");
      expect(modelValues).not.toContain("claude-sonnet");
      expect(model?.value).toBe("codex-max");
      const reasoning = findNode(nodes, "agent-team-role-scout-reasoning");
      const reasoningValues = (reasoning?.options ?? []).map(
        (option) => option.value,
      );
      expect(reasoningValues).toContain("xhigh");
      expect(reasoning?.value).toBe("medium");
    },
    TEST_TIMEOUT,
  );

  it(
    "saves, resets and deletes roles through the host bridge with scoped input",
    async () => {
      const context = settingsContext("project");
      const rendered = await harness.renderPanel(
        "agent-team-settings",
        context,
      );
      expect(findNode(rendered.nodes, "agent-team-role-scout")).toBeDefined();

      const saved = await harness.panelAction(
        "agent-team-settings",
        "agent_team.role.save.scout",
        scoutFormValues({
          "agent-team-role-scout-provider": "codex",
          "agent-team-role-scout-model": "codex-max",
          "agent-team-role-scout-reasoning": "medium",
        }),
        context,
      );
      expect(saved.ok).toBe(true);
      expect(harness.callsFor("host.ui.invalidate").length).toBeGreaterThan(0);
      const upsert = harness.lastCall("host.agent_team.roles.upsert");
      expect(upsert).toBeDefined();
      expect(asRecord(upsert?.params.input)).toMatchObject({
        scope_kind: "project",
        scope_id: "proj-1",
        role_id: "scout",
        provider: "codex",
        model: "codex-max",
        reasoning_effort: "medium",
      });
      expect(asRecord(upsert?.params.input).permission_policy).toBeUndefined();

      const reset = await harness.panelAction(
        "agent-team-settings",
        "agent_team.role.reset.scout",
        scoutFormValues(),
        context,
      );
      expect(reset.ok).toBe(true);
      const resetCall = harness.lastCall("host.agent_team.roles.reset");
      expect(resetCall).toBeDefined();
      expect(resetCall?.params).toMatchObject({
        scope_kind: "project",
        scope_id: "proj-1",
        role_id: "scout",
      });

      const deleted = await harness.panelAction(
        "agent-team-settings",
        "agent_team.role.delete.docs",
        {},
        context,
      );
      expect(deleted.ok).toBe(true);
      const deleteCall = harness.lastCall("host.agent_team.roles.delete");
      expect(deleteCall).toBeDefined();
      expect(deleteCall?.params).toMatchObject({
        scope_kind: "project",
        scope_id: "proj-1",
        role_id: "docs",
      });
    },
    TEST_TIMEOUT,
  );

  it(
    "validates the create dialog role_id before submitting an upsert",
    async () => {
      const context = settingsContext("global");
      const opened = await harness.panelAction(
        "agent-team-settings",
        "agent_team.role.create_open",
        scoutFormValues(),
        context,
      );
      expect(opened.dialog).toBeTruthy();
      const dialogNodes = opened.dialog?.nodes ?? [];
      for (const id of [
        "agent-team-create-role-id",
        "agent-team-create-display-name",
        "agent-team-create-provider",
        "agent-team-create-model",
        "agent-team-create-effort",
        "agent-team-create-system-prompt",
      ]) {
        expect(findNode(dialogNodes, id)).toBeDefined();
      }
      expect(collectActionIds(dialogNodes)).toContain(
        "agent_team.role.create_submit",
      );

      const invalidPayload = {
        "agent-team-create-role-id": "Bad Role!",
        "agent-team-create-display-name": "Docs",
        "agent-team-create-provider": "claude",
        "agent-team-create-model": "claude-sonnet",
        "agent-team-create-effort": "high",
        "agent-team-create-system-prompt": "Write the docs.",
      };
      const upsertsBefore = harness.callsFor(
        "host.agent_team.roles.upsert",
      ).length;
      const invalid = await harness.panelAction(
        "agent-team-settings",
        "agent_team.role.create_submit",
        invalidPayload,
        context,
      );
      expect(invalid.dialog).toBeTruthy();
      const roleIdNode = findNode(
        invalid.dialog?.nodes ?? [],
        "agent-team-create-role-id",
      );
      const invalidText = collectNodeText(
        invalid.dialog?.nodes ?? [],
      ).toLowerCase();
      expect(
        Boolean(roleIdNode?.error) ||
          invalidText.includes("invalid") ||
          invalidText.includes("role_id") ||
          invalidText.includes("role id"),
      ).toBe(true);
      expect(harness.callsFor("host.agent_team.roles.upsert").length).toBe(
        upsertsBefore,
      );

      const valid = await harness.panelAction(
        "agent-team-settings",
        "agent_team.role.create_submit",
        { ...invalidPayload, "agent-team-create-role-id": "docs" },
        context,
      );
      expect(valid.close_dialog).toBe(true);
      expect(valid.toast).toBeTruthy();
      const upsert = harness.lastCall("host.agent_team.roles.upsert");
      expect(asRecord(upsert?.params.input)).toMatchObject({
        scope_kind: "global",
        scope_id: null,
        role_id: "docs",
        display_name: "Docs",
        provider: "claude",
        model: "claude-sonnet",
        reasoning_effort: "high",
        system_prompt: "Write the docs.",
      });
      expect(asRecord(upsert?.params.input).permission_policy).toBeUndefined();
    },
    TEST_TIMEOUT,
  );

  it(
    "previews the composed prompt with host guardrails in a three-section dialog",
    async () => {
      const context = settingsContext("global");
      await harness.renderPanel("agent-team-settings", context);
      const result = await harness.panelAction(
        "agent-team-settings",
        "agent_team.role.preview.scout",
        scoutFormValues(),
        context,
      );
      const previewCall = harness.lastCall(
        "host.agent_team.roles.preview_prompt",
      );
      expect(previewCall).toBeDefined();
      expect(previewCall?.params).toMatchObject({ role_id: "scout" });
      expect(result.dialog).toBeTruthy();
      const dialogNodes = result.dialog?.nodes ?? [];
      const text = collectNodeText(dialogNodes).toLowerCase();
      expect(text).toContain("host guardrails");
      expect(text).toContain("effective role prompt");
      expect(text).toContain("composed prompt");
      const composed = findNode(dialogNodes, "agent-team-composed-prompt");
      expect(composed).toBeDefined();
      expect(composed?.text ?? composed?.value ?? "").toContain(
        "Immutable host guardrails.",
      );
      expect(composed?.text ?? composed?.value ?? "").toContain(
        "Scout the codebase.",
      );
    },
    TEST_TIMEOUT,
  );

  it(
    "saves thread Agent Team policy with clamped values through the host bridge",
    async () => {
      const context = settingsContext("thread");
      const rendered = await harness.renderPanel(
        "agent-team-settings",
        context,
      );
      expect(
        findNode(rendered.nodes, "agent-team-policy-section"),
      ).toBeDefined();
      const saved = await harness.panelAction(
        "agent-team-settings",
        "agent_team.policy.save",
        {
          "agent-team-policy-max-concurrency": "99",
          "agent-team-policy-review-rounds": "50",
          "agent-team-policy-auto-merge": true,
          "agent-team-policy-auto-feedback": false,
        },
        context,
      );
      expect(saved.ok).toBe(true);
      expect(harness.callsFor("host.ui.invalidate").length).toBeGreaterThan(0);
      const updateCall = harness.lastCall("host.agent_team.policy.update");
      expect(updateCall?.params).toMatchObject({
        thread_id: "thread-1",
        max_concurrency: 16,
        review_rounds_limit: 10,
        auto_merge_if_clean: true,
        auto_feedback_to_lead: false,
      });

      const partial = await harness.panelAction(
        "agent-team-settings",
        "agent_team.policy.save",
        { "agent-team-policy-max-concurrency": "8" },
        context,
      );
      expect(partial.ok).toBe(true);
      expect(
        harness.lastCall("host.agent_team.policy.update")?.params,
      ).toMatchObject({
        thread_id: "thread-1",
        max_concurrency: 8,
        review_rounds_limit: 10,
        auto_merge_if_clean: true,
        auto_feedback_to_lead: false,
      });
    },
    TEST_TIMEOUT,
  );
});
