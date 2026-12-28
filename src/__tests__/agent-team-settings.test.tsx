import type {
  PluginCommandInvokeRequest,
  PluginCommandInvokeResponse,
  PluginContributions,
  PluginListResponse,
  PluginPanelActionRequest,
  PluginPanelActionResponse,
  PluginPanelRenderRequest,
  PluginPanelRenderResponse,
  PluginSummary,
} from "@braid/protocol-ts";
import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { HostSettingsDialog } from "../features/hosts/HostSettingsDialog";
import { I18nProvider } from "../lib/i18n";
import { makeHostDescriptor } from "./host-fixtures";
import {
  createFakeClient,
  HOST_ID,
  thread as harnessThread,
  hostDescriptor,
  openThread,
  project,
  renderApp,
  seedThread,
  workspaceFixture,
} from "./support/app-flow-harness";

function contributions(
  overrides: Partial<PluginContributions> = {},
): PluginContributions {
  return {
    panels: [],
    settings: [],
    settings_sections: [],
    composer_mentions: [],
    commands: [],
    mcp_servers: [],
    agents: [],
    skills: [],
    ...overrides,
  };
}

function agentTeamPlugin(
  overrides: Partial<PluginSummary> = {},
): PluginSummary {
  return {
    qualified_key: "braid.agent-team",
    id: "agent-team",
    publisher: "braid",
    name: "Agent Team",
    description: "Multi-agent Agent Team sessions.",
    version: "1.0.0",
    latest_version: null,
    previous_version: null,
    execution: "sidecar",
    status: "active",
    installed: true,
    enabled: true,
    official: true,
    categories: ["agent-team"],
    content_hash: "agent-team-hash",
    consent_fingerprint: "agent-team-fingerprint",
    access_growth: false,
    capabilities: [
      "thread:read",
      "agent:spawn",
      "agent:orchestrate",
      "settings:own",
    ],
    contributes: contributions({
      panels: [
        {
          id: "agent-team-overview",
          title: "Agent Team overview",
          ui: "components",
          entry: "ui/panel.json",
        },
        {
          id: "agent-team-settings",
          title: "Agent Team settings",
          ui: "components",
          entry: "ui/panel.json",
        },
      ],
      settings_sections: [
        {
          id: "agent-team",
          title: "Agent Team",
          description:
            "Manage Team Agents, model overrides and collaboration policies.",
          icon: "users",
          order: 10,
          parent_id: null,
          mode: "panel",
          panel_id: "agent-team-settings",
          setting_keys: [],
          scopes: ["global"],
          keywords: [],
        },
      ],
      commands: [
        {
          id: "agent-team.open_settings",
          title: "Agent Team settings...",
          description:
            "Manage Team Agents, model overrides and collaboration policies.",
          icon: "users",
          surfaces: ["palette", "thread_actions", "session_context"],
          action: {
            kind: "open_settings_section",
            section_id: "agent-team",
          },
        },
      ],
      agents: [
        {
          agent_id: "orchestrator",
          display_name: "Orchestrator",
          can_delegate: true,
          max_child_depth: 1,
        },
      ],
    }),
    source: { kind: "catalog", location: "braid.agent-team" },
    release_notes: [],
    latest_capabilities: [],
    ...overrides,
  };
}

function disabledAgentTeamPlugin(): PluginSummary {
  return agentTeamPlugin({
    enabled: false,
    status: "disabled",
  });
}

function panelClient(
  renderPluginPanel = vi.fn(
    async (
      _key: string,
      _panelId: string,
      request?: PluginPanelRenderRequest,
    ): Promise<PluginPanelRenderResponse> => ({
      title: "Agent Team settings",
      nodes: [
        {
          kind: "text",
          text: `scope:${request?.scope ?? ""}`,
          children: [],
        },
      ],
      updated_at: 1,
    }),
  ),
) {
  const invokePluginPanelAction = vi.fn(
    async (
      _key: string,
      _panelId: string,
      _request: PluginPanelActionRequest,
    ): Promise<PluginPanelActionResponse> => ({
      ok: true,
      message: null,
      nodes: null,
      close_dialog: false,
    }),
  );
  return {
    client: { renderPluginPanel, invokePluginPanelAction },
    renderPluginPanel,
    invokePluginPanelAction,
  };
}

