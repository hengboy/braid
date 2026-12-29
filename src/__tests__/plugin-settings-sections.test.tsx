import type {
  PluginContributions,
  PluginPanelActionRequest,
  PluginPanelActionResponse,
  PluginPanelRenderRequest,
  PluginPanelRenderResponse,
  PluginSettingContribution,
  PluginSettingsResponse,
  PluginSettingsSectionContribution,
  PluginSettingsUpdateRequest,
  PluginSummary,
} from "@braid/protocol-ts";
import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import {
  HostSettingsDialog,
  type HostSettingsDialogProps,
} from "../features/hosts/HostSettingsDialog";
import type {
  PluginPanelClient,
  PluginSettingsClient,
} from "../features/plugins";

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

function setting(
  overrides: Partial<PluginSettingContribution> & {
    key: string;
    title: string;
    type: PluginSettingContribution["type"];
  },
): PluginSettingContribution {
  return {
    enum: [],
    default: null,
    secret: false,
    ...overrides,
  };
}

function section(
  overrides: Partial<PluginSettingsSectionContribution> & {
    id: string;
    title: string;
  },
): PluginSettingsSectionContribution {
  return {
    description: null,
    icon: null,
    order: 500,
    parent_id: null,
    mode: "form",
    panel_id: null,
    setting_keys: [],
    scopes: ["global"],
    keywords: [],
    ...overrides,
  };
}

function plugin(overrides: Partial<PluginSummary> = {}): PluginSummary {
  return {
    qualified_key: "acme.plugin",
    id: "plugin",
    publisher: "acme",
    name: "Plugin",
    description: "Plugin description.",
    version: "1.0.0",
    execution: "declarative",
    status: "active",
    installed: true,
    enabled: true,
    official: false,
    categories: [],
    access_growth: false,
    capabilities: [],
    contributes: contributions(),
    release_notes: [],
    latest_capabilities: [],
    ...overrides,
  };
}

function settingsClient(values: Record<string, unknown> = {}) {
  const getPluginSettings = vi.fn(
    async (key: string): Promise<PluginSettingsResponse> => ({
      qualified_key: key,
      values,
    }),
  );
  const updatePluginSettings = vi.fn(
    async (
      key: string,
      request: PluginSettingsUpdateRequest,
    ): Promise<PluginSettingsResponse> => ({
      qualified_key: key,
      values: request.values,
    }),
  );
  const client: PluginSettingsClient = {
    getPluginSettings,
    updatePluginSettings,
  };
  return { client, getPluginSettings, updatePluginSettings };
}

