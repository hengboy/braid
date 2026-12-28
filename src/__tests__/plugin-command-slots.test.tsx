import type {
  PluginCommandContribution,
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
import {
  type ActivePluginCommand,
  getActiveComposerMentions,
  getActivePluginCommands,
  getActivePluginPanelTitle,
} from "../features/plugins";
import { SessionContextPanel } from "../features/thread/SessionContextPanel";
import { ThreadActionsMenu } from "../features/thread/ThreadActionsMenu";
import { makeHostDescriptor } from "./host-fixtures";
import {
  createFakeClient,
  HOST_ID,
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
    roles: [],
    skills: [],
    ...overrides,
  };
}

function command(
  overrides: Partial<PluginCommandContribution> & {
    id: string;
    title: string;
  },
): PluginCommandContribution {
  return {
    description: null,
    icon: null,
    surfaces: [],
    action: null,
    ...overrides,
  };
}

function pluginSummary(overrides: Partial<PluginSummary> = {}): PluginSummary {
  return {
    qualified_key: "acme.quick",
    id: "quick",
    publisher: "acme",
    name: "Quick Plugin",
    description: "Quick plugin actions.",
    version: "1.0.0",
    latest_version: null,
    previous_version: null,
    execution: "sandboxed-ui",
    status: "active",
    installed: true,
    enabled: true,
    official: false,
    categories: [],
    content_hash: "quick-hash",
    consent_fingerprint: "quick-fp",
    access_growth: false,
    capabilities: [],
    contributes: contributions(),
    source: { kind: "catalog", location: "acme.quick" },
    release_notes: [],
    latest_capabilities: [],
    ...overrides,
  };
}

function quickPlugin(): PluginSummary {
  return pluginSummary({
    qualified_key: "acme.quick",
    id: "quick",
    name: "Quick Plugin",
    contributes: contributions({
      panels: [
        {
          id: "board",
          title: "Action Board",
          ui: "components",
          entry: "ui/panel.json",
        },
      ],
      settings_sections: [
        {
          id: "settings",
          title: "Quick Settings",
          description: "Quick plugin settings.",
          icon: "sliders",
          order: 10,
          parent_id: null,
          mode: "form",
          panel_id: null,
          setting_keys: [],
          scopes: ["global", "project", "thread"],
          keywords: [],
        },
      ],
      composer_mentions: ["@reviewer", "@role:scout", "@reviewer"],
      commands: [
        command({
          id: "open.settings",
          title: "Open quick settings",
          description: "Open the quick settings section.",
          icon: "sliders",
          surfaces: ["palette", "thread_actions", "session_context"],
        }),
        command({
          id: "open.board",
          title: "Open action board",
          description: "Open the action board panel.",
          icon: "layout-grid",
          surfaces: ["palette", "session_context"],
        }),
      ],
    }),
  });
}

function disabledPlugin(): PluginSummary {
  return pluginSummary({
    qualified_key: "acme.hidden",
    id: "hidden",
    publisher: "acme",
    name: "Hidden Plugin",
    enabled: false,
    status: "disabled",
    contributes: contributions({
      composer_mentions: ["@hidden"],
      commands: [
        command({
          id: "hidden.cmd",
          title: "Hidden plugin command",
          surfaces: ["palette", "thread_actions", "session_context"],
        }),
      ],
    }),
  });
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
    toast: { tone: "success", message: "Plugin command ran" },
    navigation: null,
    ...overrides,
  };
}

