import type {
  PluginActionResponse,
  PluginContributions,
  PluginInstallRequest,
  PluginListResponse,
  PluginPanelActionRequest,
  PluginPanelRenderRequest,
  PluginSettingContribution,
  PluginSettingsResponse,
  PluginSettingsUpdateRequest,
  PluginSummary,
  PluginUiTreeNode,
  PluginUpdateRequest,
  PluginValidateRequest,
  PluginValidationReport,
} from "@braid/protocol-ts";
import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import {
  COLLAB_PLUGIN_KEY,
  countAvailablePluginUpdates,
  countInstalledPlugins,
  getActiveDeclarativeSettingsPlugins,
  getActivePluginPanels,
  getPluginSummary,
  isPluginActive,
  isPluginUpdateAvailable,
  PluginComponentsRenderer,
  type PluginMarketplaceClient,
  PluginMarketplacePage,
  PluginPanelView,
  type PluginSettingsClient,
  PluginSettingsForm,
} from "../features/plugins";

function contributions(
  overrides: Partial<PluginContributions> = {},
): PluginContributions {
  return {
    panels: [],
    settings: [],
    composer_mentions: [],
    commands: [],
    mcp_servers: [],
    roles: [],
    ...overrides,
  };
}

function plugin(overrides: Partial<PluginSummary> = {}): PluginSummary {
  const merged: PluginSummary = {
    qualified_key: "braid.collaboration",
    id: "collaboration",
    publisher: "braid",
    name: "Collaboration",
    description: "Multi-agent collaboration.",
    version: "1.0.0",
    latest_version: null,
    previous_version: null,
    execution: "sidecar",
    status: "active",
    installed: true,
    enabled: true,
    official: true,
    categories: ["collaboration"],
    content_hash: "hash-collaboration",
    access_growth: false,
    capabilities: ["thread:read", "thread:wakeup"],
    contributes: contributions(),
    source: { kind: "catalog", location: "braid.collaboration" },
    ...overrides,
  };
  return merged;
}

function actionResponse(
  overrides: Partial<PluginActionResponse> = {},
): PluginActionResponse {
  return {
    revision: 2,
    plugin: plugin(),
    message: "Done.",
    ...overrides,
  };
}

function makeClient(
  overrides: Partial<PluginMarketplaceClient> = {},
  base: PluginSummary = plugin(),
): {
  client: PluginMarketplaceClient;
  list: PluginListResponse;
} {
  const list: PluginListResponse = {
    revision: 1,
    plugins: [base],
    catalog_sources: ["bundled"],
  };
  const client: PluginMarketplaceClient = {
    listPlugins: vi.fn(async () => list),
    validatePlugin: vi.fn(
      async (): Promise<PluginValidationReport> => ({
        valid: true,
        qualified_key: "braid.local",
        version: "1.0.0",
        content_hash: "hash-local",
        execution: "sandboxed-ui",
        checks: [
          { code: "manifest", passed: true, message: "Strict manifest valid." },
        ],
      }),
    ),
    installPlugin: vi.fn(async (request: PluginInstallRequest) =>
      actionResponse({
        plugin: plugin({
          qualified_key: "braid.local",
          id: "local",
          name: "Local Plugin",
          installed: true,
          enabled: true,
          status: "active",
          source: request.source,
        }),
        message: "Plugin installed.",
      }),
    ),
    enablePlugin: vi.fn(async (key: string) =>
      actionResponse({
        plugin: {
          ...base,
          qualified_key: key,
          enabled: true,
          status: "active",
        },
        message: "Plugin enabled.",
      }),
    ),
    disablePlugin: vi.fn(async (key: string) =>
      actionResponse({
        plugin: {
          ...base,
          qualified_key: key,
          enabled: false,
          status: "disabled",
        },
        message: "Plugin disabled.",
      }),
    ),
    updatePlugin: vi.fn(async (key: string, _request?: PluginUpdateRequest) =>
      actionResponse({
        plugin: {
          ...base,
          qualified_key: key,
          version: "1.1.0",
          latest_version: null,
          access_growth: false,
        },
        message: "Plugin updated.",
      }),
    ),
    rollbackPlugin: vi.fn(async (key: string) =>
      actionResponse({
        plugin: {
          ...base,
          qualified_key: key,
          version: "0.9.0",
          previous_version: null,
        },
        message: "Plugin rolled back.",
      }),
    ),
    uninstallPlugin: vi.fn(
      async (key: string, options?: { purgeData?: boolean }) =>
        actionResponse({
          plugin: null,
          message: `Uninstalled ${key} purge=${String(options?.purgeData)}`,
        }),
    ),
    getPluginSettings: vi.fn(async (key: string) => ({
      qualified_key: key,
      values: {},
    })),
    updatePluginSettings: vi.fn(
      async (key: string, request: PluginSettingsUpdateRequest) => ({
        qualified_key: key,
        values: request.values,
      }),
    ),
    ...overrides,
  };
  return { client, list };
}