function pluginDescriptor() {
  const base = hostDescriptor();
  return makeHostDescriptor({
    host_id: HOST_ID,
    available_providers: base.available_providers,
    capabilities: { supports_plugins: true },
  });
}

function commandResponse(
  overrides: Partial<PluginCommandInvokeResponse> = {},
): PluginCommandInvokeResponse {
  return {
    ok: true,
    message: null,
    result: null,
    dialog: null,
    close_dialog: false,
    toast: null,
    navigation: null,
    ...overrides,
  };
}

function installAgentTeamHarness(
  plugins: PluginSummary[],
  options: { seed?: boolean } = {},
) {
  const client = createFakeClient();
  const listPlugins = vi.fn(
    async (): Promise<PluginListResponse> => ({
      revision: 1,
      plugins: plugins.map((plugin) => ({ ...plugin })),
      catalog_sources: ["bundled"],
    }),
  );
  const invokePluginCommand = vi.fn(
    async (
      _key: string,
      _commandId: string,
      _request?: PluginCommandInvokeRequest,
    ): Promise<PluginCommandInvokeResponse> => commandResponse(),
  );
  const renderPluginPanel = vi.fn(
    async (
      _key: string,
      _panelId: string,
      request?: PluginPanelRenderRequest,
    ): Promise<PluginPanelRenderResponse> => ({
      title: "Agent Team settings",
      nodes: [
        {
          kind: "text",
          text: `scope:${request?.scope ?? ""}`,
          children: [],
        },
        {
          kind: "text",
          text: "Agent Team settings panel",
          children: [],
        },
      ],
      updated_at: 1,
    }),
  );
  const invokePluginPanelAction = vi.fn(
    async (
      _key: string,
      _panelId: string,
      _request: PluginPanelActionRequest,
    ): Promise<PluginPanelActionResponse> => ({
      ok: true,
      message: null,
      nodes: null,
      close_dialog: false,
    }),
  );
  const getPluginSettings = vi.fn(async (key: string) => ({
    qualified_key: key,
    values: {},
  }));
  const updatePluginSettings = vi.fn(
    async (key: string, request: { values: unknown }) => ({
      qualified_key: key,
      values: request.values,
    }),
  );
  Object.assign(client.http, {
    listPlugins,
    invokePluginCommand,
    renderPluginPanel,
    invokePluginPanelAction,
    getPluginSettings,
    updatePluginSettings,
    validatePlugin: vi.fn(),
    installPlugin: vi.fn(),
    updatePlugin: vi.fn(),
    rollbackPlugin: vi.fn(),
    uninstallPlugin: vi.fn(),
    disablePlugin: vi.fn(),
    enablePlugin: vi.fn(),
  });
  client.store.setHostDescriptor(HOST_ID, pluginDescriptor());
  client.http.listProjects.mockResolvedValue(
    options.seed === false ? [] : [project()],
  );
  client.http.listThreads.mockResolvedValue(
    options.seed === false ? [] : [harnessThread()],
  );
  client.http.listWorkspaces.mockResolvedValue(
    options.seed === false ? [] : [workspaceFixture()],
  );
  if (options.seed !== false) {
    seedThread(client);
  }
  return {
    client,
    listPlugins,
    invokePluginCommand,
    renderPluginPanel,
    invokePluginPanelAction,
  };
}

beforeEach(() => {
  window.localStorage.clear();
});

