import type {
  AgentTeamAgentProfile,
  AgentTeamAgentUpsertInput,
  AgentTeamPlaybookDefinition,
  AgentTeamPolicy,
  AgentTeamPolicyUpdateParams,
  ProviderSummary,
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
import {
  playbookLocalizedDescription,
  playbookLocalizedDisplayName,
  playbookStageDisplayTitle,
} from "../features/thread/playbooks";
import { I18nProvider, translate } from "../lib/i18n";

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

function providerSummary(
  providerId: string,
  displayName: string,
  models: Array<{ id: string; effort: string; efforts?: string[] }>,
): ProviderSummary {
  return {
    provider_id: providerId,
    display_name: displayName,
    version: null,
    health: { status: "ready", detail: null },
    capabilities: {
      supports_active_steering: true,
      supports_queued_messages: true,
      supports_interrupt_restart: true,
      supports_active_approval: true,
      supports_reasoning_effort: true,
      supports_plan_mode: true,
      supports_session_resume: true,
      supports_agent_extensions: false,
      supports_subagent_events: false,
      supports_subagent_steer: false,
      supports_subagent_cancel: false,
      supports_child_approval: false,
      supports_session_fork: false,
      permission_modes: ["supervised", "full_access"],
    },
    models: models.map((model) => ({
      model_id: model.id,
      display_name: model.id,
      reasoning_efforts: model.efforts ?? ["low", "medium", "high", "xhigh"],
      default_reasoning_effort: model.effort,
    })),
  };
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
            reasoning_effort: "high",
            prefer_heterogeneous: false,
          }
        : entry,
    );
    return agents;
  });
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
    updatePolicy,
    ...overrides,
  };
  return { client, upsertAgent, resetAgent, updatePolicy };
}

function renderDialog(
  client: AgentTeamSettingsClient | null,
  options: {
    category?: SettingsCategory;
    tab?: string | null;
    availableProviders?: ProviderSummary[];
    agentTeamPolicy?: AgentTeamPolicy | null;
    language?: "en" | "zh";
  } = {},
) {
  return render(
    <I18nProvider language={options.language ?? "en"}>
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
        availableProviders={options.availableProviders}
        agentTeamSettingsClient={client}
        agentTeamPolicy={
          options.agentTeamPolicy === undefined
            ? policy
            : options.agentTeamPolicy
        }
      />
    </I18nProvider>,
  );
}