describe("plugin registry helpers", () => {
  it("derives active plugins, panels, settings plugins and counts", () => {
    const active = plugin({
      qualified_key: COLLAB_PLUGIN_KEY,
      contributes: contributions({
        panels: [
          {
            id: "collab-overview",
            title: "Collaboration",
            ui: "components",
            entry: "ui/panel.json",
          },
        ],
        settings: [
          {
            key: "auto_feedback_to_lead",
            title: "Auto-feedback",
            type: "boolean",
            enum: [],
            default: null,
          },
        ],
      }),
    });
    const disabled = plugin({
      qualified_key: "braid.disabled",
      id: "disabled",
      name: "Disabled",
      installed: true,
      enabled: false,
      contributes: contributions({
        settings: [
          {
            key: "enabled_flag",
            title: "Flag",
            type: "boolean",
            enum: [],
            default: null,
          },
        ],
      }),
    });
    const available = plugin({
      qualified_key: "braid.available",
      id: "available",
      name: "Available",
      installed: false,
      enabled: false,
      status: "available",
    });
    const updatable = plugin({
      qualified_key: "braid.updatable",
      id: "updatable",
      name: "Updatable",
      latest_version: "2.0.0",
    });
    const plugins = [active, disabled, available, updatable];

    expect(isPluginActive(plugins, COLLAB_PLUGIN_KEY)).toBe(true);
    expect(isPluginActive(plugins, "braid.disabled")).toBe(false);
    expect(isPluginActive(plugins, "braid.available")).toBe(false);
    expect(isPluginActive(plugins, "braid.missing", false)).toBe(true);
    expect(isPluginActive(plugins, "braid.missing", true)).toBe(false);
    expect(getPluginSummary(plugins, "braid.available")?.name).toBe(
      "Available",
    );

    const panels = getActivePluginPanels(plugins);
    expect(panels).toHaveLength(1);
    expect(panels[0]?.plugin.qualified_key).toBe(COLLAB_PLUGIN_KEY);
    expect(panels[0]?.panel.id).toBe("collab-overview");
    expect(
      getActiveDeclarativeSettingsPlugins(plugins).map(
        (item) => item.qualified_key,
      ),
    ).toEqual([COLLAB_PLUGIN_KEY]);
    expect(isPluginUpdateAvailable(updatable)).toBe(true);
    expect(countAvailablePluginUpdates(plugins)).toBe(1);
    expect(countInstalledPlugins(plugins)).toBe(3);
  });
});

