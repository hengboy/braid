import type {
  AgentTeamRoleProfile,
  AgentTeamRunSummary,
  PluginListResponse,
  PluginPanelActionRequest,
  PluginPanelActionResponse,
  PluginPanelRenderRequest,
  PluginSummary,
  PluginUiTreeNode,
} from "@braid/protocol-ts";
import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { HostSettingsDialog } from "../features/hosts/HostSettingsDialog";
import { AgentTeamRunPanel } from "../features/thread/AgentTeamRunPanel";
import { AgentTeamRunRow } from "../features/thread/AgentTeamRunRow";
import { I18nProvider } from "../lib/i18n";
import { makeHostDescriptor } from "./host-fixtures";
import {
  createFakeClient,
  dispatched,
  HOST_ID,
  thread as harnessThread,
  hostDescriptor,
  openThread,
  project,
  providerSummary,
  renderApp,
  seedThread,
  workspaceFixture,
} from "./support/app-flow-harness";

function contributions(
  overrides: Partial<PluginSummary["contributes"]> = {},
): PluginSummary["contributes"] {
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

function pluginSummary(overrides: Partial<PluginSummary> = {}): PluginSummary {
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
    capabilities: ["thread:read", "agent:spawn"],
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
      settings: [
        {
          key: "auto_feedback_to_lead",
          title: "Auto-feedback results to lead session",
          type: "boolean",
          enum: [],
          default: null,
          secret: false,
        },
      ],
      settings_sections: [
        {
          id: "agent-team",
          title: "Agent Team",
          description: "Manage all Agents, models and collaboration policies.",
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
          id: "agent-team.open_roles",
          title: "Agent Team settings...",
          description: "Manage all Agents, models and collaboration policies.",
          icon: "users",
          surfaces: ["palette", "thread_actions", "session_context"],
          action: {
            kind: "open_settings_section",
            section_id: "agent-team",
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
    source: { kind: "catalog", location: "braid.agent-team" },
    release_notes: [],
    latest_capabilities: [],
    ...overrides,
  };
}

function workspaceNotesPlugin(
  overrides: Partial<PluginSummary> = {},
): PluginSummary {
  return pluginSummary({
    qualified_key: "braid.workspace-notes",
    id: "workspace-notes",
    name: "Workspace Notes",
    description: "Per-workspace notes panel.",
    version: "1.0.0",
    latest_version: "1.1.0",
    execution: "sandboxed-ui",
    content_hash: "notes-hash",
    capabilities: ["workspace:read", "settings:own"],
    categories: ["notes"],
    contributes: contributions({
      panels: [
        {
          id: "notes",
          title: "Workspace Notes",
          ui: "components",
          entry: "ui/panel.json",
        },
      ],
      settings: [
        {
          key: "note_style",
          title: "Note style",
          type: "string",
          enum: [],
          default: null,
          secret: false,
        },
      ],
    }),
    source: { kind: "catalog", location: "braid.workspace-notes" },
    ...overrides,
  });
}

function roleProfile(
  overrides: Partial<AgentTeamRoleProfile> = {},
): AgentTeamRoleProfile {
  return {
    role_id: "scout",
    display_name: "Scout",
    builtin: true,
    provider: "claude",
    model: "claude-model-1",
    reasoning_effort: "high",
    permission_policy: "read_only",
    prefer_heterogeneous: false,
    system_prompt: "Inspect the codebase.",
    updated_at: 1,
    can_delegate: false,
    max_child_depth: 0,
    ...overrides,
  };
}

function orchestrationRoles(): AgentTeamRoleProfile[] {
  return [
    roleProfile({
      role_id: "scout",
      display_name: "Scout",
      system_prompt: "Scout.",
    }),
    roleProfile({
      role_id: "orchestrator",
      display_name: "Orchestrator",
      system_prompt: "Coordinate delegated child roles.",
      can_delegate: true,
      max_child_depth: 1,
    }),
    roleProfile({
      role_id: "implementer",
      display_name: "Implementer",
      permission_policy: "auto_write",
      system_prompt: "Implement.",
    }),
    roleProfile({
      role_id: "reviewer",
      display_name: "Reviewer",
      prefer_heterogeneous: true,
      system_prompt: "Review.",
    }),
  ];
}

function agentTeamRun(
  overrides: Partial<AgentTeamRunSummary> = {},
): AgentTeamRunSummary {
  return {
    run_id: "run-1",
    parent_thread_id: "thread-1",
    parent_turn_id: null,
    trigger_source: "user_mention",
    role_id: "reviewer",
    title: "Review auth flow",
    provider: "claude",
    provider_session_id: null,
    model: "claude-model-1",
    reasoning_effort: "high",
    permission_policy: "isolated_write",
    isolation_mode: "isolated_worktree",
    workspace_id: "ws-child",
    worktree_branch: "braid/agent-team-run-1",
    worktree_merge_state: "pending",
    merge_conflict: null,
    task_packet: {
      goal: "Review the auth flow",
      read_scope: ["src/auth"],
      write_scope: [],
      anchor_refs: [],
      verify_commands: [],
      expected_verdict: "approved",
    },
    status: "completed",
    verdict: "approved",
    result_summary: "Found no blocking issues.",
    error_code: null,
    error_message: null,
    usage: null,
    changed_files: [],
    review_round: 0,
    summarized_to_lead: false,
    item_count: 0,
    last_sequence: 0,
    created_at: 1_700_000_100_000,
    started_at: 1_700_000_110_000,
    finished_at: 1_700_000_200_000,
    parent_run_id: null,
    depth: 0,
    auto_feedback: false,
    ...overrides,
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

function installPluginHarness(initialPlugins?: PluginSummary[]) {
  const client = createFakeClient();
  let revision = 1;
  let plugins = initialPlugins ?? [pluginSummary(), workspaceNotesPlugin()];
  const listPlugins = vi.fn(
    async (): Promise<PluginListResponse> => ({
      revision,
      plugins: plugins.map((plugin) => ({ ...plugin })),
      catalog_sources: ["bundled"],
    }),
  );
  const disablePlugin = vi.fn(async (key: string) => {
    revision += 1;
    let updated = plugins.find((plugin) => plugin.qualified_key === key);
    plugins = plugins.map((plugin) => {
      if (plugin.qualified_key !== key) {
        return plugin;
      }
      updated = { ...plugin, enabled: false, status: "disabled" };
      return updated;
    });
    return {
      revision,
      plugin: updated ?? null,
      message: "Plugin disabled.",
    };
  });
  const enablePlugin = vi.fn(async (key: string) => {
    revision += 1;
    let updated = plugins.find((plugin) => plugin.qualified_key === key);
    plugins = plugins.map((plugin) => {
      if (plugin.qualified_key !== key) {
        return plugin;
      }
      updated = { ...plugin, enabled: true, status: "active" };
      return updated;
    });
    return {
      revision,
      plugin: updated ?? null,
      message: "Plugin enabled.",
    };
  });
  const renderPluginPanel = vi.fn(
    async (
      _key: string,
      _panelId: string,
      _request?: PluginPanelRenderRequest,
    ): Promise<{
      title: string;
      nodes: PluginUiTreeNode[];
      updated_at: number;
    }> =>
      _panelId === "agent-team-settings"
        ? {
            title: "Agent Team settings",
            nodes: [
              {
                kind: "text",
                text: "Agent Team settings panel",
                children: [],
              },
            ],
            updated_at: 1,
          }
        : {
            title: "Workspace Notes",
            nodes: [
              {
                kind: "card",
                label: "Notes",
                children: [
                  {
                    kind: "text",
                    text: "Rendered from plugin tree",
                    children: [],
                  },
                ],
              },
            ],
            updated_at: 1,
          },
  );
  const invokePluginPanelAction = vi.fn(async () => ({
    ok: true,
    message: "Notes updated.",
    nodes: null,
    close_dialog: false,
  }));
  const getPluginSettings = vi.fn(async (key: string) => ({
    qualified_key: key,
    values: { note_style: "plain" },
  }));
  const updatePluginSettings = vi.fn(
    async (key: string, request: { values: unknown }) => ({
      qualified_key: key,
      values: request.values,
    }),
  );
  Object.assign(client.http, {
    listPlugins,
    disablePlugin,
    enablePlugin,
    renderPluginPanel,
    invokePluginPanelAction,
    getPluginSettings,
    updatePluginSettings,
    validatePlugin: vi.fn(),
    installPlugin: vi.fn(),
    updatePlugin: vi.fn(),
    rollbackPlugin: vi.fn(),
    uninstallPlugin: vi.fn(),
    listAgentTeamRoles: vi.fn(async () => orchestrationRoles()),
  });
  const roles = orchestrationRoles();
  Object.assign(client as unknown as Record<string, unknown>, {
    agentTeamRoleList: vi.fn(async () => ({ roles })),
  });
  return {
    client,
    listPlugins,
    disablePlugin,
    enablePlugin,
    renderPluginPanel,
    getPluginSettings,
    updatePluginSettings,
  };
}

beforeEach(() => {
  window.localStorage.clear();
});

describe("plugin hot-plug workbench wiring", () => {
  it("hot-disables and hot-enables Agent Team surfaces without reloading", async () => {
    const user = userEvent.setup();
    const harness = installPluginHarness();
    const { client } = harness;
    client.store.setHostDescriptor(HOST_ID, pluginDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([harnessThread()]);
    client.http.listWorkspaces.mockResolvedValue([workspaceFixture()]);
    seedThread(client);
    client.store.applyEvent(HOST_ID, {
      seq: 40,
      stream_id: HOST_ID,
      event: { type: "agent_team_run_updated", run: agentTeamRun() },
    });

    renderApp(client);
    const sidebar = await screen.findByRole("complementary", {
      name: /projects/i,
    });
    await waitFor(() =>
      expect(
        within(sidebar).getByTestId("plugins-installed-count"),
      ).toHaveTextContent("2"),
    );
    expect(within(sidebar).getByTestId("plugins-update-dot")).toBeVisible();
    const newThreadButton = within(sidebar).getByRole("button", {
      name: "New Thread",
    });
    const pluginsButton = within(sidebar).getByRole("button", {
      name: "Plugins",
    });
    expect(
      newThreadButton.compareDocumentPosition(pluginsButton) &
        Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();

    await openThread("Auth refactor");
    await waitFor(() =>
      expect(
        sidebar.querySelector("[data-agent-team-agent-lines]"),
      ).not.toBeNull(),
    );
    const contextPanel = screen.getByTestId("session-context-panel");
    await user.hover(
      within(contextPanel).getByTestId("session-context-plugins"),
    );
    expect(
      within(
        await screen.findByTestId("session-context-plugins-popover"),
      ).getByRole("button", {
        name: "Agent Team settings...",
      }),
    ).toBeInTheDocument();

    const agentTeamContextButton = document.querySelector(
      '[data-session-context-agent-team-run="run-1"]',
    ) as HTMLElement | null;
    expect(agentTeamContextButton).not.toBeNull();
    await user.click(agentTeamContextButton as HTMLElement);
    const workbench = await screen.findByRole("region", {
      name: "Workbench panel",
    });
    expect(
      workbench.querySelector('[data-workbench-tab-kind="agent_team"]'),
    ).not.toBeNull();

    const workspace = await screen.findByRole("region", {
      name: "Thread workspace",
    });
    await user.click(
      within(workspace).getByRole("button", { name: "Thread actions" }),
    );
    expect(
      await screen.findByRole("menuitem", { name: "Agent Team settings..." }),
    ).toBeInTheDocument();
    await user.keyboard("{Escape}");

    await user.click(pluginsButton);
    const marketplace = await screen.findByRole("region", {
      name: "Plugin marketplace",
    });
    expect(pluginsButton).toHaveAttribute("aria-pressed", "true");
    expect(
      screen.queryByRole("region", { name: "Workbench panel" }),
    ).toBeNull();
    await user.click(
      within(marketplace).getByRole("tab", { name: "Installed" }),
    );

    const toggle = await within(marketplace).findByRole("switch", {
      name: "Toggle Agent Team",
    });
    expect(toggle).toHaveAttribute("aria-checked", "true");
    await user.click(toggle);
    await waitFor(() =>
      expect(toggle).toHaveAttribute("aria-checked", "false"),
    );
    expect(harness.disablePlugin).toHaveBeenCalledWith("braid.agent-team");
    await waitFor(() =>
      expect(harness.listPlugins.mock.calls.length).toBeGreaterThan(1),
    );

    await user.click(
      within(marketplace).getByRole("button", { name: "Back to workspace" }),
    );
    await waitFor(() =>
      expect(
        screen.queryByRole("region", { name: "Plugin marketplace" }),
      ).toBeNull(),
    );
    expect(pluginsButton).toHaveAttribute("aria-pressed", "false");
    // The open agent-team tab closes immediately when the plugin turns off.
    expect(
      screen.queryByRole("region", { name: "Workbench panel" }),
    ).toBeNull();

    await waitFor(() =>
      expect(sidebar.querySelector("[data-agent-team-agent-lines]")).toBeNull(),
    );
    expect(
      document.querySelector('[data-session-context-agent-team-run="run-1"]'),
    ).toBeNull();
    expect(
      screen.queryByRole("button", { name: "Agent Team settings..." }),
    ).toBeNull();
    expect(screen.queryByTestId("session-context-agent-team-slots")).toBeNull();

    const composer = await screen.findByLabelText("Message");
    await user.click(composer);
    await user.keyboard("agent:claude hello");
    expect(
      screen.queryByRole("listbox", { name: "Skills and commands" }),
    ).toBeNull();
    await user.keyboard("{Enter}");
    await waitFor(() =>
      expect(dispatched(client, "message_submit").length).toBeGreaterThan(0),
    );
    expect(dispatched(client, "agent_team_run_spawn")).toHaveLength(0);

    const workspaceAfterDisable = await screen.findByRole("region", {
      name: "Thread workspace",
    });
    await user.click(
      within(workspaceAfterDisable).getByRole("button", {
        name: "Thread actions",
      }),
    );
    expect(
      await screen.findByRole("menuitem", { name: "Rename" }),
    ).toBeInTheDocument();
    expect(
      screen.queryByRole("menuitem", { name: "Agent Team settings..." }),
    ).toBeNull();
    await user.keyboard("{Escape}");

    await user.click(within(sidebar).getByRole("button", { name: "Settings" }));
    const settings = await screen.findByRole("dialog", { name: "Settings" });
    const settingsNav = within(settings).getByRole("navigation", {
      name: "Settings categories",
    });
    expect(
      within(settingsNav).queryByRole("button", { name: "Agent Team" }),
    ).toBeNull();
    await user.click(
      within(settingsNav).getByRole("button", { name: "Workspace Notes" }),
    );
    expect(
      await within(settings).findByLabelText("Note style"),
    ).toBeInTheDocument();
    expect(harness.getPluginSettings).toHaveBeenCalledWith(
      "braid.workspace-notes",
    );
    await user.click(
      within(settings).getByRole("button", { name: "Close settings" }),
    );

    await user.click(pluginsButton);
    const marketplaceAgain = await screen.findByRole("region", {
      name: "Plugin marketplace",
    });
    const notesCard = await within(marketplaceAgain).findByRole("article", {
      name: "Workspace Notes",
    });
    await user.click(notesCard);
    await user.click(
      await within(marketplaceAgain).findByRole("button", {
        name: "Open panel",
      }),
    );
    await waitFor(() =>
      expect(
        screen.queryByRole("region", { name: "Plugin marketplace" }),
      ).toBeNull(),
    );
    const pluginWorkbench = await screen.findByRole("region", {
      name: "Workbench panel",
    });
    expect(
      pluginWorkbench.querySelector('[data-workbench-tab-kind="plugin_panel"]'),
    ).not.toBeNull();
    expect(
      await within(pluginWorkbench).findByText("Rendered from plugin tree"),
    ).toBeInTheDocument();
    expect(harness.renderPluginPanel).toHaveBeenCalledWith(
      "braid.workspace-notes",
      "notes",
      {
        thread_id: "thread-1",
        project_id: "proj-1",
        surface: null,
        scope: null,
        locale: "en",
        tab: null,
      },
    );

    await user.click(pluginsButton);
    const marketplaceFinal = await screen.findByRole("region", {
      name: "Plugin marketplace",
    });
    await user.click(
      within(marketplaceFinal).getByRole("tab", { name: "Installed" }),
    );
    const toggleAgain = await within(marketplaceFinal).findByRole("switch", {
      name: "Toggle Agent Team",
    });
    expect(toggleAgain).toHaveAttribute("aria-checked", "false");
    await user.click(toggleAgain);
    await waitFor(() =>
      expect(toggleAgain).toHaveAttribute("aria-checked", "true"),
    );
    expect(harness.enablePlugin).toHaveBeenCalledWith("braid.agent-team");
    await user.click(
      within(marketplaceFinal).getByRole("button", {
        name: "Back to workspace",
      }),
    );

    await waitFor(() =>
      expect(
        sidebar.querySelector("[data-agent-team-agent-lines]"),
      ).not.toBeNull(),
    );
    const restoredContextPanel = screen.getByTestId("session-context-panel");
    await user.hover(
      within(restoredContextPanel).getByTestId("session-context-plugins"),
    );
    expect(
      within(
        await screen.findByTestId("session-context-plugins-popover"),
      ).getByRole("button", {
        name: "Agent Team settings...",
      }),
    ).toBeInTheDocument();

    const restoredComposer = await screen.findByLabelText("Message");
    await user.click(restoredComposer);
    await user.keyboard("@");
    const mentionList = await screen.findByRole("listbox", {
      name: "Skills and commands",
    });
    const options = within(mentionList).getAllByRole("option");
    expect(options[0]).toHaveTextContent("@role:orchestrator");
    expect(options[0]).toHaveTextContent("Workflow orchestrator");
    expect(
      within(mentionList).getByRole("option", { name: /@role:scout/ }),
    ).toBeInTheDocument();
    expect(
      within(mentionList).getByRole("option", { name: /@role:implementer/ }),
    ).toBeInTheDocument();
    expect(
      within(mentionList).getByRole("option", { name: /@role:reviewer/ }),
    ).toBeInTheDocument();
    expect(
      within(mentionList).queryByRole("option", { name: /@agent:/ }),
    ).toBeNull();
    expect(
      within(mentionList)
        .getByRole("option", { name: /@role:scout/ })
        .querySelector('[data-agent-logo="claude"]'),
    ).not.toBeNull();
    await user.keyboard("{Escape}");

    const restoredWorkspace = await screen.findByRole("region", {
      name: "Thread workspace",
    });
    await user.click(
      within(restoredWorkspace).getByRole("button", {
        name: "Thread actions",
      }),
    );
    expect(
      await screen.findByRole("menuitem", { name: "Agent Team settings..." }),
    ).toBeInTheDocument();
    await user.keyboard("{Escape}");

    await user.click(within(sidebar).getByRole("button", { name: "Settings" }));
    const restoredSettings = await screen.findByRole("dialog", {
      name: "Settings",
    });
    const restoredNav = within(restoredSettings).getByRole("navigation", {
      name: "Settings categories",
    });
    await user.click(
      within(restoredNav).getByRole("button", { name: "Agent Team" }),
    );
    expect(
      await within(restoredSettings).findByRole("heading", {
        level: 2,
        name: "Agent Team",
      }),
    ).toBeInTheDocument();
    await waitFor(() =>
      expect(harness.renderPluginPanel).toHaveBeenLastCalledWith(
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
    expect(
      await within(restoredSettings).findByText("Agent Team settings panel"),
    ).toBeInTheDocument();
    expect(
      within(restoredSettings).queryByRole("button", { name: "Thread" }),
    ).toBeNull();
  });

  it("forwards pluginRevision bumps to an embedded settings plugin panel", async () => {
    let renderCount = 0;
    const renderPluginPanel = vi.fn(
      async (
        _key: string,
        _panelId: string,
        _request?: PluginPanelRenderRequest,
      ) => {
        renderCount += 1;
        return {
          title: "Agent Team settings",
          nodes: [
            {
              kind: "text",
              text: `Agent Team settings panel ${renderCount}`,
              children: [],
            },
          ],
          updated_at: renderCount,
        };
      },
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
    const pluginPanelClient = { renderPluginPanel, invokePluginPanelAction };
    const renderDialog = (pluginRevision: number) => (
      <I18nProvider language="en">
        <HostSettingsDialog
          open
          onClose={vi.fn()}
          initialCategory="plugin:braid.agent-team:agent-team"
          plugins={[pluginSummary()]}
          availableProviders={[providerSummary("claude")]}
          pluginPanelClient={pluginPanelClient}
          pluginRevision={pluginRevision}
        />
      </I18nProvider>
    );

    const view = render(renderDialog(1));
    expect(
      await screen.findByText("Agent Team settings panel 1"),
    ).toBeInTheDocument();
    expect(renderPluginPanel).toHaveBeenCalledTimes(1);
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
    );

    view.rerender(renderDialog(2));
    await waitFor(() => expect(renderPluginPanel).toHaveBeenCalledTimes(2));
    expect(
      await screen.findByText("Agent Team settings panel 2"),
    ).toBeInTheDocument();
  });

  it("switches away from the Agent Team settings section when the plugin deactivates", async () => {
    const view = render(
      <I18nProvider language="en">
        <HostSettingsDialog
          open
          onClose={vi.fn()}
          initialCategory="plugin:braid.agent-team:agent-team"
          plugins={[pluginSummary()]}
          availableProviders={[providerSummary("claude")]}
        />
      </I18nProvider>,
    );
    expect(
      await screen.findByRole("heading", { level: 2, name: "Agent Team" }),
    ).toBeInTheDocument();
    view.rerender(
      <I18nProvider language="en">
        <HostSettingsDialog
          open
          onClose={vi.fn()}
          initialCategory="plugin:braid.agent-team:agent-team"
          plugins={[]}
          descriptor={hostDescriptor()}
        />
      </I18nProvider>,
    );
    expect(
      await screen.findByRole("heading", { level: 2, name: "Appearance" }),
    ).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Agent Team" })).toBeNull();
  });

  it("shows child delegation hierarchy and automatic lead-feedback badges", () => {
    const childRun = agentTeamRun({
      run_id: "run-child",
      title: "Nested review",
      role_id: "reviewer",
      parent_run_id: "run-orchestrator",
      depth: 2,
      summarized_to_lead: true,
      auto_feedback: true,
    });
    const rowView = render(
      <AgentTeamRunRow
        run={childRun}
        onCommand={vi.fn()}
        onOpenTrace={vi.fn()}
      />,
    );
    expect(
      rowView.container.querySelector('[data-agent-team-child-delegation="2"]'),
    ).not.toBeNull();
    expect(rowView.container).toHaveTextContent("Child delegation");
    expect(
      rowView.container.querySelector('[data-agent-team-auto-feedback="true"]'),
    ).toHaveTextContent("Auto-returned to lead");

    const panelView = render(
      <AgentTeamRunPanel
        threadId="thread-1"
        runId="run-child"
        run={childRun}
        items={[]}
        approvals={[]}
        onCommand={vi.fn()}
      />,
    );
    expect(panelView.getByTestId("agent-team-run-panel")).toHaveTextContent(
      "parent: run-orchestrator",
    );
    expect(panelView.getByTestId("agent-team-run-panel")).toHaveTextContent(
      "Auto-returned to lead",
    );
  });

  it("opens Settings at a plugin's primary section from marketplace Configure with thread context", async () => {
    const user = userEvent.setup();
    const panelPlugin = workspaceNotesPlugin({
      qualified_key: "acme.settings-panel",
      id: "settings-panel",
      publisher: "acme",
      name: "Settings Panel",
      description: "Panel settings.",
      official: false,
      status: "active",
      installed: true,
      enabled: true,
      categories: ["notes"],
      contributes: contributions({
        panels: [],
        settings: [],
        settings_sections: [
          {
            id: "main",
            title: "Panel Settings",
            description: "Panel settings page",
            icon: "terminal",
            order: 10,
            parent_id: null,
            mode: "panel",
            panel_id: "settings-panel",
            setting_keys: [],
            scopes: ["global", "project", "thread"],
            keywords: [],
          },
        ],
      }),
    });
    const harness = installPluginHarness([panelPlugin]);
    const { client } = harness;
    client.store.setHostDescriptor(HOST_ID, pluginDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([harnessThread()]);
    client.http.listWorkspaces.mockResolvedValue([workspaceFixture()]);
    seedThread(client);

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
      name: "Settings Panel",
    });
    await user.click(card);
    await user.click(
      await within(marketplace).findByRole("button", { name: "Configure" }),
    );

    const dialog = await screen.findByRole("dialog", { name: "Settings" });
    expect(
      await within(dialog).findByRole("heading", {
        level: 2,
        name: "Panel Settings",
      }),
    ).toBeInTheDocument();
    await waitFor(() =>
      expect(harness.renderPluginPanel).toHaveBeenCalledWith(
        "acme.settings-panel",
        "settings-panel",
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
    await user.click(within(dialog).getByRole("button", { name: "Thread" }));
    await waitFor(() =>
      expect(harness.renderPluginPanel).toHaveBeenLastCalledWith(
        "acme.settings-panel",
        "settings-panel",
        {
          thread_id: "thread-1",
          project_id: "proj-1",
          surface: "settings_section",
          scope: "thread",
          locale: "en",
          tab: null,
        },
      ),
    );
    expect(
      screen.queryByRole("region", { name: "Plugin marketplace" }),
    ).toBeNull();
  });

  it("opens the Agent Team plugin settings section from marketplace Configure for the bundled plugin", async () => {
    const user = userEvent.setup();
    const harness = installPluginHarness();
    const { client } = harness;
    client.store.setHostDescriptor(HOST_ID, pluginDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([harnessThread()]);
    client.http.listWorkspaces.mockResolvedValue([workspaceFixture()]);
    seedThread(client);

    renderApp(client);
    const sidebar = await screen.findByRole("complementary", {
      name: /projects/i,
    });
    await waitFor(() =>
      expect(
        within(sidebar).getByTestId("plugins-installed-count"),
      ).toHaveTextContent("2"),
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
    await waitFor(() =>
      expect(harness.renderPluginPanel).toHaveBeenCalledWith(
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
    expect(
      await within(dialog).findByText("Agent Team settings panel"),
    ).toBeInTheDocument();
  });

  it("closes an open generic plugin_panel tab when its plugin is disabled", async () => {
    const user = userEvent.setup();
    const harness = installPluginHarness();
    const { client } = harness;
    client.store.setHostDescriptor(HOST_ID, pluginDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([harnessThread()]);
    client.http.listWorkspaces.mockResolvedValue([workspaceFixture()]);
    seedThread(client);

    renderApp(client);
    const sidebar = await screen.findByRole("complementary", {
      name: /projects/i,
    });
    await waitFor(() =>
      expect(
        within(sidebar).getByTestId("plugins-installed-count"),
      ).toHaveTextContent("2"),
    );
    await openThread("Auth refactor");

    const pluginsButton = within(sidebar).getByRole("button", {
      name: "Plugins",
    });
    await user.click(pluginsButton);
    const marketplace = await screen.findByRole("region", {
      name: "Plugin marketplace",
    });
    const notesCard = await within(marketplace).findByRole("article", {
      name: "Workspace Notes",
    });
    await user.click(notesCard);
    await user.click(
      await within(marketplace).findByRole("button", { name: "Open panel" }),
    );
    const pluginWorkbench = await screen.findByRole("region", {
      name: "Workbench panel",
    });
    expect(
      pluginWorkbench.querySelector('[data-workbench-tab-kind="plugin_panel"]'),
    ).not.toBeNull();
    expect(
      await within(pluginWorkbench).findByText("Rendered from plugin tree"),
    ).toBeInTheDocument();

    await user.click(pluginsButton);
    const marketplaceAgain = await screen.findByRole("region", {
      name: "Plugin marketplace",
    });
    await user.click(
      within(marketplaceAgain).getByRole("tab", { name: "Installed" }),
    );
    const toggle = await within(marketplaceAgain).findByRole("switch", {
      name: "Toggle Workspace Notes",
    });
    expect(toggle).toHaveAttribute("aria-checked", "true");
    await user.click(toggle);
    await waitFor(() =>
      expect(toggle).toHaveAttribute("aria-checked", "false"),
    );
    await user.click(
      within(marketplaceAgain).getByRole("button", {
        name: "Back to workspace",
      }),
    );
    await waitFor(() =>
      expect(
        screen.queryByRole("region", { name: "Plugin marketplace" }),
      ).toBeNull(),
    );
    // The disabled plugin's generic panel tab is gone, hiding the workbench.
    await waitFor(() =>
      expect(
        screen.queryByRole("region", { name: "Workbench panel" }),
      ).toBeNull(),
    );
  });
});