describe("core Agent Team settings", () => {
  it("renders Agent Team under the System settings group with the three converged tabs", async () => {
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
      within(tabs)
        .getAllByRole("tab")
        .map((tab) => tab.textContent),
    ).toEqual(["Built-in Roles", "Collaboration Policy", "Automatic Workflow"]);
    expect(
      within(tabs).getByRole("tab", { name: "Built-in Roles" }),
    ).toHaveAttribute("aria-selected", "true");

    for (const id of ["orchestrator", "scout", "implementer", "reviewer"]) {
      expect(await screen.findByTestId(`agent-team-agent-${id}`)).toBeVisible();
    }
    const orchestrator = screen.getByTestId("agent-team-agent-orchestrator");
    expect(
      within(orchestrator).getByText("Leader · orchestration & decisions"),
    ).toBeVisible();
    expect(
      within(orchestrator).getByText("claude-model-1 · High"),
    ).toBeVisible();
    expect(
      orchestrator.querySelector('[data-agent-logo="claude"]'),
    ).not.toBeNull();

    const scout = screen.getByTestId("agent-team-agent-scout");
    expect(
      within(scout).getByText("Research · read-only parallel"),
    ).toBeVisible();
    expect(
      within(screen.getByTestId("agent-team-agent-implementer")).getByText(
        "Implement · isolated worktree",
      ),
    ).toBeVisible();
    expect(
      within(screen.getByTestId("agent-team-agent-reviewer")).getByText(
        "Review · heterogeneous first",
      ),
    ).toBeVisible();

    expect(screen.queryByText("Add Team Agent")).toBeNull();
    expect(screen.queryByText(/Supervised → isolated_worktree/)).toBeNull();
  });

  it("keeps every built-in row collapsed until explicitly edited", async () => {
    const user = userEvent.setup();
    const { client } = makeClient();
    renderDialog(client);
    await screen.findByTestId("agent-team-agent-scout");

    expect(screen.queryAllByTestId("agent-team-agent-editor")).toHaveLength(0);
    expect(screen.queryAllByRole("combobox")).toHaveLength(0);
    expect(screen.queryAllByRole("switch")).toHaveLength(0);

    await user.click(screen.getByRole("button", { name: "Edit @scout" }));
    const scoutRow = screen.getByTestId("agent-team-agent-scout");
    expect(
      within(scoutRow).getByTestId("agent-team-agent-editor"),
    ).toBeVisible();
    expect(within(scoutRow).getByLabelText("Provider")).toBeVisible();
    expect(within(scoutRow).getByLabelText("Model")).toBeVisible();
    expect(within(scoutRow).getByLabelText("Reasoning effort")).toBeVisible();
    for (const id of ["orchestrator", "implementer", "reviewer"]) {
      const row = screen.getByTestId(`agent-team-agent-${id}`);
      expect(within(row).queryByTestId("agent-team-agent-editor")).toBeNull();
      expect(within(row).queryAllByRole("combobox")).toHaveLength(0);
    }

    expect(
      screen.getByRole("button", { name: "Collapse @scout" }),
    ).toBeVisible();
    await user.click(screen.getByRole("button", { name: "Collapse @scout" }));
    expect(screen.queryAllByTestId("agent-team-agent-editor")).toHaveLength(0);

    await user.click(screen.getByRole("button", { name: "Edit @scout" }));
    expect(screen.getByTestId("agent-team-agent-editor")).toBeVisible();
    await user.click(screen.getByRole("button", { name: "Cancel" }));
    expect(screen.queryAllByTestId("agent-team-agent-editor")).toHaveLength(0);
    expect(screen.getByRole("button", { name: "Edit @scout" })).toBeVisible();
  });

  it("edits a built-in Agent override and resets it to defaults", async () => {
    const user = userEvent.setup();
    const { client, upsertAgent, resetAgent } = makeClient();
    renderDialog(client);
    await screen.findByTestId("agent-team-agent-scout");
    await user.click(screen.getByRole("button", { name: "Edit @scout" }));
    const save = screen.getByRole("button", { name: "Save" });
    expect(save).toBeEnabled();
    await user.click(save);
    await waitFor(() =>
      expect(upsertAgent).toHaveBeenCalledWith(
        expect.objectContaining({
          agent_id: "scout",
          provider: "claude",
          model: "claude-model-1",
          reasoning_effort: "high",
          prefer_heterogeneous: false,
        }),
      ),
    );
    await waitFor(() =>
      expect(screen.queryByTestId("agent-team-agent-editor")).toBeNull(),
    );
    await screen.findByText("Team Agent saved.");

    await user.click(screen.getByRole("button", { name: "Edit @scout" }));
    const reset = await screen.findByRole("button", {
      name: "Reset to default",
    });
    await waitFor(() => expect(reset).toBeEnabled());
    await user.click(reset);
    await waitFor(() => expect(resetAgent).toHaveBeenCalledWith("scout"));
    await waitFor(() =>
      expect(screen.queryByTestId("agent-team-agent-editor")).toBeNull(),
    );
  });

  it("saves provider, model and reasoning effort chosen in the expanded editor", async () => {
    const user = userEvent.setup();
    const { client, upsertAgent } = makeClient();
    renderDialog(client, {
      availableProviders: [
        providerSummary("claude", "Claude", [
          { id: "claude-model-1", effort: "high" },
        ]),
        providerSummary("codex", "Codex", [
          { id: "gpt-5.4", effort: "high" },
          {
            id: "gpt-5.4-mini",
            effort: "low",
            efforts: ["low", "medium"],
          },
        ]),
      ],
    });
    await screen.findByTestId("agent-team-agent-scout");
    await user.click(screen.getByRole("button", { name: "Edit @scout" }));
    await user.selectOptions(screen.getByLabelText("Provider"), "codex");
    expect(screen.getByLabelText("Model")).toHaveValue("gpt-5.4");
    await user.selectOptions(screen.getByLabelText("Model"), "gpt-5.4-mini");
    expect(screen.getByLabelText("Reasoning effort")).toHaveValue("low");
    await user.selectOptions(
      screen.getByLabelText("Reasoning effort"),
      "medium",
    );
    await user.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() =>
      expect(upsertAgent).toHaveBeenCalledWith(
        expect.objectContaining({
          agent_id: "scout",
          provider: "codex",
          model: "gpt-5.4-mini",
          reasoning_effort: "medium",
        }),
      ),
    );
  });

  it("lists only the selected model's reported reasoning efforts", async () => {
    const user = userEvent.setup();
    const { client } = makeClient();
    renderDialog(client, {
      availableProviders: [
        providerSummary("claude", "Claude", [
          {
            id: "claude-model-1",
            effort: "high",
            efforts: ["high", "max"],
          },
        ]),
      ],
    });
    await screen.findByTestId("agent-team-agent-scout");
    await user.click(screen.getByRole("button", { name: "Edit @scout" }));

    const effortSelect = screen.getByLabelText("Reasoning effort");
    const values = Array.from((effortSelect as HTMLSelectElement).options).map(
      (option) => option.value,
    );
    expect(values).toEqual(["high", "max"]);
    expect(values.map((value) => value.toLowerCase())).not.toContain("medium");
    expect(
      within(effortSelect).queryByRole("option", { name: /medium/i }),
    ).toBeNull();
    expect(
      within(effortSelect).getByRole("option", { name: "High" }),
    ).toBeInTheDocument();
    expect(
      within(effortSelect).getByRole("option", { name: "Max" }),
    ).toBeInTheDocument();
  });

  it("normalizes an unsupported stored effort when opening the editor and never saves it", async () => {
    const user = userEvent.setup();
    const initial = builtinAgents().map((entry) =>
      entry.agent_id === "scout"
        ? { ...entry, reasoning_effort: "medium" }
        : entry,
    );
    const { client, upsertAgent } = makeClient(initial);
    renderDialog(client, {
      availableProviders: [
        providerSummary("claude", "Claude", [
          {
            id: "claude-model-1",
            effort: "high",
            efforts: ["high", "max"],
          },
        ]),
      ],
    });
    await screen.findByTestId("agent-team-agent-scout");
    await user.click(screen.getByRole("button", { name: "Edit @scout" }));

    expect(screen.getByLabelText("Reasoning effort")).toHaveValue("high");
    expect(
      within(screen.getByLabelText("Reasoning effort")).queryByRole("option", {
        name: /medium/i,
      }),
    ).toBeNull();
    await user.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() =>
      expect(upsertAgent).toHaveBeenCalledWith(
        expect.objectContaining({
          agent_id: "scout",
          provider: "claude",
          model: "claude-model-1",
          reasoning_effort: "high",
        }),
      ),
    );
    expect(
      upsertAgent.mock.calls.every(
        (call) => call[0].reasoning_effort !== "medium",
      ),
    ).toBe(true);
  });

  it("ignores a model default effort that is not in the reported effort list", async () => {
    const user = userEvent.setup();
    const initial = builtinAgents().map((entry) =>
      entry.agent_id === "scout"
        ? { ...entry, reasoning_effort: "low" }
        : entry,
    );
    const { client, upsertAgent } = makeClient(initial);
    renderDialog(client, {
      availableProviders: [
        providerSummary("claude", "Claude", [
          {
            id: "claude-model-1",
            effort: "medium",
            efforts: ["high", "max"],
          },
        ]),
      ],
    });
    await screen.findByTestId("agent-team-agent-scout");
    await user.click(screen.getByRole("button", { name: "Edit @scout" }));

    const effortSelect = screen.getByLabelText("Reasoning effort");
    expect(effortSelect).toHaveValue("");
    expect(
      within(effortSelect).getByRole("option", { name: "Default" }),
    ).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() =>
      expect(upsertAgent).toHaveBeenCalledWith(
        expect.objectContaining({
          agent_id: "scout",
          provider: "claude",
          model: "claude-model-1",
          reasoning_effort: null,
        }),
      ),
    );
    expect(
      upsertAgent.mock.calls.every(
        (call) =>
          call[0].reasoning_effort !== "medium" &&
          call[0].reasoning_effort !== "low",
      ),
    ).toBe(true);
  });

  it("normalizes the default effort case to the catalog's canonical value", async () => {
    const user = userEvent.setup();
    const initial = builtinAgents().map((entry) =>
      entry.agent_id === "scout"
        ? { ...entry, reasoning_effort: "low" }
        : entry,
    );
    const { client, upsertAgent } = makeClient(initial);
    renderDialog(client, {
      availableProviders: [
        providerSummary("claude", "Claude", [
          {
            id: "claude-model-1",
            effort: "HIGH",
            efforts: ["high", "max"],
          },
        ]),
      ],
    });
    await screen.findByTestId("agent-team-agent-scout");
    await user.click(screen.getByRole("button", { name: "Edit @scout" }));

    expect(screen.getByLabelText("Reasoning effort")).toHaveValue("high");
    await user.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() =>
      expect(upsertAgent).toHaveBeenCalledWith(
        expect.objectContaining({
          agent_id: "scout",
          provider: "claude",
          model: "claude-model-1",
          reasoning_effort: "high",
        }),
      ),
    );
    expect(
      upsertAgent.mock.calls.every(
        (call) =>
          call[0].reasoning_effort !== "HIGH" &&
          call[0].reasoning_effort !== "low",
      ),
    ).toBe(true);
  });

  it("matches a stored effort case-insensitively to the catalog's canonical value", async () => {
    const user = userEvent.setup();
    const initial = builtinAgents().map((entry) =>
      entry.agent_id === "scout"
        ? { ...entry, reasoning_effort: "HIGH" }
        : entry,
    );
    const { client, upsertAgent } = makeClient(initial);
    renderDialog(client, {
      availableProviders: [
        providerSummary("claude", "Claude", [
          {
            id: "claude-model-1",
            effort: "max",
            efforts: ["high", "max"],
          },
        ]),
      ],
    });
    await screen.findByTestId("agent-team-agent-scout");
    await user.click(screen.getByRole("button", { name: "Edit @scout" }));

    expect(screen.getByLabelText("Reasoning effort")).toHaveValue("high");
    await user.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() =>
      expect(upsertAgent).toHaveBeenCalledWith(
        expect.objectContaining({
          agent_id: "scout",
          provider: "claude",
          model: "claude-model-1",
          reasoning_effort: "high",
        }),
      ),
    );
    expect(
      upsertAgent.mock.calls.every(
        (call) => call[0].reasoning_effort !== "HIGH",
      ),
    ).toBe(true);
  });

  it("resets reasoning effort when switching to a model that does not support it", async () => {
    const user = userEvent.setup();
    const initial = builtinAgents().map((entry) =>
      entry.agent_id === "scout"
        ? { ...entry, reasoning_effort: "medium" }
        : entry,
    );
    const { client, upsertAgent } = makeClient(initial);
    renderDialog(client, {
      availableProviders: [
        providerSummary("claude", "Claude", [
          { id: "claude-model-1", effort: "medium" },
          {
            id: "claude-model-2",
            effort: "high",
            efforts: ["high", "low"],
          },
        ]),
      ],
    });
    await screen.findByTestId("agent-team-agent-scout");
    await user.click(screen.getByRole("button", { name: "Edit @scout" }));
    expect(screen.getByLabelText("Reasoning effort")).toHaveValue("medium");

    await user.selectOptions(screen.getByLabelText("Model"), "claude-model-2");
    expect(screen.getByLabelText("Model")).toHaveValue("claude-model-2");
    expect(screen.getByLabelText("Reasoning effort")).toHaveValue("high");

    await user.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() =>
      expect(upsertAgent).toHaveBeenCalledWith(
        expect.objectContaining({
          agent_id: "scout",
          provider: "claude",
          model: "claude-model-2",
          reasoning_effort: "high",
        }),
      ),
    );
    expect(
      upsertAgent.mock.calls.every(
        (call) => call[0].reasoning_effort !== "medium",
      ),
    ).toBe(true);
  });

  it("resets reasoning effort when switching to a provider that does not support it", async () => {
    const user = userEvent.setup();
    const initial = builtinAgents().map((entry) =>
      entry.agent_id === "scout"
        ? { ...entry, reasoning_effort: "medium" }
        : entry,
    );
    const { client, upsertAgent } = makeClient(initial);
    renderDialog(client, {
      availableProviders: [
        providerSummary("claude", "Claude", [
          { id: "claude-model-1", effort: "medium" },
        ]),
        providerSummary("codex", "Codex", [
          {
            id: "gpt-codex",
            effort: "high",
            efforts: ["high", "low"],
          },
        ]),
      ],
    });
    await screen.findByTestId("agent-team-agent-scout");
    await user.click(screen.getByRole("button", { name: "Edit @scout" }));
    expect(screen.getByLabelText("Reasoning effort")).toHaveValue("medium");

    await user.selectOptions(screen.getByLabelText("Provider"), "codex");
    expect(screen.getByLabelText("Model")).toHaveValue("gpt-codex");
    expect(screen.getByLabelText("Reasoning effort")).toHaveValue("high");

    await user.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() =>
      expect(upsertAgent).toHaveBeenCalledWith(
        expect.objectContaining({
          agent_id: "scout",
          provider: "codex",
          model: "gpt-codex",
          reasoning_effort: "high",
        }),
      ),
    );
    expect(
      upsertAgent.mock.calls.every(
        (call) => call[0].reasoning_effort !== "medium",
      ),
    ).toBe(true);
  });

  it("toggles heterogeneous avoidance inside the expanded editor", async () => {
    const user = userEvent.setup();
    const { client, upsertAgent } = makeClient();
    renderDialog(client);
    const card = await screen.findByTestId("agent-team-agent-scout");
    expect(
      within(card).queryByRole("switch", {
        name: "Heterogeneous avoidance (Upstream + Main)",
      }),
    ).toBeNull();
    await user.click(screen.getByRole("button", { name: "Edit @scout" }));
    const toggle = within(card).getByRole("switch", {
      name: "Heterogeneous avoidance (Upstream + Main)",
    });
    expect(toggle).toHaveAttribute("aria-checked", "false");
    await user.click(toggle);
    expect(toggle).toHaveAttribute("aria-checked", "true");
    await user.click(within(card).getByRole("button", { name: "Save" }));
    await waitFor(() =>
      expect(upsertAgent).toHaveBeenCalledWith(
        expect.objectContaining({
          agent_id: "scout",
          provider: "claude",
          model: "claude-model-1",
          reasoning_effort: "high",
          prefer_heterogeneous: true,
        }),
      ),
    );
  });

  it("hides legacy custom agents and exposes no create/delete/preview controls", async () => {
    const user = userEvent.setup();
    const custom = agent({
      agent_id: "docs",
      display_name: "Docs",
      builtin: false,
      system_prompt: "Write the docs.",
    });
    const { client } = makeClient([...builtinAgents(), custom]);
    renderDialog(client);
    await screen.findByTestId("agent-team-agent-scout");
    expect(screen.queryByTestId("agent-team-agent-docs")).toBeNull();
    expect(screen.queryByText("@docs")).toBeNull();
    expect(screen.queryByRole("button", { name: "Add Team Agent" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Delete" })).toBeNull();
    expect(
      screen.queryByRole("button", { name: "Delete Team Agent" }),
    ).toBeNull();
    expect(screen.queryByRole("button", { name: "Preview prompt" })).toBeNull();

    await user.click(screen.getByRole("button", { name: "Edit @scout" }));
    expect(screen.getByTestId("agent-team-agent-editor")).toBeVisible();
    expect(screen.queryByLabelText("System prompt")).toBeNull();
    expect(screen.queryByLabelText("Permission policy")).toBeNull();
    expect(screen.queryByText("Prompt preview")).toBeNull();
    expect(screen.queryByRole("button", { name: /Delete/ })).toBeNull();
  });

  it("saves collaboration policy settings with the new copy", async () => {
    const user = userEvent.setup();
    const { client, updatePolicy } = makeClient();
    renderDialog(client, { tab: "policy" });
    const maxConcurrency = await screen.findByLabelText(
      "Max concurrent workers per thread",
    );
    expect(maxConcurrency).toHaveValue(4);
    expect(maxConcurrency).toHaveAttribute("min", "1");
    expect(maxConcurrency).toHaveAttribute("max", "16");
    fireEvent.change(maxConcurrency, { target: { value: "6" } });
    const reviewRounds = screen.getByLabelText(
      "Max review rework rounds per direction",
    );
    expect(reviewRounds).toHaveValue(2);
    expect(reviewRounds).toHaveAttribute("max", "10");
    fireEvent.change(reviewRounds, { target: { value: "3" } });
    await user.click(
      await screen.findByRole("switch", {
        name: "Auto-merge after review passes",
      }),
    );
    expect(screen.queryByText("Max concurrency")).toBeNull();
    expect(screen.queryByText("Review rounds limit")).toBeNull();
    expect(
      screen.queryByRole("switch", { name: "Auto-merge clean worktrees" }),
    ).toBeNull();
    await user.click(screen.getByRole("button", { name: "Save policy" }));
    await waitFor(() =>
      expect(updatePolicy).toHaveBeenCalledWith({
        max_concurrency: 6,
        auto_merge_if_clean: true,
        review_rounds_limit: 3,
        auto_feedback_to_lead: true,
      }),
    );
    await waitFor(() =>
      expect(
        screen.getByLabelText("Max concurrent workers per thread"),
      ).toHaveValue(6),
    );
  });

  it("defaults auto-merge to enabled when the host has no stored policy", async () => {
    const user = userEvent.setup();
    const { client, updatePolicy } = makeClient();
    renderDialog(client, { tab: "policy", agentTeamPolicy: null });
    const autoMerge = await screen.findByRole("switch", {
      name: "Auto-merge after review passes",
    });
    expect(autoMerge).toHaveAttribute("aria-checked", "true");
    await user.click(screen.getByRole("button", { name: "Save policy" }));
    await waitFor(() =>
      expect(updatePolicy).toHaveBeenCalledWith({
        max_concurrency: 4,
        auto_merge_if_clean: true,
        review_rounds_limit: 2,
        auto_feedback_to_lead: true,
      }),
    );
  });

  it("updates reviewer heterogeneous preference from the policy tab", async () => {
    const user = userEvent.setup();
    const { client, upsertAgent } = makeClient();
    renderDialog(client, { tab: "policy" });
    const toggle = await screen.findByRole("switch", {
      name: "Prefer heterogeneous Provider for review",
    });
    await waitFor(() => expect(toggle).toBeEnabled());
    expect(toggle).toHaveAttribute("aria-checked", "true");
    await user.click(toggle);
    await waitFor(() =>
      expect(upsertAgent).toHaveBeenCalledWith({
        agent_id: "reviewer",
        prefer_heterogeneous: false,
      }),
    );
    await waitFor(() =>
      expect(toggle).toHaveAttribute("aria-checked", "false"),
    );
  });

  it("shows the built-in orchestrator-delivery workflow and loaded Playbooks", async () => {
    const user = userEvent.setup();
    const { client } = makeClient();
    renderDialog(client);
    await user.click(
      await screen.findByRole("tab", { name: "Automatic Workflow" }),
    );
    const workflow = await screen.findByTestId(
      "agent-team-workflow-orchestrator-delivery",
    );
    expect(within(workflow).getByText("orchestrator-delivery")).toBeVisible();
    expect(
      within(workflow).getByText("· Default automatic workflow"),
    ).toBeVisible();
    expect(within(workflow).getByText("Built-in")).toBeVisible();
    for (const step of [
      "1. Parallel research",
      "2. Plan confirm (human gate)",
      "3. Parallel implement",
      "4. Heterogeneous review ↔ auto rework",
      "5. Automatic delivery",
    ]) {
      expect(within(workflow).getByText(step)).toBeVisible();
    }

    expect(await screen.findByText("@feature-flow")).toBeVisible();
    expect(screen.getByText("@review-gate")).toBeVisible();
    expect(screen.getByText("@parallel-implement")).toBeVisible();
    expect(screen.getByText("Human confirmation")).toBeVisible();
    expect(screen.getByText("Human merge")).toBeVisible();
  });

  it("does not duplicate orchestrator-delivery when the Playbook list includes it", async () => {
    const builtinWorkflow: AgentTeamPlaybookDefinition = {
      playbook_id: "orchestrator-delivery",
      display_name: "Orchestrator Delivery",
      description: "Default automatic delivery.",
      builtin: true,
      stages: [],
    };
    const { client } = makeClient(builtinAgents(), {
      listPlaybooks: vi.fn(async () => [...playbooks(), builtinWorkflow]),
    });
    renderDialog(client, { tab: "workflow" });
    await screen.findByText("@feature-flow");
    expect(screen.getAllByText("orchestrator-delivery")).toHaveLength(1);
    expect(
      screen.queryByTestId("agent-team-playbook-orchestrator-delivery"),
    ).toBeNull();
    expect(
      screen.getByTestId("agent-team-workflow-orchestrator-delivery"),
    ).toBeVisible();
  });

  it("maps legacy tab deep links to the converged tabs", async () => {
    const cases: Array<[string, string]> = [
      ["agents", "Built-in Roles"],
      ["roles", "Built-in Roles"],
      ["team-agents", "Built-in Roles"],
      ["policy", "Collaboration Policy"],
      ["playbooks", "Automatic Workflow"],
      ["workflow", "Automatic Workflow"],
    ];
    for (const [raw, label] of cases) {
      const { client } = makeClient();
      const view = renderDialog(client, { tab: raw });
      expect(await screen.findByRole("tab", { name: label })).toHaveAttribute(
        "aria-selected",
        "true",
      );
      await waitFor(() => expect(client.listPlaybooks).toHaveBeenCalled());
      view.unmount();
    }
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

  it("renders Chinese workflow, playbook names, descriptions, stages and gates", async () => {
    const user = userEvent.setup();
    const canonical: AgentTeamPlaybookDefinition[] = [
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
            expected_verdict: null,
          },
          {
            stage_id: "plan",
            title: "Confirm Plan",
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
        description:
          "Independent read-only review followed by a human merge gate.",
        builtin: true,
        stages: [],
      },
      {
        playbook_id: "parallel-implement",
        display_name: "Parallel Implement",
        description:
          "Scout, implement and review one change with a human merge gate.",
        builtin: true,
        stages: [],
      },
      {
        playbook_id: "custom-flow",
        display_name: "Custom Flow",
        description: "A custom playbook stays in raw English.",
        builtin: false,
        stages: [
          {
            stage_id: "custom-stage",
            title: "Custom Stage",
            gate: "automatic",
            agent_id: null,
            expected_verdict: null,
          },
        ],
      },
    ];
    const { client } = makeClient(builtinAgents(), {
      listPlaybooks: vi.fn(async () => canonical),
    });
    renderDialog(client, { language: "zh" });
    await user.click(await screen.findByRole("tab", { name: "全自动工作流" }));
    const tabs = await screen.findByRole("tablist", { name: "Agent Team" });
    expect(
      within(tabs)
        .getAllByRole("tab")
        .map((tab) => tab.textContent),
    ).toEqual(["内置角色", "协作策略", "全自动工作流"]);
    expect(screen.getByText("团队 Agent、协作策略与协作剧本。")).toBeVisible();

    const workflow = await screen.findByTestId(
      "agent-team-workflow-orchestrator-delivery",
    );
    expect(within(workflow).getByText("· 默认全自动工作流")).toBeVisible();
    expect(within(workflow).getByText("内置")).toBeVisible();
    for (const step of [
      "1. 并行调研",
      "2. 方案确认（人工门）",
      "3. 并行实施",
      "4. 异构评审 ↔ 自动返工",
      "5. 全自动交付",
    ]) {
      expect(within(workflow).getByText(step)).toBeVisible();
    }

    expect(await screen.findByText("协作剧本")).toBeVisible();
    const featureFlow = screen.getByTestId("agent-team-playbook-feature-flow");
    expect(within(featureFlow).getByText("特性交付流程")).toBeVisible();
    expect(
      within(featureFlow).getByText("调研、确认方案、实施、评审并合并。"),
    ).toBeVisible();
    expect(within(featureFlow).getByText("调研")).toBeVisible();
    expect(within(featureFlow).getByText("确认方案")).toBeVisible();
    expect(within(featureFlow).getByText("合并")).toBeVisible();
    expect(within(featureFlow).getByText("自动")).toBeVisible();
    expect(within(featureFlow).getByText("人工确认")).toBeVisible();
    expect(within(featureFlow).getByText("人工合并")).toBeVisible();

    const reviewGate = screen.getByTestId("agent-team-playbook-review-gate");
    expect(within(reviewGate).getByText("评审门禁")).toBeVisible();
    expect(
      within(reviewGate).getByText("独立只读评审，随后进入人工合并门禁。"),
    ).toBeVisible();

    const parallel = screen.getByTestId(
      "agent-team-playbook-parallel-implement",
    );
    expect(within(parallel).getByText("并行实施")).toBeVisible();
    expect(
      within(parallel).getByText(
        "调研、实施并评审单个变更，最后进入人工合并门禁。",
      ),
    ).toBeVisible();

    const custom = screen.getByTestId("agent-team-playbook-custom-flow");
    expect(within(custom).getByText("Custom Flow")).toBeVisible();
    expect(
      within(custom).getByText("A custom playbook stays in raw English."),
    ).toBeVisible();
    expect(within(custom).getByText("Custom Stage")).toBeVisible();
  });

  it("translates playbook metadata by id and falls back to raw sources", () => {
    const custom: AgentTeamPlaybookDefinition = {
      playbook_id: "custom-flow",
      display_name: "Custom Flow",
      description: "Raw custom description.",
      builtin: false,
      stages: [],
    };
    const zhT = (source: string) => translate("zh", source);
    expect(translate("zh", "Playbooks")).toBe("协作剧本");
    expect(translate("zh", "Loading Playbooks…")).toBe("正在加载协作剧本…");
    expect(translate("zh", "No Playbooks available.")).toBe(
      "暂无可用协作剧本。",
    );
    expect(translate("zh", "Playbook stage: plan_confirm")).toBe("方案确认");
    expect(
      playbookLocalizedDisplayName("orchestrator-delivery", null, zhT),
    ).toBe("全自动交付");
    expect(
      playbookLocalizedDescription("orchestrator-delivery", null, zhT),
    ).toBe(
      "调研、确认方案、在隔离 worktree 中实施、独立评审并自动返工，然后自动合并与交付。",
    );
    expect(playbookLocalizedDisplayName("custom-flow", custom, zhT)).toBe(
      "Custom Flow",
    );
    expect(playbookLocalizedDescription("custom-flow", custom, zhT)).toBe(
      "Raw custom description.",
    );
    expect(
      playbookStageDisplayTitle(
        "custom-stage",
        {
          ...custom,
          stages: [
            {
              stage_id: "custom-stage",
              title: "Custom Stage",
              gate: "automatic",
              agent_id: null,
              expected_verdict: null,
            },
          ],
        },
        zhT,
      ),
    ).toBe("Custom Stage");
  });
});
