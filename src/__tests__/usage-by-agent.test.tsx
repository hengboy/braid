import type {
  PluginListResponse,
  PluginSummary,
  UsageSummary,
} from "@braid/protocol-ts";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import type { ReactElement } from "react";
import { describe, expect, it, vi } from "vitest";
import { UsagePanel } from "../features/tools/UsagePanel";
import { I18nProvider, translate } from "../lib/i18n";

const HOST_ID = "host-usage";

const richSummary: UsageSummary = {
  days: 30,
  totals: {
    input_tokens: 700,
    output_tokens: 300,
    total_tokens: 1000,
    cost_usd: null,
  },
  cost: { reported_usd: 1.2, reported_turns: 2, missing_turns: 2 },
  sources: [
    {
      source: "main_session",
      usage: {
        input_tokens: 450,
        output_tokens: 150,
        total_tokens: 600,
        cost_usd: null,
      },
      cost: { reported_usd: 0.3, reported_turns: 1, missing_turns: 1 },
    },
    {
      source: "agent_team",
      usage: {
        input_tokens: 250,
        output_tokens: 150,
        total_tokens: 400,
        cost_usd: null,
      },
      cost: { reported_usd: 0.9, reported_turns: 1, missing_turns: 1 },
    },
  ],
  by_agent: [
    {
      key: "main_session",
      usage: {
        input_tokens: 450,
        output_tokens: 150,
        total_tokens: 600,
        cost_usd: null,
      },
      cost: { reported_usd: 0.3, reported_turns: 1, missing_turns: 1 },
    },
    {
      key: "implementer",
      usage: {
        input_tokens: 200,
        output_tokens: 100,
        total_tokens: 300,
        cost_usd: 0.9,
      },
      cost: { reported_usd: 0.9, reported_turns: 1, missing_turns: 0 },
    },
    {
      key: "reviewer",
      usage: {
        input_tokens: 50,
        output_tokens: 50,
        total_tokens: 100,
        cost_usd: null,
      },
      cost: { reported_usd: 0, reported_turns: 0, missing_turns: 1 },
    },
  ],
  providers: [
    {
      key: "claude",
      usage: {
        input_tokens: 450,
        output_tokens: 250,
        total_tokens: 700,
        cost_usd: null,
      },
      cost: { reported_usd: 0.9, reported_turns: 1, missing_turns: 1 },
    },
    {
      key: "codex",
      usage: {
        input_tokens: 250,
        output_tokens: 50,
        total_tokens: 300,
        cost_usd: 0.3,
      },
      cost: { reported_usd: 0.3, reported_turns: 1, missing_turns: 0 },
    },
  ],
  models: [
    {
      key: "claude-sonnet",
      usage: {
        input_tokens: 450,
        output_tokens: 250,
        total_tokens: 700,
        cost_usd: null,
      },
      cost: { reported_usd: 0.9, reported_turns: 1, missing_turns: 1 },
    },
    {
      key: "gpt-5",
      usage: {
        input_tokens: 250,
        output_tokens: 50,
        total_tokens: 300,
        cost_usd: 0.3,
      },
      cost: { reported_usd: 0.3, reported_turns: 1, missing_turns: 0 },
    },
  ],
  projects: [
    {
      key: "proj-a",
      usage: {
        input_tokens: 700,
        output_tokens: 300,
        total_tokens: 1000,
        cost_usd: null,
      },
      cost: { reported_usd: 1.2, reported_turns: 2, missing_turns: 2 },
    },
  ],
  daily: [
    {
      key: "2026-12-27",
      usage: {
        input_tokens: 700,
        output_tokens: 300,
        total_tokens: 1000,
        cost_usd: null,
      },
      cost: { reported_usd: 1.2, reported_turns: 2, missing_turns: 2 },
    },
  ],
  weekly: [
    {
      key: "2026-12-21",
      usage: {
        input_tokens: 700,
        output_tokens: 300,
        total_tokens: 1000,
        cost_usd: null,
      },
      cost: { reported_usd: 1.2, reported_turns: 2, missing_turns: 2 },
    },
  ],
};