describe("Agent Team plugin settings section", () => {
  it("renders Agent Team under the Plugins group without scope controls and forwards locale and tab", async () => {
    const user = userEvent.setup();
    const panel = panelClient();
    const renderDialog = (language: "en" | "zh", tab: string | null = null) => (
      <I18nProvider language={language}>
        <HostSettingsDialog
          open
          onClose={vi.fn()}
          plugins={[agentTeamPlugin()]}
          pluginPanelClient={panel.client}
          initialSettingsContext={{
            projectId: "proj-1",
            threadId: "thread-1",
            scope: "global",
            tab,
          }}
        />
      </I18nProvider>
    );
    const view = render(renderDialog("en"));

    const nav = screen.getByRole("navigation", {
      name: "Settings categories",
    });
    expect(
      within(nav).getByRole("heading", { level: 3, name: "Plugins" }),
    ).toBeInTheDocument();
    expect(
      within(nav).queryByRole("button", { name: "Agent Team" }),
    ).not.toBeNull();
    const agentTeamButton = within(nav).getByRole("button", {
      name: "Agent Team",
    });
    expect(agentTeamButton).toHaveAttribute("data-plugin-depth", "0");

    await user.click(agentTeamButton);

    expect(
      await screen.findByRole("heading", { level: 2, name: "Agent Team" }),
    ).toBeInTheDocument();
    expect(agentTeamButton).toHaveAttribute("aria-current", "page");
    expect(
      screen.getByText(
        "Manage Team Agents, model overrides and collaboration policies.",
      ),
    ).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Global" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Project" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Thread" })).toBeNull();
    await waitFor(() =>
      expect(panel.renderPluginPanel).toHaveBeenCalledWith(
        "braid.agent-team",
        "agent-team-settings",
        {
          thread_id: "thread-1",
          project_id: "proj-1",
          surface: "settings_section",
          scope: "global",
          locale: "en",
          tab: null,
        },
      ),
    );
    expect(await screen.findByText("scope:global")).toBeInTheDocument();

    view.rerender(renderDialog("en", "policy"));
    await waitFor(() =>
      expect(panel.renderPluginPanel).toHaveBeenLastCalledWith(
        "braid.agent-team",
        "agent-team-settings",
        {
          thread_id: "thread-1",
          project_id: "proj-1",
          surface: "settings_section",
          scope: "global",
          locale: "en",
          tab: "policy",
        },
      ),
    );

    view.rerender(renderDialog("zh", "policy"));
    await waitFor(() =>
      expect(panel.renderPluginPanel).toHaveBeenLastCalledWith(
        "braid.agent-team",
        "agent-team-settings",
        {
          thread_id: "thread-1",
          project_id: "proj-1",
          surface: "settings_section",
          scope: "global",
          locale: "zh",
          tab: "policy",
        },
      ),
    );
  });
});

describe("Agent Team plugin hot-plug navigation", () => {
  it("hides and restores the Agent Team settings entry and falls back to Appearance", async () => {
    const user = userEvent.setup();
    const view = render(
      <I18nProvider language="en">
        <HostSettingsDialog
          open
          onClose={vi.fn()}
          plugins={[agentTeamPlugin()]}
          initialCategory="plugin:braid.agent-team:agent-team"
        />
      </I18nProvider>,
    );
    expect(
      await screen.findByRole("heading", { level: 2, name: "Agent Team" }),
    ).toBeInTheDocument();
    const nav = screen.getByRole("navigation", {
      name: "Settings categories",
    });
    expect(
      within(nav).getByRole("button", { name: "Agent Team" }),
    ).toBeInTheDocument();

    view.rerender(
      <I18nProvider language="en">
        <HostSettingsDialog
          open
          onClose={vi.fn()}
          plugins={[disabledAgentTeamPlugin()]}
          initialCategory="plugin:braid.agent-team:agent-team"
        />
      </I18nProvider>,
    );
    expect(
      await screen.findByRole("heading", { level: 2, name: "Appearance" }),
    ).toBeInTheDocument();
    expect(
      within(
        screen.getByRole("navigation", { name: "Settings categories" }),
      ).queryByRole("button", { name: "Agent Team" }),
    ).toBeNull();

    view.rerender(
      <I18nProvider language="en">
        <HostSettingsDialog
          open
          onClose={vi.fn()}
          plugins={[agentTeamPlugin()]}
          initialCategory="plugin:braid.agent-team:agent-team"
        />
      </I18nProvider>,
    );
    const restoredNav = screen.getByRole("navigation", {
      name: "Settings categories",
    });
    const restoredButton = within(restoredNav).getByRole("button", {
      name: "Agent Team",
    });
    await user.click(restoredButton);
    expect(
      await screen.findByRole("heading", { level: 2, name: "Agent Team" }),
    ).toBeInTheDocument();
  });
});

