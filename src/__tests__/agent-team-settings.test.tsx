import type {
  AgentTeamAgentProfile,
  AgentTeamAgentUpsertInput,
  AgentTeamPlaybookDefinition,
  AgentTeamPolicy,
  AgentTeamPolicyUpdateParams,
} from "@braid/protocol-ts";
import {
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import type { AgentTeamSettingsClient } from "../features/hosts/AgentTeamSettingsPanel";
import {
  HostSettingsDialog,
  type SettingsCategory,
} from "../features/hosts/HostSettingsDialog";
import { I18nProvider } from "../lib/i18n";

function agent(
  overrides: Partial<AgentTeamAgentProfile> = {},
): AgentTeamAgentProfile {
  return {
    agent_id: "scout",
    display_name: "Scout",
    builtin: true,
    provider: "claude",
    model: "claude-model-1",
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

const builtinAgents = () => [
  agent(),
  agent({
    agent_id: "implementer",
    display_name: "Implementer",
    permission_policy: "isolated_write",
    model: "claude-model-1",
  }),
  agent({
    agent_id: "reviewer",
    display_name: "Reviewer",
    prefer_heterogeneous: true,
  }),
  agent({
    agent_id: "orchestrator",
    display_name: "Orchestrator",
    can_delegate: true,
    max_child_depth: 1,
  }),
];

function playbooks(): AgentTeamPlaybookDefinition[] {
  return [
    {
      playbook_id: "feature-flow",
      display_name: "Feature Flow",
      description: "Research, plan, implement, review and merge.",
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
          stage_id: "plan",
          title: "Plan",
          gate: "human_confirm",
          agent_id: null,
          expected_verdict: null,
        },
        {
          stage_id: "merge",
          title: "Merge",
          gate: "human_merge",
          agent_id: null,
          expected_verdict: null,
        },
      ],
    },
    {
      playbook_id: "review-gate",
      display_name: "Review Gate",
      description: "Independent review pass.",
      builtin: true,
      stages: [],
    },
    {
      playbook_id: "parallel-implement",
      display_name: "Parallel Implement",
      description: "Parallel isolated slices.",
      builtin: true,
      stages: [],
    },
  ];
}

const policy: AgentTeamPolicy = {
  max_concurrency: 4,
  auto_merge_if_clean: false,
  review_rounds_limit: 2,
  auto_feedback_to_lead: true,
};

function makeClient(
  initialAgents: AgentTeamAgentProfile[] = builtinAgents(),
  overrides: Partial<AgentTeamSettingsClient> = {},
) {
  let agents = initialAgents.map((entry) => ({ ...entry }));
  const upsertAgent = vi.fn(async (input: AgentTeamAgentUpsertInput) => {
    const existing = agents.find((entry) => entry.agent_id === input.agent_id);
    if (existing) {
      const saved: AgentTeamAgentProfile = {
        ...existing,
        provider: input.provider ?? existing.provider,
        model: input.model ?? existing.model,
        reasoning_effort:
          input.reasoning_effort === undefined
            ? existing.reasoning_effort
            : input.reasoning_effort,
        prefer_heterogeneous:
          input.prefer_heterogeneous ?? existing.prefer_heterogeneous,
        display_name: existing.builtin
          ? existing.display_name
          : (input.display_name ?? existing.display_name),
        permission_policy:
          input.permission_policy ?? existing.permission_policy,
        system_prompt: input.system_prompt ?? existing.system_prompt,
        updated_at: existing.updated_at + 1,
      };
      agents = agents.map((entry) =>
        entry.agent_id === saved.agent_id ? saved : entry,
      );
      return saved;
    }
    const created = agent({
      agent_id: input.agent_id,
      display_name: input.display_name ?? input.agent_id,
      builtin: false,
      provider: input.provider ?? "codex",
      model: input.model ?? "default",
      reasoning_effort: input.reasoning_effort ?? null,
      permission_policy: input.permission_policy ?? "read_only",
      prefer_heterogeneous: input.prefer_heterogeneous ?? false,
      system_prompt: input.system_prompt ?? "",
      updated_at: 2,
    });
    agents = [...agents, created];
    return created;
  });
  const resetAgent = vi.fn(async (agentId?: string) => {
    agents = agents.map((entry) =>
      entry.builtin && (!agentId || entry.agent_id === agentId)
        ? {
            ...entry,
            provider: "claude",
            model: "claude-model-1",
            prefer_heterogeneous: false,
          }
        : entry,
    );
    return agents;
  });
  const deleteAgent = vi.fn(async (agentId: string) => {
    agents = agents.filter((entry) => entry.agent_id !== agentId);
  });
  const previewAgentPrompt = vi.fn(async () => ({
    agent_id: "docs",
    effective_agent_prompt: "Write the docs.",
    host_guardrails: "Follow host guardrails.",
    composed_prompt: "Follow host guardrails.\nWrite the docs.",
  }));
  const updatePolicy = vi.fn(async (params: AgentTeamPolicyUpdateParams) => ({
    max_concurrency: params.max_concurrency ?? policy.max_concurrency,
    auto_merge_if_clean:
      params.auto_merge_if_clean ?? policy.auto_merge_if_clean,
    review_rounds_limit:
      params.review_rounds_limit ?? policy.review_rounds_limit,
    auto_feedback_to_lead:
      params.auto_feedback_to_lead ?? policy.auto_feedback_to_lead,
  }));
  const client: AgentTeamSettingsClient = {
    listAgents: vi.fn(async () => agents),
    listPlaybooks: vi.fn(async () => playbooks()),
    upsertAgent,
    resetAgent,
    deleteAgent,
    previewAgentPrompt,
    updatePolicy,
    ...overrides,
  };
  return {
    client,
    upsertAgent,
    resetAgent,
    deleteAgent,
    previewAgentPrompt,
    updatePolicy,
  };
}

function renderDialog(
  client: AgentTeamSettingsClient | null,
  options: { category?: SettingsCategory; tab?: string | null } = {},
) {
  return render(
    <I18nProvider language="en">
      <HostSettingsDialog
        open
        onClose={vi.fn()}
        initialCategory={options.category ?? "agent-team"}
        initialSettingsContext={{
          projectId: null,
          threadId: null,
          scope: "global",
          tab: options.tab ?? null,
        }}
        agentTeamSettingsClient={client}
        agentTeamPolicy={policy}
      />
    </I18nProvider>,
  );
}

describe("core Agent Team settings", () => {
  it("renders Agent Team under the System settings group with three tabs", async () => {
    const { client } = makeClient();
    renderDialog(client);
    const nav = screen.getByRole("navigation", {
      name: "Settings categories",
    });
    expect(
      within(nav).getByRole("button", { name: "Agent Team" }),
    ).toBeVisible();
    expect(within(nav).queryByRole("heading", { name: "Plugins" })).toBeNull();
    expect(
      await screen.findByRole("heading", { level: 2, name: "Agent Team" }),
    ).toBeInTheDocument();
    const tabs = await screen.findByRole("tablist", { name: "Agent Team" });
    expect(
      within(tabs).getByRole("tab", { name: "Team Agents (4)" }),
    ).toBeVisible();
    expect(
      within(tabs).getByRole("tab", { name: "Collaboration Policy" }),
    ).toBeVisible();
    expect(
      within(tabs).getByRole("tab", { name: "Playbooks (3)" }),
    ).toBeVisible();
    await screen.findByText("@scout");
    expect(
      screen.getByText(/Supervised → isolated_worktree/),
    ).toBeInTheDocument();
    expect(
      screen.getAllByRole("switch", {
        name: "Heterogeneous avoidance (Upstream + Main)",
      }),
    ).toHaveLength(4);
  });

  it("edits a built-in Agent override and resets it to defaults", async () => {
    const user = userEvent.setup();
    const { client, upsertAgent, resetAgent } = makeClient();
    renderDialog(client);
    await screen.findByText("@scout");
    await user.click(screen.getByRole("button", { name: "Edit @scout" }));
    await user.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() =>
      expect(upsertAgent).toHaveBeenCalledWith(
        expect.objectContaining({
          agent_id: "scout",
          provider: "claude",
          model: "claude-model-1",
        }),
      ),
    );
    await user.click(screen.getByRole("button", { name: "Edit @scout" }));
    await user.click(screen.getByRole("button", { name: "Reset to default" }));
    await waitFor(() => expect(resetAgent).toHaveBeenCalledWith("scout"));
  });

  it("toggles heterogeneous avoidance on an Agent card", async () => {
    const user = userEvent.setup();
    const { client, upsertAgent } = makeClient();
    renderDialog(client);
    const card = await screen.findByTestId("agent-team-agent-scout");
    const toggle = within(card).getByRole("switch", {
      name: "Heterogeneous avoidance (Upstream + Main)",
    });
    await user.click(toggle);
    await waitFor(() =>
      expect(upsertAgent).toHaveBeenCalledWith({
        agent_id: "scout",
        prefer_heterogeneous: true,
      }),
    );
    expect(
      within(card).getByRole("switch", {
        name: "Heterogeneous avoidance (Upstream + Main)",
      }),
    ).toHaveAttribute("aria-checked", "true");
  });

  it("creates a custom Team Agent from the inline editor", async () => {
    const user = userEvent.setup();
    const { client, upsertAgent } = makeClient();
    renderDialog(client);
    await screen.findByText("@scout");
    await user.click(screen.getByRole("button", { name: "Add Team Agent" }));
    await user.type(screen.getByLabelText("Agent id"), "docs");
    await user.type(screen.getByLabelText("Display name"), "Docs");
    await user.type(screen.getByLabelText("System prompt"), "Write the docs.");
    await user.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() =>
      expect(upsertAgent).toHaveBeenCalledWith(
        expect.objectContaining({
          agent_id: "docs",
          display_name: "Docs",
          system_prompt: "Write the docs.",
        }),
      ),
    );
    expect(await screen.findByText("@docs")).toBeVisible();
  });

  it("previews and deletes a custom Team Agent", async () => {
    const user = userEvent.setup();
    const custom = agent({
      agent_id: "docs",
      display_name: "Docs",
      builtin: false,
      system_prompt: "Write the docs.",
    });
    const { client, previewAgentPrompt, deleteAgent } = makeClient([
      ...builtinAgents(),
      custom,
    ]);
    renderDialog(client);
    await screen.findByText("@docs");
    await user.click(screen.getByRole("button", { name: "Edit @docs" }));
    await user.click(screen.getByRole("button", { name: "Preview prompt" }));
    await waitFor(() =>
      expect(previewAgentPrompt).toHaveBeenCalledWith({
        agent_id: "docs",
        permission_policy_override: "read_only",
        system_prompt_override: "Write the docs.",
      }),
    );
    expect(await screen.findByText(/Follow host guardrails\./)).toBeVisible();
    await user.click(screen.getByRole("button", { name: "Delete" }));
    await user.click(screen.getByRole("button", { name: "Delete Team Agent" }));
    await waitFor(() => expect(deleteAgent).toHaveBeenCalledWith("docs"));
    await waitFor(() =>
      expect(screen.queryByTestId("agent-team-agent-docs")).toBeNull(),
    );
  });

  it("saves collaboration policy settings", async () => {
    const user = userEvent.setup();
    const { client, updatePolicy } = makeClient();
    renderDialog(client, { tab: "policy" });
    expect(await screen.findByText("Max concurrency 4")).toBeInTheDocument();
    const maxConcurrency = screen.getByLabelText("Max concurrency");
    fireEvent.change(maxConcurrency, { target: { value: "6" } });
    const reviewRounds = screen.getByLabelText("Review rounds limit");
    fireEvent.change(reviewRounds, { target: { value: "3" } });
    await user.click(
      screen.getByRole("switch", { name: "Auto-merge clean worktrees" }),
    );
    await user.click(screen.getByRole("button", { name: "Save policy" }));
    await waitFor(() =>
      expect(updatePolicy).toHaveBeenCalledWith({
        max_concurrency: 6,
        auto_merge_if_clean: true,
        review_rounds_limit: 3,
        auto_feedback_to_lead: true,
      }),
    );
    expect(await screen.findByText("Max concurrency 6")).toBeVisible();
  });

  it("lists Playbooks with their stages and gates", async () => {
    const user = userEvent.setup();
    const { client } = makeClient();
    renderDialog(client);
    await screen.findByRole("tab", { name: "Playbooks (3)" });
    await user.click(screen.getByRole("tab", { name: "Playbooks (3)" }));
    expect(await screen.findByText("@feature-flow")).toBeVisible();
    expect(screen.getByText("@review-gate")).toBeVisible();
    expect(screen.getByText("@parallel-implement")).toBeVisible();
    expect(screen.getByText("Human confirmation")).toBeVisible();
    expect(screen.getByText("Human merge")).toBeVisible();
  });

  it("shows an unavailable notice when this host has no Agent Team settings client", async () => {
    renderDialog(null);
    expect(
      await screen.findByRole("heading", { level: 2, name: "Agent Team" }),
    ).toBeInTheDocument();
    expect(
      await screen.findByText(
        "Agent Team settings are unavailable on this host.",
      ),
    ).toBeVisible();
  });
});
