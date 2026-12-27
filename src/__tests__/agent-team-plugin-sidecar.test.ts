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
  description?: string | null;
  placeholder?: string | null;
  custom_placeholder?: string | null;
  value?: string | null;
  action_id?: string | null;
  error?: string | null;
  checked?: boolean | null;
  disabled?: boolean | null;
  on_change_action_id?: string | null;
  options?: UiSelectOption[] | null;
  confirm?: Record<string, unknown> | null;
  columns?: number | null;
  rows?: number | null;
  input_type?: string | null;
  min?: number | null;
  max?: number | null;
  step?: number | null;
  nodes?: UiNode[] | null;
  children?: UiNode[];
  [key: string]: unknown;
};

type UiDialog = {
  id?: string;
  title?: string;
  description?: string | null;
  size?: string | null;
  nodes?: UiNode[];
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
  updated_at: number;
  can_delegate: boolean;
  max_child_depth: number;
};

type PanelContext = {
  locale?: string | null;
  language?: string | null;
  tab?: string | null;
  capabilities?: string[] | null;
  simulate_state?: string | null;
  state?: string | null;
  simulate_error?: string | null;
  writable?: boolean;
  read_only?: boolean;
  permission?: string | null;
  surface?: string | null;
};

type HostCall = { method: string; params: Record<string, unknown> };

const repoRoot = resolve(dirname(fileURLToPath(import.meta.url)), "../..");
const sidecarPath = resolve(
  repoRoot,
  "plugins/agent-team/bin/agent-team-sidecar.mjs",
);
const TEST_TIMEOUT = 15_000;
const ACTION_ID_PATTERN = /^[a-z0-9][a-z0-9._:-]{1,63}$/;
const CJK_PATTERN = /[\u4e00-\u9fff]/;

function settingsContext(overrides: Partial<PanelContext> = {}): PanelContext {
  return {
    surface: "settings_section",
    ...overrides,
  };
}

function overviewContext(overrides: Partial<PanelContext> = {}): PanelContext {
  return {
    surface: "workbench_panel",
    ...overrides,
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
    system_prompt: "",
    updated_at: 1,
    can_delegate: false,
    max_child_depth: 0,
    ...overrides,
  };
}

function hostRoles(): RoleProfile[] {
  return [
    makeRole({
      role_id: "orchestrator",
      display_name: "Orchestrator",
      permission_policy: "read_only",
      can_delegate: true,
      max_child_depth: 1,
    }),
    makeRole(),
    makeRole({
      role_id: "implementer",
      display_name: "Implementer",
      permission_policy: "auto_write",
    }),
    makeRole({
      role_id: "reviewer",
      display_name: "Reviewer",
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

function collectNodes(
  nodes: readonly UiNode[] | null | undefined,
  predicate: (node: UiNode) => boolean,
): UiNode[] {
  const matches: UiNode[] = [];
  const visit = (list: readonly UiNode[] | null | undefined) => {
    for (const node of list ?? []) {
      if (predicate(node)) {
        matches.push(node);
      }
      visit(node.children ?? []);
    }
  };
  visit(nodes);
  return matches;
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
        node.description,
        node.value,
        node.placeholder,
        node.custom_placeholder,
        node.action_id,
        node.error,
      ]) {
        if (typeof value === "string" && value.length > 0) {
          parts.push(value);
        }
      }
      for (const option of node.options ?? []) {
        parts.push(option.value, option.label);
      }
      visit(node.children ?? []);
    }
  };
  visit(nodes);
  return parts.join("\n");
}

function dialogText(dialog: UiDialog | null | undefined): string {
  if (!dialog) {
    return "";
  }
  return [
    dialog.title ?? "",
    dialog.description ?? "",
    collectNodeText(dialog.nodes ?? []),
  ].join("\n");
}

function countUiNodes(nodes: readonly UiNode[] | null | undefined): number {
  let count = 0;
  const visit = (list: readonly UiNode[] | null | undefined) => {
    for (const node of list ?? []) {
      count += 1;
      visit(node.children ?? []);
    }
  };
  visit(nodes);
  return count;
}

function assertValidActionIds(
  nodes: readonly UiNode[] | null | undefined,
): void {
  for (const actionId of collectActionIds(nodes)) {
    expect(actionId).toMatch(ACTION_ID_PATTERN);
  }
}

function assertNoChinese(text: string): void {
  expect(CJK_PATTERN.test(text)).toBe(false);
}

function roleFormValues(
  roleId: string,
  overrides: Record<string, unknown> = {},
): Record<string, unknown> {
  return {
    [`agent-team-role-${roleId}-provider`]: "claude",
    [`agent-team-role-${roleId}-model`]: "claude-sonnet",
    [`agent-team-role-${roleId}-reasoning`]: "high",
    [`agent-team-role-${roleId}-heterogeneous`]: false,
    ...overrides,
  };
}