describe("Agent Team plugin command slots", () => {
  it("renders the unified command on thread actions, session context and palette and invokes it with locale", async () => {
    const user = userEvent.setup();
    const { client, invokePluginCommand } = installAgentTeamHarness([
      agentTeamPlugin(),
    ]);
    renderApp(client);
    const sidebar = await screen.findByRole("complementary", {
      name: /projects/i,
    });
    await waitFor(() =>
      expect(
        within(sidebar).getByTestId("plugins-installed-count"),
      ).toHaveTextContent("1"),
    );
    await openThread("Auth refactor");

    const contextPanel = screen.getByTestId("session-context-panel");
    await user.hover(
      within(contextPanel).getByTestId("session-context-plugins"),
    );
    const commandButton = await within(
      screen.getByTestId("session-context-plugin-commands"),
    ).findByRole("button", { name: "Agent Team settings..." });
    expect(commandButton).toBeInTheDocument();
    expect(commandButton).toHaveAttribute(
      "title",
      "Manage Team Agents, model overrides and collaboration policies.",
    );
    expect(within(contextPanel).getByText("Plugins")).toBeVisible();
    await user.click(commandButton);
    await waitFor(() =>
      expect(invokePluginCommand).toHaveBeenCalledWith(
        "braid.agent-team",
        "agent-team.open_settings",
        {
          project_id: "proj-1",
          thread_id: "thread-1",
          scope: null,
          locale: "en",
        },
      ),
    );

    invokePluginCommand.mockClear();
    const workspace = await screen.findByRole("region", {
      name: "Thread workspace",
    });
    await user.click(
      within(workspace).getByRole("button", { name: "Thread actions" }),
    );
    await user.click(
      await screen.findByRole("menuitem", { name: "Agent Team settings..." }),
    );
    await waitFor(() =>
      expect(invokePluginCommand).toHaveBeenCalledWith(
        "braid.agent-team",
        "agent-team.open_settings",
        {
          project_id: "proj-1",
          thread_id: "thread-1",
          scope: null,
          locale: "en",
        },
      ),
    );

    invokePluginCommand.mockClear();
    await user.keyboard("{Meta>}k{/Meta}");
    const palette = await screen.findByRole("dialog", {
      name: "Command palette",
    });
    await user.type(
      within(palette).getByRole("combobox", { name: "Search commands" }),
      "Agent Team settings",
    );
    await user.keyboard("{Enter}");
    await waitFor(() =>
      expect(invokePluginCommand).toHaveBeenCalledWith(
        "braid.agent-team",
        "agent-team.open_settings",
        {
          project_id: "proj-1",
          thread_id: "thread-1",
          scope: null,
          locale: "en",
        },
      ),
    );
  });

  it("opens plugin:braid.agent-team:agent-team on the global Agents tab from declarative navigation", async () => {
    const user = userEvent.setup();
    const { client, invokePluginCommand, renderPluginPanel } =
      installAgentTeamHarness([agentTeamPlugin()]);
    invokePluginCommand.mockResolvedValue(
      commandResponse({
        navigation: {
          kind: "open_settings_section",
          section_id: "agent-team",
        },
      }),
    );
    renderApp(client);
    const sidebar = await screen.findByRole("complementary", {
      name: /projects/i,
    });
    await waitFor(() =>
      expect(
        within(sidebar).getByTestId("plugins-installed-count"),
      ).toHaveTextContent("1"),
    );
    await openThread("Auth refactor");

    const contextPanel = screen.getByTestId("session-context-panel");
    await user.hover(
      within(contextPanel).getByTestId("session-context-plugins"),
    );
    const commandButton = await within(
      screen.getByTestId("session-context-plugin-commands"),
    ).findByRole("button", { name: "Agent Team settings..." });
    await user.click(commandButton);

    await waitFor(() =>
      expect(invokePluginCommand).toHaveBeenCalledWith(
        "braid.agent-team",
        "agent-team.open_settings",
        {
          project_id: "proj-1",
          thread_id: "thread-1",
          scope: null,
          locale: "en",
        },
      ),
    );
    const dialog = await screen.findByRole("dialog", { name: "Settings" });
    expect(
      await within(dialog).findByRole("heading", {
        level: 2,
        name: "Agent Team",
      }),
    ).toBeInTheDocument();
    const nav = within(dialog).getByRole("navigation", {
      name: "Settings categories",
    });
    expect(
      within(nav).getByRole("button", { name: "Agent Team" }),
    ).toHaveAttribute("aria-current", "page");
    expect(within(dialog).queryByRole("button", { name: "Global" })).toBeNull();
    expect(
      within(dialog).queryByRole("button", { name: "Project" }),
    ).toBeNull();
    expect(within(dialog).queryByRole("button", { name: "Thread" })).toBeNull();
    await waitFor(() =>
      expect(renderPluginPanel).toHaveBeenCalledWith(
        "braid.agent-team",
        "agent-team-settings",
        {
          thread_id: "thread-1",
          project_id: "proj-1",
          surface: "settings_section",
          scope: "global",
          locale: "en",
          tab: null,
        },
      ),
    );
  });

  it("forwards a navigation tab to the panel request", async () => {
    const user = userEvent.setup();
    const { client, invokePluginCommand, renderPluginPanel } =
      installAgentTeamHarness([agentTeamPlugin()]);
    invokePluginCommand.mockResolvedValue(
      commandResponse({
        navigation: {
          kind: "open_settings_section",
          section_id: "agent-team",
          tab: "policy",
        },
      }),
    );
    renderApp(client);
    const sidebar = await screen.findByRole("complementary", {
      name: /projects/i,
    });
    await waitFor(() =>
      expect(
        within(sidebar).getByTestId("plugins-installed-count"),
      ).toHaveTextContent("1"),
    );
    await openThread("Auth refactor");

    const contextPanel = screen.getByTestId("session-context-panel");
    await user.hover(
      within(contextPanel).getByTestId("session-context-plugins"),
    );
    await user.click(
      await within(
        screen.getByTestId("session-context-plugin-commands"),
      ).findByRole("button", { name: "Agent Team settings..." }),
    );

    await waitFor(() =>
      expect(renderPluginPanel).toHaveBeenCalledWith(
        "braid.agent-team",
        "agent-team-settings",
        {
          thread_id: "thread-1",
          project_id: "proj-1",
          surface: "settings_section",
          scope: "global",
          locale: "en",
          tab: "policy",
        },
      ),
    );
  });

  it("localizes Agent Team entries in Chinese across session context, thread actions, palette and settings", async () => {
    const user = userEvent.setup();
    const { client, invokePluginCommand, renderPluginPanel } =
      installAgentTeamHarness([agentTeamPlugin()]);
    client.store.setPreferences({ language: "zh" });
    renderApp(client);
    const sidebar = await screen.findByRole("complementary", {
      name: /项目/i,
    });
    await waitFor(() =>
      expect(
        within(sidebar).getByTestId("plugins-installed-count"),
      ).toHaveTextContent("1"),
    );
    await openThread("Auth refactor");

    const contextPanel = screen.getByTestId("session-context-panel");
    await user.hover(
      within(contextPanel).getByTestId("session-context-plugins"),
    );
    const contextButton = await within(
      screen.getByTestId("session-context-plugin-commands"),
    ).findByRole("button", { name: "Agent Team 设置…" });
    expect(contextButton).toHaveAttribute(
      "title",
      "管理团队 Agent、模型覆盖与协作策略。",
    );
    await user.click(contextButton);
    await waitFor(() =>
      expect(invokePluginCommand).toHaveBeenCalledWith(
        "braid.agent-team",
        "agent-team.open_settings",
        {
          project_id: "proj-1",
          thread_id: "thread-1",
          scope: null,
          locale: "zh",
        },
      ),
    );

    const workspace = await screen.findByRole("region", {
      name: "会话工作区",
    });
    await user.click(
      within(workspace).getByRole("button", { name: "对话操作" }),
    );
    expect(
      await screen.findByRole("menuitem", { name: "Agent Team 设置…" }),
    ).toBeInTheDocument();
    await user.keyboard("{Escape}");

    await user.keyboard("{Meta>}k{/Meta}");
    const palette = await screen.findByRole("dialog", {
      name: "命令面板",
    });
    await user.type(
      within(palette).getByRole("combobox", { name: "搜索命令" }),
      "Agent Team 设置",
    );
    expect(
      within(palette).getByRole("option", { name: /Agent Team 设置…/ }),
    ).toBeInTheDocument();
    await user.keyboard("{Escape}");

    await user.click(within(sidebar).getByRole("button", { name: "设置" }));
    const dialog = await screen.findByRole("dialog", { name: "设置" });
    const nav = within(dialog).getByRole("navigation", {
      name: "设置分类",
    });
    await user.click(within(nav).getByRole("button", { name: "Agent Team" }));
    expect(
      await within(dialog).findByText("管理团队 Agent、模型覆盖与协作策略。"),
    ).toBeInTheDocument();
    await waitFor(() =>
      expect(renderPluginPanel).toHaveBeenCalledWith(
        "braid.agent-team",
        "agent-team-settings",
        expect.objectContaining({
          surface: "settings_section",
          scope: "global",
          locale: "zh",
          tab: null,
        }),
      ),
    );
  });

  it("invokes and opens settings from the palette without a thread or project context", async () => {
    const user = userEvent.setup();
    const { client, invokePluginCommand, renderPluginPanel } =
      installAgentTeamHarness([agentTeamPlugin()], { seed: false });
    invokePluginCommand.mockResolvedValue(
      commandResponse({
        navigation: {
          kind: "open_settings_section",
          section_id: "agent-team",
        },
      }),
    );
    renderApp(client);
    const sidebar = await screen.findByRole("complementary", {
      name: /projects/i,
    });
    await waitFor(() =>
      expect(
        within(sidebar).getByTestId("plugins-installed-count"),
      ).toHaveTextContent("1"),
    );

    await user.keyboard("{Meta>}k{/Meta}");
    const palette = await screen.findByRole("dialog", {
      name: "Command palette",
    });
    await user.type(
      within(palette).getByRole("combobox", { name: "Search commands" }),
      "Agent Team settings",
    );
    await user.keyboard("{Enter}");
    await waitFor(() =>
      expect(invokePluginCommand).toHaveBeenCalledWith(
        "braid.agent-team",
        "agent-team.open_settings",
        {
          project_id: null,
          thread_id: null,
          scope: null,
          locale: "en",
        },
      ),
    );
    const dialog = await screen.findByRole("dialog", { name: "Settings" });
    expect(
      await within(dialog).findByRole("heading", {
        level: 2,
        name: "Agent Team",
      }),
    ).toBeInTheDocument();
    await waitFor(() =>
      expect(renderPluginPanel).toHaveBeenCalledWith(
        "braid.agent-team",
        "agent-team-settings",
        {
          thread_id: null,
          project_id: null,
          surface: "settings_section",
          scope: "global",
          locale: "en",
          tab: null,
        },
      ),
    );
  });
});