describe("PluginMarketplacePage", () => {
  it("filters with the four tabs, searches, selects details and opens panels", async () => {
    const user = userEvent.setup();
    const collabPanels = [
      {
        id: "collab-overview",
        title: "Collaboration",
        ui: "components" as const,
        entry: "ui/panel.json",
      },
    ];
    const collab = plugin({
      qualified_key: COLLAB_PLUGIN_KEY,
      contributes: contributions({ panels: collabPanels }),
      manifest: {
        schema: "braid-plugin",
        id: "collaboration",
        publisher: "braid",
        name: "Collaboration",
        version: "1.0.0",
        description: "Multi-agent collaboration.",
        execution: "sidecar",
        engines: { braid: ">=0.9.0" },
        main: "bin/collab-sidecar.mjs",
        capabilities: ["thread:read"],
        contributes: contributions({ panels: collabPanels }),
      },
    });
    const prompts = plugin({
      qualified_key: "braid.quick-prompts",
      id: "quick-prompts",
      name: "Quick Prompts",
      description: "Reusable prompt presets.",
      official: false,
      latest_version: "1.1.0",
      categories: ["productivity"],
    });
    const notes = plugin({
      qualified_key: "braid.workspace-notes",
      id: "workspace-notes",
      name: "Workspace Notes",
      description: "Markdown notes for each project.",
      installed: false,
      enabled: false,
      status: "available",
      categories: ["notes"],
    });
    const { client } = makeClient({
      listPlugins: vi.fn(
        async (): Promise<PluginListResponse> => ({
          revision: 1,
          plugins: [collab, prompts, notes],
          catalog_sources: ["bundled"],
        }),
      ),
    });
    const onOpenPanel = vi.fn();
    render(
      <PluginMarketplacePage
        client={client}
        onOpenPanel={onOpenPanel}
        onBack={vi.fn()}
      />,
    );

    await screen.findByRole("article", { name: "Quick Prompts" });
    const cardNames = () =>
      screen
        .getAllByRole("article")
        .map((card) => card.getAttribute("aria-label"));
    expect(cardNames()).toEqual([
      "Collaboration",
      "Quick Prompts",
      "Workspace Notes",
    ]);

    await user.click(screen.getByRole("tab", { name: /Installed/ }));
    expect(cardNames()).toEqual(["Collaboration", "Quick Prompts"]);
    await user.click(screen.getByRole("tab", { name: /Not installed/ }));
    expect(cardNames()).toEqual(["Workspace Notes"]);
    await user.click(screen.getByRole("tab", { name: /Updates/ }));
    expect(cardNames()).toEqual(["Quick Prompts"]);
    await user.click(screen.getByRole("tab", { name: /All/ }));

    const search = screen.getByRole("textbox", { name: "Search plugins" });
    await user.type(search, "workspace");
    expect(cardNames()).toEqual(["Workspace Notes"]);
    await user.clear(search);

    // Detail metadata and callback for a contributed panel.
    const detail = screen.getByRole("complementary");
    expect(within(detail).getByText("braid.collaboration")).toBeInTheDocument();
    expect(within(detail).getByText("hash-collaboration")).toBeInTheDocument();
    expect(within(detail).getByText(">=0.9.0")).toBeInTheDocument();
    await user.click(
      within(detail).getByRole("button", { name: "Open panel" }),
    );
    expect(onOpenPanel).toHaveBeenCalledWith(
      expect.objectContaining({ qualified_key: COLLAB_PLUGIN_KEY }),
      expect.objectContaining({ id: "collab-overview" }),
    );
  });

  it("renders loading, empty, error with retry and read-only states", async () => {
    const user = userEvent.setup();
    const { client, list } = makeClient();
    const plugins = list.plugins;

    const loadingView = render(
      <PluginMarketplacePage
        client={client}
        plugins={plugins}
        loading
        error={null}
      />,
    );
    expect(
      screen.getByRole("status", { name: "Loading plugins" }),
    ).toBeInTheDocument();
    loadingView.unmount();

    const emptyView = render(
      <PluginMarketplacePage
        client={client}
        plugins={[]}
        loading={false}
        error={null}
      />,
    );
    expect(screen.getByText("No plugins available.")).toBeInTheDocument();
    emptyView.unmount();

    let fail = true;
    const retryClient = makeClient({
      listPlugins: vi.fn(async (): Promise<PluginListResponse> => {
        if (fail) {
          fail = false;
          throw new Error("Host unavailable");
        }
        return list;
      }),
    }).client;
    const errorView = render(<PluginMarketplacePage client={retryClient} />);
    expect(await screen.findByText("Host unavailable")).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Retry" }));
    expect(
      await screen.findByRole("article", { name: "Collaboration" }),
    ).toBeInTheDocument();
    expect(retryClient.listPlugins).toHaveBeenCalledTimes(2);
    errorView.unmount();

    render(
      <PluginMarketplacePage
        client={client}
        plugins={[plugin({ contributes: contributions() })]}
        loading={false}
        error={null}
        readOnly
      />,
    );
    expect(
      screen.getByText(/Read-only: plugin changes are disabled/),
    ).toBeInTheDocument();
    expect(
      screen.getByRole("button", { name: "Install / Validate Local Path" }),
    ).toBeDisabled();
    expect(
      screen.getByRole("switch", { name: "Toggle Collaboration" }),
    ).toBeDisabled();
    const detail = screen.getByRole("complementary");
    expect(
      within(detail).getByRole("button", { name: "Disable" }),
    ).toBeDisabled();
    expect(
      within(detail).getByRole("button", { name: "Uninstall" }),
    ).toBeDisabled();
  });

  it("blocks invalid local packages and hot-installs validated packages", async () => {
    const user = userEvent.setup();
    const invalidReport: PluginValidationReport = {
      valid: false,
      qualified_key: "braid.local",
      version: "1.0.0",
      content_hash: "hash-local",
      execution: "sandboxed-ui",
      checks: [
        { code: "manifest", passed: true, message: "Strict manifest valid." },
        {
          code: "engine",
          passed: false,
          message: "Engine range is incompatible with this host.",
        },
      ],
    };
    const validReport: PluginValidationReport = {
      valid: true,
      qualified_key: "braid.local",
      version: "1.0.0",
      content_hash: "hash-local",
      execution: "sandboxed-ui",
      checks: [
        { code: "manifest", passed: true, message: "Strict manifest valid." },
        { code: "engine", passed: true, message: "Engine range compatible." },
      ],
    };
    const validatePlugin = vi
      .fn<(request: PluginValidateRequest) => Promise<PluginValidationReport>>()
      .mockResolvedValueOnce(invalidReport)
      .mockResolvedValueOnce(validReport);
    const { client } = makeClient({ validatePlugin });
    render(<PluginMarketplacePage client={client} />);

    await screen.findByRole("article", { name: "Collaboration" });
    await user.click(
      screen.getByRole("button", { name: "Install / Validate Local Path" }),
    );
    const dialog = await screen.findByRole("dialog");
    const pathInput = within(dialog).getByLabelText(
      "Local plugin directory path",
    );
    await user.type(pathInput, "/plugins/local");
    await user.click(within(dialog).getByRole("button", { name: "Validate" }));

    expect(
      await within(dialog).findByText("Validation failed — install blocked"),
    ).toBeInTheDocument();
    expect(
      within(dialog).getByText("Engine range is incompatible with this host."),
    ).toBeInTheDocument();
    expect(within(dialog).getByLabelText("Passed")).toBeInTheDocument();
    expect(within(dialog).getByLabelText("Failed")).toBeInTheDocument();
    expect(
      within(dialog).getByRole("button", { name: "Install" }),
    ).toBeDisabled();
    expect(client.installPlugin).not.toHaveBeenCalled();

    await user.click(within(dialog).getByRole("button", { name: "Validate" }));
    expect(
      await within(dialog).findByText("Validation passed"),
    ).toBeInTheDocument();
    const installButton = within(dialog).getByRole("button", {
      name: "Install",
    });
    expect(installButton).not.toBeDisabled();
    await user.click(installButton);

    await waitFor(() =>
      expect(client.installPlugin).toHaveBeenCalledWith({
        source: { kind: "local-path", location: "/plugins/local" },
        approve_access_growth: false,
      }),
    );
    expect(validatePlugin).toHaveBeenCalledWith({ path: "/plugins/local" });
    expect(
      await screen.findByRole("article", { name: "Local Plugin" }),
    ).toBeInTheDocument();
  });

  it("hot-toggles, rolls back, uninstalls with purge and reflects updates", async () => {
    const user = userEvent.setup();
    const quick = plugin({
      qualified_key: "braid.quick-prompts",
      id: "quick-prompts",
      name: "Quick Prompts",
      latest_version: "1.1.0",
      previous_version: "0.9.0",
      contributes: contributions({
        panels: [
          {
            id: "quick-panel",
            title: "Quick Prompts",
            ui: "components",
            entry: "ui/panel.json",
          },
        ],
      }),
    });
    const { client } = makeClient(
      {
        listPlugins: vi.fn(
          async (): Promise<PluginListResponse> => ({
            revision: 1,
            plugins: [quick],
            catalog_sources: ["bundled"],
          }),
        ),
      },
      quick,
    );
    const onOpenPanel = vi.fn();
    render(<PluginMarketplacePage client={client} onOpenPanel={onOpenPanel} />);
    await screen.findByRole("article", { name: "Quick Prompts" });

    const toggle = screen.getByRole("switch", {
      name: "Toggle Quick Prompts",
    });
    expect(toggle).toHaveAttribute("aria-checked", "true");
    await user.click(toggle);
    await waitFor(() =>
      expect(client.disablePlugin).toHaveBeenCalledWith("braid.quick-prompts"),
    );
    await waitFor(() =>
      expect(
        screen.getByRole("switch", { name: "Toggle Quick Prompts" }),
      ).toHaveAttribute("aria-checked", "false"),
    );
    await user.click(
      screen.getByRole("switch", { name: "Toggle Quick Prompts" }),
    );
    await waitFor(() =>
      expect(client.enablePlugin).toHaveBeenCalledWith("braid.quick-prompts"),
    );
    await waitFor(() =>
      expect(
        screen.getByRole("switch", { name: "Toggle Quick Prompts" }),
      ).toHaveAttribute("aria-checked", "true"),
    );

    const detail = screen.getByRole("complementary");
    await user.click(
      within(detail).getByRole("button", { name: "Open panel" }),
    );
    expect(onOpenPanel).toHaveBeenCalledWith(
      expect.objectContaining({ qualified_key: "braid.quick-prompts" }),
      expect.objectContaining({ id: "quick-panel" }),
    );

    await user.click(within(detail).getByRole("button", { name: "Rollback" }));
    await waitFor(() =>
      expect(client.rollbackPlugin).toHaveBeenCalledWith("braid.quick-prompts"),
    );

    await user.click(
      screen.getByRole("checkbox", {
        name: "Purge plugin data on uninstall",
      }),
    );
    await user.click(within(detail).getByRole("button", { name: "Uninstall" }));
    await waitFor(() =>
      expect(client.uninstallPlugin).toHaveBeenCalledWith(
        "braid.quick-prompts",
        { purgeData: true },
      ),
    );
    expect(
      await screen.findByText("No plugins available."),
    ).toBeInTheDocument();
  });

  it("requires confirmation for access growth before updating", async () => {
    const user = userEvent.setup();
    const grown = plugin({
      qualified_key: "braid.quick-prompts",
      id: "quick-prompts",
      name: "Quick Prompts",
      latest_version: "1.1.0",
      access_growth: true,
    });
    const { client } = makeClient(
      {
        listPlugins: vi.fn(
          async (): Promise<PluginListResponse> => ({
            revision: 1,
            plugins: [grown],
            catalog_sources: ["bundled"],
          }),
        ),
      },
      grown,
    );
    render(<PluginMarketplacePage client={client} />);
    await screen.findByRole("article", { name: "Quick Prompts" });
    const detail = screen.getByRole("complementary");
    await user.click(within(detail).getByRole("button", { name: "Update" }));
    expect(client.updatePlugin).not.toHaveBeenCalled();
    expect(
      await within(detail).findByText(
        "Permission growth requires confirmation",
      ),
    ).toBeInTheDocument();
    await user.click(
      within(detail).getByRole("button", { name: "Confirm update" }),
    );
    await waitFor(() =>
      expect(client.updatePlugin).toHaveBeenCalledWith("braid.quick-prompts", {
        approve_access_growth: true,
      }),
    );
  });

  it("confirms again when an update response reports access growth", async () => {
    const user = userEvent.setup();
    const base = plugin({
      qualified_key: "braid.quick-prompts",
      id: "quick-prompts",
      name: "Quick Prompts",
      latest_version: "1.1.0",
      access_growth: false,
    });
    const updatePlugin = vi
      .fn()
      .mockResolvedValueOnce(
        actionResponse({
          plugin: plugin({ ...base, access_growth: true }),
          message: "Permission review required.",
        }),
      )
      .mockResolvedValueOnce(
        actionResponse({
          plugin: plugin({
            ...base,
            version: "1.1.0",
            latest_version: null,
            access_growth: false,
          }),
          message: "Plugin updated.",
        }),
      );
    const { client } = makeClient({
      listPlugins: vi.fn(
        async (): Promise<PluginListResponse> => ({
          revision: 1,
          plugins: [base],
          catalog_sources: ["bundled"],
        }),
      ),
      updatePlugin,
    });
    render(<PluginMarketplacePage client={client} />);
    await screen.findByRole("article", { name: "Quick Prompts" });
    const detail = screen.getByRole("complementary");
    await user.click(within(detail).getByRole("button", { name: "Update" }));
    await waitFor(() =>
      expect(updatePlugin).toHaveBeenCalledWith("braid.quick-prompts", {
        approve_access_growth: false,
      }),
    );
    expect(
      await within(detail).findByText(
        "Permission growth requires confirmation",
      ),
    ).toBeInTheDocument();
    await user.click(
      within(detail).getByRole("button", { name: "Confirm update" }),
    );
    await waitFor(() =>
      expect(updatePlugin).toHaveBeenCalledWith("braid.quick-prompts", {
        approve_access_growth: true,
      }),
    );
    expect(updatePlugin).toHaveBeenCalledTimes(2);
  });
});