function installPluginHarness(plugins: PluginSummary[]) {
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
      _request?: PluginPanelRenderRequest,
    ): Promise<PluginPanelRenderResponse> => ({
      title: "Action Board",
      nodes: [{ kind: "text", text: "Rendered board panel", children: [] }],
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
  client.http.listProjects.mockResolvedValue([project()]);
  client.http.listWorkspaces.mockResolvedValue([workspaceFixture()]);
  const seeded = seedThread(client);
  client.http.listThreads.mockResolvedValue([seeded]);
  return {
    client,
    invokePluginCommand,
    invokePluginPanelAction,
    renderPluginPanel,
  };
}

async function waitForPlugins(sidebar: HTMLElement, count = "2") {
  await waitFor(() =>
    expect(
      within(sidebar).getByTestId("plugins-installed-count"),
    ).toHaveTextContent(count),
  );
}

describe("plugin command registry aggregation", () => {
  it("filters active commands by surface and aggregates composer mentions", () => {
    const alpha = pluginSummary({
      qualified_key: "acme.alpha",
      id: "alpha",
      name: "Alpha",
      contributes: contributions({
        composer_mentions: ["@reviewer", "@role:scout"],
        commands: [
          command({
            id: "alpha.palette",
            title: "Alpha palette",
            surfaces: ["palette", "thread_actions"],
          }),
          command({
            id: "alpha.context",
            title: "Alpha context",
            surfaces: ["session_context"],
          }),
        ],
      }),
    });
    const disabled = pluginSummary({
      qualified_key: "acme.disabled",
      id: "disabled",
      enabled: false,
      contributes: contributions({
        composer_mentions: ["@hidden"],
        commands: [
          command({
            id: "hidden.palette",
            title: "Hidden palette",
            surfaces: ["palette"],
          }),
        ],
      }),
    });
    const available = pluginSummary({
      qualified_key: "acme.available",
      id: "available",
      installed: false,
      contributes: contributions({
        composer_mentions: ["@available"],
        commands: [
          command({
            id: "available.palette",
            title: "Available palette",
            surfaces: ["palette"],
          }),
        ],
      }),
    });
    const beta = pluginSummary({
      qualified_key: "acme.beta",
      id: "beta",
      name: "Beta",
      contributes: contributions({
        composer_mentions: ["@role:scout", "@builder"],
        commands: [
          command({
            id: "beta.unknown",
            title: "Unknown surface",
            surfaces: ["unknown"],
          }),
          command({
            id: "beta.palette",
            title: "Beta palette",
            surfaces: ["palette"],
          }),
        ],
      }),
    });
    const plugins = [alpha, disabled, available, beta];

    const palette = getActivePluginCommands(plugins, "palette");
    expect(
      palette.map(
        (entry) => `${entry.plugin.qualified_key}:${entry.command.id}`,
      ),
    ).toEqual(["acme.alpha:alpha.palette", "acme.beta:beta.palette"]);
    expect(
      getActivePluginCommands(plugins, "thread_actions").map(
        (entry) => entry.command.id,
      ),
    ).toEqual(["alpha.palette"]);
    expect(
      getActivePluginCommands(plugins, "session_context").map(
        (entry) => entry.command.id,
      ),
    ).toEqual(["alpha.context"]);
    expect(getActivePluginCommands(plugins, "unknown")).toEqual([]);
    expect(getActiveComposerMentions(plugins)).toEqual([
      "@reviewer",
      "@role:scout",
      "@builder",
    ]);
    expect(
      getActivePluginPanelTitle([quickPlugin()], "acme.quick", "board"),
    ).toBe("Action Board");
    expect(
      getActivePluginPanelTitle([quickPlugin()], "acme.quick", "missing"),
    ).toBe("Quick Plugin");
  });
});

describe("plugin command slot components", () => {
  it("renders and invokes thread_actions plugin commands", async () => {
    const user = userEvent.setup();
    const plugin = quickPlugin();
    const entry: ActivePluginCommand = {
      plugin,
      command: plugin.contributes.commands[0] as PluginCommandContribution,
    };
    const onPluginCommand = vi.fn();
    render(
      <ThreadActionsMenu
        archived={false}
        onRename={vi.fn()}
        onCopy={vi.fn()}
        onArchive={vi.fn()}
        onUnarchive={vi.fn()}
        onDelete={vi.fn()}
        pluginCommands={[entry]}
        onPluginCommand={onPluginCommand}
      />,
    );

    await user.click(screen.getByRole("button", { name: "Thread actions" }));
    expect(
      screen.queryByRole("menuitem", { name: "Agent Team settings..." }),
    ).toBeNull();
    const item = await screen.findByRole("menuitem", {
      name: "Open quick settings",
    });
    await user.click(item);
    expect(onPluginCommand).toHaveBeenCalledWith(entry);
  });

  it("renders and invokes session_context plugin commands", async () => {
    const user = userEvent.setup();
    const plugin = quickPlugin();
    const entries: ActivePluginCommand[] = plugin.contributes.commands.map(
      (item) => ({ plugin, command: item }),
    );
    const onPluginCommand = vi.fn();
    render(
      <SessionContextPanel
        hostName="Local Host"
        subagents={[]}
        onOpenSubagent={vi.fn()}
        pluginCommands={entries}
        onPluginCommand={onPluginCommand}
      />,
    );

    const section = screen.getByTestId("session-context-plugins");
    expect(within(section).getByText("Plugins")).toBeInTheDocument();
    await user.hover(section);
    const actions = await screen.findByTestId(
      "session-context-plugins-popover",
    );
    expect(within(actions).getByText("Quick Plugin")).toBeInTheDocument();
    const button = within(actions).getByRole("button", {
      name: "Open action board",
    });
    await user.click(button);
    expect(onPluginCommand).toHaveBeenCalledWith(entries[1]);
  });

  it("reveals installed plugins on hover and opens settings from a plugin icon", async () => {
    const user = userEvent.setup();
    const onOpenPluginSettings = vi.fn();
    render(
      <SessionContextPanel
        hostName="Local Host"
        subagents={[]}
        onOpenSubagent={vi.fn()}
        plugins={[quickPlugin()]}
        onOpenPluginSettings={onOpenPluginSettings}
      />,
    );

    const section = screen.getByTestId("session-context-plugins");
    expect(screen.queryByTestId("session-context-plugins-popover")).toBeNull();
    expect(screen.queryByText("Quick Plugin")).toBeNull();
    await user.hover(section);
    expect(
      within(
        await screen.findByTestId("session-context-plugins-popover"),
      ).getByText("Quick Plugin"),
    ).toBeInTheDocument();
    await user.click(
      screen.getByRole("button", { name: "Open Quick Plugin settings" }),
    );
    expect(onOpenPluginSettings).toHaveBeenCalledWith(
      expect.objectContaining({ qualified_key: "acme.quick" }),
    );
    expect(screen.queryByTestId("session-context-plugins-popover")).toBeNull();
  });

  it("hides the Plugins section when no installed plugins are available", () => {
    const available = pluginSummary({
      qualified_key: "acme.available",
      id: "available",
      name: "Available Plugin",
      installed: false,
      status: "available",
    });
    render(
      <SessionContextPanel
        hostName="Local Host"
        subagents={[]}
        onOpenSubagent={vi.fn()}
        plugins={[available]}
      />,
    );
    expect(screen.queryByTestId("session-context-plugins")).toBeNull();
  });

  it("lists installed plugins in the session context panel and ignores available ones", async () => {
    const user = userEvent.setup();
    const available = pluginSummary({
      qualified_key: "acme.available",
      id: "available",
      name: "Available Plugin",
      installed: false,
      status: "available",
    });
    render(
      <SessionContextPanel
        hostName="Local Host"
        subagents={[]}
        onOpenSubagent={vi.fn()}
        plugins={[quickPlugin(), disabledPlugin(), available]}
      />,
    );

    const section = screen.getByTestId("session-context-plugins");
    expect(within(section).getByText("Plugins")).toBeInTheDocument();
    await user.hover(section);
    const popover = await screen.findByTestId(
      "session-context-plugins-popover",
    );
    expect(within(popover).getByText("Quick Plugin")).toBeInTheDocument();
    expect(within(popover).getByText("Hidden Plugin")).toBeInTheDocument();
    expect(within(popover).getByText("Disabled")).toBeInTheDocument();
    expect(within(popover).queryByText("Available Plugin")).toBeNull();
  });
});

describe("App plugin command surfaces", () => {
  beforeEach(() => {
    localStorage.clear();
  });

  it("wires thread actions, session context, palette and composer mentions", async () => {
    const user = userEvent.setup();
    const { client, invokePluginCommand } = installPluginHarness([
      quickPlugin(),
      disabledPlugin(),
    ]);
    renderApp(client);
    const sidebar = await screen.findByRole("complementary", {
      name: /projects/i,
    });
    await waitForPlugins(sidebar);
    await openThread("Auth refactor");

    expect(
      screen.queryByRole("button", { name: "Hidden plugin command" }),
    ).toBeNull();

    const contextPanel = screen.getByTestId("session-context-panel");
    expect(within(contextPanel).getByText("Plugins")).toBeInTheDocument();
    await user.hover(
      within(contextPanel).getByTestId("session-context-plugins"),
    );
    const popover = await screen.findByTestId(
      "session-context-plugins-popover",
    );
    expect(within(popover).getByText("Quick Plugin")).toBeInTheDocument();
    expect(within(popover).getByText("Hidden Plugin")).toBeInTheDocument();
    await user.click(
      within(popover).getByRole("button", {
        name: "Open quick settings",
      }),
    );
    await waitFor(() =>
      expect(invokePluginCommand).toHaveBeenCalledWith(
        "acme.quick",
        "open.settings",
        {
          project_id: "proj-1",
          thread_id: "thread-1",
          scope: null,
          locale: "en",
        },
      ),
    );
    expect(await screen.findByText("Plugin command ran")).toBeInTheDocument();

    invokePluginCommand.mockClear();
    const workspace = await screen.findByRole("region", {
      name: "Thread workspace",
    });
    await user.click(
      within(workspace).getByRole("button", { name: "Thread actions" }),
    );
    await user.click(
      await screen.findByRole("menuitem", { name: "Open quick settings" }),
    );
    await waitFor(() =>
      expect(invokePluginCommand).toHaveBeenCalledWith(
        "acme.quick",
        "open.settings",
        {
          project_id: "proj-1",
          thread_id: "thread-1",
          scope: null,
          locale: "en",
        },
      ),
    );
    expect(
      screen.queryByRole("menuitem", { name: "Hidden plugin command" }),
    ).toBeNull();

    invokePluginCommand.mockClear();
    await user.keyboard("{Meta>}k{/Meta}");
    const palette = await screen.findByRole("dialog", {
      name: "Command palette",
    });
    const search = within(palette).getByRole("combobox", {
      name: "Search commands",
    });
    await user.type(search, "open action board");
    await user.keyboard("{Enter}");
    await waitFor(() =>
      expect(invokePluginCommand).toHaveBeenCalledWith(
        "acme.quick",
        "open.board",
        {
          project_id: "proj-1",
          thread_id: "thread-1",
          scope: null,
          locale: "en",
        },
      ),
    );

    const composer = await screen.findByLabelText("Message");
    await user.click(composer);
    await user.keyboard("@rev");
    const mentionList = await screen.findByRole("listbox", {
      name: "Skills and commands",
    });
    expect(
      within(mentionList).getByRole("option", { name: /@reviewer/ }),
    ).toBeInTheDocument();
    expect(
      within(mentionList).queryByRole("option", { name: /@hidden/ }),
    ).toBeNull();
    await user.keyboard("{Enter}");
    expect(composer.textContent).toBe("@reviewer ");
    expect(composer.textContent).not.toContain("@mention:");
  });

  it("opens plugin settings from the session context plugin icon", async () => {
    const user = userEvent.setup();
    const { client } = installPluginHarness([quickPlugin(), disabledPlugin()]);
    renderApp(client);
    const sidebar = await screen.findByRole("complementary", {
      name: /projects/i,
    });
    await waitForPlugins(sidebar);
    await openThread("Auth refactor");

    const contextPanel = screen.getByTestId("session-context-panel");
    await user.click(
      within(contextPanel).getByRole("button", {
        name: "Open Quick Plugin settings",
      }),
    );
    const dialog = await screen.findByRole("dialog", { name: "Settings" });
    expect(
      await within(dialog).findByRole("heading", {
        level: 2,
        name: "Quick Settings",
      }),
    ).toBeInTheDocument();
    expect(screen.queryByTestId("session-context-plugins-popover")).toBeNull();
  });

  it("opens Settings at a plugin category with navigation scope and context", async () => {
    const user = userEvent.setup();
    const { client, invokePluginCommand } = installPluginHarness([
      quickPlugin(),
    ]);
    invokePluginCommand.mockResolvedValue(
      commandResponse({
        toast: null,
        navigation: {
          kind: "open_settings_section",
          section_id: "settings",
          scope: "project",
        },
      }),
    );
    renderApp(client);
    const sidebar = await screen.findByRole("complementary", {
      name: /projects/i,
    });
    await waitForPlugins(sidebar, "1");
    await openThread("Auth refactor");

    const contextPanel = screen.getByTestId("session-context-panel");
    await user.hover(
      within(contextPanel).getByTestId("session-context-plugins"),
    );
    const popover = await screen.findByTestId(
      "session-context-plugins-popover",
    );
    await user.click(
      within(popover).getByRole("button", {
        name: "Open quick settings",
      }),
    );
    await waitFor(() =>
      expect(invokePluginCommand).toHaveBeenCalledWith(
        "acme.quick",
        "open.settings",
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
        name: "Quick Settings",
      }),
    ).toBeInTheDocument();
    expect(
      within(dialog).getByRole("button", { name: "Project" }),
    ).toHaveAttribute("aria-pressed", "true");
  });

  it("clears the tool page and opens a plugin_panel tab for open_panel navigation", async () => {
    const user = userEvent.setup();
    const { client, invokePluginCommand, renderPluginPanel } =
      installPluginHarness([quickPlugin()]);
    invokePluginCommand.mockResolvedValue(
      commandResponse({
        toast: null,
        navigation: {
          kind: "open_panel",
          panel_id: "board",
          scope: "thread",
        },
      }),
    );
    renderApp(client);
    const sidebar = await screen.findByRole("complementary", {
      name: /projects/i,
    });
    await waitForPlugins(sidebar, "1");
    await openThread("Auth refactor");

    await user.click(within(sidebar).getByRole("button", { name: "Plugins" }));
    expect(
      await screen.findByRole("region", { name: "Plugin marketplace" }),
    ).toBeInTheDocument();

    await user.keyboard("{Meta>}k{/Meta}");
    const palette = await screen.findByRole("dialog", {
      name: "Command palette",
    });
    await user.type(
      within(palette).getByRole("combobox", { name: "Search commands" }),
      "open action board",
    );
    await user.keyboard("{Enter}");

    await waitFor(() =>
      expect(
        screen.queryByRole("region", { name: "Plugin marketplace" }),
      ).toBeNull(),
    );
    const workbench = await screen.findByRole("region", {
      name: "Workbench panel",
    });
    expect(
      workbench.querySelector('[data-workbench-tab-kind="plugin_panel"]'),
    ).not.toBeNull();
    expect(
      await within(workbench).findByText("Rendered board panel"),
    ).toBeInTheDocument();
    expect(renderPluginPanel).toHaveBeenCalledWith("acme.quick", "board", {
      thread_id: "thread-1",
      project_id: "proj-1",
      surface: null,
      scope: null,
      locale: "en",
      tab: null,
    });
  });

  it("keeps plugin mentions open when provider extensions are unsupported", async () => {
    const user = userEvent.setup();
    const { client } = installPluginHarness([quickPlugin()]);
    const descriptor = pluginDescriptor();
    client.store.setHostDescriptor(HOST_ID, {
      ...descriptor,
      available_providers: descriptor.available_providers.map((provider) => ({
        ...provider,
        capabilities: {
          ...provider.capabilities,
          supports_agent_extensions: true,
        },
      })),
    });
    const listAgentExtensions = vi.fn(async () => ({
      supported: false,
      extensions: [],
    }));
    Object.assign(client.http, { listAgentExtensions });
    renderApp(client);
    const sidebar = await screen.findByRole("complementary", {
      name: /projects/i,
    });
    await waitForPlugins(sidebar, "1");
    await openThread("Auth refactor");

    const composer = await screen.findByLabelText("Message");
    await user.click(composer);
    await user.keyboard("@rev");
    await waitFor(() => expect(listAgentExtensions).toHaveBeenCalled());
    const mentionList = await screen.findByRole("listbox", {
      name: "Skills and commands",
    });
    expect(
      within(mentionList).getByRole("option", { name: /@reviewer/ }),
    ).toBeInTheDocument();
  });

  it("renders a command-returned dialog with the native component renderer", async () => {
    const user = userEvent.setup();
    const { client, invokePluginCommand } = installPluginHarness([
      quickPlugin(),
    ]);
    invokePluginCommand
      .mockResolvedValueOnce(
        commandResponse({
          toast: { tone: "info", message: "Dialog ready" },
          dialog: {
            id: "quick-dialog",
            title: "Quick dialog",
            description: "Choose an option",
            size: "sm",
            nodes: [
              {
                kind: "text",
                text: "Dialog instructions",
                children: [],
              },
              {
                kind: "button",
                action_id: "quick.confirm",
                label: "Confirm",
                children: [],
              },
            ],
          },
        }),
      )
      .mockResolvedValueOnce(
        commandResponse({
          toast: { tone: "success", message: "Saved" },
          close_dialog: true,
        }),
      );
    renderApp(client);
    const sidebar = await screen.findByRole("complementary", {
      name: /projects/i,
    });
    await waitForPlugins(sidebar, "1");
    await openThread("Auth refactor");

    await user.keyboard("{Meta>}k{/Meta}");
    const palette = await screen.findByRole("dialog", {
      name: "Command palette",
    });
    await user.type(
      within(palette).getByRole("combobox", { name: "Search commands" }),
      "open action board",
    );
    await user.keyboard("{Enter}");

    const dialog = await screen.findByRole("dialog", {
      name: "Quick dialog",
    });
    expect(within(dialog).getByText("Dialog instructions")).toBeInTheDocument();
    expect(screen.getByText("Dialog ready")).toBeInTheDocument();
    await user.click(within(dialog).getByRole("button", { name: "Confirm" }));
    await waitFor(() =>
      expect(screen.queryByRole("dialog", { name: "Quick dialog" })).toBeNull(),
    );
    expect(invokePluginCommand).toHaveBeenLastCalledWith(
      "acme.quick",
      "open.board",
      {
        payload: { action_id: "quick.confirm" },
        project_id: "proj-1",
        thread_id: "thread-1",
        scope: null,
        locale: "en",
      },
    );
    expect(await screen.findByText("Saved")).toBeInTheDocument();
  });

  it("dispatches panel-action navigation from a workbench plugin panel tab", async () => {
    const user = userEvent.setup();
    const {
      client,
      invokePluginCommand,
      invokePluginPanelAction,
      renderPluginPanel,
    } = installPluginHarness([quickPlugin()]);
    renderPluginPanel.mockResolvedValue({
      title: "Action Board",
      nodes: [
        {
          kind: "button",
          action_id: "board.settings",
          label: "Open settings",
          children: [],
        },
      ],
      updated_at: 1,
    });
    invokePluginPanelAction.mockResolvedValue({
      ok: true,
      close_dialog: false,
      nodes: null,
      navigation: {
        kind: "open_settings_section",
        section_id: "settings",
        scope: "project",
      },
    });
    invokePluginCommand.mockResolvedValue(
      commandResponse({
        toast: null,
        navigation: { kind: "open_panel", panel_id: "board" },
      }),
    );
    renderApp(client);
    const sidebar = await screen.findByRole("complementary", {
      name: /projects/i,
    });
    await waitForPlugins(sidebar, "1");
    await openThread("Auth refactor");

    await user.keyboard("{Meta>}k{/Meta}");
    const palette = await screen.findByRole("dialog", {
      name: "Command palette",
    });
    await user.type(
      within(palette).getByRole("combobox", { name: "Search commands" }),
      "open action board",
    );
    await user.keyboard("{Enter}");

    const workspace = await screen.findByRole("region", {
      name: "Workbench panel",
    });
    await user.click(
      await within(workspace).findByRole("button", {
        name: "Open settings",
      }),
    );
    await waitFor(() =>
      expect(invokePluginPanelAction).toHaveBeenCalledWith(
        "acme.quick",
        "board",
        {
          action_id: "board.settings",
          payload: {},
          thread_id: "thread-1",
          project_id: "proj-1",
          surface: null,
          scope: null,
          locale: "en",
          tab: null,
        },
      ),
    );
    const settings = await screen.findByRole("dialog", { name: "Settings" });
    expect(
      await within(settings).findByRole("heading", {
        level: 2,
        name: "Quick Settings",
      }),
    ).toBeInTheDocument();
    expect(
      within(settings).getByRole("button", { name: "Project" }),
    ).toHaveAttribute("aria-pressed", "true");
  });
});