function customFormValues(
  roleId: string,
  overrides: Record<string, unknown> = {},
): Record<string, unknown> {
  return roleFormValues(roleId, {
    [`agent-team-role-${roleId}-display-name`]: "Docs",
    [`agent-team-role-${roleId}-prompt`]: "Write the docs.",
    ...overrides,
  });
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

  public roles: RoleProfile[] = hostRoles();
  public policy = {
    max_concurrency: 4,
    auto_merge_if_clean: false,
    review_rounds_limit: 2,
    auto_feedback_to_lead: true,
  };
  public failRolesListOnce = false;
  public failPolicyGetOnce = false;
  public failUpsertOnce = false;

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
      case "host.providers.list":
        return { providers: hostProviders() };
      case "host.agent_team.roles.list":
        if (this.failRolesListOnce) {
          this.failRolesListOnce = false;
          throw new Error("roles list unavailable");
        }
        return { roles: this.roles.map((role) => ({ ...role })) };
      case "host.agent_team.roles.upsert": {
        if (this.failUpsertOnce) {
          this.failUpsertOnce = false;
          throw new Error("upsert unavailable");
        }
        const input = asRecord(params.input);
        const roleId = String(input.role_id ?? "");
        if (!roleId) {
          throw new Error("role_id is required");
        }
        const existing = this.roles.find((role) => role.role_id === roleId);
        const builtin = existing?.builtin ?? false;
        if (
          builtin &&
          "system_prompt" in input &&
          input.system_prompt !== undefined
        ) {
          throw new Error("built-in system prompt cannot be modified");
        }
        const updated: RoleProfile = {
          role_id: roleId,
          display_name: builtin
            ? (existing?.display_name ?? roleId)
            : String(input.display_name ?? existing?.display_name ?? roleId),
          builtin,
          provider:
            input.provider === null
              ? ""
              : String(input.provider ?? existing?.provider ?? ""),
          model:
            input.model === null
              ? ""
              : String(input.model ?? existing?.model ?? ""),
          reasoning_effort:
            input.reasoning_effort === undefined
              ? (existing?.reasoning_effort ?? null)
              : input.reasoning_effort === null
                ? null
                : String(input.reasoning_effort),
          permission_policy: existing?.permission_policy ?? "read_only",
          prefer_heterogeneous:
            typeof input.prefer_heterogeneous === "boolean"
              ? input.prefer_heterogeneous
              : (existing?.prefer_heterogeneous ?? false),
          system_prompt: builtin
            ? ""
            : String(input.system_prompt ?? existing?.system_prompt ?? ""),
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
        if (role?.builtin) {
          throw new Error("built-in role prompt preview is rejected");
        }
        const override =
          typeof params.system_prompt_override === "string"
            ? params.system_prompt_override
            : null;
        const effective =
          override !== null && override.trim() !== ""
            ? override
            : role && role.system_prompt.trim() !== ""
              ? role.system_prompt
              : "Default custom Agent prompt.";
        const guardrails = "Immutable host guardrails.";
        return {
          role_id: roleId,
          effective_role_prompt: effective,
          host_guardrails: guardrails,
          composed_prompt: `[Braid Host Guardrails]\n${guardrails}\n\n[Role System Prompt]\n${effective}\n\n[Task Packet]\nGoal: preview`,
        };
      }
      case "host.agent_team.policy.get":
        if (this.failPolicyGetOnce) {
          this.failPolicyGetOnce = false;
          throw new Error("policy get unavailable");
        }
        return { policy: { ...this.policy } };
      case "host.agent_team.policy.update": {
        if ("thread_id" in params) {
          throw new Error("policy.update must not receive thread_id");
        }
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
        return { policy: { ...this.policy } };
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
      version: "1.1.0",
      settings: { auto_feedback_to_lead: true },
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
    context: PanelContext,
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
    context: PanelContext,
  ): Promise<{
    ok?: boolean;
    message?: string | null;
    nodes?: UiNode[] | null;
    dialog?: UiDialog | null;
    close_dialog?: boolean;
    toast?: { tone?: string; message?: string } | null;
    navigation?: Record<string, unknown> | null;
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

function settingsCalls(): HostCall[] {
  return harness.calls.filter((call) =>
    call.method.startsWith("host.settings"),
  );
}

describe("agent-team sidecar overview panel", () => {
  it(
    "renders global policy summary, unified Agents list and navigation actions",
    async () => {
      const context = overviewContext();
      const rendered = await harness.renderPanel(
        "agent-team-overview",
        context,
      );
      expect(rendered.title).toBe("Agent Team");
      expect(settingsCalls()).toHaveLength(0);
      expect(countUiNodes(rendered.nodes)).toBeLessThanOrEqual(500);

      const policyCard = findNode(rendered.nodes, "agent-team-overview-policy");
      expect(policyCard).toBeDefined();
      expect(
        findNode(rendered.nodes, "agent-team-overview-stat-max-concurrency")
          ?.value,
      ).toBe("4");
      expect(
        findNode(rendered.nodes, "agent-team-overview-stat-review-rounds")
          ?.value,
      ).toBe("2");
      expect(
        findNode(rendered.nodes, "agent-team-overview-stat-auto-merge")?.value,
      ).toBe("Off");
      expect(
        findNode(rendered.nodes, "agent-team-overview-stat-auto-feedback")
          ?.value,
      ).toBe("On");

      const agentsSection = findNode(
        rendered.nodes,
        "agent-team-overview-agents",
      );
      expect(agentsSection?.label).toBe("Agents (5)");
      const sections = collectNodes(
        rendered.nodes,
        (node) => node.kind === "section",
      );
      expect(sections.map((node) => node.label)).toEqual(["Agents (5)"]);
      expect(
        findNode(rendered.nodes, "agent-team-overview-role-scout"),
      ).toBeDefined();
      expect(
        findNode(rendered.nodes, "agent-team-overview-role-docs"),
      ).toBeDefined();
      expect(
        collectNodes(rendered.nodes, (node) => node.kind === "row").filter(
          (node) => node.id?.startsWith("agent-team-overview-role-"),
        ).length,
      ).toBe(5);
      expect(
        findNode(
          rendered.nodes,
          "agent-team-overview-role-delegate-orchestrator",
        )?.label,
      ).toBe("Delegable · depth 1");

      const text = collectNodeText(rendered.nodes);
      const lower = text.toLowerCase();
      expect(lower).not.toContain("write the docs.");
      expect(lower).not.toContain("scout the codebase.");
      expect(lower).not.toContain("interaction");
      expect(lower).not.toContain("runtime state");
      expect(lower).not.toContain("panel interactions");
      expect(lower).not.toContain("roles (");
      expect(
        collectNodes(rendered.nodes, (node) => node.kind === "switch"),
      ).toHaveLength(0);
      expect(
        collectNodes(rendered.nodes, (node) => node.kind === "code"),
      ).toHaveLength(0);
      expect(
        collectNodes(
          rendered.nodes,
          (node) => node.kind === "textarea" || node.kind === "input",
        ),
      ).toHaveLength(0);
      expect(
        findByAction(rendered.nodes, "agent-team.toggle_auto_feedback"),
      ).toBeUndefined();

      const actionIds = collectActionIds(rendered.nodes);
      expect(actionIds).toContain("agent-team.refresh_roles");
      expect(actionIds).toContain("agent-team.open_settings");
      expect(actionIds).toContain("agent-team.edit_policy");
      assertValidActionIds(rendered.nodes);

      const opened = await harness.panelAction(
        "agent-team-overview",
        "agent-team.open_settings",
        {},
        context,
      );
      expect(opened.ok).toBe(true);
      expect(opened.navigation).toEqual({
        kind: "open_settings_section",
        section_id: "agent-team",
        tab: "agents",
      });

      const edited = await harness.panelAction(
        "agent-team-overview",
        "agent-team.edit_policy",
        {},
        context,
      );
      expect(edited.ok).toBe(true);
      expect(edited.navigation).toEqual({
        kind: "open_settings_section",
        section_id: "agent-team",
        tab: "policy",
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
      expect(refreshed.toast?.message).toBe("Agent Team data refreshed");
      expect(refreshed.toast?.tone).toBe("success");
      expect(
        harness.callsFor("host.agent_team.roles.list").length,
      ).toBeGreaterThan(rolesListBefore);
      expect(harness.lastCall("host.agent_team.policy.get")?.params).toEqual(
        {},
      );

      const unknown = await harness.panelAction(
        "agent-team-overview",
        "agent-team.unknown",
        {},
        context,
      );
      expect(unknown.ok).toBe(false);
      expect(unknown.message).toContain("Unknown action");
    },
    TEST_TIMEOUT,
  );

  it(
    "navigates to policy tab and renders empty state with create entry",
    async () => {
      const context = overviewContext();
      await harness.renderPanel("agent-team-overview", context);
      const edited = await harness.panelAction(
        "agent-team-overview",
        "agent-team.edit_policy",
        {},
        context,
      );
      expect(edited.navigation).toMatchObject({ tab: "policy" });

      const emptyRender = await harness.renderPanel(
        "agent-team-overview",
        overviewContext({ simulate_state: "empty" }),
      );
      const empty = findNode(
        emptyRender.nodes,
        "agent-team-overview-agents-empty",
      );
      expect(empty?.kind).toBe("empty_state");
      expect(empty?.label).toBe("No Agents yet");
      const createButton = findNode(
        emptyRender.nodes,
        "agent-team-overview-agents-empty-create",
      );
      expect(createButton?.action_id).toBe("agent_team.role.create_open");
      expect(createButton?.label).toBe("+ New custom Agent");
    },
    TEST_TIMEOUT,
  );
});

describe("agent-team sidecar settings tabs and cards", () => {
  it(
    "renders only Agents and Collaboration policy tabs with unified compact cards",
    async () => {
      const context = settingsContext();
      const rendered = await harness.renderPanel(
        "agent-team-settings",
        context,
      );
      expect(rendered.title).toBe("Agent Team");
      expect(settingsCalls()).toHaveLength(0);
      expect(
        findNode(rendered.nodes, "agent-team-settings-root"),
      ).toBeDefined();
      expect(
        findNode(rendered.nodes, "agent-team-settings-heading")?.text,
      ).toBe("Agent Team");
      expect(
        findNode(rendered.nodes, "agent-team-settings-description")?.text,
      ).toBe("Manage all Agents, models and collaboration policies.");
      expect(
        findNode(rendered.nodes, "agent-team-role-create-open")?.label,
      ).toBe("+ New custom Agent");

      const tabs = findNode(rendered.nodes, "agent-team-settings-tabs");
      expect(tabs?.kind).toBe("tabs");
      expect(tabs?.value).toBe("agents");
      expect(tabs?.options).toEqual([
        { value: "agents", label: "Agents (5)" },
        { value: "policy", label: "Collaboration policy" },
      ]);
      expect(tabs?.on_change_action_id).toBe("agent_team.tab.changed");

      const grid = findNode(rendered.nodes, "agent-team-agents-grid");
      expect(grid?.kind).toBe("grid");
      expect(grid?.columns).toBe(3);
      const cards = (grid?.children ?? []).filter(
        (node) => node.kind === "card",
      );
      expect(cards.length).toBe(5);
      expect(cards.map((card) => card.id)).toEqual([
        "agent-team-role-orchestrator",
        "agent-team-role-scout",
        "agent-team-role-implementer",
        "agent-team-role-reviewer",
        "agent-team-role-docs",
      ]);
      const sections = collectNodes(
        rendered.nodes,
        (node) => node.kind === "section",
      );
      expect(
        sections.filter((node) =>
          /built-in|custom|内置|自定义/i.test(node.label ?? ""),
        ),
      ).toHaveLength(0);

      for (const card of cards) {
        const roleId = String(card.id).slice("agent-team-role-".length);
        expect(card.action_id).toBe(`agent_team.role.open.${roleId}`);
        expect(card.label).toBeTruthy();
        const cardText = collectNodeText([card]);
        expect(cardText).toContain("View / edit →");
        expect(cardText).toContain(roleId);
        expect(
          collectNodes(
            card.children ?? [],
            (node) =>
              node.kind === "input" ||
              node.kind === "select" ||
              node.kind === "textarea" ||
              node.kind === "switch" ||
              node.kind === "checkbox" ||
              node.kind === "button",
          ),
        ).toHaveLength(0);
        expect(countUiNodes([card])).toBeLessThanOrEqual(12);
      }

      const scoutCard = findNode(rendered.nodes, "agent-team-role-scout");
      expect(scoutCard).toBeDefined();
      expect(scoutCard ? collectNodeText([scoutCard]) : "").toContain(
        "claude · claude-sonnet · high",
      );
      expect(
        findNode(rendered.nodes, "agent-team-role-type-scout")?.label,
      ).toBe("Built-in");
      expect(
        findNode(rendered.nodes, "agent-team-role-permission-scout")?.label,
      ).toBe("Read-only");
      expect(
        findNode(rendered.nodes, "agent-team-role-permission-implementer")
          ?.label,
      ).toBe("Writable");
      expect(
        findNode(rendered.nodes, "agent-team-role-delegate-orchestrator")
          ?.label,
      ).toBe("Delegable · depth 1");
      expect(findNode(rendered.nodes, "agent-team-role-type-docs")?.label).toBe(
        "Custom",
      );
      expect(
        findNode(rendered.nodes, "agent-team-role-prompt-status-docs")?.label,
      ).toBe("Configured prompt");
      expect(
        findNode(rendered.nodes, "agent-team-agents-guide")?.text,
      ).toContain("Built-in and custom Agents are shown together");

      const text = collectNodeText(rendered.nodes).toLowerCase();
      expect(text).not.toContain("scope");
      expect(text).not.toContain("inherited_from");
      expect(text).not.toContain("prompt_source");
      expect(text).not.toContain("project");
      expect(text).not.toContain("thread");
      expect(text).not.toContain("used 0 of");
      expect(countUiNodes(rendered.nodes)).toBeLessThanOrEqual(500);
      assertValidActionIds(rendered.nodes);

      const policyRender = await harness.renderPanel(
        "agent-team-settings",
        settingsContext({ tab: "policy" }),
      );
      expect(
        findNode(policyRender.nodes, "agent-team-settings-tabs")?.value,
      ).toBe("policy");

      const switched = await harness.panelAction(
        "agent-team-settings",
        "agent_team.tab.changed",
        { field_id: "agent-team-settings-tabs", value: "policy" },
        context,
      );
      expect(switched.ok).toBe(true);
      expect(
        findNode(switched.nodes ?? [], "agent-team-settings-tabs")?.value,
      ).toBe("policy");
      const switchedBack = await harness.panelAction(
        "agent-team-settings",
        "agent_team.tab.changed",
        {
          field_id: "agent-team-settings-tabs",
          value: "agents",
          form_values: { "agent-team-settings-tabs": "agents" },
        },
        context,
      );
      expect(
        findNode(switchedBack.nodes ?? [], "agent-team-settings-tabs")?.value,
      ).toBe("agents");
    },
    TEST_TIMEOUT,
  );

  it(
    "truncates very large role lists within the node budget while keeping custom roles visible",
    async () => {
      const many = [...hostRoles()];
      for (let index = 0; index < 70; index += 1) {
        const suffix = String(index).padStart(2, "0");
        many.push(
          makeRole({
            role_id: `custom-${suffix}`,
            display_name: `Custom ${suffix}`,
            builtin: false,
            system_prompt: "Custom prompt.",
            updated_at: 10 + index,
          }),
        );
      }
      harness.roles = many;
      const rendered = await harness.renderPanel(
        "agent-team-settings",
        settingsContext(),
      );
      expect(countUiNodes(rendered.nodes)).toBeLessThanOrEqual(500);
      const grid = findNode(rendered.nodes, "agent-team-agents-grid");
      expect(grid).toBeDefined();
      const cards = (grid?.children ?? []).filter(
        (node) => node.kind === "card",
      );
      expect(cards.length).toBeGreaterThan(30);
      expect(
        cards.some((card) => card.id === "agent-team-role-custom-00"),
      ).toBe(true);
      const warning = findNode(rendered.nodes, "agent-team-roles-truncated");
      expect(warning?.kind).toBe("callout");
      expect(warning?.tone).toBe("warning");
      expect(warning?.text).toContain("omitted");
      assertValidActionIds(rendered.nodes);

      const overview = await harness.renderPanel(
        "agent-team-overview",
        overviewContext(),
      );
      expect(countUiNodes(overview.nodes)).toBeLessThanOrEqual(500);
    },
    TEST_TIMEOUT,
  );
});

describe("agent-team sidecar built-in Agent dialog", () => {
  it(
    "edits drafts with provider/model/reasoning linkage and hides prompt fields",
    async () => {
      const context = settingsContext();
      await harness.renderPanel("agent-team-settings", context);
      const opened = await harness.panelAction(
        "agent-team-settings",
        "agent_team.role.open.scout",
        {},
        context,
      );
      expect(opened.ok).toBe(true);
      const dialog = opened.dialog;
      expect(dialog?.id).toBe("agent-team-role-dialog-scout");
      expect(dialog?.size).toBe("xl");
      expect(dialog?.title).toBe("Scout");
      const nodes = dialog?.nodes ?? [];

      const provider = findNode(nodes, "agent-team-role-scout-provider");
      expect(provider?.kind).toBe("select");
      expect(provider?.value).toBe("claude");
      expect(provider?.on_change_action_id).toBe(
        "agent_team.role.provider_changed",
      );
      const model = findNode(nodes, "agent-team-role-scout-model");
      expect(model?.value).toBe("claude-sonnet");
      expect(model?.on_change_action_id).toBe("agent_team.role.model_changed");
      expect(model?.allow_custom).toBe(true);
      const reasoning = findNode(nodes, "agent-team-role-scout-reasoning");
      expect(reasoning?.value).toBe("high");
      expect(reasoning?.on_change_action_id).toBe(
        "agent_team.role.draft_changed",
      );
      const reasoningOptions = (reasoning?.options ?? []).map(
        (option) => option.value,
      );
      expect(reasoningOptions).toContain("");
      expect(reasoningOptions).toContain("xhigh");
      const heterogeneous = findNode(
        nodes,
        "agent-team-role-scout-heterogeneous",
      );
      expect(heterogeneous?.kind).toBe("switch");
      expect(heterogeneous?.checked).toBe(false);
      expect(heterogeneous?.on_change_action_id).toBe(
        "agent_team.role.draft_changed",
      );
      expect(
        findNode(nodes, "agent-team-role-scout-display-name"),
      ).toBeUndefined();

      const saveButton = findNode(nodes, "agent-team-role-save-scout");
      expect(saveButton?.disabled).toBe(true);
      const resetButton = findNode(nodes, "agent-team-role-reset-scout");
      expect(resetButton?.action_id).toBe("agent_team.role.reset_default");
      expect(resetButton?.disabled).toBe(false);
      expect(findByAction(nodes, "agent_team.dialog.close")).toBeDefined();
      expect(findNode(nodes, "agent-team-role-cancel-scout")?.label).toBe(
        "Cancel",
      );
      expect(findNode(nodes, "agent-team-role-cancel-scout")?.action_id).toBe(
        "agent_team.dialog.close",
      );
      expect(findNode(nodes, "agent-team-role-dialog-close-scout")?.label).toBe(
        "Close",
      );
      expect(
        findByAction(nodes, "agent_team.role.reset_default"),
      ).toBeDefined();

      const dialogTextLower = dialogText(dialog).toLowerCase();
      expect(dialogTextLower).not.toContain("system prompt");
      expect(dialogTextLower).not.toContain("preview prompt");
      expect(dialogTextLower).not.toContain("scout the codebase.");
      expect(findNode(nodes, "agent-team-role-scout-prompt")).toBeUndefined();
      expect(findByAction(nodes, "agent_team.role.preview")).toBeUndefined();
      expect(
        findByAction(nodes, "agent_team.role.delete_open"),
      ).toBeUndefined();
      expect(
        collectNodes(nodes, (node) => node.kind === "textarea"),
      ).toHaveLength(0);
      assertValidActionIds(nodes);

      const changed = await harness.panelAction(
        "agent-team-settings",
        "agent_team.role.provider_changed",
        {
          field_id: "agent-team-role-scout-provider",
          value: "codex",
          form_values: roleFormValues("scout", {
            "agent-team-role-scout-provider": "codex",
          }),
        },
        context,
      );
      expect(changed.ok).toBe(true);
      const changedNodes = changed.dialog?.nodes ?? [];
      const changedModel = findNode(
        changedNodes,
        "agent-team-role-scout-model",
      );
      expect(changedModel?.value).toBe("codex-max");
      expect(
        (changedModel?.options ?? []).map((option) => option.value),
      ).toContain("codex-max");
      expect(
        findNode(changedNodes, "agent-team-role-scout-reasoning")?.value,
      ).toBe("medium");
      expect(
        findNode(changedNodes, "agent-team-role-save-scout")?.disabled,
      ).toBe(false);

      const modelChanged = await harness.panelAction(
        "agent-team-settings",
        "agent_team.role.model_changed",
        {
          field_id: "agent-team-role-scout-model",
          value: "claude-sonnet",
          form_values: roleFormValues("scout", {
            "agent-team-role-scout-provider": "claude",
            "agent-team-role-scout-model": "claude-sonnet",
          }),
        },
        context,
      );
      expect(
        findNode(
          modelChanged.dialog?.nodes ?? [],
          "agent-team-role-scout-reasoning",
        )?.value,
      ).toBe("high");

      expect(harness.callsFor("host.agent_team.roles.upsert")).toHaveLength(0);
      expect(harness.callsFor("host.agent_team.policy.update")).toHaveLength(0);

      const close = await harness.panelAction(
        "agent-team-settings",
        "agent_team.dialog.close",
        {},
        context,
      );
      expect(close.ok).toBe(true);
      expect(close.close_dialog).toBe(true);
      expect(close.toast).toBeFalsy();
      const reopened = await harness.panelAction(
        "agent-team-settings",
        "agent_team.role.open.scout",
        {},
        context,
      );
      expect(
        findNode(reopened.dialog?.nodes ?? [], "agent-team-role-scout-provider")
          ?.value,
      ).toBe("claude");
      expect(
        findNode(reopened.dialog?.nodes ?? [], "agent-team-role-save-scout")
          ?.disabled,
      ).toBe(true);
    },
    TEST_TIMEOUT,
  );

  it(
    "resets built-in defaults as draft only and saves without prompt or display name",
    async () => {
      const context = settingsContext();
      await harness.renderPanel("agent-team-settings", context);
      await harness.panelAction(
        "agent-team-settings",
        "agent_team.role.open.scout",
        {},
        context,
      );
      const edited = await harness.panelAction(
        "agent-team-settings",
        "agent_team.role.model_changed",
        {
          field_id: "agent-team-role-scout-model",
          value: "codex-max",
          form_values: roleFormValues("scout", {
            "agent-team-role-scout-provider": "codex",
            "agent-team-role-scout-model": "codex-max",
            "agent-team-role-scout-reasoning": "medium",
          }),
        },
        context,
      );
      expect(
        findNode(edited.dialog?.nodes ?? [], "agent-team-role-scout-model")
          ?.value,
      ).toBe("codex-max");
      expect(harness.callsFor("host.agent_team.roles.reset")).toHaveLength(0);

      const reset = await harness.panelAction(
        "agent-team-settings",
        "agent_team.role.reset_default",
        {},
        context,
      );
      expect(reset.ok).toBe(true);
      expect(harness.callsFor("host.agent_team.roles.reset")).toHaveLength(0);
      expect(
        findNode(reset.dialog?.nodes ?? [], "agent-team-role-scout-provider")
          ?.value,
      ).toBe("claude");
      expect(
        findNode(reset.dialog?.nodes ?? [], "agent-team-role-scout-model")
          ?.value,
      ).toBe("claude-sonnet");
      expect(
        findNode(reset.dialog?.nodes ?? [], "agent-team-role-scout-reasoning")
          ?.value,
      ).toBe("high");
      expect(
        findNode(reset.dialog?.nodes ?? [], "agent-team-role-save-scout")
          ?.disabled,
      ).toBe(true);

      await harness.panelAction(
        "agent-team-settings",
        "agent_team.role.open.reviewer",
        {},
        context,
      );
      const reviewerReset = await harness.panelAction(
        "agent-team-settings",
        "agent_team.role.reset_default",
        {},
        context,
      );
      expect(
        findNode(
          reviewerReset.dialog?.nodes ?? [],
          "agent-team-role-reviewer-heterogeneous",
        )?.checked,
      ).toBe(true);

      await harness.panelAction(
        "agent-team-settings",
        "agent_team.role.open.scout",
        {},
        context,
      );
      const changed = await harness.panelAction(
        "agent-team-settings",
        "agent_team.role.provider_changed",
        {
          field_id: "agent-team-role-scout-provider",
          value: "codex",
          form_values: roleFormValues("scout", {
            "agent-team-role-scout-provider": "codex",
          }),
        },
        context,
      );
      const draftNodes = changed.dialog?.nodes ?? [];
      const saved = await harness.panelAction(
        "agent-team-settings",
        "agent_team.role.save",
        {
          "agent-team-role-scout-provider": "codex",
          "agent-team-role-scout-model": "codex-max",
          "agent-team-role-scout-reasoning": "medium",
          "agent-team-role-scout-heterogeneous": false,
        },
        context,
      );
      expect(saved.ok).toBe(true);
      expect(saved.close_dialog).toBe(true);
      expect(saved.toast).toEqual({
        tone: "success",
        message: "Saved Scout settings",
      });
      expect(saved.message).toBe("Saved Scout settings");
      const upsert = harness.lastCall("host.agent_team.roles.upsert");
      expect(upsert).toBeDefined();
      const input = asRecord(upsert?.params.input);
      expect(input).toMatchObject({
        role_id: "scout",
        provider: "codex",
        model: "codex-max",
        reasoning_effort: "medium",
        prefer_heterogeneous: false,
      });
      expect("display_name" in input).toBe(false);
      expect("system_prompt" in input).toBe(false);
      expect("scope_kind" in input).toBe(false);
      expect("scope_id" in input).toBe(false);
      expect("permission_policy" in input).toBe(false);
      expect(harness.callsFor("host.ui.invalidate").length).toBeGreaterThan(0);

      expect(
        findNode(saved.nodes ?? [], "agent-team-role-summary-scout")?.text,
      ).toBe("codex · codex-max · medium");
      expect(
        findNode(saved.nodes ?? [], "agent-team-settings-success")?.text,
      ).toBe("Settings saved");
      expect(
        findNode(saved.nodes ?? [], "agent-team-settings-tabs")?.value,
      ).toBe("agents");
      expect(draftNodes.length).toBeGreaterThan(0);
    },
    TEST_TIMEOUT,
  );
});

describe("agent-team sidecar custom Agent dialog", () => {
  it(
    "edits drafts, previews draft prompt in three sections, restores and saves",
    async () => {
      const context = settingsContext();
      await harness.renderPanel("agent-team-settings", context);
      const opened = await harness.panelAction(
        "agent-team-settings",
        "agent_team.role.open.docs",
        {},
        context,
      );
      const dialog = opened.dialog;
      expect(dialog?.id).toBe("agent-team-role-dialog-docs");
      expect(dialog?.size).toBe("lg");
      expect(dialog?.title).toBe("Docs");
      const nodes = dialog?.nodes ?? [];
      expect(findNode(nodes, "agent-team-role-docs-display-name")?.value).toBe(
        "Docs",
      );
      expect(findNode(nodes, "agent-team-role-docs-prompt")?.kind).toBe(
        "textarea",
      );
      expect(findNode(nodes, "agent-team-role-docs-prompt")?.value).toBe(
        "Write the docs.",
      );
      expect(
        findNode(nodes, "agent-team-role-docs-prompt-section")?.label,
      ).toBe("System prompt");
      expect(findNode(nodes, "agent-team-role-preview-docs")?.action_id).toBe(
        "agent_team.role.preview",
      );
      expect(
        findNode(nodes, "agent-team-role-docs-prompt-hint")?.text,
      ).toContain("Leave blank to use the default custom Agent prompt");
      expect(findNode(nodes, "agent-team-role-delete-docs")?.action_id).toBe(
        "agent_team.role.delete_open",
      );
      expect(findNode(nodes, "agent-team-role-undo-docs")?.disabled).toBe(true);
      expect(findNode(nodes, "agent-team-role-save-docs")?.disabled).toBe(true);

      const edited = await harness.panelAction(
        "agent-team-settings",
        "agent_team.role.draft_changed",
        {
          field_id: "agent-team-role-docs-prompt",
          value: "Draft prompt text",
          form_values: customFormValues("docs", {
            "agent-team-role-docs-display-name": "Docs Team",
            "agent-team-role-docs-prompt": "Draft prompt text",
          }),
        },
        context,
      );
      expect(edited.ok).toBe(true);
      expect(edited.dialog?.title).toBe("Docs Team");
      expect(
        findNode(edited.dialog?.nodes ?? [], "agent-team-role-save-docs")
          ?.disabled,
      ).toBe(false);
      expect(
        findNode(edited.dialog?.nodes ?? [], "agent-team-role-undo-docs")
          ?.disabled,
      ).toBe(false);
      expect(harness.callsFor("host.agent_team.roles.upsert")).toHaveLength(0);

      const preview = await harness.panelAction(
        "agent-team-settings",
        "agent_team.role.preview",
        {
          "agent-team-role-docs-display-name": "Docs Team",
          "agent-team-role-docs-provider": "claude",
          "agent-team-role-docs-model": "claude-sonnet",
          "agent-team-role-docs-reasoning": "high",
          "agent-team-role-docs-heterogeneous": false,
          "agent-team-role-docs-prompt": "Draft prompt text",
        },
        context,
      );
      expect(preview.ok).toBe(true);
      const previewCall = harness.lastCall(
        "host.agent_team.roles.preview_prompt",
      );
      expect(previewCall?.params).toEqual({
        role_id: "docs",
        system_prompt_override: "Draft prompt text",
      });
      const previewDialog = preview.dialog;
      expect(previewDialog?.id).toBe("agent-team-preview-docs");
      expect(previewDialog?.size).toBe("lg");
      expect(previewDialog?.title).toBe("Prompt preview");
      const previewNodes = previewDialog?.nodes ?? [];
      const sections = collectNodes(
        previewNodes,
        (node) => node.kind === "section",
      );
      expect(sections.map((node) => node.label)).toEqual([
        "Host guardrails (read-only)",
        "Effective role prompt",
        "Composed prompt",
      ]);
      const composed = findNode(previewNodes, "agent-team-composed-prompt");
      expect(composed?.text).toContain("Immutable host guardrails.");
      expect(composed?.text).toContain("Draft prompt text");
      expect(dialogText(previewDialog).toLowerCase()).not.toContain(
        "prompt_source",
      );
      expect(
        findByAction(previewNodes, "agent_team.role.preview_back")?.label,
      ).toBe("Back to edit");
      expect(findByAction(previewNodes, "agent_team.dialog.close")?.label).toBe(
        "Close",
      );

      const back = await harness.panelAction(
        "agent-team-settings",
        "agent_team.role.preview_back",
        {},
        context,
      );
      expect(back.ok).toBe(true);
      expect(back.dialog?.id).toBe("agent-team-role-dialog-docs");
      expect(
        findNode(back.dialog?.nodes ?? [], "agent-team-role-docs-prompt")
          ?.value,
      ).toBe("Draft prompt text");
      expect(
        findNode(back.dialog?.nodes ?? [], "agent-team-role-docs-display-name")
          ?.value,
      ).toBe("Docs Team");

      const saved = await harness.panelAction(
        "agent-team-settings",
        "agent_team.role.save",
        customFormValues("docs", {
          "agent-team-role-docs-display-name": "Docs Team",
          "agent-team-role-docs-prompt": "Write better docs.",
        }),
        context,
      );
      expect(saved.ok).toBe(true);
      expect(saved.close_dialog).toBe(true);
      expect(saved.toast).toEqual({
        tone: "success",
        message: "Saved Docs Team settings",
      });
      const upsertInput = asRecord(
        harness.lastCall("host.agent_team.roles.upsert")?.params.input,
      );
      expect(upsertInput).toEqual({
        role_id: "docs",
        display_name: "Docs Team",
        provider: "claude",
        model: "claude-sonnet",
        reasoning_effort: "high",
        prefer_heterogeneous: false,
        system_prompt: "Write better docs.",
      });
      const docsCard = findNode(saved.nodes ?? [], "agent-team-role-docs");
      expect(docsCard?.label).toBe("Docs Team");
      expect(
        findNode(saved.nodes ?? [], "agent-team-settings-success"),
      ).toBeDefined();
      assertValidActionIds(saved.nodes);

      const undoReopen = await harness.panelAction(
        "agent-team-settings",
        "agent_team.role.open.docs",
        {},
        context,
      );
      expect(
        findNode(undoReopen.dialog?.nodes ?? [], "agent-team-role-docs-prompt")
          ?.value,
      ).toBe("Write better docs.");
      const undoEdit = await harness.panelAction(
        "agent-team-settings",
        "agent_team.role.draft_changed",
        {
          field_id: "agent-team-role-docs-prompt",
          value: "Unsaved change",
          form_values: customFormValues("docs", {
            "agent-team-role-docs-display-name": "Docs Team",
            "agent-team-role-docs-prompt": "Unsaved change",
          }),
        },
        context,
      );
      expect(
        findNode(undoEdit.dialog?.nodes ?? [], "agent-team-role-save-docs")
          ?.disabled,
      ).toBe(false);
      const undo = await harness.panelAction(
        "agent-team-settings",
        "agent_team.role.undo",
        {},
        context,
      );
      expect(undo.ok).toBe(true);
      expect(
        findNode(undo.dialog?.nodes ?? [], "agent-team-role-docs-prompt")
          ?.value,
      ).toBe("Write better docs.");
      expect(
        findNode(undo.dialog?.nodes ?? [], "agent-team-role-save-docs")
          ?.disabled,
      ).toBe(true);
    },
    TEST_TIMEOUT,
  );

  it(
    "falls back to role_id when display name is blank and discards unsaved drafts on close",
    async () => {
      const context = settingsContext();
      await harness.renderPanel("agent-team-settings", context);
      await harness.panelAction(
        "agent-team-settings",
        "agent_team.role.open.docs",
        {},
        context,
      );
      const blankName = await harness.panelAction(
        "agent-team-settings",
        "agent_team.role.draft_changed",
        {
          field_id: "agent-team-role-docs-display-name",
          value: "",
          form_values: customFormValues("docs", {
            "agent-team-role-docs-display-name": "",
            "agent-team-role-docs-prompt": "Discard me",
          }),
        },
        context,
      );
      expect(blankName.ok).toBe(true);
      const saved = await harness.panelAction(
        "agent-team-settings",
        "agent_team.role.save",
        customFormValues("docs", {
          "agent-team-role-docs-display-name": "",
          "agent-team-role-docs-prompt": "Discard me",
        }),
        context,
      );
      expect(saved.ok).toBe(true);
      expect(saved.toast?.message).toBe("Saved docs settings");
      expect(
        asRecord(harness.lastCall("host.agent_team.roles.upsert")?.params.input)
          .display_name,
      ).toBe("docs");

      await harness.panelAction(
        "agent-team-settings",
        "agent_team.role.open.docs",
        {},
        context,
      );
      await harness.panelAction(
        "agent-team-settings",
        "agent_team.role.draft_changed",
        {
          field_id: "agent-team-role-docs-prompt",
          value: "Never saved",
          form_values: customFormValues("docs", {
            "agent-team-role-docs-display-name": "docs",
            "agent-team-role-docs-prompt": "Never saved",
          }),
        },
        context,
      );
      const upsertsBefore = harness.callsFor(
        "host.agent_team.roles.upsert",
      ).length;
      const closed = await harness.panelAction(
        "agent-team-settings",
        "agent_team.dialog.close",
        {},
        context,
      );
      expect(closed.ok).toBe(true);
      expect(closed.close_dialog).toBe(true);
      expect(closed.toast).toBeFalsy();
      expect(harness.callsFor("host.agent_team.roles.upsert").length).toBe(
        upsertsBefore,
      );

      const reopened = await harness.panelAction(
        "agent-team-settings",
        "agent_team.role.open.docs",
        {},
        context,
      );
      expect(
        findNode(reopened.dialog?.nodes ?? [], "agent-team-role-docs-prompt")
          ?.value,
      ).toBe("Discard me");
      expect(
        findNode(reopened.dialog?.nodes ?? [], "agent-team-role-save-docs")
          ?.disabled,
      ).toBe(true);
    },
    TEST_TIMEOUT,
  );

  it(
    "confirms custom Agent deletion, keeps draft on cancel and removes card on confirm",
    async () => {
      const context = settingsContext();
      await harness.renderPanel("agent-team-settings", context);
      await harness.panelAction(
        "agent-team-settings",
        "agent_team.role.open.docs",
        {},
        context,
      );
      await harness.panelAction(
        "agent-team-settings",
        "agent_team.role.draft_changed",
        {
          field_id: "agent-team-role-docs-prompt",
          value: "Temporary prompt",
          form_values: customFormValues("docs", {
            "agent-team-role-docs-display-name": "Docs",
            "agent-team-role-docs-prompt": "Temporary prompt",
          }),
        },
        context,
      );
      const opened = await harness.panelAction(
        "agent-team-settings",
        "agent_team.role.delete_open",
        customFormValues("docs", {
          "agent-team-role-docs-display-name": "Docs",
          "agent-team-role-docs-prompt": "Temporary prompt",
        }),
        context,
      );
      expect(opened.ok).toBe(true);
      expect(opened.dialog?.id).toBe("agent-team-delete-dialog-docs");
      expect(opened.dialog?.title).toBe("Delete custom Agent?");
      expect(opened.dialog?.description).toContain("cannot be undone");
      expect(opened.dialog?.description).toContain("@role:docs");
      const confirmNodes = opened.dialog?.nodes ?? [];
      expect(
        findByAction(confirmNodes, "agent_team.role.delete_cancel")?.label,
      ).toBe("Cancel");
      expect(
        findByAction(confirmNodes, "agent_team.role.delete_confirm")?.label,
      ).toBe("Delete");
      expect(
        findByAction(confirmNodes, "agent_team.role.delete_confirm")?.tone,
      ).toBe("danger");

      const cancelled = await harness.panelAction(
        "agent-team-settings",
        "agent_team.role.delete_cancel",
        {},
        context,
      );
      expect(cancelled.ok).toBe(true);
      expect(cancelled.dialog?.id).toBe("agent-team-role-dialog-docs");
      expect(
        findNode(cancelled.dialog?.nodes ?? [], "agent-team-role-docs-prompt")
          ?.value,
      ).toBe("Temporary prompt");
      expect(harness.callsFor("host.agent_team.roles.delete")).toHaveLength(0);

      const confirmed = await harness.panelAction(
        "agent-team-settings",
        "agent_team.role.delete_confirm",
        {},
        context,
      );
      expect(confirmed.ok).toBe(true);
      expect(confirmed.close_dialog).toBe(true);
      expect(confirmed.toast).toEqual({
        tone: "success",
        message: "Deleted Docs",
      });
      expect(harness.lastCall("host.agent_team.roles.delete")?.params).toEqual({
        role_id: "docs",
      });
      expect(harness.callsFor("host.ui.invalidate").length).toBeGreaterThan(0);
      expect(
        findNode(confirmed.nodes ?? [], "agent-team-role-docs"),
      ).toBeUndefined();
      expect(
        findNode(confirmed.nodes ?? [], "agent-team-settings-tabs")?.options,
      ).toEqual([
        { value: "agents", label: "Agents (4)" },
        { value: "policy", label: "Collaboration policy" },
      ]);
      expect(
        findNode(confirmed.nodes ?? [], "agent-team-settings-success"),
      ).toBeDefined();

      await harness.panelAction(
        "agent-team-settings",
        "agent_team.role.open.scout",
        {},
        context,
      );
      const builtinDelete = await harness.panelAction(
        "agent-team-settings",
        "agent_team.role.delete_open",
        {},
        context,
      );
      expect(builtinDelete.ok).toBe(false);
      expect(harness.callsFor("host.agent_team.roles.delete")).toHaveLength(1);
    },
    TEST_TIMEOUT,
  );
});

describe("agent-team sidecar create custom Agent dialog", () => {
  it(
    "validates role_id format and duplicates on both field and callout, clearing on change",
    async () => {
      const context = settingsContext();
      await harness.renderPanel("agent-team-settings", context);
      const opened = await harness.panelAction(
        "agent-team-settings",
        "agent_team.role.create_open",
        {},
        context,
      );
      expect(opened.ok).toBe(true);
      expect(opened.dialog?.id).toBe("agent-team-create-role");
      expect(opened.dialog?.title).toBe("New custom Agent");
      expect(opened.dialog?.size).toBe("lg");
      const nodes = opened.dialog?.nodes ?? [];
      for (const id of [
        "agent-team-create-role-id",
        "agent-team-create-display-name",
        "agent-team-create-provider",
        "agent-team-create-model",
        "agent-team-create-effort",
        "agent-team-create-system-prompt",
      ]) {
        expect(findNode(nodes, id)).toBeDefined();
      }
      expect(findNode(nodes, "agent-team-create-provider")?.value).toBe(
        "claude",
      );
      expect(findNode(nodes, "agent-team-create-model")?.value).toBe(
        "claude-sonnet",
      );
      expect(findNode(nodes, "agent-team-create-effort")?.value).toBe("high");
      expect(collectActionIds(nodes)).toEqual([
        "agent_team.role.create_cancel",
        "agent_team.role.create_submit",
      ]);
      assertValidActionIds(nodes);

      const invalidPayload = {
        "agent-team-create-role-id": "Bad Role!",
        "agent-team-create-display-name": "Writer",
        "agent-team-create-provider": "claude",
        "agent-team-create-model": "claude-sonnet",
        "agent-team-create-effort": "high",
        "agent-team-create-system-prompt": "Write things.",
      };
      const invalid = await harness.panelAction(
        "agent-team-settings",
        "agent_team.role.create_submit",
        invalidPayload,
        context,
      );
      expect(invalid.ok).toBe(false);
      expect(invalid.dialog?.id).toBe("agent-team-create-role");
      const roleIdNode = findNode(
        invalid.dialog?.nodes ?? [],
        "agent-team-create-role-id",
      );
      expect(roleIdNode?.error).toBeTruthy();
      expect(roleIdNode?.error).toContain("role_id");
      const callout = findNode(
        invalid.dialog?.nodes ?? [],
        "agent-team-create-error",
      );
      expect(callout?.kind).toBe("callout");
      expect(callout?.tone).toBe("danger");
      expect(callout?.text).toBe(roleIdNode?.error);
      expect(
        findNode(invalid.dialog?.nodes ?? [], "agent-team-create-role-id")
          ?.value,
      ).toBe("Bad Role!");
      expect(harness.callsFor("host.agent_team.roles.upsert")).toHaveLength(0);

      const empty = await harness.panelAction(
        "agent-team-settings",
        "agent_team.role.create_submit",
        { ...invalidPayload, "agent-team-create-role-id": "   " },
        context,
      );
      expect(empty.ok).toBe(false);
      expect(
        findNode(empty.dialog?.nodes ?? [], "agent-team-create-role-id")?.error,
      ).toBeTruthy();
      expect(
        findNode(empty.dialog?.nodes ?? [], "agent-team-create-error"),
      ).toBeDefined();

      for (const duplicateId of ["scout", "docs"]) {
        const duplicate = await harness.panelAction(
          "agent-team-settings",
          "agent_team.role.create_submit",
          { ...invalidPayload, "agent-team-create-role-id": duplicateId },
          context,
        );
        expect(duplicate.ok).toBe(false);
        const duplicateError = findNode(
          duplicate.dialog?.nodes ?? [],
          "agent-team-create-role-id",
        )?.error;
        expect(duplicateError).toContain(duplicateId);
        expect(duplicateError).toContain("already in use");
        expect(
          findNode(duplicate.dialog?.nodes ?? [], "agent-team-create-error")
            ?.text,
        ).toBe(duplicateError);
      }
      expect(harness.callsFor("host.agent_team.roles.upsert")).toHaveLength(0);

      // A delayed text-change action carrying the same submitted values must not
      // clear the duplicate error that the submit response just rendered.
      const staleEcho = await harness.panelAction(
        "agent-team-settings",
        "agent_team.create.draft_changed",
        {
          field_id: "agent-team-create-role-id",
          value: "docs",
          form_values: {
            ...invalidPayload,
            "agent-team-create-role-id": "docs",
          },
        },
        context,
      );
      expect(staleEcho.ok).toBe(true);
      expect(
        findNode(staleEcho.dialog?.nodes ?? [], "agent-team-create-role-id")
          ?.error,
      ).toContain("already in use");
      expect(
        findNode(staleEcho.dialog?.nodes ?? [], "agent-team-create-error"),
      ).toBeDefined();

      const cleared = await harness.panelAction(
        "agent-team-settings",
        "agent_team.create.draft_changed",
        {
          field_id: "agent-team-create-role-id",
          value: "writer",
          form_values: {
            ...invalidPayload,
            "agent-team-create-role-id": "writer",
          },
        },
        context,
      );
      expect(cleared.ok).toBe(true);
      expect(
        findNode(cleared.dialog?.nodes ?? [], "agent-team-create-role-id")
          ?.error,
      ).toBeUndefined();
      expect(
        findNode(cleared.dialog?.nodes ?? [], "agent-team-create-error"),
      ).toBeUndefined();
    },
    TEST_TIMEOUT,
  );

  it(
    "links provider, model and reasoning defaults, creates with fallback name and stays on Agents",
    async () => {
      const context = settingsContext();
      await harness.renderPanel("agent-team-settings", context);
      await harness.panelAction(
        "agent-team-settings",
        "agent_team.role.create_open",
        {},
        context,
      );
      const providerChanged = await harness.panelAction(
        "agent-team-settings",
        "agent_team.create.provider_changed",
        {
          field_id: "agent-team-create-provider",
          value: "codex",
          form_values: {
            "agent-team-create-role-id": "writer",
            "agent-team-create-display-name": "",
            "agent-team-create-provider": "codex",
            "agent-team-create-model": "claude-sonnet",
            "agent-team-create-effort": "high",
            "agent-team-create-system-prompt": "",
          },
        },
        context,
      );
      expect(providerChanged.ok).toBe(true);
      const providerNodes = providerChanged.dialog?.nodes ?? [];
      expect(findNode(providerNodes, "agent-team-create-model")?.value).toBe(
        "codex-max",
      );
      expect(
        (findNode(providerNodes, "agent-team-create-model")?.options ?? []).map(
          (option) => option.value,
        ),
      ).toContain("codex-max");
      expect(findNode(providerNodes, "agent-team-create-effort")?.value).toBe(
        "medium",
      );

      const effortChanged = await harness.panelAction(
        "agent-team-settings",
        "agent_team.create.draft_changed",
        {
          field_id: "agent-team-create-effort",
          value: "xhigh",
          form_values: {
            "agent-team-create-role-id": "writer",
            "agent-team-create-display-name": "",
            "agent-team-create-provider": "codex",
            "agent-team-create-model": "codex-max",
            "agent-team-create-effort": "xhigh",
            "agent-team-create-system-prompt": "",
          },
        },
        context,
      );
      expect(
        findNode(effortChanged.dialog?.nodes ?? [], "agent-team-create-effort")
          ?.value,
      ).toBe("xhigh");
      const modelChanged = await harness.panelAction(
        "agent-team-settings",
        "agent_team.create.model_changed",
        {
          field_id: "agent-team-create-model",
          value: "codex-max",
          form_values: {
            "agent-team-create-role-id": "writer",
            "agent-team-create-display-name": "",
            "agent-team-create-provider": "codex",
            "agent-team-create-model": "codex-max",
            "agent-team-create-effort": "xhigh",
            "agent-team-create-system-prompt": "",
          },
        },
        context,
      );
      expect(
        findNode(modelChanged.dialog?.nodes ?? [], "agent-team-create-effort")
          ?.value,
      ).toBe("medium");

      const created = await harness.panelAction(
        "agent-team-settings",
        "agent_team.role.create_submit",
        {
          "agent-team-create-role-id": "  writer ",
          "agent-team-create-display-name": "   ",
          "agent-team-create-provider": "codex",
          "agent-team-create-model": "codex-max",
          "agent-team-create-effort": "medium",
          "agent-team-create-system-prompt": "Write things.",
        },
        context,
      );
      expect(created.ok).toBe(true);
      expect(created.close_dialog).toBe(true);
      expect(created.toast).toEqual({
        tone: "success",
        message: "Custom Agent created",
      });
      const input = asRecord(
        harness.lastCall("host.agent_team.roles.upsert")?.params.input,
      );
      expect(input).toEqual({
        role_id: "writer",
        display_name: "writer",
        provider: "codex",
        model: "codex-max",
        reasoning_effort: "medium",
        prefer_heterogeneous: false,
        system_prompt: "Write things.",
      });
      expect(harness.callsFor("host.ui.invalidate").length).toBeGreaterThan(0);
      expect(
        findNode(created.nodes ?? [], "agent-team-settings-tabs")?.value,
      ).toBe("agents");
      expect(
        findNode(created.nodes ?? [], "agent-team-settings-tabs")?.options?.[0]
          ?.label,
      ).toBe("Agents (6)");
      expect(
        findNode(created.nodes ?? [], "agent-team-role-writer"),
      ).toBeDefined();
      expect(
        findNode(created.nodes ?? [], "agent-team-settings-success"),
      ).toBeDefined();
      assertValidActionIds(created.nodes);
    },
    TEST_TIMEOUT,
  );

  it(
    "keeps dialog and draft on host failure, cancels cleanly and creates from overview",
    async () => {
      const context = settingsContext();
      await harness.renderPanel("agent-team-settings", context);
      await harness.panelAction(
        "agent-team-settings",
        "agent_team.role.create_open",
        {},
        context,
      );
      harness.failUpsertOnce = true;
      const payload = {
        "agent-team-create-role-id": "writer",
        "agent-team-create-display-name": "Writer",
        "agent-team-create-provider": "claude",
        "agent-team-create-model": "claude-sonnet",
        "agent-team-create-effort": "high",
        "agent-team-create-system-prompt": "Write it.",
      };
      const failed = await harness.panelAction(
        "agent-team-settings",
        "agent_team.role.create_submit",
        payload,
        context,
      );
      expect(failed.ok).toBe(false);
      expect(failed.message).toContain("upsert unavailable");
      expect(failed.dialog?.id).toBe("agent-team-create-role");
      expect(
        findNode(failed.dialog?.nodes ?? [], "agent-team-create-role-id")
          ?.value,
      ).toBe("writer");
      expect(
        findNode(failed.dialog?.nodes ?? [], "agent-team-create-error")?.text,
      ).toContain("upsert unavailable");

      const cancelled = await harness.panelAction(
        "agent-team-settings",
        "agent_team.role.create_cancel",
        {},
        context,
      );
      expect(cancelled.ok).toBe(true);
      expect(cancelled.close_dialog).toBe(true);
      expect(cancelled.toast).toBeFalsy();

      const openedAgain = await harness.panelAction(
        "agent-team-settings",
        "agent_team.role.create_open",
        {},
        context,
      );
      expect(
        findNode(openedAgain.dialog?.nodes ?? [], "agent-team-create-role-id")
          ?.value,
      ).toBe("");

      const overviewCtx = overviewContext();
      await harness.renderPanel("agent-team-overview", overviewCtx);
      const openedOverview = await harness.panelAction(
        "agent-team-overview",
        "agent_team.role.create_open",
        {},
        overviewCtx,
      );
      expect(openedOverview.dialog?.id).toBe("agent-team-create-role");
      const created = await harness.panelAction(
        "agent-team-overview",
        "agent_team.role.create_submit",
        payload,
        overviewCtx,
      );
      expect(created.ok).toBe(true);
      expect(created.close_dialog).toBe(true);
      expect(
        findNode(created.nodes ?? [], "agent-team-overview-root"),
      ).toBeDefined();
      expect(
        findNode(created.nodes ?? [], "agent-team-overview-role-writer"),
      ).toBeDefined();
      expect(
        findNode(created.nodes ?? [], "agent-team-overview-success")?.text,
      ).toBe("Settings saved");
      // Settings opened afterwards lands on the Agents tab with the new role visible.
      const settingsAfter = await harness.renderPanel(
        "agent-team-settings",
        context,
      );
      expect(
        findNode(settingsAfter.nodes, "agent-team-role-writer"),
      ).toBeDefined();
    },
    TEST_TIMEOUT,
  );
});

describe("agent-team sidecar collaboration policy tab", () => {
  it(
    "edits global policy with unsaved hint, clamps on save, toasts and reads back consistently",
    async () => {
      const context = settingsContext({ tab: "policy" });
      const rendered = await harness.renderPanel(
        "agent-team-settings",
        context,
      );
      expect(findNode(rendered.nodes, "agent-team-settings-tabs")?.value).toBe(
        "policy",
      );
      expect(findNode(rendered.nodes, "agent-team-policy-guide")?.text).toBe(
        "Concurrency, auto-merge and feedback settings for Agent Team live here and apply immediately after saving.",
      );
      const maxInput = findNode(
        rendered.nodes,
        "agent-team-policy-max-concurrency",
      );
      expect(maxInput?.input_type).toBe("number");
      expect(maxInput?.value).toBe("4");
      expect(maxInput?.min).toBe(1);
      expect(maxInput?.max).toBe(16);
      expect(maxInput?.step).toBe(1);
      expect(maxInput?.description).toBe("Range 1–16.");
      expect(maxInput?.on_change_action_id).toBe("agent_team.policy.changed");
      expect(
        findNode(rendered.nodes, "agent-team-policy-review-rounds")?.value,
      ).toBe("2");
      expect(
        findNode(rendered.nodes, "agent-team-policy-review-rounds")?.max,
      ).toBe(10);
      expect(
        findNode(rendered.nodes, "agent-team-policy-auto-merge")?.checked,
      ).toBe(false);
      expect(
        findNode(rendered.nodes, "agent-team-policy-auto-feedback")?.checked,
      ).toBe(true);
      expect(findNode(rendered.nodes, "agent-team-policy-save")?.disabled).toBe(
        true,
      );
      expect(
        findNode(rendered.nodes, "agent-team-policy-summary-auto-feedback")
          ?.label,
      ).toBe("Auto-feedback to main session: On");
      const text = collectNodeText(rendered.nodes).toLowerCase();
      expect(text).not.toContain("thread");
      expect(text).not.toContain("scope");
      expect(text).not.toContain("used ");
      expect(text).not.toContain("per-thread");
      expect(text).not.toContain("used 0 of");
      expect(settingsCalls()).toHaveLength(0);

      const changed = await harness.panelAction(
        "agent-team-settings",
        "agent_team.policy.changed",
        {
          field_id: "agent-team-policy-max-concurrency",
          value: "8",
          form_values: {
            "agent-team-policy-max-concurrency": "8",
            "agent-team-policy-review-rounds": "2",
            "agent-team-policy-auto-merge": false,
            "agent-team-policy-auto-feedback": true,
          },
        },
        context,
      );
      expect(changed.ok).toBe(true);
      expect(
        findNode(changed.nodes ?? [], "agent-team-policy-max-concurrency")
          ?.value,
      ).toBe("8");
      expect(
        findNode(changed.nodes ?? [], "agent-team-policy-unsaved")?.text,
      ).toBe("Unsaved changes");
      expect(
        findNode(changed.nodes ?? [], "agent-team-policy-save")?.disabled,
      ).toBe(false);
      expect(harness.callsFor("host.agent_team.policy.update")).toHaveLength(0);

      const reverted = await harness.panelAction(
        "agent-team-settings",
        "agent_team.policy.changed",
        {
          form_values: {
            "agent-team-policy-max-concurrency": "4",
            "agent-team-policy-review-rounds": "2",
            "agent-team-policy-auto-merge": false,
            "agent-team-policy-auto-feedback": true,
          },
        },
        context,
      );
      expect(
        findNode(reverted.nodes ?? [], "agent-team-policy-unsaved"),
      ).toBeUndefined();
      expect(
        findNode(reverted.nodes ?? [], "agent-team-policy-save")?.disabled,
      ).toBe(true);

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
      expect(saved.message).toBe("Collaboration policy saved");
      expect(saved.toast).toEqual({
        tone: "success",
        message: "Collaboration policy saved",
      });
      const updateCall = harness.lastCall("host.agent_team.policy.update");
      expect(updateCall?.params).toEqual({
        max_concurrency: 16,
        auto_merge_if_clean: true,
        review_rounds_limit: 10,
        auto_feedback_to_lead: false,
      });
      expect(Object.keys(updateCall?.params ?? {}).sort()).toEqual([
        "auto_feedback_to_lead",
        "auto_merge_if_clean",
        "max_concurrency",
        "review_rounds_limit",
      ]);
      expect(harness.callsFor("host.ui.invalidate").length).toBeGreaterThan(0);
      expect(
        findNode(saved.nodes ?? [], "agent-team-policy-summary-max-concurrency")
          ?.label,
      ).toBe("Max concurrency 16");
      expect(
        findNode(saved.nodes ?? [], "agent-team-policy-summary-review-rounds")
          ?.label,
      ).toBe("Review rounds limit 10");
      expect(
        findNode(saved.nodes ?? [], "agent-team-policy-summary-auto-merge")
          ?.label,
      ).toBe("Auto-merge worktrees: On");
      expect(
        findNode(saved.nodes ?? [], "agent-team-policy-summary-auto-feedback")
          ?.label,
      ).toBe("Auto-feedback to main session: Off");
      expect(
        findNode(saved.nodes ?? [], "agent-team-policy-max-concurrency")?.value,
      ).toBe("16");
      expect(
        findNode(saved.nodes ?? [], "agent-team-policy-review-rounds")?.value,
      ).toBe("10");
      expect(
        findNode(saved.nodes ?? [], "agent-team-policy-save")?.disabled,
      ).toBe(true);
      expect(
        findNode(saved.nodes ?? [], "agent-team-settings-success")?.text,
      ).toBe("Settings saved");
      expect(harness.lastCall("host.agent_team.policy.get")?.params).toEqual(
        {},
      );

      const overview = await harness.renderPanel(
        "agent-team-overview",
        overviewContext(),
      );
      expect(
        findNode(overview.nodes, "agent-team-overview-stat-max-concurrency")
          ?.value,
      ).toBe("16");
      expect(
        findNode(overview.nodes, "agent-team-overview-stat-review-rounds")
          ?.value,
      ).toBe("10");
      expect(
        findNode(overview.nodes, "agent-team-overview-stat-auto-merge")?.value,
      ).toBe("On");
      expect(
        findNode(overview.nodes, "agent-team-overview-stat-auto-feedback")
          ?.value,
      ).toBe("Off");
    },
    TEST_TIMEOUT,
  );
});

describe("agent-team sidecar states and permissions", () => {
  it(
    "renders loading, simulated error with retry, natural error recovery, success and empty states",
    async () => {
      harness.clearCalls();
      const loading = await harness.renderPanel(
        "agent-team-settings",
        settingsContext({ simulate_state: "loading" }),
      );
      expect(
        findNode(loading.nodes, "agent-team-settings-heading"),
      ).toBeDefined();
      expect(
        findNode(loading.nodes, "agent-team-settings-loading-text")?.text,
      ).toBe("Loading…");
      expect(harness.callsFor("host.agent_team.roles.list")).toHaveLength(0);

      const simulatedError = await harness.renderPanel(
        "agent-team-settings",
        settingsContext({
          simulate_state: "error",
          simulate_error: "simulated boom",
        }),
      );
      const settingsError = findNode(
        simulatedError.nodes,
        "agent-team-settings-error",
      );
      expect(settingsError?.tone).toBe("danger");
      expect(settingsError?.label).toBe("Could not load Agent Team settings");
      expect(settingsError?.text).toBe("simulated boom");
      expect(
        findByAction(simulatedError.nodes, "agent_team.retry"),
      ).toBeDefined();
      expect(
        findNode(simulatedError.nodes, "agent-team-settings-heading"),
      ).toBeDefined();

      const retriedSimulated = await harness.panelAction(
        "agent-team-settings",
        "agent_team.retry",
        {},
        settingsContext({
          simulate_state: "error",
          simulate_error: "simulated boom",
        }),
      );
      expect(retriedSimulated.ok).toBe(true);
      expect(
        findNode(retriedSimulated.nodes ?? [], "agent-team-settings-error"),
      ).toBeUndefined();
      expect(
        findNode(retriedSimulated.nodes ?? [], "agent-team-agents-grid"),
      ).toBeDefined();

      harness.failRolesListOnce = true;
      const naturalError = await harness.renderPanel(
        "agent-team-settings",
        settingsContext(),
      );
      const naturalCallout = findNode(
        naturalError.nodes,
        "agent-team-settings-error",
      );
      expect(naturalCallout?.text).toContain("roles list unavailable");
      const retriedNatural = await harness.panelAction(
        "agent-team-settings",
        "agent_team.retry",
        {},
        settingsContext(),
      );
      expect(retriedNatural.ok).toBe(true);
      expect(
        findNode(retriedNatural.nodes ?? [], "agent-team-settings-error"),
      ).toBeUndefined();
      expect(
        findNode(retriedNatural.nodes ?? [], "agent-team-agents-grid"),
      ).toBeDefined();

      const overviewSimulatedError = await harness.renderPanel(
        "agent-team-overview",
        overviewContext({
          simulate_state: "error",
          simulate_error: "overview boom",
        }),
      );
      const overviewError = findNode(
        overviewSimulatedError.nodes,
        "agent-team-overview-error",
      );
      expect(overviewError?.label).toBe("Could not load Agent Team settings");
      expect(overviewError?.text).toBe("overview boom");
      expect(
        findByAction(overviewSimulatedError.nodes, "agent_team.retry"),
      ).toBeDefined();

      harness.failPolicyGetOnce = true;
      const overviewNaturalError = await harness.renderPanel(
        "agent-team-overview",
        overviewContext(),
      );
      expect(
        findNode(overviewNaturalError.nodes, "agent-team-overview-error")?.text,
      ).toContain("policy get unavailable");
      const overviewRetried = await harness.panelAction(
        "agent-team-overview",
        "agent_team.retry",
        {},
        overviewContext(),
      );
      expect(
        findNode(overviewRetried.nodes ?? [], "agent-team-overview-error"),
      ).toBeUndefined();
      expect(
        findNode(overviewRetried.nodes ?? [], "agent-team-overview-policy"),
      ).toBeDefined();

      const success = await harness.renderPanel(
        "agent-team-settings",
        settingsContext({ simulate_state: "success" }),
      );
      expect(findNode(success.nodes, "agent-team-settings-success")?.text).toBe(
        "Settings saved",
      );
      const overviewSuccess = await harness.renderPanel(
        "agent-team-overview",
        overviewContext({ simulate_state: "success" }),
      );
      expect(
        findNode(overviewSuccess.nodes, "agent-team-overview-success")?.text,
      ).toBe("Settings saved");

      const empty = await harness.renderPanel(
        "agent-team-settings",
        settingsContext({ simulate_state: "empty" }),
      );
      const emptyState = findNode(empty.nodes, "agent-team-agents-empty");
      expect(emptyState?.kind).toBe("empty_state");
      expect(emptyState?.label).toBe("No Agents yet");
      expect(
        findNode(empty.nodes, "agent-team-agents-empty-create")?.action_id,
      ).toBe("agent_team.role.create_open");
      expect(findNode(empty.nodes, "agent-team-agents-grid")).toBeUndefined();
      expect(
        findNode(empty.nodes, "agent-team-settings-tabs")?.options?.[0]?.label,
      ).toBe("Agents (0)");

      harness.roles = [];
      const naturalEmpty = await harness.renderPanel(
        "agent-team-settings",
        settingsContext(),
      );
      expect(
        findNode(naturalEmpty.nodes, "agent-team-agents-empty")?.label,
      ).toBe("No Agents yet");
      expect(
        findNode(naturalEmpty.nodes, "agent-team-settings-tabs")?.options?.[0]
          ?.label,
      ).toBe("Agents (0)");
    },
    TEST_TIMEOUT,
  );

  it(
    "enforces read-only permissions and allows read-only detail dialogs",
    async () => {
      const readonlyContext = settingsContext({ capabilities: [] });
      const rendered = await harness.renderPanel(
        "agent-team-settings",
        readonlyContext,
      );
      const warning = findNode(rendered.nodes, "agent-team-settings-readonly");
      expect(warning?.tone).toBe("warning");
      expect(warning?.label).toBe(
        "This host does not allow changing Agent Team settings",
      );
      expect(warning?.text).toContain("settings:own");
      expect(
        findNode(rendered.nodes, "agent-team-role-create-open")?.disabled,
      ).toBe(true);
      expect(
        findNode(rendered.nodes, "agent-team-policy-max-concurrency")?.disabled,
      ).toBe(true);
      expect(
        findNode(rendered.nodes, "agent-team-policy-review-rounds")?.disabled,
      ).toBe(true);
      expect(
        findNode(rendered.nodes, "agent-team-policy-auto-merge")?.disabled,
      ).toBe(true);
      expect(
        findNode(rendered.nodes, "agent-team-policy-auto-feedback")?.disabled,
      ).toBe(true);
      expect(findNode(rendered.nodes, "agent-team-policy-save")?.disabled).toBe(
        true,
      );

      const openedBuiltin = await harness.panelAction(
        "agent-team-settings",
        "agent_team.role.open.scout",
        {},
        readonlyContext,
      );
      expect(openedBuiltin.ok).toBe(true);
      const builtinNodes = openedBuiltin.dialog?.nodes ?? [];
      expect(
        findNode(builtinNodes, "agent-team-role-scout-provider")?.disabled,
      ).toBe(true);
      expect(
        findNode(builtinNodes, "agent-team-role-scout-model")?.disabled,
      ).toBe(true);
      expect(
        findNode(builtinNodes, "agent-team-role-scout-reasoning")?.disabled,
      ).toBe(true);
      expect(
        findNode(builtinNodes, "agent-team-role-scout-heterogeneous")?.disabled,
      ).toBe(true);
      expect(
        findNode(builtinNodes, "agent-team-role-save-scout")?.disabled,
      ).toBe(true);
      expect(
        findNode(builtinNodes, "agent-team-role-reset-scout")?.disabled,
      ).toBe(true);
      expect(
        findNode(builtinNodes, "agent-team-role-cancel-scout")?.disabled,
      ).not.toBe(true);

      const openedCustom = await harness.panelAction(
        "agent-team-settings",
        "agent_team.role.open.docs",
        {},
        readonlyContext,
      );
      expect(openedCustom.ok).toBe(true);
      const customNodes = openedCustom.dialog?.nodes ?? [];
      expect(
        findNode(customNodes, "agent-team-role-docs-display-name")?.disabled,
      ).toBe(true);
      expect(
        findNode(customNodes, "agent-team-role-docs-prompt")?.disabled,
      ).toBe(true);
      expect(
        findNode(customNodes, "agent-team-role-preview-docs")?.disabled,
      ).toBe(true);
      expect(
        findNode(customNodes, "agent-team-role-delete-docs")?.disabled,
      ).toBe(true);
      expect(findNode(customNodes, "agent-team-role-undo-docs")?.disabled).toBe(
        true,
      );
      expect(findNode(customNodes, "agent-team-role-save-docs")?.disabled).toBe(
        true,
      );

      harness.clearCalls();
      const saveDenied = await harness.panelAction(
        "agent-team-settings",
        "agent_team.role.save",
        {},
        readonlyContext,
      );
      expect(saveDenied.ok).toBe(false);
      expect(saveDenied.message).toContain("does not allow changing");
      const previewDenied = await harness.panelAction(
        "agent-team-settings",
        "agent_team.role.preview",
        {},
        readonlyContext,
      );
      expect(previewDenied.ok).toBe(false);
      const createDenied = await harness.panelAction(
        "agent-team-settings",
        "agent_team.role.create_open",
        {},
        readonlyContext,
      );
      expect(createDenied.ok).toBe(false);
      const policyDenied = await harness.panelAction(
        "agent-team-settings",
        "agent_team.policy.save",
        {
          "agent-team-policy-max-concurrency": "8",
          "agent-team-policy-review-rounds": "3",
          "agent-team-policy-auto-merge": true,
          "agent-team-policy-auto-feedback": false,
        },
        readonlyContext,
      );
      expect(policyDenied.ok).toBe(false);
      const refreshDenied = await harness.panelAction(
        "agent-team-overview",
        "agent-team.refresh_roles",
        {},
        overviewContext({ capabilities: [] }),
      );
      expect(refreshDenied.ok).toBe(false);
      const editDenied = await harness.panelAction(
        "agent-team-overview",
        "agent-team.edit_policy",
        {},
        overviewContext({ capabilities: [] }),
      );
      expect(editDenied.ok).toBe(false);
      expect(editDenied.navigation).toBeFalsy();
      expect(
        harness.calls.filter(
          (call) =>
            call.method === "host.agent_team.roles.upsert" ||
            call.method === "host.agent_team.roles.preview_prompt" ||
            call.method === "host.agent_team.policy.update" ||
            call.method === "host.agent_team.roles.list",
        ),
      ).toHaveLength(0);

      const overviewReadonly = await harness.renderPanel(
        "agent-team-overview",
        overviewContext({ capabilities: [] }),
      );
      expect(
        findNode(overviewReadonly.nodes, "agent-team-overview-readonly")?.tone,
      ).toBe("warning");
      expect(
        findNode(overviewReadonly.nodes, "agent-team-overview-refresh")
          ?.disabled,
      ).toBe(true);
      expect(
        findNode(overviewReadonly.nodes, "agent-team-overview-edit-policy")
          ?.disabled,
      ).toBe(true);
      expect(
        findNode(overviewReadonly.nodes, "agent-team-overview-open-settings")
          ?.disabled,
      ).not.toBe(true);

      for (const ctx of [
        settingsContext({ read_only: true }),
        settingsContext({ writable: false }),
        settingsContext({ permission: "read_only" }),
        settingsContext({ simulate_state: "no_permission" }),
      ]) {
        const warningRender = await harness.renderPanel(
          "agent-team-settings",
          ctx,
        );
        expect(
          findNode(warningRender.nodes, "agent-team-settings-readonly")?.label,
        ).toBe("This host does not allow changing Agent Team settings");
      }
      const writableRender = await harness.renderPanel(
        "agent-team-settings",
        settingsContext({ capabilities: ["settings:own"] }),
      );
      expect(
        findNode(writableRender.nodes, "agent-team-settings-readonly"),
      ).toBeUndefined();
      expect(
        findNode(writableRender.nodes, "agent-team-role-create-open")?.disabled,
      ).toBe(false);
    },
    TEST_TIMEOUT,
  );
});

describe("agent-team sidecar localization", () => {
  it(
    "renders complete Chinese and English copy for settings, dialogs, policy and overview",
    async () => {
      const zhSettings = await harness.renderPanel(
        "agent-team-settings",
        settingsContext({ locale: "zh-CN" }),
      );
      const zhText = collectNodeText(zhSettings.nodes);
      for (const expected of [
        "管理所有 Agent 的模型配置，以及协作策略",
        "+ 新建自定义 Agent",
        "协作策略",
        "内置与自定义 Agent 统一展示",
        "查看 / 编辑 →",
        "内置",
        "自定义",
        "只读",
        "可写",
        "可委派 · 深度 1",
        "已配置提示词",
      ]) {
        expect(zhText).toContain(expected);
      }
      const zhTabs = findNode(zhSettings.nodes, "agent-team-settings-tabs");
      expect(zhTabs?.options?.[1]?.label).toBe("协作策略");
      expect(zhTabs?.options?.[0]?.label).toBe("Agents (5)");

      const enSettings = await harness.renderPanel(
        "agent-team-settings",
        settingsContext({ locale: "en-US" }),
      );
      assertNoChinese(collectNodeText(enSettings.nodes));

      const zhByLanguage = await harness.renderPanel(
        "agent-team-settings",
        settingsContext({ language: "zh" }),
      );
      expect(
        findNode(zhByLanguage.nodes, "agent-team-role-create-open")?.label,
      ).toBe("+ 新建自定义 Agent");
      const enFallback = await harness.renderPanel(
        "agent-team-settings",
        settingsContext({ locale: "fr-FR" }),
      );
      expect(
        findNode(enFallback.nodes, "agent-team-role-create-open")?.label,
      ).toBe("+ New custom Agent");

      const zhOverview = await harness.renderPanel(
        "agent-team-overview",
        overviewContext({ locale: "zh-CN" }),
      );
      const zhOverviewText = collectNodeText(zhOverview.nodes);
      for (const expected of [
        "个 Agent",
        "最大并发",
        "Review 轮数上限",
        "自动合并工作树",
        "自动回传主会话",
        "编辑策略 →",
        "打开设置",
        "刷新",
        "概览仅展示 Agent 角色与全局协作策略摘要，如需编辑请打开设置。",
      ]) {
        expect(zhOverviewText).toContain(expected);
      }
      const enOverview = await harness.renderPanel(
        "agent-team-overview",
        overviewContext({ locale: "en" }),
      );
      assertNoChinese(collectNodeText(enOverview.nodes));

      const zhContext = settingsContext({ locale: "zh-CN" });
      await harness.renderPanel("agent-team-settings", zhContext);
      const zhBuiltin = await harness.panelAction(
        "agent-team-settings",
        "agent_team.role.open.scout",
        {},
        zhContext,
      );
      const zhBuiltinText = dialogText(zhBuiltin.dialog);
      for (const expected of [
        "供应商",
        "模型",
        "推理强度",
        "重置为默认",
        "取消",
        "保存",
      ]) {
        expect(zhBuiltinText).toContain(expected);
      }
      const zhReasoning = findNode(
        zhBuiltin.dialog?.nodes ?? [],
        "agent-team-role-scout-reasoning",
      );
      expect(
        (zhReasoning?.options ?? []).map((option) => option.label),
      ).toContain("模型默认");
      const enContext = settingsContext({ locale: "en" });
      const enBuiltin = await harness.panelAction(
        "agent-team-settings",
        "agent_team.role.open.scout",
        {},
        enContext,
      );
      assertNoChinese(dialogText(enBuiltin.dialog));

      const zhCustom = await harness.panelAction(
        "agent-team-settings",
        "agent_team.role.open.docs",
        {},
        zhContext,
      );
      const zhCustomText = dialogText(zhCustom.dialog);
      for (const expected of [
        "显示名称",
        "预览提示词",
        "留空时使用默认自定义 Agent 提示词；保存前可先预览生效内容。",
        "删除",
        "撤销修改",
        "取消",
        "保存",
      ]) {
        expect(zhCustomText).toContain(expected);
      }
      const zhPreview = await harness.panelAction(
        "agent-team-settings",
        "agent_team.role.preview",
        {},
        zhContext,
      );
      const zhPreviewText = dialogText(zhPreview.dialog);
      expect(zhPreviewText).toContain("提示词预览");
      expect(zhPreviewText).toContain("Host guardrails（不可修改）");
      expect(zhPreviewText).toContain("返回编辑");
      expect(zhPreviewText).toContain("关闭");
      const enCustom = await harness.panelAction(
        "agent-team-settings",
        "agent_team.role.open.docs",
        {},
        enContext,
      );
      assertNoChinese(dialogText(enCustom.dialog));
      const enPreview = await harness.panelAction(
        "agent-team-settings",
        "agent_team.role.preview",
        {},
        enContext,
      );
      assertNoChinese(dialogText(enPreview.dialog));

      const zhDeleteOpen = await harness.panelAction(
        "agent-team-settings",
        "agent_team.role.delete_open",
        {},
        zhContext,
      );
      expect(zhDeleteOpen.dialog?.title).toBe("删除自定义 Agent？");
      expect(zhDeleteOpen.dialog?.description).toContain("不可撤销");
      expect(zhDeleteOpen.dialog?.description).toContain("@role:docs");
      expect(dialogText(zhDeleteOpen.dialog)).toContain("取消");
      const enDeleteOpen = await harness.panelAction(
        "agent-team-settings",
        "agent_team.role.delete_open",
        {},
        enContext,
      );
      expect(enDeleteOpen.dialog?.description).toContain("cannot be undone");
      expect(enDeleteOpen.dialog?.description).toContain("@role:docs");
      assertNoChinese(dialogText(enDeleteOpen.dialog));
      await harness.panelAction(
        "agent-team-settings",
        "agent_team.role.delete_cancel",
        {},
        zhContext,
      );

      const zhCreate = await harness.panelAction(
        "agent-team-settings",
        "agent_team.role.create_open",
        {},
        zhContext,
      );
      expect(zhCreate.dialog?.title).toBe("新建自定义 Agent");
      expect(dialogText(zhCreate.dialog)).toContain("创建角色");
      expect(dialogText(zhCreate.dialog)).toContain("取消");
      const zhInvalid = await harness.panelAction(
        "agent-team-settings",
        "agent_team.role.create_submit",
        {
          "agent-team-create-role-id": "Bad Role!",
          "agent-team-create-provider": "claude",
          "agent-team-create-model": "claude-sonnet",
          "agent-team-create-effort": "high",
          "agent-team-create-system-prompt": "",
        },
        zhContext,
      );
      expect(
        findNode(zhInvalid.dialog?.nodes ?? [], "agent-team-create-error")
          ?.text,
      ).toContain("role_id 必须为");
      const enCreate = await harness.panelAction(
        "agent-team-settings",
        "agent_team.role.create_open",
        {},
        enContext,
      );
      expect(enCreate.dialog?.title).toBe("New custom Agent");
      assertNoChinese(dialogText(enCreate.dialog));
      const enInvalid = await harness.panelAction(
        "agent-team-settings",
        "agent_team.role.create_submit",
        {
          "agent-team-create-role-id": "Bad Role!",
          "agent-team-create-provider": "claude",
          "agent-team-create-model": "claude-sonnet",
          "agent-team-create-effort": "high",
          "agent-team-create-system-prompt": "",
        },
        enContext,
      );
      expect(
        findNode(enInvalid.dialog?.nodes ?? [], "agent-team-create-error")
          ?.text,
      ).toContain("role_id must be");
      assertNoChinese(dialogText(enInvalid.dialog));

      const zhPolicy = await harness.renderPanel(
        "agent-team-settings",
        settingsContext({ locale: "zh-CN", tab: "policy" }),
      );
      const zhPolicyText = collectNodeText(zhPolicy.nodes);
      for (const expected of [
        "Agent Team 的并发、自动合并与回传设置统一在这里维护，保存后立即生效。",
        "最大并发子任务数",
        "Review 轮数上限",
        "自动合并无冲突工作树",
        "子任务完成后自动回传主会话",
        "保存策略",
        "最大并发 4",
        "范围 1–16。",
      ]) {
        expect(zhPolicyText).toContain(expected);
      }
      const zhPolicyChanged = await harness.panelAction(
        "agent-team-settings",
        "agent_team.policy.changed",
        {
          field_id: "agent-team-policy-max-concurrency",
          value: "8",
          form_values: {
            "agent-team-policy-max-concurrency": "8",
            "agent-team-policy-review-rounds": "2",
            "agent-team-policy-auto-merge": false,
            "agent-team-policy-auto-feedback": true,
          },
        },
        settingsContext({ locale: "zh-CN", tab: "policy" }),
      );
      expect(
        findNode(zhPolicyChanged.nodes ?? [], "agent-team-policy-unsaved")
          ?.text,
      ).toBe("有未保存修改");
      const zhPolicySaved = await harness.panelAction(
        "agent-team-settings",
        "agent_team.policy.save",
        {
          "agent-team-policy-max-concurrency": "8",
          "agent-team-policy-review-rounds": "2",
          "agent-team-policy-auto-merge": false,
          "agent-team-policy-auto-feedback": true,
        },
        settingsContext({ locale: "zh-CN", tab: "policy" }),
      );
      expect(zhPolicySaved.toast?.message).toBe("协作策略已保存");
      expect(zhPolicySaved.message).toBe("协作策略已保存");
      const enPolicy = await harness.renderPanel(
        "agent-team-settings",
        settingsContext({ locale: "en", tab: "policy" }),
      );
      assertNoChinese(collectNodeText(enPolicy.nodes));

      const zhStates = [
        {
          ctx: settingsContext({ locale: "zh-CN", simulate_state: "loading" }),
          expected: ["加载中…"],
        },
        {
          ctx: settingsContext({ locale: "zh-CN", simulate_state: "error" }),
          expected: ["无法加载 Agent Team 设置", "重试"],
        },
        {
          ctx: settingsContext({ locale: "zh-CN", capabilities: [] }),
          expected: [
            "当前主机不允许修改 Agent Team 设置",
            "缺少 settings:own 权限。",
          ],
        },
        {
          ctx: settingsContext({ locale: "zh-CN", simulate_state: "success" }),
          expected: ["设置已保存"],
        },
        {
          ctx: settingsContext({ locale: "zh-CN", simulate_state: "empty" }),
          expected: ["还没有 Agent", "+ 新建自定义 Agent"],
        },
      ];
      for (const item of zhStates) {
        const rendered = await harness.renderPanel(
          "agent-team-settings",
          item.ctx,
        );
        const text = collectNodeText(rendered.nodes);
        for (const expected of item.expected) {
          expect(text).toContain(expected);
        }
      }
    },
    TEST_TIMEOUT,
  );
});