describe("PluginComponentsRenderer", () => {
  it("renders every declarative node kind and dispatches input-backed actions", async () => {
    const user = userEvent.setup();
    const onAction = vi.fn(async () => undefined);
    const nodes: PluginUiTreeNode[] = [
      {
        kind: "stack",
        children: [
          {
            kind: "card",
            label: "Overview",
            children: [
              {
                kind: "text",
                text: "Everything is connected.",
                children: [],
              },
              {
                kind: "row",
                children: [
                  {
                    kind: "badge",
                    tone: "success",
                    text: "Healthy",
                    children: [],
                  },
                  {
                    kind: "badge",
                    tone: "danger",
                    text: "Degraded",
                    children: [],
                  },
                ],
              },
              {
                kind: "kv",
                label: "Runs",
                value: "3",
                children: [],
              },
              {
                kind: "callout",
                tone: "warning",
                text: "Review pending roles.",
                children: [],
              },
              {
                kind: "code",
                text: "const enabled = true;",
                children: [],
              },
              {
                kind: "list",
                children: [
                  { kind: "text", text: "First item", children: [] },
                  { kind: "text", text: "Second item", children: [] },
                ],
              },
              {
                kind: "input",
                id: "recipient",
                label: "Recipient",
                placeholder: "agent name",
                children: [],
              },
              {
                kind: "button",
                action_id: "send",
                label: "Send",
                children: [],
              },
            ],
          },
        ],
      },
    ];
    render(<PluginComponentsRenderer nodes={nodes} onAction={onAction} />);

    expect(screen.getByText("Overview")).toBeInTheDocument();
    expect(screen.getByText("Everything is connected.")).toBeInTheDocument();
    expect(screen.getByText("Healthy")).toBeInTheDocument();
    expect(screen.getByText("Degraded")).toBeInTheDocument();
    expect(screen.getByText("Runs")).toBeInTheDocument();
    expect(screen.getByText("3")).toBeInTheDocument();
    expect(screen.getByText("Review pending roles.")).toBeInTheDocument();
    expect(screen.getByText("const enabled = true;")).toBeInTheDocument();
    expect(screen.getByText("First item")).toBeInTheDocument();

    await user.type(screen.getByLabelText("Recipient"), "lead");
    await user.click(screen.getByRole("button", { name: "Send" }));
    expect(onAction).toHaveBeenCalledWith("send", { recipient: "lead" });
  });
});