function mainOnlySummary(): UsageSummary {
  return {
    ...richSummary,
    totals: {
      input_tokens: 450,
      output_tokens: 150,
      total_tokens: 600,
      cost_usd: null,
    },
    cost: { reported_usd: 0.3, reported_turns: 1, missing_turns: 1 },
    sources: [richSummary.sources[0]],
    by_agent: [richSummary.by_agent[0]],
  };
}

function legacySummary(): UsageSummary {
  const copy = JSON.parse(JSON.stringify(richSummary)) as Partial<UsageSummary>;
  delete copy.sources;
  delete copy.by_agent;
  return copy as UsageSummary;
}

function renderUsage(ui: ReactElement, language: "en" | "zh" = "en") {
  const queryClient = new QueryClient({
    defaultOptions: { queries: { retry: false } },
  });
  return render(
    <QueryClientProvider client={queryClient}>
      <I18nProvider language={language}>{ui}</I18nProvider>
    </QueryClientProvider>,
  );
}

function usageStat(usage: HTMLElement, label: string): HTMLElement {
  const key = within(usage).getByText(label, { selector: "span" });
  const stat = key.parentElement;
  if (!stat) {
    throw new Error(`missing usage stat ${label}`);
  }
  return stat;
}

function baseProps(summary: UsageSummary, extra: Record<string, unknown> = {}) {
  return {
    hostId: HOST_ID,
    projects: [],
    http: { getUsage: vi.fn(async () => summary) },
    localOnly: false,
    onBack: vi.fn(),
    ...extra,
  };
}