function panelClient(
  options: {
    title?: string;
    text?: string;
    nodes?: PluginPanelRenderResponse["nodes"];
  } = {},
) {
  const renderPluginPanel = vi.fn(
    async (
      _key: string,
      _panelId: string,
      _request?: PluginPanelRenderRequest,
    ): Promise<PluginPanelRenderResponse> => ({
      title: options.title ?? "Rendered Panel",
      nodes: options.nodes ?? [
        { kind: "text", text: options.text ?? "Panel body", children: [] },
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
      message: "Pong",
      nodes: null,
      close_dialog: false,
    }),
  );
  const client: PluginPanelClient = {
    renderPluginPanel,
    invokePluginPanelAction,
  };
  return { client, renderPluginPanel, invokePluginPanelAction };
}

function renderDialog(props: Partial<HostSettingsDialogProps> = {}) {
  return render(<HostSettingsDialog open onClose={vi.fn()} {...props} />);
}

const BUILTIN_LABELS = [
  "Appearance",
  "Composer",
  "Agent Team",
  "Shortcuts",
  "Notifications",
  "Network",
  "Projects",
  "Providers",
  "Hosts",
  "CLI & Skills",
  "Devices",
  "About & Diagnostics",
];

describe("HostSettingsDialog plugin settings navigation", () => {
  it("groups System and Plugins entries in deterministic order with child indentation", async () => {
    const user = userEvent.setup();
    const alpha = plugin({
      qualified_key: "official.alpha",
      id: "alpha",
      publisher: "official",
      name: "Alpha Plugin",
      description: "Alpha description.",
      official: true,
      contributes: contributions({
        settings: [
          setting({ key: "alpha_field", title: "Alpha field", type: "string" }),
          setting({
            key: "advanced_flag",
            title: "Advanced flag",
            type: "string",
          }),
        ],
        settings_sections: [
          section({ id: "first", title: "Alpha First", order: 10 }),
          section({
            id: "general",
            title: "Alpha General",
            icon: "users",
            order: 20,
          }),
          section({
            id: "advanced",
            title: "Alpha Advanced",
            icon: "not-allowed",
            order: 10,
            parent_id: "general",
            setting_keys: ["advanced_flag"],
          }),
        ],
      }),
    });
    const beta = plugin({
      qualified_key: "acme.beta",
      id: "beta",
      publisher: "acme",
      name: "Beta Plugin",
      description: "Beta description.",
      official: false,
      contributes: contributions({
        settings_sections: [
          section({ id: "top", title: "Beta Top", order: 10 }),
        ],
      }),
    });
    const agent_team = plugin({
      qualified_key: "braid.agent-team",
      id: "agent-team",
      publisher: "braid",
      name: "Agent Team",
      official: true,
      contributes: contributions({
        settings_sections: [
          section({
            id: "agent-team-section",
            title: "Agent Team Dynamic",
            order: 1,
            mode: "panel",
            panel_id: "agent-team-panel",
          }),
        ],
      }),
    });
    const disabled = plugin({
      qualified_key: "acme.disabled",
      id: "disabled",
      publisher: "acme",
      name: "Disabled Plugin",
      enabled: false,
      status: "disabled",
      contributes: contributions({
        settings_sections: [section({ id: "gone", title: "Gone", order: 1 })],
      }),
    });
    const notes = plugin({
      qualified_key: "braid.workspace-notes",
      id: "workspace-notes",
      publisher: "braid",
      name: "Workspace Notes",
      description: "Notes.",
      official: true,
      contributes: contributions({
        settings: [
          setting({ key: "note_style", title: "Note style", type: "string" }),
        ],
      }),
    });
    const { client, getPluginSettings } = settingsClient({
      alpha_field: "a",
      advanced_flag: "b",
      note_style: "plain",
    });
    renderDialog({
      plugins: [alpha, beta, agent_team, disabled, notes],
      pluginSettingsClient: client,
    });

    const nav = screen.getByRole("navigation", {
      name: "Settings categories",
    });
    expect(
      within(nav).getByRole("heading", { level: 3, name: "System" }),
    ).toBeInTheDocument();
    expect(
      within(nav).getByRole("heading", { level: 3, name: "Plugins" }),
    ).toBeInTheDocument();
    const labels = within(nav)
      .getAllByRole("button")
      .map((button) => button.textContent?.trim());
    expect(labels.slice(0, BUILTIN_LABELS.length)).toEqual(BUILTIN_LABELS);
    expect(labels.slice(BUILTIN_LABELS.length)).toEqual([
      "Agent Team Dynamic",
      "Alpha First",
      "Beta Top",
      "Alpha General",
      "Alpha Advanced",
      "Workspace Notes",
    ]);

    const firstButton = within(nav).getByRole("button", {
      name: "Alpha First",
    });
    const advancedButton = within(nav).getByRole("button", {
      name: "Alpha Advanced",
    });
    expect(firstButton).toHaveAttribute("data-plugin-depth", "0");
    expect(firstButton.className).not.toContain("pl-6");
    expect(advancedButton).toHaveAttribute("data-plugin-depth", "1");
    expect(advancedButton.className).toContain("pl-6");
    // Every enabled plugin section, including the Agent Team plugin's,
    // renders generically under Plugins; disabled plugins never render.
    const agentTeamButton = within(nav).getByRole("button", {
      name: "Agent Team Dynamic",
    });
    expect(agentTeamButton).toHaveAttribute("data-plugin-depth", "0");
    expect(
      within(nav).queryByRole("button", { name: "Disabled Plugin" }),
    ).toBeNull();
    expect(within(nav).queryByRole("button", { name: "Gone" })).toBeNull();

    await user.click(advancedButton);
    expect(
      await screen.findByRole("heading", { level: 2, name: "Alpha Advanced" }),
    ).toBeInTheDocument();
    expect(advancedButton).toHaveAttribute("aria-current", "page");
    expect(await screen.findByLabelText("Advanced flag")).toHaveValue("b");
    expect(screen.queryByLabelText("Alpha field")).toBeNull();
    expect(screen.getByText("Alpha description.")).toBeInTheDocument();

    await user.click(
      within(nav).getByRole("button", { name: "Alpha General" }),
    );
    expect(
      await screen.findByRole("heading", { level: 2, name: "Alpha General" }),
    ).toBeInTheDocument();
    expect(await screen.findByLabelText("Alpha field")).toHaveValue("a");
    expect(screen.getByLabelText("Advanced flag")).toHaveValue("b");
    expect(getPluginSettings).toHaveBeenCalledWith("official.alpha");
  });
});

describe("HostSettingsDialog plugin panel sections", () => {
  it("renders a panel section with a scope switcher and forwards context", async () => {
    const user = userEvent.setup();
    const panelPlugin = plugin({
      qualified_key: "acme.panel",
      id: "panel",
      publisher: "acme",
      name: "Panel Plugin",
      description: "Panel plugin description.",
      official: true,
      contributes: contributions({
        settings_sections: [
          section({
            id: "main",
            title: "Panel Settings Section",
            description: "Panel description",
            icon: "terminal",
            order: 1,
            mode: "panel",
            panel_id: "settings-panel",
            scopes: ["global", "project", "thread", "unknown"],
          }),
        ],
      }),
    });
    const { client, renderPluginPanel, invokePluginPanelAction } = panelClient({
      title: "Rendered Panel",
      nodes: [
        {
          kind: "button",
          action_id: "ping",
          label: "Ping",
          children: [],
        },
      ],
    });
    renderDialog({
      plugins: [panelPlugin],
      pluginPanelClient: client,
      initialCategory: "plugin:acme.panel:main",
      initialSettingsContext: {
        projectId: "proj-9",
        threadId: "thread-9",
        scope: "project",
      },
    });

    expect(
      await screen.findByRole("heading", {
        level: 2,
        name: "Panel Settings Section",
      }),
    ).toBeInTheDocument();
    expect(screen.getByText("Panel description")).toBeInTheDocument();
    const globalButton = screen.getByRole("button", { name: "Global" });
    const projectButton = screen.getByRole("button", { name: "Project" });
    const threadButton = screen.getByRole("button", { name: "Thread" });
    expect(projectButton).toHaveAttribute("aria-pressed", "true");
    expect(globalButton).toHaveAttribute("aria-pressed", "false");
    expect(threadButton).toHaveAttribute("aria-pressed", "false");

    await waitFor(() =>
      expect(renderPluginPanel).toHaveBeenCalledWith(
        "acme.panel",
        "settings-panel",
        {
          thread_id: "thread-9",
          project_id: "proj-9",
          surface: "settings_section",
          scope: "project",
          locale: "en",
          tab: null,
        },
      ),
    );
    expect(
      await screen.findByRole("button", { name: "Ping" }),
    ).toBeInTheDocument();

    await user.click(threadButton);
    expect(threadButton).toHaveAttribute("aria-pressed", "true");
    expect(projectButton).toHaveAttribute("aria-pressed", "false");
    await waitFor(() =>
      expect(renderPluginPanel).toHaveBeenLastCalledWith(
        "acme.panel",
        "settings-panel",
        {
          thread_id: "thread-9",
          project_id: "proj-9",
          surface: "settings_section",
          scope: "thread",
          locale: "en",
          tab: null,
        },
      ),
    );

    await user.click(screen.getByRole("button", { name: "Ping" }));
    await waitFor(() =>
      expect(invokePluginPanelAction).toHaveBeenCalledWith(
        "acme.panel",
        "settings-panel",
        {
          action_id: "ping",
          payload: {},
          thread_id: "thread-9",
          project_id: "proj-9",
          surface: "settings_section",
          scope: "thread",
          locale: "en",
          tab: null,
        },
      ),
    );
  });

  it("forwards embedded panel action navigation to the host callback", async () => {
    const user = userEvent.setup();
    const panelPlugin = plugin({
      qualified_key: "acme.panel-nav",
      id: "panel-nav",
      publisher: "acme",
      name: "Panel Nav Plugin",
      official: true,
      contributes: contributions({
        settings_sections: [
          section({
            id: "main",
            title: "Panel Nav Section",
            order: 1,
            mode: "panel",
            panel_id: "nav-panel",
            scopes: ["global", "project", "thread"],
          }),
        ],
      }),
    });
    const { client, invokePluginPanelAction } = panelClient({
      title: "Panel Nav",
      nodes: [
        {
          kind: "button",
          action_id: "nav.open",
          label: "Navigate",
          children: [],
        },
      ],
    });
    invokePluginPanelAction.mockResolvedValueOnce({
      ok: true,
      close_dialog: false,
      nodes: null,
      navigation: {
        kind: "open_settings_section",
        section_id: "main",
        scope: "project",
      },
    });
    const onPluginNavigation = vi.fn();
    renderDialog({
      plugins: [panelPlugin],
      pluginPanelClient: client,
      onPluginNavigation,
      initialCategory: "plugin:acme.panel-nav:main",
      initialSettingsContext: {
        projectId: "proj-9",
        threadId: "thread-9",
        scope: "project",
      },
    });
    await user.click(await screen.findByRole("button", { name: "Navigate" }));
    await waitFor(() =>
      expect(onPluginNavigation).toHaveBeenCalledWith(
        "acme.panel-nav",
        {
          kind: "open_settings_section",
          section_id: "main",
          scope: "project",
        },
        {
          projectId: "proj-9",
          threadId: "thread-9",
          scope: "project",
          tab: null,
        },
      ),
    );
  });

  it("renders hybrid sections with filtered settings and falls back to settings context", async () => {
    const user = userEvent.setup();
    const hybridPlugin = plugin({
      qualified_key: "acme.hybrid",
      id: "hybrid",
      publisher: "acme",
      name: "Hybrid Plugin",
      contributes: contributions({
        settings: [
          setting({ key: "primary", title: "Primary option", type: "string" }),
          setting({
            key: "secondary",
            title: "Secondary option",
            type: "string",
          }),
        ],
        settings_sections: [
          section({
            id: "hybrid",
            title: "Hybrid Section",
            order: 1,
            mode: "hybrid",
            panel_id: "hybrid-panel",
            setting_keys: ["primary"],
            scopes: ["global", "thread"],
          }),
          section({
            id: "form",
            title: "Form Section",
            order: 2,
            mode: "form",
            setting_keys: [],
          }),
        ],
      }),
    });
    const { client: formClient } = settingsClient({
      primary: "one",
      secondary: "two",
    });
    const { client: embedClient, renderPluginPanel } = panelClient({
      title: "Hybrid Panel",
      text: "Hybrid panel body",
    });
    renderDialog({
      plugins: [hybridPlugin],
      pluginSettingsClient: formClient,
      pluginPanelClient: embedClient,
      initialCategory: "plugin:acme.hybrid:hybrid",
      initialSettingsContext: {
        projectId: "proj-c",
        threadId: "thread-c",
      },
    });

    expect(
      await screen.findByRole("heading", { level: 2, name: "Hybrid Section" }),
    ).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Global" })).toHaveAttribute(
      "aria-pressed",
      "true",
    );
    expect(screen.getByRole("button", { name: "Thread" })).toHaveAttribute(
      "aria-pressed",
      "false",
    );
    expect(await screen.findByLabelText("Primary option")).toHaveValue("one");
    expect(screen.queryByLabelText("Secondary option")).toBeNull();
    expect(await screen.findByText("Hybrid panel body")).toBeInTheDocument();
    await waitFor(() =>
      expect(renderPluginPanel).toHaveBeenCalledWith(
        "acme.hybrid",
        "hybrid-panel",
        {
          thread_id: "thread-c",
          project_id: "proj-c",
          surface: "settings_section",
          scope: "global",
          locale: "en",
          tab: null,
        },
      ),
    );

    const nav = screen.getByRole("navigation", {
      name: "Settings categories",
    });
    await user.click(within(nav).getByRole("button", { name: "Form Section" }));
    expect(
      await screen.findByRole("heading", { level: 2, name: "Form Section" }),
    ).toBeInTheDocument();
    expect(await screen.findByLabelText("Primary option")).toBeInTheDocument();
    expect(screen.getByLabelText("Secondary option")).toBeInTheDocument();
  });

  it("shows unavailable notices when panel and settings clients are missing", async () => {
    const hybridPlugin = plugin({
      qualified_key: "acme.unavailable",
      id: "unavailable",
      publisher: "acme",
      name: "Unavailable Plugin",
      contributes: contributions({
        settings: [setting({ key: "one", title: "One", type: "string" })],
        settings_sections: [
          section({
            id: "main",
            title: "Unavailable Section",
            mode: "hybrid",
            panel_id: "missing-panel",
          }),
        ],
      }),
    });
    renderDialog({
      plugins: [hybridPlugin],
      initialCategory: "plugin:acme.unavailable:main",
    });
    expect(
      await screen.findByText("Plugin settings are unavailable on this host."),
    ).toBeInTheDocument();
    expect(
      screen.getByText("Plugin panel is unavailable on this host."),
    ).toBeInTheDocument();
  });
});

