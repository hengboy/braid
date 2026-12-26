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
    roles: [],
    skills: [],
    ...overrides,
  };
}

function collaborationPlugin(
  overrides: Partial<PluginSummary> = {},
): PluginSummary {
  return {
    qualified_key: "braid.collaboration",
    id: "collaboration",
    publisher: "braid",
    name: "Collaboration",
    description: "Multi-agent thread collaboration.",
    version: "1.0.0",
    latest_version: null,
    previous_version: null,
    execution: "sidecar",
    status: "active",
    installed: true,
    enabled: true,
    official: true,
    categories: ["collaboration"],
    content_hash: "collab-hash",
    consent_fingerprint: "collab-fingerprint",
    access_growth: false,
    capabilities: [
      "thread:read",
      "agent:spawn",
      "role:orchestrate",
      "settings:own",
    ],
    contributes: contributions({
      panels: [
        {
          id: "collab-overview",
          title: "Collaboration overview",
          ui: "components",
          entry: "ui/panel.json",
        },
        {
          id: "collab-settings",
          title: "Collaboration settings",
          ui: "components",
          entry: "ui/panel.json",
        },
      ],
      settings_sections: [
        {
          id: "collaboration",
          title: "Collaboration",
          description:
            "Manage agent roles, model overrides and thread orchestration policies.",
          icon: "users",
          order: 10,
          parent_id: null,
          mode: "panel",
          panel_id: "collab-settings",
          setting_keys: [],
          scopes: ["global", "project", "thread"],
          keywords: [],
        },
      ],
      commands: [
        {
          id: "collaboration.open_roles",
          title: "Collaboration roles...",
          description: "Open the Collaboration settings section.",
          icon: "users",
          surfaces: ["palette", "thread_actions", "session_context"],
          action: {
            kind: "open_settings_section",
            section_id: "collaboration",
            scope: "thread",
          },
        },
      ],
      roles: [
        {
          role_id: "orchestrator",
          display_name: "Orchestrator",
          can_delegate: true,
          max_child_depth: 1,
        },
      ],
    }),
    source: { kind: "catalog", location: "braid.collaboration" },
    release_notes: [],
    latest_capabilities: [],
    ...overrides,
  };
}

function disabledCollaborationPlugin(): PluginSummary {
  return collaborationPlugin({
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
      title: "Collaboration settings",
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

function installCollaborationHarness(plugins: PluginSummary[]) {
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
      title: "Collaboration settings",
      nodes: [
        {
          kind: "text",
          text: `scope:${request?.scope ?? ""}`,
          children: [],
        },
        {
          kind: "text",
          text: "Collab settings panel",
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
  client.http.listProjects.mockResolvedValue([project()]);
  client.http.listThreads.mockResolvedValue([harnessThread()]);
  client.http.listWorkspaces.mockResolvedValue([workspaceFixture()]);
  seedThread(client);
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

describe("Collaboration plugin settings section", () => {
  it("renders Collaboration under the Plugins group and forwards scope and context", async () => {
    const user = userEvent.setup();
    const panel = panelClient();
    render(
      <I18nProvider language="en">
        <HostSettingsDialog
          open
          onClose={vi.fn()}
          plugins={[collaborationPlugin()]}
          pluginPanelClient={panel.client}
          initialSettingsContext={{
            projectId: "proj-1",
            threadId: "thread-1",
            scope: "global",
          }}
        />
      </I18nProvider>,
    );

    const nav = screen.getByRole("navigation", {
      name: "Settings categories",
    });
    expect(
      within(nav).getByRole("heading", { level: 3, name: "Plugins" }),
    ).toBeInTheDocument();
    expect(
      within(nav).queryByRole("button", { name: "Collaboration" }),
    ).not.toBeNull();
    const collaborationButton = within(nav).getByRole("button", {
      name: "Collaboration",
    });
    expect(collaborationButton).toHaveAttribute("data-plugin-depth", "0");

    await user.click(collaborationButton);

    expect(
      await screen.findByRole("heading", { level: 2, name: "Collaboration" }),
    ).toBeInTheDocument();
    expect(collaborationButton).toHaveAttribute("aria-current", "page");
    expect(screen.getByRole("button", { name: "Global" })).toHaveAttribute(
      "aria-pressed",
      "true",
    );
    await waitFor(() =>
      expect(panel.renderPluginPanel).toHaveBeenCalledWith(
        "braid.collaboration",
        "collab-settings",
        {
          thread_id: "thread-1",
          project_id: "proj-1",
          surface: "settings_section",
          scope: "global",
        },
      ),
    );
    expect(await screen.findByText("scope:global")).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "Project" }));
    await waitFor(() =>
      expect(panel.renderPluginPanel).toHaveBeenLastCalledWith(
        "braid.collaboration",
        "collab-settings",
        {
          thread_id: "thread-1",
          project_id: "proj-1",
          surface: "settings_section",
          scope: "project",
        },
      ),
    );
    expect(await screen.findByText("scope:project")).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "Thread" }));
    await waitFor(() =>
      expect(panel.renderPluginPanel).toHaveBeenLastCalledWith(
        "braid.collaboration",
        "collab-settings",
        {
          thread_id: "thread-1",
          project_id: "proj-1",
          surface: "settings_section",
          scope: "thread",
        },
      ),
    );
    expect(await screen.findByText("scope:thread")).toBeInTheDocument();
  });
});