describe("UsagePanel Agent Team sources and BY AGENT", () => {
  it("switches sources and renders BY AGENT with strict partial-cost semantics", async () => {
    const user = userEvent.setup();
    renderUsage(
      <UsagePanel {...baseProps(richSummary)} agentTeamPluginEnabled />,
    );
    const usage = screen.getByRole("region", { name: "Usage" });
    await within(usage).findByText("Total tokens");

    const sourceTabs = within(usage).getByRole("tablist", {
      name: "Usage source",
    });
    expect(within(sourceTabs).getAllByRole("tab")).toHaveLength(3);
    expect(
      within(sourceTabs).getByRole("tab", { name: "All chains" }),
    ).toHaveAttribute("aria-selected", "true");
    expect(
      within(usage).getByRole("heading", { name: "Trend" }),
    ).toBeInTheDocument();
    expect(
      within(usage).getByRole("heading", { name: "Providers" }),
    ).toBeInTheDocument();

    const byAgent = within(usage).getByRole("list", { name: "By Agent" });
    const implementer = within(byAgent).getByText("@implementer").closest("li");
    expect(implementer).toHaveTextContent("300 tokens");
    expect(implementer).toHaveTextContent("$0.90");
    expect(implementer).not.toHaveTextContent("Cost unavailable");
    const reviewer = within(byAgent).getByText("@reviewer").closest("li");
    expect(reviewer).toHaveTextContent("100 tokens");
    expect(reviewer).toHaveTextContent("Cost unavailable");
    expect(reviewer).not.toHaveTextContent(/\$/);
    const mainRow = within(byAgent).getByText("Main Session").closest("li");
    expect(mainRow).toHaveTextContent("600 tokens");
    expect(mainRow).toHaveTextContent("$0.30 reported");
    expect(mainRow).not.toHaveTextContent("Cost unavailable");

    await user.click(
      within(sourceTabs).getByRole("tab", { name: "Main Session only" }),
    );
    await waitFor(() =>
      expect(usageStat(usage, "Total tokens")).toHaveTextContent("600 tokens"),
    );
    const mainCost = usageStat(usage, "Cost");
    expect(mainCost).toHaveTextContent("$0.30");
    expect(mainCost).toHaveTextContent("reported");
    expect(mainCost).toHaveTextContent("Partial");
    expect(mainCost).toHaveTextContent(/missing cost/);
    expect(within(usage).queryByRole("heading", { name: "Trend" })).toBeNull();
    expect(
      within(usage).queryByRole("heading", { name: "Providers" }),
    ).toBeNull();
    expect(within(usage).queryByRole("heading", { name: "Models" })).toBeNull();
    expect(
      within(usage).queryByRole("heading", { name: "Projects" }),
    ).toBeNull();
    expect(within(usage).queryByText("@implementer")).toBeNull();
    const mainAgents = within(usage).getByRole("list", { name: "By Agent" });
    expect(within(mainAgents).getByText("Main Session")).toBeInTheDocument();
    expect(within(mainAgents).queryByText("@reviewer")).toBeNull();
    expect(usage).toHaveTextContent(
      "Totals and per-agent cost reflect the selected source. Trend and provider, model and project breakdown are shown under All chains.",
    );

    await user.click(
      within(sourceTabs).getByRole("tab", { name: "Agent Team only" }),
    );
    await waitFor(() =>
      expect(usageStat(usage, "Total tokens")).toHaveTextContent("400 tokens"),
    );
    const teamCost = usageStat(usage, "Cost");
    expect(teamCost).toHaveTextContent("$0.90");
    expect(teamCost).toHaveTextContent("reported");
    expect(teamCost).toHaveTextContent("Partial");
    const teamAgents = within(usage).getByRole("list", { name: "By Agent" });
    expect(within(teamAgents).getByText("@implementer")).toBeInTheDocument();
    expect(within(teamAgents).getByText("@reviewer")).toBeInTheDocument();
    expect(within(teamAgents).queryByText("Main Session")).toBeNull();
    expect(
      within(teamAgents).getByText("@reviewer").closest("li"),
    ).toHaveTextContent("Cost unavailable");

    await user.click(
      within(sourceTabs).getByRole("tab", { name: "All chains" }),
    );
    await waitFor(() =>
      expect(usageStat(usage, "Total tokens")).toHaveTextContent("1K tokens"),
    );
    expect(
      within(usage).getByRole("heading", { name: "Trend" }),
    ).toBeInTheDocument();
    expect(
      within(usage).getByRole("heading", { name: "Providers" }),
    ).toBeInTheDocument();

    await user.click(within(usage).getByRole("tab", { name: "Cost" }));
    const costAgents = within(usage).getByRole("list", { name: "By Agent" });
    const costMain = within(costAgents).getByText("Main Session").closest("li");
    expect(costMain).toHaveTextContent("$0.30 reported");
    const costReviewer = within(costAgents)
      .getByText("@reviewer")
      .closest("li");
    expect(costReviewer).toHaveTextContent("Cost unavailable");
    expect(costReviewer?.querySelector("[style*='width']")).toBeNull();
    const costImplementer = within(costAgents)
      .getByText("@implementer")
      .closest("li");
    expect(costImplementer).toHaveTextContent("$0.90");
    expect(costImplementer?.querySelector("[style*='width']")).not.toBeNull();
  });

  it("hides source filtering and BY AGENT for generic legacy usage", async () => {
    renderUsage(
      <UsagePanel
        {...baseProps(legacySummary())}
        agentTeamPluginEnabled={false}
      />,
    );
    const usage = screen.getByRole("region", { name: "Usage" });
    await within(usage).findByText("Total tokens");
    expect(
      within(usage).queryByRole("tablist", { name: "Usage source" }),
    ).toBeNull();
    expect(
      within(usage).queryByRole("heading", { name: "By Agent" }),
    ).toBeNull();
    expect(within(usage).queryByRole("list", { name: "By Agent" })).toBeNull();
    expect(
      within(usage).getByRole("heading", { name: "Providers" }),
    ).toBeInTheDocument();
    expect(
      within(usage).getByRole("heading", { name: "Projects" }),
    ).toBeInTheDocument();
  });

  it("stays generic with only Main Session records and the plugin disabled", async () => {
    renderUsage(
      <UsagePanel
        {...baseProps(mainOnlySummary())}
        agentTeamPluginEnabled={false}
      />,
    );
    const usage = screen.getByRole("region", { name: "Usage" });
    await within(usage).findByText("Total tokens");
    expect(
      within(usage).queryByRole("tablist", { name: "Usage source" }),
    ).toBeNull();
    expect(
      within(usage).queryByRole("heading", { name: "By Agent" }),
    ).toBeNull();
  });

  it("keeps Agent Team history visible while the plugin is disabled", async () => {
    const user = userEvent.setup();
    renderUsage(
      <UsagePanel {...baseProps(richSummary)} agentTeamPluginEnabled={false} />,
    );
    const usage = screen.getByRole("region", { name: "Usage" });
    await within(usage).findByText("Total tokens");
    const sourceTabs = within(usage).getByRole("tablist", {
      name: "Usage source",
    });
    expect(sourceTabs).toBeInTheDocument();
    expect(
      within(usage).getByRole("heading", { name: "By Agent" }),
    ).toBeInTheDocument();
    expect(
      within(usage).getByRole("list", { name: "By Agent" }),
    ).toHaveTextContent("@implementer");

    await user.click(
      within(sourceTabs).getByRole("tab", { name: "Agent Team only" }),
    );
    await waitFor(() =>
      expect(usageStat(usage, "Total tokens")).toHaveTextContent("400 tokens"),
    );
  });

  it("detects the enabled plugin from the host plugin list when no prop is passed", async () => {
    const listPlugins = vi.fn(
      async (): Promise<PluginListResponse> => ({
        revision: 1,
        catalog_sources: [],
        plugins: [
          {
            qualified_key: "braid.agent-team",
            installed: true,
            enabled: true,
          } as PluginSummary,
        ],
      }),
    );
    renderUsage(
      <UsagePanel
        {...baseProps(mainOnlySummary(), {
          http: {
            getUsage: vi.fn(async () => mainOnlySummary()),
            listPlugins,
          },
        })}
      />,
    );
    const usage = screen.getByRole("region", { name: "Usage" });
    await within(usage).findByText("Total tokens");
    expect(
      await within(usage).findByRole("tablist", { name: "Usage source" }),
    ).toBeInTheDocument();
    expect(
      within(usage).getByRole("heading", { name: "By Agent" }),
    ).toBeInTheDocument();
    expect(listPlugins).toHaveBeenCalled();

    const user = userEvent.setup();
    await user.click(
      within(usage).getByRole("tab", { name: "Agent Team only" }),
    );
    expect(
      await within(usage).findByText(
        "No usage from Agent Team in the last 30 days.",
      ),
    ).toBeInTheDocument();
    expect(
      within(usage).getByText(
        "Switch back to All chains to see the host total.",
      ),
    ).toBeInTheDocument();
  });

  it("renders Chinese source and Agent Team vocabulary", async () => {
    renderUsage(
      <UsagePanel {...baseProps(richSummary)} agentTeamPluginEnabled />,
      "zh",
    );
    const usage = screen.getByRole("region", { name: "用量" });
    await within(usage).findByText("总 Token");
    const sourceTabs = within(usage).getByRole("tablist", {
      name: "用量来源",
    });
    expect(
      within(sourceTabs).getByRole("tab", { name: "全部链路" }),
    ).toBeInTheDocument();
    expect(
      within(sourceTabs).getByRole("tab", { name: "仅主会话" }),
    ).toBeInTheDocument();
    expect(
      within(sourceTabs).getByRole("tab", { name: "仅 Agent Team" }),
    ).toBeInTheDocument();
    expect(
      within(usage).getByRole("heading", { name: "按 Agent" }),
    ).toBeInTheDocument();
    const agents = within(usage).getByRole("list", { name: "按 Agent" });
    expect(within(agents).getByText("主会话")).toBeInTheDocument();
    expect(
      within(agents).getByText("@implementer").closest("li"),
    ).toHaveTextContent("$0.90");
    expect(
      within(agents).getByText("@reviewer").closest("li"),
    ).toHaveTextContent("费用不可用");

    expect(translate("zh", "Answer to the agent's question")).toBe(
      "对 Agent 问题的回答",
    );
    expect(translate("zh", "Team Agents")).toBe("团队 Agent");
    expect(translate("zh", "Agent Worker")).toBe("Agent Worker");
    expect(translate("zh", "Provider")).toBe("Provider");
    expect(translate("zh", "Providers")).toBe("Provider");
    expect(translate("zh", "ran 1 subagent")).toBe("运行了 1 个原生子代理");
    expect(translate("zh", "Switch engine and retry")).toBe("切换引擎重试");
    expect(translate("zh", "Waiting for confirmation")).toBe("等待人工确认");
    expect(translate("zh", "Advance")).toBe("推进");
    expect(translate("zh", "Skip")).toBe("跳过");
  });
});