describe("HostSettingsDialog plugin hot unplug", () => {
  it("falls back to Appearance when the active plugin section disappears", async () => {
    const notes = plugin({
      qualified_key: "braid.workspace-notes",
      id: "workspace-notes",
      publisher: "braid",
      name: "Workspace Notes",
      official: true,
      contributes: contributions({
        settings: [
          setting({ key: "note_style", title: "Note style", type: "string" }),
        ],
      }),
    });
    const { client } = settingsClient({ note_style: "plain" });
    const view = renderDialog({
      plugins: [notes],
      pluginSettingsClient: client,
      initialCategory: "plugin:braid.workspace-notes",
    });
    expect(
      await screen.findByRole("heading", { level: 2, name: "Workspace Notes" }),
    ).toBeInTheDocument();
    expect(await screen.findByLabelText("Note style")).toHaveValue("plain");

    view.rerender(
      <HostSettingsDialog
        open
        onClose={vi.fn()}
        plugins={[]}
        pluginSettingsClient={client}
        initialCategory="plugin:braid.workspace-notes"
      />,
    );
    expect(
      await screen.findByRole("heading", { level: 2, name: "Appearance" }),
    ).toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: "Workspace Notes" }),
    ).toBeNull();
    expect(
      screen.queryByRole("heading", { level: 3, name: "Plugins" }),
    ).toBeNull();
  });
});