describe("Collaboration plugin hot-plug navigation", () => {
  it("hides and restores the Collaboration settings entry and falls back to Appearance", async () => {
    const user = userEvent.setup();
    const view = render(
      <I18nProvider language="en">
        <HostSettingsDialog
          open
          onClose={vi.fn()}
          plugins={[collaborationPlugin()]}
          initialCategory="plugin:braid.collaboration:collaboration"
        />
      </I18nProvider>,
    );
    expect(
      await screen.findByRole("heading", { level: 2, name: "Collaboration" }),
    ).toBeInTheDocument();
    const nav = screen.getByRole("navigation", {
      name: "Settings categories",
    });
    expect(
      within(nav).getByRole("button", { name: "Collaboration" }),
    ).toBeInTheDocument();

    view.rerender(
      <I18nProvider language="en">
        <HostSettingsDialog
          open
          onClose={vi.fn()}
          plugins={[disabledCollaborationPlugin()]}
          initialCategory="plugin:braid.collaboration:collaboration"
        />
      </I18nProvider>,
    );
    expect(
      await screen.findByRole("heading", { level: 2, name: "Appearance" }),
    ).toBeInTheDocument();
    expect(
      within(
        screen.getByRole("navigation", { name: "Settings categories" }),
      ).queryByRole("button", { name: "Collaboration" }),
    ).toBeNull();

    view.rerender(
      <I18nProvider language="en">
        <HostSettingsDialog
          open
          onClose={vi.fn()}
          plugins={[collaborationPlugin()]}
          initialCategory="plugin:braid.collaboration:collaboration"
        />
      </I18nProvider>,
    );
    const restoredNav = screen.getByRole("navigation", {
      name: "Settings categories",
    });
    const restoredButton = within(restoredNav).getByRole("button", {
      name: "Collaboration",
    });
    await user.click(restoredButton);
    expect(
      await screen.findByRole("heading", { level: 2, name: "Collaboration" }),
    ).toBeInTheDocument();
  });
});