describe("PluginPanelView", () => {
  it("renders a panel tree and folds action responses back into the view", async () => {
    const user = userEvent.setup();
    const renderPluginPanel = vi.fn(
      async (
        _key: string,
        _panelId: string,
        _request?: PluginPanelRenderRequest,
      ) => ({
        title: "Collaboration",
        nodes: [
          { kind: "text", text: "Panel body", children: [] },
          {
            kind: "button",
            action_id: "ping",
            label: "Ping",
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
      ) => ({
        ok: true,
        message: "Pong",
        nodes: [{ kind: "text", text: "Refreshed body", children: [] }],
      }),
    );
    render(
      <PluginPanelView
        client={{ renderPluginPanel, invokePluginPanelAction }}
        pluginKey={COLLAB_PLUGIN_KEY}
        panelId="collab-overview"
      />,
    );

    expect(await screen.findByText("Panel body")).toBeInTheDocument();
    expect(renderPluginPanel).toHaveBeenCalledWith(
      COLLAB_PLUGIN_KEY,
      "collab-overview",
      { thread_id: null, project_id: null },
    );
    await user.click(screen.getByRole("button", { name: "Ping" }));
    await waitFor(() =>
      expect(invokePluginPanelAction).toHaveBeenCalledWith(
        COLLAB_PLUGIN_KEY,
        "collab-overview",
        {
          action_id: "ping",
          payload: {},
          thread_id: null,
          project_id: null,
        },
      ),
    );
    expect(await screen.findByText("Refreshed body")).toBeInTheDocument();
    expect(screen.getByText("Pong")).toBeInTheDocument();
  });
});

describe("PluginSettingsForm", () => {
  it("loads declarative values and saves typed settings", async () => {
    const user = userEvent.setup();
    const settings: PluginSettingContribution[] = [
      {
        key: "auto_feedback_to_lead",
        title: "Auto feedback",
        description: "Return child results to the lead session.",
        type: "boolean",
        enum: [],
        default: null,
      },
      {
        key: "mode",
        title: "Mode",
        type: "string",
        enum: ["fast", "slow"],
        default: null,
      },
      {
        key: "retries",
        title: "Retries",
        type: "integer",
        enum: [],
        default: null,
      },
    ];
    const getPluginSettings = vi.fn(
      async (key: string): Promise<PluginSettingsResponse> => ({
        qualified_key: key,
        values: {
          auto_feedback_to_lead: true,
          mode: "fast",
          retries: 2,
        },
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
    render(
      <PluginSettingsForm
        client={client}
        pluginKey={COLLAB_PLUGIN_KEY}
        settings={settings}
      />,
    );

    const checkbox = await screen.findByRole("checkbox", {
      name: "Auto feedback",
    });
    expect(checkbox).toBeChecked();
    expect(screen.getByRole("combobox", { name: "Mode" })).toHaveValue("fast");
    await user.click(checkbox);
    await user.selectOptions(
      screen.getByRole("combobox", { name: "Mode" }),
      "slow",
    );
    const retries = screen.getByRole("spinbutton", { name: "Retries" });
    await user.clear(retries);
    await user.type(retries, "5");
    await user.click(screen.getByRole("button", { name: "Save settings" }));

    await waitFor(() =>
      expect(updatePluginSettings).toHaveBeenCalledWith(COLLAB_PLUGIN_KEY, {
        values: {
          auto_feedback_to_lead: false,
          mode: "slow",
          retries: 5,
        },
      }),
    );
    expect(await screen.findByText("Settings saved.")).toBeInTheDocument();
  });
});
