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

type AgentProfile = {
  agent_id: string;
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

type PlaybookDefinition = {
  playbook_id: string;
  display_name: string;
  description: string;
  builtin: boolean;
  stages: Array<{
    stage_id: string;
    title: string;
    gate: string;
    agent_id?: string | null;
    expected_verdict?: string | null;
  }>;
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

function makeAgent(overrides: Partial<AgentProfile> = {}): AgentProfile {
  return {
    agent_id: "scout",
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

function hostAgents(): AgentProfile[] {
  return [
    makeAgent({
      agent_id: "orchestrator",
      display_name: "Orchestrator",
      can_delegate: true,
      max_child_depth: 1,
    }),
    makeAgent(),
    makeAgent({
      agent_id: "implementer",
      display_name: "Implementer",
      permission_policy: "isolated_write",
    }),
    makeAgent({
      agent_id: "reviewer",
      display_name: "Reviewer",
      prefer_heterogeneous: true,
    }),
    makeAgent({
      agent_id: "docs",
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

function hostPlaybooks(): PlaybookDefinition[] {
  return [
    {
      playbook_id: "feature-flow",
      display_name: "Feature Flow",
      description: "Scout, confirm the plan, implement, review and merge.",
      builtin: true,
      stages: [
        {
          stage_id: "scout",
          title: "Scout",
          gate: "automatic",
          agent_id: "scout",
        },
        { stage_id: "plan", title: "Confirm Plan", gate: "human_confirm" },
        {
          stage_id: "implement",
          title: "Implement",
          gate: "automatic",
          agent_id: "implementer",
        },
        {
          stage_id: "review",
          title: "Review",
          gate: "automatic",
          agent_id: "reviewer",
          expected_verdict: "approved",
        },
        { stage_id: "merge", title: "Merge", gate: "human_merge" },
      ],
    },
    {
      playbook_id: "review-gate",
      display_name: "Review Gate",
      description:
        "Independent read-only review followed by a human merge gate.",
      builtin: true,
      stages: [
        {
          stage_id: "review",
          title: "Review",
          gate: "automatic",
          agent_id: "reviewer",
          expected_verdict: "approved",
        },
        { stage_id: "merge", title: "Merge", gate: "human_merge" },
      ],
    },
    {
      playbook_id: "parallel-implement",
      display_name: "Parallel Implement",
      description:
        "Scout, implement and review one change with a human merge gate.",
      builtin: true,
      stages: [
        {
          stage_id: "scout",
          title: "Scout",
          gate: "automatic",
          agent_id: "scout",
          expected_verdict: "done",
        },
        {
          stage_id: "implement",
          title: "Implement",
          gate: "automatic",
          agent_id: "implementer",
          expected_verdict: "done",
        },
        {
          stage_id: "review",
          title: "Review",
          gate: "automatic",
          agent_id: "reviewer",
          expected_verdict: "approved",
        },
        { stage_id: "merge", title: "Merge", gate: "human_merge" },
      ],
    },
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
      if (typeof node.on_change_action_id === "string") {
        ids.push(node.on_change_action_id);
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
        node.on_change_action_id,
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

function agentFormValues(
  agentId: string,
  overrides: Record<string, unknown> = {},
): Record<string, unknown> {
  return {
    [`agent-team-agent-${agentId}-provider`]: "claude",
    [`agent-team-agent-${agentId}-model`]: "claude-sonnet",
    [`agent-team-agent-${agentId}-reasoning`]: "high",
    [`agent-team-agent-${agentId}-heterogeneous`]: false,
    ...overrides,
  };
}

function customFormValues(
  agentId: string,
  overrides: Record<string, unknown> = {},
): Record<string, unknown> {
  return agentFormValues(agentId, {
    [`agent-team-agent-${agentId}-display-name`]: "Docs",
    [`agent-team-agent-${agentId}-prompt`]: "Write the docs.",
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

  public agents: AgentProfile[] = hostAgents();
  public playbooks: PlaybookDefinition[] = hostPlaybooks();
  public policy = {
    max_concurrency: 4,
    auto_merge_if_clean: false,
    review_rounds_limit: 2,
    auto_feedback_to_lead: true,
  };
  public failAgentsListOnce = false;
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
      case "host.agent_team.agents.list":
        if (this.failAgentsListOnce) {
          this.failAgentsListOnce = false;
          throw new Error("agents list unavailable");
        }
        return { agents: this.agents.map((agent) => ({ ...agent })) };
      case "host.agent_team.agents.upsert": {
        if (this.failUpsertOnce) {
          this.failUpsertOnce = false;
          throw new Error("upsert unavailable");
        }
        const input = asRecord(params.input);
        const agentId = String(input.agent_id ?? "");
        if (!agentId) {
          throw new Error("agent_id is required");
        }
        const existing = this.agents.find(
          (agent) => agent.agent_id === agentId,
        );
        const builtin = existing?.builtin ?? false;
        if (
          builtin &&
          "system_prompt" in input &&
          input.system_prompt !== undefined
        ) {
          throw new Error("built-in system prompt cannot be modified");
        }
        const updated: AgentProfile = {
          agent_id: agentId,
          display_name: builtin
            ? (existing?.display_name ?? agentId)
            : String(input.display_name ?? existing?.display_name ?? agentId),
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
          permission_policy:
            existing?.permission_policy ??
            String(input.permission_policy ?? "read_only"),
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
        this.agents = [
          ...this.agents.filter((agent) => agent.agent_id !== agentId),
          updated,
        ];
        return { agent: updated };
      }
      case "host.agent_team.agents.reset": {
        if (!params.agent_id) {
          this.agents = hostAgents();
        }
        return { agents: this.agents.map((agent) => ({ ...agent })) };
      }
      case "host.agent_team.agents.delete": {
        const agentId = String(params.agent_id ?? "");
        const before = this.agents.length;
        this.agents = this.agents.filter(
          (agent) => agent.agent_id !== agentId || agent.builtin,
        );
        return {
          agent_id: agentId,
          deleted: this.agents.length !== before,
          deleted_count: before - this.agents.length,
        };
      }
      case "host.agent_team.agents.preview_prompt": {
        const agentId = String(params.agent_id ?? "");
        const agent = this.agents.find(
          (candidate) => candidate.agent_id === agentId,
        );
        if (agent?.builtin) {
          throw new Error("built-in agent prompt preview is rejected");
        }
        const override =
          typeof params.system_prompt_override === "string"
            ? params.system_prompt_override
            : null;
        const effective =
          override !== null && override.trim() !== ""
            ? override
            : agent && agent.system_prompt.trim() !== ""
              ? agent.system_prompt
              : "Default custom Agent prompt.";
        const guardrails = "Immutable host guardrails.";
        return {
          agent_id: agentId,
          effective_agent_prompt: effective,
          host_guardrails: guardrails,
          composed_prompt: `[Braid Host Guardrails]\n${guardrails}\n\n[Agent System Prompt]\n${effective}\n\n[Task Packet]\nGoal: preview`,
        };
      }
      case "host.agent_team.playbooks.list":
        return {
          playbooks: this.playbooks.map((playbook) => ({
            ...playbook,
            stages: playbook.stages.map((stage) => ({ ...stage })),
          })),
        };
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
    expect(result.capabilities_ack).toContain("agent:orchestrate");
    expect(result.capabilities_ack).toContain("settings:own");
    expect(result.capabilities_ack).not.toContain("role:orchestrate");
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

function cardNodes(nodes: readonly UiNode[] | null | undefined): UiNode[] {
  return collectNodes(nodes, (node) => node.kind === "card").filter((node) =>
    String(node.id ?? "").startsWith("agent-team-agent-"),
  );
}

describe("agent-team sidecar overview panel", () => {
  it(
    "renders global policy summary, Team Agents list and navigation actions",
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
      expect(agentsSection?.label).toBe("Team Agents (5)");
      expect(
        findNode(rendered.nodes, "agent-team-overview-agent-scout"),
      ).toBeDefined();
      expect(
        findNode(rendered.nodes, "agent-team-overview-agent-docs"),
      ).toBeDefined();
      expect(
        findNode(
          rendered.nodes,
          "agent-team-overview-agent-delegate-orchestrator",
        )?.label,
      ).toBe("Delegable · depth 1");
      expect(
        findNode(
          rendered.nodes,
          "agent-team-overview-agent-heterogeneous-reviewer",
        )?.label,
      ).toBe("Heterogeneous · Upstream + Main");
      expect(
        findNode(
          rendered.nodes,
          "agent-team-overview-agent-permission-implementer",
        )?.label,
      ).toBe("Supervised → isolated_worktree");

      const text = collectNodeText(rendered.nodes);
      const lower = text.toLowerCase();
      expect(lower).not.toContain("write the docs.");
      expect(lower).not.toContain("@role:");
      expect(lower).not.toContain("role_id");
      expect(lower).not.toContain("runtime state");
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

      const actionIds = collectActionIds(rendered.nodes);
      expect(actionIds).toContain("agent-team.refresh_agents");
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

      const listBefore = harness.callsFor("host.agent_team.agents.list").length;
      const refreshed = await harness.panelAction(
        "agent-team-overview",
        "agent-team.refresh_agents",
        {},
        context,
      );
      expect(refreshed.ok).toBe(true);
      expect(refreshed.toast?.message).toBe("Agent Team data refreshed");
      expect(
        harness.callsFor("host.agent_team.agents.list").length,
      ).toBeGreaterThan(listBefore);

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
    "renders empty state and supports create entry from overview",
    async () => {
      const context = overviewContext();
      const emptyRender = await harness.renderPanel(
        "agent-team-overview",
        overviewContext({ simulate_state: "empty" }),
      );
      const empty = findNode(
        emptyRender.nodes,
        "agent-team-overview-agents-empty",
      );
      expect(empty?.kind).toBe("empty_state");
      expect(empty?.label).toBe("No Team Agents yet");
      expect(
        findNode(emptyRender.nodes, "agent-team-overview-agents-empty-create")
          ?.action_id,
      ).toBe("agent_team.agent.create_open");
      const opened = await harness.panelAction(
        "agent-team-overview",
        "agent_team.agent.create_open",
        {},
        context,
      );
      expect(opened.ok).toBe(true);
      expect(opened.dialog?.id).toBe("agent-team-create-agent");
      expect(
        findNode(opened.dialog?.nodes ?? [], "agent-team-create-agent-id")
          ?.required,
      ).toBe(true);
    },
    TEST_TIMEOUT,
  );
});

describe("agent-team sidecar settings tabs and cards", () => {
  it(
    "renders three tabs with Team Agent cards, heterogeneous switches and Playbooks",
    async () => {
      const context = settingsContext();
      const rendered = await harness.renderPanel(
        "agent-team-settings",
        context,
      );
      expect(rendered.title).toBe("Agent Team");
      expect(settingsCalls()).toHaveLength(0);
      expect(
        findNode(rendered.nodes, "agent-team-settings-description")?.text,
      ).toBe(
        "Manage Team Agents, model overrides, collaboration policies and Playbooks.",
      );
      expect(
        findNode(rendered.nodes, "agent-team-agent-create-open")?.label,
      ).toBe("+ New custom Agent");
      expect(
        findNode(rendered.nodes, "agent-team-agents-permission-note")?.text,
      ).toContain("Supervised → isolated_worktree");
      expect(
        findNode(rendered.nodes, "agent-team-agents-heterogeneous-note")?.text,
      ).toContain("Upstream Agent Worker and Main Session providers");

      const tabs = findNode(rendered.nodes, "agent-team-settings-tabs");
      expect(tabs?.kind).toBe("tabs");
      expect(tabs?.value).toBe("agents");
      expect(tabs?.options).toEqual([
        { value: "agents", label: "Team Agents (5)" },
        { value: "policy", label: "Collaboration Policy" },
        { value: "playbooks", label: "Playbooks (3)" },
      ]);

      const grid = findNode(rendered.nodes, "agent-team-agents-grid");
      expect(grid?.kind).toBe("grid");
      expect(grid?.columns).toBe(3);
      const cards = (grid?.children ?? []).filter(
        (node) => node.kind === "card",
      );
      expect(cards.map((card) => card.id)).toEqual([
        "agent-team-agent-orchestrator",
        "agent-team-agent-scout",
        "agent-team-agent-implementer",
        "agent-team-agent-reviewer",
        "agent-team-agent-docs",
      ]);
      for (const card of cards) {
        const agentId = String(card.id).slice("agent-team-agent-".length);
        expect(card.action_id).toBe(`agent_team.agent.open.${agentId}`);
        const cardText = collectNodeText([card]);
        expect(cardText).toContain("View / edit →");
        expect(cardText).toContain(`@${agentId}`);
        const heteroSwitch = findNode(
          card.children ?? [],
          `agent-team-agent-${agentId}-heterogeneous`,
        );
        expect(heteroSwitch?.kind).toBe("switch");
        expect(heteroSwitch?.label).toBe(
          "Heterogeneous avoidance (Upstream + Main)",
        );
        expect(heteroSwitch?.on_change_action_id).toBe(
          "agent_team.agent.heterogeneous_changed",
        );
        expect(countUiNodes([card])).toBeLessThanOrEqual(16);
      }
      expect(
        findNode(rendered.nodes, "agent-team-agent-type-scout")?.label,
      ).toBe("Built-in");
      expect(
        findNode(rendered.nodes, "agent-team-agent-permission-implementer")
          ?.label,
      ).toBe("Supervised → isolated_worktree");
      expect(
        findNode(rendered.nodes, "agent-team-agent-permission-scout")?.label,
      ).toBe("Read-only");
      expect(
        findNode(rendered.nodes, "agent-team-agent-delegate-orchestrator")
          ?.label,
      ).toBe("Delegable · depth 1");
      expect(
        findNode(rendered.nodes, "agent-team-agent-type-docs")?.label,
      ).toBe("Custom");
      expect(
        findNode(rendered.nodes, "agent-team-agent-prompt-status-docs")?.label,
      ).toBe("Configured prompt");
      expect(
        findNode(rendered.nodes, "agent-team-agent-reviewer-heterogeneous")
          ?.checked,
      ).toBe(true);
      expect(
        findNode(rendered.nodes, "agent-team-agent-scout-heterogeneous")
          ?.checked,
      ).toBe(false);

      const text = collectNodeText(rendered.nodes).toLowerCase();
      expect(text).not.toContain("role_id");
      expect(text).not.toContain("@role:");
      expect(text).not.toContain("inherited_from");
      expect(countUiNodes(rendered.nodes)).toBeLessThanOrEqual(500);
      assertValidActionIds(rendered.nodes);

      const toggled = await harness.panelAction(
        "agent-team-settings",
        "agent_team.agent.heterogeneous_changed",
        {
          field_id: "agent-team-agent-scout-heterogeneous",
          value: true,
        },
        context,
      );
      expect(toggled.ok).toBe(true);
      expect(toggled.message).toBe("Heterogeneous routing avoidance updated");
      expect(toggled.toast).toEqual({
        tone: "success",
        message: "Heterogeneous routing avoidance updated",
      });
      expect(
        harness.lastCall("host.agent_team.agents.upsert")?.params.input,
      ).toEqual({
        agent_id: "scout",
        prefer_heterogeneous: true,
      });
      expect(
        findNode(toggled.nodes ?? [], "agent-team-agent-scout-heterogeneous")
          ?.checked,
      ).toBe(true);
      expect(harness.callsFor("host.ui.invalidate").length).toBeGreaterThan(0);

      const policyRender = await harness.renderPanel(
        "agent-team-settings",
        settingsContext({ tab: "policy" }),
      );
      expect(
        findNode(policyRender.nodes, "agent-team-settings-tabs")?.value,
      ).toBe("policy");

      const playbookRender = await harness.renderPanel(
        "agent-team-settings",
        settingsContext({ tab: "playbooks" }),
      );
      expect(
        findNode(playbookRender.nodes, "agent-team-settings-tabs")?.value,
      ).toBe("playbooks");
      const playbookText = collectNodeText(playbookRender.nodes);
      for (const expected of [
        "@feature-flow",
        "@review-gate",
        "@parallel-implement",
        "Scout",
        "Confirm Plan",
        "Implement",
        "Review",
        "Merge",
        "Automatic",
        "Human confirm gate",
        "Human merge gate",
      ]) {
        expect(playbookText).toContain(expected);
      }
      expect(
        findNode(
          playbookRender.nodes,
          "agent-team-playbook-feature-flow-stage-plan-gate",
        )?.label,
      ).toBe("Human confirm gate");

      const switched = await harness.panelAction(
        "agent-team-settings",
        "agent_team.tab.changed",
        { field_id: "agent-team-settings-tabs", value: "playbooks" },
        context,
      );
      expect(switched.ok).toBe(true);
      expect(
        findNode(switched.nodes ?? [], "agent-team-settings-tabs")?.value,
      ).toBe("playbooks");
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
    "truncates very large Team Agent lists within the node budget while keeping custom Agents visible",
    async () => {
      const many = [...hostAgents()];
      for (let index = 0; index < 70; index += 1) {
        const suffix = String(index).padStart(2, "0");
        many.push(
          makeAgent({
            agent_id: `custom-${suffix}`,
            display_name: `Custom ${suffix}`,
            builtin: false,
            system_prompt: "Custom prompt.",
            updated_at: 10 + index,
          }),
        );
      }
      harness.agents = many;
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
      expect(cards.length).toBeGreaterThan(20);
      expect(
        cards.some((card) => card.id === "agent-team-agent-custom-00"),
      ).toBe(true);
      const warning = findNode(rendered.nodes, "agent-team-agents-truncated");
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
        "agent_team.agent.open.scout",
        {},
        context,
      );
      expect(opened.ok).toBe(true);
      const dialog = opened.dialog;
      expect(dialog?.id).toBe("agent-team-agent-dialog-scout");
      expect(dialog?.size).toBe("xl");
      expect(dialog?.title).toBe("Scout");
      expect(dialog?.description).toBe("@scout");
      const nodes = dialog?.nodes ?? [];

      const provider = findNode(nodes, "agent-team-agent-scout-provider");
      expect(provider?.kind).toBe("select");
      expect(provider?.value).toBe("claude");
      expect(provider?.on_change_action_id).toBe(
        "agent_team.agent.provider_changed",
      );
      const model = findNode(nodes, "agent-team-agent-scout-model");
      expect(model?.value).toBe("claude-sonnet");
      expect(model?.allow_custom).toBe(true);
      const reasoning = findNode(nodes, "agent-team-agent-scout-reasoning");
      expect(reasoning?.value).toBe("high");
      const heterogeneous = findNode(
        nodes,
        "agent-team-agent-scout-heterogeneous",
      );
      expect(heterogeneous?.kind).toBe("switch");
      expect(heterogeneous?.label).toBe(
        "Heterogeneous avoidance (Upstream + Main)",
      );
      expect(heterogeneous?.checked).toBe(false);
      expect(heterogeneous?.on_change_action_id).toBe(
        "agent_team.agent.draft_changed",
      );
      expect(
        findNode(nodes, "agent-team-agent-scout-display-name"),
      ).toBeUndefined();
      expect(
        findNode(nodes, "agent-team-agent-scout-builtin-prompt-note")?.text,
      ).toContain("maintained once in host core");

      const saveButton = findNode(nodes, "agent-team-agent-save-scout");
      expect(saveButton?.disabled).toBe(true);
      const resetButton = findNode(nodes, "agent-team-agent-reset-scout");
      expect(resetButton?.action_id).toBe("agent_team.agent.reset_default");
      expect(resetButton?.disabled).toBe(false);
      expect(findByAction(nodes, "agent_team.dialog.close")).toBeDefined();
      expect(findNode(nodes, "agent-team-agent-cancel-scout")?.label).toBe(
        "Cancel",
      );
      expect(
        findNode(nodes, "agent-team-agent-dialog-close-scout")?.label,
      ).toBe("Close");

      const dialogTextLower = dialogText(dialog).toLowerCase();
      expect(dialogTextLower).not.toContain("system prompt");
      expect(dialogTextLower).not.toContain("preview prompt");
      expect(findNode(nodes, "agent-team-agent-scout-prompt")).toBeUndefined();
      expect(findByAction(nodes, "agent_team.agent.preview")).toBeUndefined();
      expect(
        findByAction(nodes, "agent_team.agent.delete_open"),
      ).toBeUndefined();
      expect(
        collectNodes(nodes, (node) => node.kind === "textarea"),
      ).toHaveLength(0);
      assertValidActionIds(nodes);

      const changed = await harness.panelAction(
        "agent-team-settings",
        "agent_team.agent.provider_changed",
        {
          field_id: "agent-team-agent-scout-provider",
          value: "codex",
          form_values: agentFormValues("scout", {
            "agent-team-agent-scout-provider": "codex",
          }),
        },
        context,
      );
      expect(changed.ok).toBe(true);
      const changedNodes = changed.dialog?.nodes ?? [];
      const changedModel = findNode(
        changedNodes,
        "agent-team-agent-scout-model",
      );
      expect(changedModel?.value).toBe("codex-max");
      expect(
        findNode(changedNodes, "agent-team-agent-scout-reasoning")?.value,
      ).toBe("medium");
      expect(
        findNode(changedNodes, "agent-team-agent-save-scout")?.disabled,
      ).toBe(false);

      const modelChanged = await harness.panelAction(
        "agent-team-settings",
        "agent_team.agent.model_changed",
        {
          field_id: "agent-team-agent-scout-model",
          value: "claude-sonnet",
          form_values: agentFormValues("scout", {
            "agent-team-agent-scout-provider": "claude",
            "agent-team-agent-scout-model": "claude-sonnet",
          }),
        },
        context,
      );
      expect(
        findNode(
          modelChanged.dialog?.nodes ?? [],
          "agent-team-agent-scout-reasoning",
        )?.value,
      ).toBe("high");

      expect(harness.callsFor("host.agent_team.agents.upsert")).toHaveLength(0);
      expect(harness.callsFor("host.agent_team.policy.update")).toHaveLength(0);

      const close = await harness.panelAction(
        "agent-team-settings",
        "agent_team.dialog.close",
        {},
        context,
      );
      expect(close.ok).toBe(true);
      expect(close.close_dialog).toBe(true);
      const reopened = await harness.panelAction(
        "agent-team-settings",
        "agent_team.agent.open.scout",
        {},
        context,
      );
      expect(
        findNode(
          reopened.dialog?.nodes ?? [],
          "agent-team-agent-scout-provider",
        )?.value,
      ).toBe("claude");
      expect(
        findNode(reopened.dialog?.nodes ?? [], "agent-team-agent-save-scout")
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
        "agent_team.agent.open.scout",
        {},
        context,
      );
      const edited = await harness.panelAction(
        "agent-team-settings",
        "agent_team.agent.model_changed",
        {
          field_id: "agent-team-agent-scout-model",
          value: "codex-max",
          form_values: agentFormValues("scout", {
            "agent-team-agent-scout-provider": "codex",
            "agent-team-agent-scout-model": "codex-max",
            "agent-team-agent-scout-reasoning": "medium",
          }),
        },
        context,
      );
      expect(
        findNode(edited.dialog?.nodes ?? [], "agent-team-agent-scout-model")
          ?.value,
      ).toBe("codex-max");
      expect(harness.callsFor("host.agent_team.agents.reset")).toHaveLength(0);

      const reset = await harness.panelAction(
        "agent-team-settings",
        "agent_team.agent.reset_default",
        {},
        context,
      );
      expect(reset.ok).toBe(true);
      expect(harness.callsFor("host.agent_team.agents.reset")).toHaveLength(0);
      expect(
        findNode(reset.dialog?.nodes ?? [], "agent-team-agent-scout-provider")
          ?.value,
      ).toBe("claude");
      expect(
        findNode(reset.dialog?.nodes ?? [], "agent-team-agent-save-scout")
          ?.disabled,
      ).toBe(true);

      await harness.panelAction(
        "agent-team-settings",
        "agent_team.agent.open.reviewer",
        {},
        context,
      );
      const reviewerReset = await harness.panelAction(
        "agent-team-settings",
        "agent_team.agent.reset_default",
        {},
        context,
      );
      expect(
        findNode(
          reviewerReset.dialog?.nodes ?? [],
          "agent-team-agent-reviewer-heterogeneous",
        )?.checked,
      ).toBe(true);

      await harness.panelAction(
        "agent-team-settings",
        "agent_team.agent.open.scout",
        {},
        context,
      );
      await harness.panelAction(
        "agent-team-settings",
        "agent_team.agent.provider_changed",
        {
          field_id: "agent-team-agent-scout-provider",
          value: "codex",
          form_values: agentFormValues("scout", {
            "agent-team-agent-scout-provider": "codex",
          }),
        },
        context,
      );
      const saved = await harness.panelAction(
        "agent-team-settings",
        "agent_team.agent.save",
        {
          "agent-team-agent-scout-provider": "codex",
          "agent-team-agent-scout-model": "codex-max",
          "agent-team-agent-scout-reasoning": "medium",
          "agent-team-agent-scout-heterogeneous": false,
        },
        context,
      );
      expect(saved.ok).toBe(true);
      expect(saved.close_dialog).toBe(true);
      expect(saved.toast).toEqual({
        tone: "success",
        message: "Saved Scout settings",
      });
      const upsert = harness.lastCall("host.agent_team.agents.upsert");
      const input = asRecord(upsert?.params.input);
      expect(input).toEqual({
        agent_id: "scout",
        provider: "codex",
        model: "codex-max",
        reasoning_effort: "medium",
        prefer_heterogeneous: false,
      });
      expect(harness.callsFor("host.ui.invalidate").length).toBeGreaterThan(0);
      expect(
        findNode(saved.nodes ?? [], "agent-team-agent-summary-scout")?.text,
      ).toBe("codex · codex-max · medium");
      expect(
        findNode(saved.nodes ?? [], "agent-team-settings-success")?.text,
      ).toBe("Settings saved");
    },
    TEST_TIMEOUT,
  );
});

describe("agent-team sidecar custom Agent dialog", () => {
  it(
    "edits drafts, previews draft prompt in three sections, restores, deletes and saves",
    async () => {
      const context = settingsContext();
      await harness.renderPanel("agent-team-settings", context);
      const opened = await harness.panelAction(
        "agent-team-settings",
        "agent_team.agent.open.docs",
        {},
        context,
      );
      const dialog = opened.dialog;
      expect(dialog?.id).toBe("agent-team-agent-dialog-docs");
      expect(dialog?.size).toBe("lg");
      expect(dialog?.title).toBe("Docs");
      expect(dialog?.description).toBe("@docs");
      const nodes = dialog?.nodes ?? [];
      expect(findNode(nodes, "agent-team-agent-docs-display-name")?.value).toBe(
        "Docs",
      );
      expect(findNode(nodes, "agent-team-agent-docs-prompt")?.value).toBe(
        "Write the docs.",
      );
      expect(
        findNode(nodes, "agent-team-agent-docs-prompt-section")?.label,
      ).toBe("System prompt");
      expect(findNode(nodes, "agent-team-agent-preview-docs")?.action_id).toBe(
        "agent_team.agent.preview",
      );
      expect(findNode(nodes, "agent-team-agent-delete-docs")?.action_id).toBe(
        "agent_team.agent.delete_open",
      );
      expect(findNode(nodes, "agent-team-agent-undo-docs")?.disabled).toBe(
        true,
      );
      expect(findNode(nodes, "agent-team-agent-save-docs")?.disabled).toBe(
        true,
      );

      const edited = await harness.panelAction(
        "agent-team-settings",
        "agent_team.agent.draft_changed",
        {
          field_id: "agent-team-agent-docs-prompt",
          value: "Draft prompt text",
          form_values: customFormValues("docs", {
            "agent-team-agent-docs-display-name": "Docs Team",
            "agent-team-agent-docs-prompt": "Draft prompt text",
          }),
        },
        context,
      );
      expect(edited.ok).toBe(true);
      expect(edited.dialog?.title).toBe("Docs Team");
      expect(
        findNode(edited.dialog?.nodes ?? [], "agent-team-agent-save-docs")
          ?.disabled,
      ).toBe(false);
      expect(harness.callsFor("host.agent_team.agents.upsert")).toHaveLength(0);

      const preview = await harness.panelAction(
        "agent-team-settings",
        "agent_team.agent.preview",
        {
          "agent-team-agent-docs-display-name": "Docs Team",
          "agent-team-agent-docs-provider": "claude",
          "agent-team-agent-docs-model": "claude-sonnet",
          "agent-team-agent-docs-reasoning": "high",
          "agent-team-agent-docs-heterogeneous": false,
          "agent-team-agent-docs-prompt": "Draft prompt text",
        },
        context,
      );
      expect(preview.ok).toBe(true);
      expect(
        harness.lastCall("host.agent_team.agents.preview_prompt")?.params,
      ).toEqual({
        agent_id: "docs",
        system_prompt_override: "Draft prompt text",
      });
      const previewDialog = preview.dialog;
      expect(previewDialog?.id).toBe("agent-team-preview-docs");
      expect(previewDialog?.title).toBe("Prompt preview");
      const previewNodes = previewDialog?.nodes ?? [];
      const sections = collectNodes(
        previewNodes,
        (node) => node.kind === "section",
      );
      expect(sections.map((node) => node.label)).toEqual([
        "Host guardrails (read-only)",
        "Effective agent prompt",
        "Composed prompt",
      ]);
      const composed = findNode(previewNodes, "agent-team-composed-prompt");
      expect(composed?.text).toContain("Immutable host guardrails.");
      expect(composed?.text).toContain("Draft prompt text");
      expect(
        findByAction(previewNodes, "agent_team.agent.preview_back")?.label,
      ).toBe("Back to edit");

      const back = await harness.panelAction(
        "agent-team-settings",
        "agent_team.agent.preview_back",
        {},
        context,
      );
      expect(back.ok).toBe(true);
      expect(back.dialog?.id).toBe("agent-team-agent-dialog-docs");
      expect(
        findNode(back.dialog?.nodes ?? [], "agent-team-agent-docs-prompt")
          ?.value,
      ).toBe("Draft prompt text");

      const saved = await harness.panelAction(
        "agent-team-settings",
        "agent_team.agent.save",
        customFormValues("docs", {
          "agent-team-agent-docs-display-name": "Docs Team",
          "agent-team-agent-docs-prompt": "Write better docs.",
        }),
        context,
      );
      expect(saved.ok).toBe(true);
      expect(saved.close_dialog).toBe(true);
      expect(saved.toast).toEqual({
        tone: "success",
        message: "Saved Docs Team settings",
      });
      expect(
        harness.lastCall("host.agent_team.agents.upsert")?.params.input,
      ).toEqual({
        agent_id: "docs",
        display_name: "Docs Team",
        provider: "claude",
        model: "claude-sonnet",
        reasoning_effort: "high",
        prefer_heterogeneous: false,
        system_prompt: "Write better docs.",
      });
      expect(findNode(saved.nodes ?? [], "agent-team-agent-docs")?.label).toBe(
        "Docs Team",
      );

      const undoReopen = await harness.panelAction(
        "agent-team-settings",
        "agent_team.agent.open.docs",
        {},
        context,
      );
      expect(
        findNode(undoReopen.dialog?.nodes ?? [], "agent-team-agent-docs-prompt")
          ?.value,
      ).toBe("Write better docs.");
      const undoEdit = await harness.panelAction(
        "agent-team-settings",
        "agent_team.agent.draft_changed",
        {
          field_id: "agent-team-agent-docs-prompt",
          value: "Unsaved change",
          form_values: customFormValues("docs", {
            "agent-team-agent-docs-display-name": "Docs Team",
            "agent-team-agent-docs-prompt": "Unsaved change",
          }),
        },
        context,
      );
      expect(
        findNode(undoEdit.dialog?.nodes ?? [], "agent-team-agent-save-docs")
          ?.disabled,
      ).toBe(false);
      const undo = await harness.panelAction(
        "agent-team-settings",
        "agent_team.agent.undo",
        {},
        context,
      );
      expect(
        findNode(undo.dialog?.nodes ?? [], "agent-team-agent-docs-prompt")
          ?.value,
      ).toBe("Write better docs.");

      const openedDelete = await harness.panelAction(
        "agent-team-settings",
        "agent_team.agent.delete_open",
        {},
        context,
      );
      expect(openedDelete.ok).toBe(true);
      expect(openedDelete.dialog?.id).toBe("agent-team-delete-dialog-docs");
      expect(openedDelete.dialog?.description).toContain("@docs");
      expect(openedDelete.dialog?.description).toContain("cannot be undone");
      const cancelled = await harness.panelAction(
        "agent-team-settings",
        "agent_team.agent.delete_cancel",
        {},
        context,
      );
      expect(cancelled.ok).toBe(true);
      expect(cancelled.dialog?.id).toBe("agent-team-agent-dialog-docs");
      expect(harness.callsFor("host.agent_team.agents.delete")).toHaveLength(0);

      const confirmed = await harness.panelAction(
        "agent-team-settings",
        "agent_team.agent.delete_confirm",
        {},
        context,
      );
      expect(confirmed.ok).toBe(true);
      expect(confirmed.toast?.message).toBe("Deleted Docs Team");
      expect(harness.lastCall("host.agent_team.agents.delete")?.params).toEqual(
        { agent_id: "docs" },
      );
      expect(
        findNode(confirmed.nodes ?? [], "agent-team-agent-docs"),
      ).toBeUndefined();
      expect(
        findNode(confirmed.nodes ?? [], "agent-team-settings-tabs")
          ?.options?.[0]?.label,
      ).toBe("Team Agents (4)");
    },
    TEST_TIMEOUT,
  );
});

describe("agent-team sidecar create custom Agent dialog", () => {
  it(
    "validates agent_id format, duplicates, playbooks and reserved prefixes",
    async () => {
      const context = settingsContext();
      await harness.renderPanel("agent-team-settings", context);
      const opened = await harness.panelAction(
        "agent-team-settings",
        "agent_team.agent.create_open",
        {},
        context,
      );
      expect(opened.ok).toBe(true);
      expect(opened.dialog?.id).toBe("agent-team-create-agent");
      expect(opened.dialog?.title).toBe("New custom Agent");
      const nodes = opened.dialog?.nodes ?? [];
      for (const id of [
        "agent-team-create-agent-id",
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

      const basePayload = {
        "agent-team-create-agent-id": "Bad Agent!",
        "agent-team-create-display-name": "Writer",
        "agent-team-create-provider": "claude",
        "agent-team-create-model": "claude-sonnet",
        "agent-team-create-effort": "high",
        "agent-team-create-system-prompt": "Write things.",
      };
      const invalid = await harness.panelAction(
        "agent-team-settings",
        "agent_team.agent.create_submit",
        basePayload,
        context,
      );
      expect(invalid.ok).toBe(false);
      const agentIdNode = findNode(
        invalid.dialog?.nodes ?? [],
        "agent-team-create-agent-id",
      );
      expect(agentIdNode?.error).toContain("agent_id");
      expect(
        findNode(invalid.dialog?.nodes ?? [], "agent-team-create-error")?.text,
      ).toBe(agentIdNode?.error);
      expect(harness.callsFor("host.agent_team.agents.upsert")).toHaveLength(0);

      for (const [badId, fragment] of [
        ["scout", "already in use"],
        ["docs", "already in use"],
        ["feature-flow", "built-in Playbook"],
        ["worker-x", "reserved mention prefix"],
      ]) {
        const rejected = await harness.panelAction(
          "agent-team-settings",
          "agent_team.agent.create_submit",
          { ...basePayload, "agent-team-create-agent-id": badId },
          context,
        );
        expect(rejected.ok).toBe(false);
        const error = findNode(
          rejected.dialog?.nodes ?? [],
          "agent-team-create-agent-id",
        )?.error;
        expect(error).toContain(badId);
        expect(error).toContain(fragment);
      }
      expect(harness.callsFor("host.agent_team.agents.upsert")).toHaveLength(0);

      // A delayed text-change carrying the same invalid values keeps the error.
      const staleEcho = await harness.panelAction(
        "agent-team-settings",
        "agent_team.agent.create_draft_changed",
        {
          field_id: "agent-team-create-agent-id",
          value: "worker-x",
          form_values: {
            ...basePayload,
            "agent-team-create-agent-id": "worker-x",
          },
        },
        context,
      );
      expect(staleEcho.ok).toBe(true);
      expect(
        findNode(staleEcho.dialog?.nodes ?? [], "agent-team-create-agent-id")
          ?.error,
      ).toContain("reserved mention prefix");

      const cleared = await harness.panelAction(
        "agent-team-settings",
        "agent_team.agent.create_draft_changed",
        {
          field_id: "agent-team-create-agent-id",
          value: "writer",
          form_values: {
            ...basePayload,
            "agent-team-create-agent-id": "writer",
          },
        },
        context,
      );
      expect(cleared.ok).toBe(true);
      expect(
        findNode(cleared.dialog?.nodes ?? [], "agent-team-create-agent-id")
          ?.error,
      ).toBeUndefined();
      expect(
        findNode(cleared.dialog?.nodes ?? [], "agent-team-create-error"),
      ).toBeUndefined();
    },
    TEST_TIMEOUT,
  );

  it(
    "links provider, model and reasoning defaults, creates with fallback name and handles failures",
    async () => {
      const context = settingsContext();
      await harness.renderPanel("agent-team-settings", context);
      await harness.panelAction(
        "agent-team-settings",
        "agent_team.agent.create_open",
        {},
        context,
      );
      const providerChanged = await harness.panelAction(
        "agent-team-settings",
        "agent_team.agent.create_provider_changed",
        {
          field_id: "agent-team-create-provider",
          value: "codex",
          form_values: {
            "agent-team-create-agent-id": "writer",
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
      expect(findNode(providerNodes, "agent-team-create-effort")?.value).toBe(
        "medium",
      );

      harness.failUpsertOnce = true;
      const failed = await harness.panelAction(
        "agent-team-settings",
        "agent_team.agent.create_submit",
        {
          "agent-team-create-agent-id": "writer",
          "agent-team-create-display-name": "   ",
          "agent-team-create-provider": "codex",
          "agent-team-create-model": "codex-max",
          "agent-team-create-effort": "medium",
          "agent-team-create-system-prompt": "Write things.",
        },
        context,
      );
      expect(failed.ok).toBe(false);
      expect(failed.message).toContain("upsert unavailable");
      expect(failed.dialog?.id).toBe("agent-team-create-agent");

      const cancelled = await harness.panelAction(
        "agent-team-settings",
        "agent_team.agent.create_cancel",
        {},
        context,
      );
      expect(cancelled.ok).toBe(true);
      expect(cancelled.close_dialog).toBe(true);

      const created = await harness.panelAction(
        "agent-team-settings",
        "agent_team.agent.create_submit",
        {
          "agent-team-create-agent-id": "  writer ",
          "agent-team-create-display-name": "   ",
          "agent-team-create-provider": "codex",
          "agent-team-create-model": "codex-max",
          "agent-team-create-effort": "medium",
          "agent-team-create-system-prompt": "Write things.",
        },
        context,
      );
      expect(created.ok).toBe(true);
      expect(created.toast).toEqual({
        tone: "success",
        message: "Custom Agent created",
      });
      expect(
        harness.lastCall("host.agent_team.agents.upsert")?.params.input,
      ).toEqual({
        agent_id: "writer",
        display_name: "writer",
        provider: "codex",
        model: "codex-max",
        reasoning_effort: "medium",
        prefer_heterogeneous: false,
        system_prompt: "Write things.",
      });
      expect(
        findNode(created.nodes ?? [], "agent-team-agent-writer"),
      ).toBeDefined();
      expect(
        findNode(created.nodes ?? [], "agent-team-settings-tabs")?.options?.[0]
          ?.label,
      ).toBe("Team Agents (6)");
      assertValidActionIds(created.nodes);
    },
    TEST_TIMEOUT,
  );
});

describe("agent-team sidecar collaboration policy tab", () => {
  it(
    "edits global policy with unsaved hint, clamps on save and reads back consistently",
    async () => {
      const context = settingsContext({ tab: "policy" });
      const rendered = await harness.renderPanel(
        "agent-team-settings",
        context,
      );
      expect(findNode(rendered.nodes, "agent-team-settings-tabs")?.value).toBe(
        "policy",
      );
      const maxInput = findNode(
        rendered.nodes,
        "agent-team-policy-max-concurrency",
      );
      expect(maxInput?.input_type).toBe("number");
      expect(maxInput?.value).toBe("4");
      expect(maxInput?.min).toBe(1);
      expect(maxInput?.max).toBe(16);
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
      expect(harness.callsFor("host.ui.invalidate").length).toBeGreaterThan(0);
      expect(
        findNode(saved.nodes ?? [], "agent-team-policy-summary-max-concurrency")
          ?.label,
      ).toBe("Max concurrency 16");
      expect(
        findNode(saved.nodes ?? [], "agent-team-settings-success")?.text,
      ).toBe("Settings saved");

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
        findNode(loading.nodes, "agent-team-settings-loading-text")?.text,
      ).toBe("Loading…");
      expect(harness.callsFor("host.agent_team.agents.list")).toHaveLength(0);

      const simulatedError = await harness.renderPanel(
        "agent-team-settings",
        settingsContext({
          simulate_state: "error",
          simulate_error: "simulated boom",
        }),
      );
      expect(
        findNode(simulatedError.nodes, "agent-team-settings-error")?.text,
      ).toBe("simulated boom");
      expect(
        findByAction(simulatedError.nodes, "agent_team.retry"),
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

      harness.failAgentsListOnce = true;
      const naturalError = await harness.renderPanel(
        "agent-team-settings",
        settingsContext(),
      );
      expect(
        findNode(naturalError.nodes, "agent-team-settings-error")?.text,
      ).toContain("agents list unavailable");
      const retriedNatural = await harness.panelAction(
        "agent-team-settings",
        "agent_team.retry",
        {},
        settingsContext(),
      );
      expect(
        findNode(retriedNatural.nodes ?? [], "agent-team-agents-grid"),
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
        findNode(overviewRetried.nodes ?? [], "agent-team-overview-policy"),
      ).toBeDefined();

      const success = await harness.renderPanel(
        "agent-team-settings",
        settingsContext({ simulate_state: "success" }),
      );
      expect(findNode(success.nodes, "agent-team-settings-success")?.text).toBe(
        "Settings saved",
      );

      const empty = await harness.renderPanel(
        "agent-team-settings",
        settingsContext({ simulate_state: "empty" }),
      );
      expect(findNode(empty.nodes, "agent-team-agents-empty")?.label).toBe(
        "No Team Agents yet",
      );
      expect(
        findNode(empty.nodes, "agent-team-agents-empty-create")?.action_id,
      ).toBe("agent_team.agent.create_open");
      expect(
        findNode(empty.nodes, "agent-team-settings-tabs")?.options?.[0]?.label,
      ).toBe("Team Agents (0)");

      harness.agents = [];
      const naturalEmpty = await harness.renderPanel(
        "agent-team-settings",
        settingsContext(),
      );
      expect(
        findNode(naturalEmpty.nodes, "agent-team-agents-empty")?.label,
      ).toBe("No Team Agents yet");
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
      expect(
        findNode(rendered.nodes, "agent-team-settings-readonly"),
      ).toBeDefined();
      expect(
        findNode(rendered.nodes, "agent-team-agent-create-open")?.disabled,
      ).toBe(true);
      expect(
        findNode(rendered.nodes, "agent-team-agent-scout-heterogeneous")
          ?.disabled,
      ).toBe(true);
      const denied = await harness.panelAction(
        "agent-team-settings",
        "agent_team.agent.heterogeneous_changed",
        { field_id: "agent-team-agent-scout-heterogeneous", value: true },
        readonlyContext,
      );
      expect(denied.ok).toBe(false);
      expect(denied.message).toContain("does not allow changing");
      expect(harness.callsFor("host.agent_team.agents.upsert")).toHaveLength(0);

      const opened = await harness.panelAction(
        "agent-team-settings",
        "agent_team.agent.open.scout",
        {},
        readonlyContext,
      );
      expect(opened.ok).toBe(true);
      expect(
        findNode(opened.dialog?.nodes ?? [], "agent-team-agent-scout-provider")
          ?.disabled,
      ).toBe(true);

      const writableRender = await harness.renderPanel(
        "agent-team-settings",
        settingsContext({ capabilities: ["settings:own"] }),
      );
      expect(
        findNode(writableRender.nodes, "agent-team-settings-readonly"),
      ).toBeUndefined();
      expect(
        findNode(writableRender.nodes, "agent-team-agent-create-open")
          ?.disabled,
      ).toBe(false);
    },
    TEST_TIMEOUT,
  );
});

describe("agent-team sidecar localization", () => {
  it(
    "renders complete Chinese and English copy without role wording",
    async () => {
      const zhSettings = await harness.renderPanel(
        "agent-team-settings",
        settingsContext({ locale: "zh-CN" }),
      );
      const zhText = collectNodeText(zhSettings.nodes);
      for (const expected of [
        "管理团队 Agent、模型覆盖、协作策略与 Playbooks",
        "+ 新建自定义 Agent",
        "团队 Agent (5)",
        "协作策略",
        "Playbooks (3)",
        "内置与自定义团队 Agent 统一展示",
        "权限矩阵：@scout 与 @reviewer 恒定只读",
        "Supervised → 隔离工作树 (isolated_worktree)",
        "异构路由避让（Upstream + Main）",
        "查看 / 编辑 →",
        "内置",
        "自定义",
        "只读",
        "可委派 · 深度 1",
        "已配置提示词",
        "人工确认门禁",
        "人工合并门禁",
      ]) {
        expect(zhText).toContain(expected);
      }
      expect(zhText).not.toContain("角色");
      expect(zhText).not.toContain("智能体");
      expect(zhText).not.toContain("@role:");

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
        findNode(zhByLanguage.nodes, "agent-team-agent-create-open")?.label,
      ).toBe("+ 新建自定义 Agent");
      const enFallback = await harness.renderPanel(
        "agent-team-settings",
        settingsContext({ locale: "fr-FR" }),
      );
      expect(
        findNode(enFallback.nodes, "agent-team-agent-create-open")?.label,
      ).toBe("+ New custom Agent");

      const zhOverview = await harness.renderPanel(
        "agent-team-overview",
        overviewContext({ locale: "zh-CN" }),
      );
      const zhOverviewText = collectNodeText(zhOverview.nodes);
      for (const expected of [
        "个团队 Agent",
        "最大并发",
        "评审轮次上限",
        "自动合并工作树",
        "自动回传主会话",
        "编辑策略 →",
        "打开设置",
        "刷新",
        "概览仅展示团队 Agent 与全局协作策略摘要，如需编辑请打开设置。",
      ]) {
        expect(zhOverviewText).toContain(expected);
      }
      expect(zhOverviewText).not.toContain("角色");
      expect(zhOverviewText).not.toContain("智能体");
      const enOverview = await harness.renderPanel(
        "agent-team-overview",
        overviewContext({ locale: "en" }),
      );
      assertNoChinese(collectNodeText(enOverview.nodes));

      const zhContext = settingsContext({ locale: "zh-CN" });
      await harness.renderPanel("agent-team-settings", zhContext);
      const zhBuiltin = await harness.panelAction(
        "agent-team-settings",
        "agent_team.agent.open.scout",
        {},
        zhContext,
      );
      const zhBuiltinText = dialogText(zhBuiltin.dialog);
      for (const expected of [
        "Provider",
        "模型",
        "推理强度",
        "重置为默认",
        "取消",
        "保存",
        "宿主核心统一维护",
      ]) {
        expect(zhBuiltinText).toContain(expected);
      }
      const enContext = settingsContext({ locale: "en" });
      const enBuiltin = await harness.panelAction(
        "agent-team-settings",
        "agent_team.agent.open.scout",
        {},
        enContext,
      );
      assertNoChinese(dialogText(enBuiltin.dialog));

      const zhCustom = await harness.panelAction(
        "agent-team-settings",
        "agent_team.agent.open.docs",
        {},
        zhContext,
      );
      const zhCustomText = dialogText(zhCustom.dialog);
      for (const expected of [
        "显示名称",
        "系统提示词",
        "预览提示词",
        "留空时使用默认自定义 Agent 提示词",
        "删除",
        "撤销修改",
        "取消",
        "保存",
      ]) {
        expect(zhCustomText).toContain(expected);
      }
      const zhPreview = await harness.panelAction(
        "agent-team-settings",
        "agent_team.agent.preview",
        {},
        zhContext,
      );
      const zhPreviewText = dialogText(zhPreview.dialog);
      expect(zhPreviewText).toContain("提示词预览");
      expect(zhPreviewText).toContain("宿主护栏（只读）");
      expect(zhPreviewText).toContain("生效 Agent 提示词");
      expect(zhPreviewText).toContain("组合后的提示词");
      expect(zhPreviewText).toContain("返回编辑");
      expect(zhPreviewText).toContain("关闭");
      const enCustom = await harness.panelAction(
        "agent-team-settings",
        "agent_team.agent.open.docs",
        {},
        enContext,
      );
      assertNoChinese(dialogText(enCustom.dialog));
      const enPreview = await harness.panelAction(
        "agent-team-settings",
        "agent_team.agent.preview",
        {},
        enContext,
      );
      assertNoChinese(dialogText(enPreview.dialog));

      const zhDeleteOpen = await harness.panelAction(
        "agent-team-settings",
        "agent_team.agent.delete_open",
        {},
        zhContext,
      );
      expect(zhDeleteOpen.dialog?.title).toBe("删除自定义 Agent？");
      expect(zhDeleteOpen.dialog?.description).toContain("不可撤销");
      expect(zhDeleteOpen.dialog?.description).toContain("@docs");
      const enDeleteOpen = await harness.panelAction(
        "agent-team-settings",
        "agent_team.agent.delete_open",
        {},
        enContext,
      );
      expect(enDeleteOpen.dialog?.description).toContain("cannot be undone");
      expect(enDeleteOpen.dialog?.description).toContain("@docs");
      assertNoChinese(dialogText(enDeleteOpen.dialog));
      await harness.panelAction(
        "agent-team-settings",
        "agent_team.agent.delete_cancel",
        {},
        zhContext,
      );

      const zhCreate = await harness.panelAction(
        "agent-team-settings",
        "agent_team.agent.create_open",
        {},
        zhContext,
      );
      expect(zhCreate.dialog?.title).toBe("新建自定义 Agent");
      expect(dialogText(zhCreate.dialog)).toContain("创建 Agent");
      const zhInvalid = await harness.panelAction(
        "agent-team-settings",
        "agent_team.agent.create_submit",
        {
          "agent-team-create-agent-id": "Bad Agent!",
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
      ).toContain("agent_id 必须为");
      const enCreate = await harness.panelAction(
        "agent-team-settings",
        "agent_team.agent.create_open",
        {},
        enContext,
      );
      assertNoChinese(dialogText(enCreate.dialog));
      const enInvalid = await harness.panelAction(
        "agent-team-settings",
        "agent_team.agent.create_submit",
        {
          "agent-team-create-agent-id": "Bad Agent!",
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
      ).toContain("agent_id must be");
      assertNoChinese(dialogText(enInvalid.dialog));

      const zhPolicy = await harness.renderPanel(
        "agent-team-settings",
        settingsContext({ locale: "zh-CN", tab: "policy" }),
      );
      const zhPolicyText = collectNodeText(zhPolicy.nodes);
      for (const expected of [
        "最大并发 Agent Worker 槽位",
        "每会话评审轮次上限（review_rounds_limit）",
        "自动合并无冲突工作树",
        "Agent Worker 完成后自动回传主会话",
        "保存策略",
        "最大并发 4",
        "范围 1–16",
      ]) {
        expect(zhPolicyText).toContain(expected);
      }
      const zhPlaybooks = await harness.renderPanel(
        "agent-team-settings",
        settingsContext({ locale: "zh-CN", tab: "playbooks" }),
      );
      const zhPlaybooksText = collectNodeText(zhPlaybooks.nodes);
      for (const expected of [
        "标准需求研发闭环",
        "异构质量把关",
        "多切片并行隔离实施",
        "确认方案",
        "人工确认门禁",
        "人工合并门禁",
      ]) {
        expect(zhPlaybooksText).toContain(expected);
      }
      const enPlaybooks = await harness.renderPanel(
        "agent-team-settings",
        settingsContext({ locale: "en", tab: "playbooks" }),
      );
      assertNoChinese(collectNodeText(enPlaybooks.nodes));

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
          expected: ["还没有团队 Agent", "+ 新建自定义 Agent"],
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