describe("Collaboration plugin command slots", () => {
  it("renders Collaboration roles... on thread actions, session context and palette and invokes the plugin command with thread context", async () => {
    const user = userEvent.setup();
    const { client, invokePluginCommand } = installCollaborationHarness([
      collaborationPlugin(),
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
    const commandButton = await within(
      screen.getByTestId("session-context-plugin-commands"),
    ).findByRole("button", { name: "Collaboration roles..." });
    expect(commandButton).toBeInTheDocument();
    expect(within(contextPanel).getByText("Plugin actions")).toBeVisible();
    await user.click(commandButton);
    await waitFor(() =>
      expect(invokePluginCommand).toHaveBeenCalledWith(
        "braid.collaboration",
        "collaboration.open_roles",
        {
          project_id: "proj-1",
          thread_id: "thread-1",
          scope: null,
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
      await screen.findByRole("menuitem", { name: "Collaboration roles..." }),
    );
    await waitFor(() =>
      expect(invokePluginCommand).toHaveBeenCalledWith(
        "braid.collaboration",
        "collaboration.open_roles",
        {
          project_id: "proj-1",
          thread_id: "thread-1",
          scope: null,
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
      "Collaboration roles",
    );
    await user.keyboard("{Enter}");
    await waitFor(() =>
      expect(invokePluginCommand).toHaveBeenCalledWith(
        "braid.collaboration",
        "collaboration.open_roles",
        {
          project_id: "proj-1",
          thread_id: "thread-1",
          scope: null,
        },
      ),
    );
  });

  it("opens plugin:braid.collaboration:collaboration on Thread scope from declarative navigation", async () => {
    const user = userEvent.setup();
    const { client, invokePluginCommand, renderPluginPanel } =
      installCollaborationHarness([collaborationPlugin()]);
    invokePluginCommand.mockResolvedValue(
      commandResponse({
        navigation: {
          kind: "open_settings_section",
          section_id: "collaboration",
          scope: "thread",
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

    const commandButton = await within(
      screen.getByTestId("session-context-plugin-commands"),
    ).findByRole("button", { name: "Collaboration roles..." });
    await user.click(commandButton);

    await waitFor(() =>
      expect(invokePluginCommand).toHaveBeenCalledWith(
        "braid.collaboration",
        "collaboration.open_roles",
        {
          project_id: "proj-1",
          thread_id: "thread-1",
          scope: null,
        },
      ),
    );
    const dialog = await screen.findByRole("dialog", { name: "Settings" });
    expect(
      await within(dialog).findByRole("heading", {
        level: 2,
        name: "Collaboration",
      }),
    ).toBeInTheDocument();
    const nav = within(dialog).getByRole("navigation", {
      name: "Settings categories",
    });
    expect(
      within(nav).getByRole("button", { name: "Collaboration" }),
    ).toHaveAttribute("aria-current", "page");
    expect(
      within(dialog).getByRole("button", { name: "Thread" }),
    ).toHaveAttribute("aria-pressed", "true");
    await waitFor(() =>
      expect(renderPluginPanel).toHaveBeenCalledWith(
        "braid.collaboration",
        "collab-settings",
        {
          thread_id: "thread-1",
          project_id: "proj-1",
          surface: "settings_section",
          scope: "thread",
        },
      ),
    );
  });
});

describe("Collaboration plugin marketplace Configure", () => {
  it("opens the plugin's primary settings section from Configure", async () => {
    const user = userEvent.setup();
    const { client, renderPluginPanel } = installCollaborationHarness([
      collaborationPlugin(),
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
      name: "Collaboration",
    });
    await user.click(card);
    await user.click(
      await within(marketplace).findByRole("button", { name: "Configure" }),
    );

    const dialog = await screen.findByRole("dialog", { name: "Settings" });
    expect(
      await within(dialog).findByRole("heading", {
        level: 2,
        name: "Collaboration",
      }),
    ).toBeInTheDocument();
    const nav = within(dialog).getByRole("navigation", {
      name: "Settings categories",
    });
    expect(
      within(nav).getByRole("button", { name: "Collaboration" }),
    ).toHaveAttribute("aria-current", "page");
    await waitFor(() =>
      expect(renderPluginPanel).toHaveBeenCalledWith(
        "braid.collaboration",
        "collab-settings",
        {
          thread_id: "thread-1",
          project_id: "proj-1",
          surface: "settings_section",
          scope: "global",
        },
      ),
    );
  });
});