describe("Agent Team plugin marketplace Configure", () => {
  it("opens the plugin's primary settings section from Configure", async () => {
    const user = userEvent.setup();
    const { client, renderPluginPanel } = installAgentTeamHarness([
      agentTeamPlugin(),
    ]);
    renderApp(client);
    const sidebar = await screen.findByRole("complementary", {
      name: /projects/i,
    });
    await waitFor(() =>
      expect(
        within(sidebar).getByTestId("plugins-installed-count"),
      ).toHaveTextContent("1"),
    );
    await openThread("Auth refactor");

    await user.click(within(sidebar).getByRole("button", { name: "Plugins" }));
    const marketplace = await screen.findByRole("region", {
      name: "Plugin marketplace",
    });
    const card = await within(marketplace).findByRole("article", {
      name: "Agent Team",
    });
    await user.click(card);
    await user.click(
      await within(marketplace).findByRole("button", { name: "Configure" }),
    );

    const dialog = await screen.findByRole("dialog", { name: "Settings" });
    expect(
      await within(dialog).findByRole("heading", {
        level: 2,
        name: "Agent Team",
      }),
    ).toBeInTheDocument();
    const nav = within(dialog).getByRole("navigation", {
      name: "Settings categories",
    });
    expect(
      within(nav).getByRole("button", { name: "Agent Team" }),
    ).toHaveAttribute("aria-current", "page");
    await waitFor(() =>
      expect(renderPluginPanel).toHaveBeenCalledWith(
        "braid.agent-team",
        "agent-team-settings",
        {
          thread_id: "thread-1",
          project_id: "proj-1",
          surface: "settings_section",
          scope: "global",
          locale: "en",
          tab: null,
        },
      ),
    );
  });
});
