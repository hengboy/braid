import type {
  PluginActionResponse,
  PluginContributions,
  PluginInstallRequest,
  PluginListResponse,
  PluginPanelActionRequest,
  PluginPanelActionResponse,
  PluginPanelRenderRequest,
  PluginSettingContribution,
  PluginSettingsResponse,
  PluginSettingsSectionContribution,
  PluginSettingsUpdateRequest,
  PluginSummary,
  PluginUiTreeNode,
  PluginUpdateRequest,
  PluginValidateRequest,
  PluginValidationReport,
} from "@braid/protocol-ts";
import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { Blocks, Users } from "lucide-react";
import { describe, expect, it, vi } from "vitest";
import {
  countAvailablePluginUpdates,
  countInstalledPlugins,
  flattenPluginSettingsEntries,
  getActiveDeclarativeSettingsPlugins,
  getActivePluginPanels,
  getActivePluginSettingsEntries,
  getPluginPrimarySettingsCategory,
  getPluginSectionIcon,
  getPluginSettingsCategoryEntries,
  getPluginSummary,
  isPluginActive,
  isPluginUpdateAvailable,
  normalizePluginSettingScopes,
  PLUGIN_ICON_MAP,
  PLUGIN_ICON_TOKENS,
  PluginComponentsRenderer,
  type PluginMarketplaceClient,
  PluginMarketplacePage,
  PluginPanelView,
  type PluginSettingsClient,
  PluginSettingsForm,
  pluginHasSettingsPage,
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
    latest_content_hash: null,
    access_growth: false,
    capabilities: ["thread:read", "thread:wakeup"],
    contributes: contributions(),
    source: { kind: "catalog", location: "braid.collaboration" },
    ...overrides,
  };
  return merged;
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

function settingsSection(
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
      qualified_key: "braid.collaboration",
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
            secret: false,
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
            secret: false,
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

    expect(isPluginActive(plugins, "braid.collaboration")).toBe(true);
    expect(isPluginActive(plugins, "braid.disabled")).toBe(false);
    expect(isPluginActive(plugins, "braid.available")).toBe(false);
    expect(isPluginActive(plugins, "braid.missing", false)).toBe(true);
    expect(isPluginActive(plugins, "braid.missing", true)).toBe(false);
    expect(getPluginSummary(plugins, "braid.available")?.name).toBe(
      "Available",
    );

    const panels = getActivePluginPanels(plugins);
    expect(panels).toHaveLength(1);
    expect(panels[0]?.plugin.qualified_key).toBe("braid.collaboration");
    expect(panels[0]?.panel.id).toBe("collab-overview");
    expect(
      getActiveDeclarativeSettingsPlugins(plugins).map(
        (item) => item.qualified_key,
      ),
    ).toEqual(["braid.collaboration"]);
    expect(isPluginUpdateAvailable(updatable)).toBe(true);
    expect(countAvailablePluginUpdates(plugins)).toBe(1);
    expect(countInstalledPlugins(plugins)).toBe(3);
  });

  it("detects same-version content hash drift as an available update", () => {
    const drift = plugin({
      qualified_key: "braid.drift",
      id: "drift",
      version: "1.0.0",
      latest_version: "1.0.0",
      content_hash: "hash-old",
      latest_content_hash: "hash-new",
    });
    const sameHash = plugin({
      qualified_key: "braid.same",
      id: "same",
      version: "1.0.0",
      latest_version: "1.0.0",
      content_hash: "hash-same",
      latest_content_hash: "hash-same",
    });
    const sameHashNoLatest = plugin({
      qualified_key: "braid.same-null",
      id: "same-null",
      version: "1.0.0",
      latest_version: null,
      content_hash: "hash-same",
      latest_content_hash: "hash-same",
    });
    const sameHashNoHash = plugin({
      qualified_key: "braid.same-empty",
      id: "same-empty",
      version: "1.0.0",
      latest_version: null,
      content_hash: "",
      latest_content_hash: "hash-new",
    });
    const versionBump = plugin({
      qualified_key: "braid.bump",
      id: "bump",
      version: "1.0.0",
      latest_version: "1.1.0",
      content_hash: "hash-old",
      latest_content_hash: "hash-new",
    });
    const uninstalled = plugin({
      qualified_key: "braid.available",
      id: "available",
      installed: false,
      enabled: false,
      status: "available",
      version: "1.0.0",
      latest_version: null,
      content_hash: "hash-old",
      latest_content_hash: "hash-new",
    });

    expect(isPluginUpdateAvailable(drift)).toBe(true);
    expect(isPluginUpdateAvailable(sameHash)).toBe(false);
    expect(isPluginUpdateAvailable(sameHashNoLatest)).toBe(false);
    expect(isPluginUpdateAvailable(sameHashNoHash)).toBe(false);
    expect(isPluginUpdateAvailable(versionBump)).toBe(true);
    expect(isPluginUpdateAvailable(uninstalled)).toBe(false);
    expect(
      countAvailablePluginUpdates([
        drift,
        sameHash,
        sameHashNoLatest,
        sameHashNoHash,
        versionBump,
        uninstalled,
      ]),
    ).toBe(2);
  });
});

describe("plugin settings icon whitelist", () => {
  it("maps the 24 controlled tokens and falls back to Blocks", () => {
    expect(PLUGIN_ICON_TOKENS).toHaveLength(24);
    expect(new Set(PLUGIN_ICON_TOKENS).size).toBe(24);
    for (const token of PLUGIN_ICON_TOKENS) {
      const Icon = getPluginSectionIcon(token);
      expect(Icon).toBe(PLUGIN_ICON_MAP[token]);
      expect(Icon).toBeTruthy();
    }
    expect(getPluginSectionIcon("users")).toBe(Users);
    expect(getPluginSectionIcon("blocks")).toBe(Blocks);
    expect(getPluginSectionIcon("https://evil.example/icon.svg")).toBe(Blocks);
    expect(getPluginSectionIcon("<svg></svg>")).toBe(Blocks);
    expect(getPluginSectionIcon("toString")).toBe(Blocks);
    expect(getPluginSectionIcon(null)).toBe(Blocks);
    expect(getPluginSectionIcon(undefined)).toBe(Blocks);
  });
});

describe("plugin settings section registry", () => {
  it("synthesizes a default form entry for settings-only plugins", () => {
    const notes = plugin({
      qualified_key: "braid.workspace-notes",
      name: "Workspace Notes",
      description: "",
      contributes: contributions({
        settings: [
          setting({
            key: "note_style",
            title: "Note style",
            type: "string",
          }),
        ],
      }),
    });
    const entries = getPluginSettingsCategoryEntries(notes);
    expect(entries).toHaveLength(1);
    expect(entries[0]).toMatchObject({
      category: "plugin:braid.workspace-notes",
      title: "Workspace Notes",
      description: "Declarative plugin settings.",
      icon: "blocks",
      order: 500,
      mode: "form",
      panelId: null,
      settingKeys: [],
      scopes: ["global"],
      parentCategory: null,
      sectionId: null,
    });
    expect(entries[0]?.children).toEqual([]);
    expect(getPluginPrimarySettingsCategory(notes)).toBe(
      "plugin:braid.workspace-notes",
    );
    expect(pluginHasSettingsPage(notes)).toBe(true);
    expect(
      pluginHasSettingsPage(
        plugin({ contributes: contributions({ settings: [] }) }),
      ),
    ).toBe(false);
  });

  it("orders and nests declared sections deterministically and tolerates bad parents", () => {
    const pluginA = plugin({
      qualified_key: "acme.alpha",
      official: false,
      contributes: contributions({
        settings_sections: [
          settingsSection({ id: "main", title: "Main", order: 20 }),
          settingsSection({ id: "zeta", title: "Zeta", order: 10 }),
          settingsSection({ id: "alpha", title: "Alpha", order: 10 }),
          settingsSection({
            id: "child-b",
            title: "Child B",
            order: 5,
            parent_id: "main",
          }),
          settingsSection({
            id: "child-a",
            title: "Child A",
            order: 5,
            parent_id: "main",
          }),
          settingsSection({
            id: "orphan",
            title: "Orphan",
            order: 30,
            parent_id: "missing",
          }),
          settingsSection({
            id: "grandchild",
            title: "Grandchild",
            order: 35,
            parent_id: "child-a",
          }),
          settingsSection({
            id: "cycle-a",
            title: "Cycle A",
            order: 40,
            parent_id: "cycle-b",
          }),
          settingsSection({
            id: "cycle-b",
            title: "Cycle B",
            order: 41,
            parent_id: "cycle-a",
          }),
          settingsSection({
            id: "self",
            title: "Self",
            order: 42,
            parent_id: "self",
          }),
        ],
      }),
    });
    const official = plugin({
      qualified_key: "zeta.official",
      official: true,
      contributes: contributions({
        settings_sections: [
          settingsSection({
            id: "panel",
            title: "Panel",
            order: 10,
            mode: "panel",
            panel_id: "panel-id",
            scopes: ["global", "project", "unknown"],
            icon: "terminal",
          }),
        ],
      }),
    });
    const beta = plugin({
      qualified_key: "beta.unofficial",
      official: false,
      contributes: contributions({
        settings_sections: [
          settingsSection({ id: "only", title: "Only", order: 10 }),
        ],
      }),
    });
    const disabled = plugin({
      qualified_key: "acme.disabled",
      enabled: false,
      status: "disabled",
      contributes: contributions({
        settings_sections: [
          settingsSection({ id: "gone", title: "Gone", order: 1 }),
        ],
      }),
    });

    const entries = getActivePluginSettingsEntries([
      pluginA,
      official,
      beta,
      disabled,
    ]);
    expect(entries.map((entry) => entry.category)).toEqual([
      "plugin:zeta.official:panel",
      "plugin:acme.alpha:alpha",
      "plugin:acme.alpha:zeta",
      "plugin:beta.unofficial:only",
      "plugin:acme.alpha:main",
      "plugin:acme.alpha:orphan",
      "plugin:acme.alpha:grandchild",
      "plugin:acme.alpha:cycle-a",
      "plugin:acme.alpha:cycle-b",
      "plugin:acme.alpha:self",
    ]);
    const byCategory = new Map(entries.map((entry) => [entry.category, entry]));
    const panel = byCategory.get("plugin:zeta.official:panel");
    expect(panel).toMatchObject({
      mode: "panel",
      panelId: "panel-id",
      scopes: ["global", "project"],
      icon: "terminal",
    });
    const main = byCategory.get("plugin:acme.alpha:main");
    expect(main?.children.map((child) => child.sectionId)).toEqual([
      "child-a",
      "child-b",
    ]);
    expect(
      main?.children.every((child) => child.parentCategory === main?.category),
    ).toBe(true);
    for (const id of ["orphan", "grandchild", "cycle-a", "cycle-b", "self"]) {
      const entry = byCategory.get(`plugin:acme.alpha:${id}`);
      expect(entry?.parentCategory).toBeNull();
    }
    const flat = flattenPluginSettingsEntries(entries);
    const mainIndex = flat.findIndex(
      ({ entry }) => entry.category === "plugin:acme.alpha:main",
    );
    expect(flat[mainIndex]?.depth).toBe(0);
    expect(flat[mainIndex + 1]?.entry.sectionId).toBe("child-a");
    expect(flat[mainIndex + 1]?.depth).toBe(1);
    expect(flat[mainIndex + 2]?.entry.sectionId).toBe("child-b");
    expect(
      entries.some((entry) => entry.qualifiedKey === "acme.disabled"),
    ).toBe(false);
    expect(getPluginPrimarySettingsCategory(pluginA)).toBe(
      "plugin:acme.alpha:alpha",
    );
    expect(getPluginPrimarySettingsCategory(official)).toBe(
      "plugin:zeta.official:panel",
    );
    expect(pluginHasSettingsPage(official)).toBe(true);
    expect(pluginHasSettingsPage(disabled)).toBe(true);
    expect(
      pluginHasSettingsPage(plugin({ contributes: contributions() })),
    ).toBe(false);
    expect(normalizePluginSettingScopes(["unknown"])).toEqual(["global"]);
    expect(
      normalizePluginSettingScopes(["thread", "global", "thread"]),
    ).toEqual(["thread", "global"]);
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
      qualified_key: "braid.collaboration",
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
      expect.objectContaining({ qualified_key: "braid.collaboration" }),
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
        close_dialog: false,
      }),
    );
    render(
      <PluginPanelView
        client={{ renderPluginPanel, invokePluginPanelAction }}
        pluginKey="braid.collaboration"
        panelId="collab-overview"
      />,
    );

    expect(await screen.findByText("Panel body")).toBeInTheDocument();
    expect(renderPluginPanel).toHaveBeenCalledWith(
      "braid.collaboration",
      "collab-overview",
      { thread_id: null, project_id: null, surface: null, scope: null },
    );
    await user.click(screen.getByRole("button", { name: "Ping" }));
    await waitFor(() =>
      expect(invokePluginPanelAction).toHaveBeenCalledWith(
        "braid.collaboration",
        "collab-overview",
        {
          action_id: "ping",
          payload: {},
          thread_id: null,
          project_id: null,
          surface: null,
          scope: null,
        },
      ),
    );
    expect(await screen.findByText("Refreshed body")).toBeInTheDocument();
    expect(screen.getByText("Pong")).toBeInTheDocument();
  });

  it("refetches only when the plugin revision changes after mount", async () => {
    let renderCount = 0;
    const renderPluginPanel = vi.fn(
      async (
        _key: string,
        _panelId: string,
        _request?: PluginPanelRenderRequest,
      ) => {
        renderCount += 1;
        return {
          title: "Collaboration",
          nodes: [
            {
              kind: "text",
              text: `Panel body ${renderCount}`,
              children: [],
            },
          ],
          updated_at: renderCount,
        };
      },
    );
    const invokePluginPanelAction = vi.fn(
      async (): Promise<PluginPanelActionResponse> => ({
        ok: true,
        message: null,
        nodes: null,
        close_dialog: false,
      }),
    );
    const client = { renderPluginPanel, invokePluginPanelAction };
    const view = render(
      <PluginPanelView
        client={client}
        pluginKey="braid.workspace-notes"
        panelId="notes"
        revision={1}
      />,
    );
    expect(await screen.findByText("Panel body 1")).toBeInTheDocument();
    expect(renderPluginPanel).toHaveBeenCalledTimes(1);

    // Rerendering with the same revision must not refetch.
    view.rerender(
      <PluginPanelView
        client={client}
        pluginKey="braid.workspace-notes"
        panelId="notes"
        revision={1}
      />,
    );
    expect(renderPluginPanel).toHaveBeenCalledTimes(1);

    // A revision bump refetches in place and shows the updated panel.
    view.rerender(
      <PluginPanelView
        client={client}
        pluginKey="braid.workspace-notes"
        panelId="notes"
        revision={2}
      />,
    );
    await waitFor(() => expect(renderPluginPanel).toHaveBeenCalledTimes(2));
    expect(await screen.findByText("Panel body 2")).toBeInTheDocument();
  });

  it("keeps an open dialog and its typed input across a revision-triggered refetch", async () => {
    const user = userEvent.setup();
    let renderCount = 0;
    const renderPluginPanel = vi.fn(
      async (
        _key: string,
        _panelId: string,
        _request?: PluginPanelRenderRequest,
      ) => {
        renderCount += 1;
        return {
          title: "Collaboration",
          nodes: [
            {
              kind: "text",
              text: `Panel body ${renderCount}`,
              children: [],
            },
            {
              kind: "button",
              action_id: "open-role",
              label: "Add role",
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
        dialog: {
          id: "role-dialog",
          title: "New role",
          nodes: [
            {
              kind: "input",
              id: "role_name",
              label: "Role name",
              value: "",
              children: [],
            },
          ],
        },
      }),
    );
    const client = { renderPluginPanel, invokePluginPanelAction };
    const view = render(
      <PluginPanelView
        client={client}
        pluginKey="braid.collaboration"
        panelId="collab-overview"
        revision={1}
      />,
    );
    expect(await screen.findByText("Panel body 1")).toBeInTheDocument();
    expect(renderPluginPanel).toHaveBeenCalledTimes(1);

    await user.click(await screen.findByRole("button", { name: "Add role" }));
    const dialog = await screen.findByRole("dialog", { name: "New role" });
    await user.type(within(dialog).getByLabelText("Role name"), "Reviewer");
    expect(within(dialog).getByLabelText("Role name")).toHaveValue("Reviewer");
    expect(renderPluginPanel).toHaveBeenCalledTimes(1);

    // Rerendering with the same revision neither refetches nor resets the dialog.
    view.rerender(
      <PluginPanelView
        client={client}
        pluginKey="braid.collaboration"
        panelId="collab-overview"
        revision={1}
      />,
    );
    expect(renderPluginPanel).toHaveBeenCalledTimes(1);
    expect(
      screen.getByRole("dialog", { name: "New role" }),
    ).toBeInTheDocument();
    expect(within(dialog).getByLabelText("Role name")).toHaveValue("Reviewer");

    // A revision bump refetches exactly once and keeps the dialog input intact.
    view.rerender(
      <PluginPanelView
        client={client}
        pluginKey="braid.collaboration"
        panelId="collab-overview"
        revision={2}
      />,
    );
    await waitFor(() => expect(renderPluginPanel).toHaveBeenCalledTimes(2));
    expect(await screen.findByText("Panel body 2")).toBeInTheDocument();
    const stillOpenDialog = screen.getByRole("dialog", {
      name: "New role",
    });
    expect(within(stillOpenDialog).getByLabelText("Role name")).toHaveValue(
      "Reviewer",
    );
    expect(renderPluginPanel).toHaveBeenCalledTimes(2);

    // Rerendering again with the same bumped revision does not loop.
    view.rerender(
      <PluginPanelView
        client={client}
        pluginKey="braid.collaboration"
        panelId="collab-overview"
        revision={2}
      />,
    );
    expect(renderPluginPanel).toHaveBeenCalledTimes(2);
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
        secret: false,
      },
      {
        key: "mode",
        title: "Mode",
        type: "string",
        enum: ["fast", "slow"],
        default: null,
        secret: false,
      },
      {
        key: "retries",
        title: "Retries",
        type: "integer",
        enum: [],
        default: null,
        secret: false,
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
        pluginKey="braid.collaboration"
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
      expect(updatePluginSettings).toHaveBeenCalledWith("braid.collaboration", {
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

describe("PluginPanelView surface forwarding", () => {
  it("forwards surface and scope in render and action requests", async () => {
    const user = userEvent.setup();
    const renderPluginPanel = vi.fn(
      async (
        _key: string,
        _panelId: string,
        _request?: PluginPanelRenderRequest,
      ) => ({
        title: "Panel",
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
        nodes: null,
        close_dialog: false,
      }),
    );
    render(
      <PluginPanelView
        client={{ renderPluginPanel, invokePluginPanelAction }}
        pluginKey="acme.settings"
        panelId="settings-panel"
        surface="settings_section"
        scope="project"
        threadId="thread-1"
        projectId="proj-1"
      />,
    );
    expect(await screen.findByText("Panel body")).toBeInTheDocument();
    expect(renderPluginPanel).toHaveBeenCalledWith(
      "acme.settings",
      "settings-panel",
      {
        thread_id: "thread-1",
        project_id: "proj-1",
        surface: "settings_section",
        scope: "project",
      },
    );
    await user.click(screen.getByRole("button", { name: "Ping" }));
    await waitFor(() =>
      expect(invokePluginPanelAction).toHaveBeenCalledWith(
        "acme.settings",
        "settings-panel",
        {
          action_id: "ping",
          payload: {},
          thread_id: "thread-1",
          project_id: "proj-1",
          surface: "settings_section",
          scope: "project",
        },
      ),
    );
  });
});

describe("PluginMarketplacePage Configure", () => {
  it("shows Configure only for enabled plugins with a settings page", async () => {
    const user = userEvent.setup();
    const configurable = plugin({
      qualified_key: "acme.notes",
      id: "notes",
      publisher: "acme",
      name: "Notes",
      official: false,
      contributes: contributions({
        settings: [setting({ key: "style", title: "Style", type: "string" })],
      }),
    });
    const bare = plugin({
      qualified_key: "acme.bare",
      id: "bare",
      publisher: "acme",
      name: "Bare",
      official: false,
    });
    const sectioned = plugin({
      qualified_key: "braid.collaboration",
      id: "collaboration",
      publisher: "braid",
      name: "Collaboration",
      official: true,
      contributes: contributions({
        settings_sections: [
          settingsSection({
            id: "collaboration",
            title: "Collaboration",
            order: 10,
            mode: "panel",
            panel_id: "collab-settings",
            scopes: ["global", "project", "thread"],
          }),
        ],
      }),
    });
    const disabled = plugin({
      qualified_key: "acme.off",
      id: "off",
      publisher: "acme",
      name: "Off",
      official: false,
      enabled: false,
      status: "disabled",
      contributes: contributions({
        settings_sections: [settingsSection({ id: "main", title: "Main" })],
      }),
    });
    const { client } = makeClient({
      listPlugins: vi.fn(
        async (): Promise<PluginListResponse> => ({
          revision: 1,
          plugins: [configurable, bare, disabled, sectioned],
          catalog_sources: ["bundled"],
        }),
      ),
    });
    const onConfigurePlugin = vi.fn();
    render(
      <PluginMarketplacePage
        client={client}
        onConfigurePlugin={onConfigurePlugin}
        onBack={vi.fn()}
      />,
    );
    await screen.findByRole("article", { name: "Notes" });
    expect(
      within(screen.getByRole("complementary")).getByRole("button", {
        name: "Configure",
      }),
    ).toBeInTheDocument();
    await user.click(
      within(screen.getByRole("complementary")).getByRole("button", {
        name: "Configure",
      }),
    );
    expect(onConfigurePlugin).toHaveBeenCalledWith(
      expect.objectContaining({ qualified_key: "acme.notes" }),
    );

    await user.click(screen.getByRole("article", { name: "Bare" }));
    expect(
      within(screen.getByRole("complementary")).queryByRole("button", {
        name: "Configure",
      }),
    ).toBeNull();

    await user.click(screen.getByRole("article", { name: "Off" }));
    expect(
      within(screen.getByRole("complementary")).queryByRole("button", {
        name: "Configure",
      }),
    ).toBeNull();

    await user.click(screen.getByRole("article", { name: "Collaboration" }));
    const sectionConfigure = within(
      screen.getByRole("complementary"),
    ).getByRole("button", { name: "Configure" });
    await user.click(sectionConfigure);
    expect(onConfigurePlugin).toHaveBeenCalledWith(
      expect.objectContaining({ qualified_key: "braid.collaboration" }),
    );
  });
});

describe("PluginSettingsForm enhanced fields", () => {
  it("renders explicit controls, placeholders, bounds and masked secrets", async () => {
    const user = userEvent.setup();
    const settings: PluginSettingContribution[] = [
      setting({
        key: "name",
        title: "Name",
        type: "string",
        control: "text",
        placeholder: "Plugin name",
      }),
      setting({
        key: "notes",
        title: "Notes",
        type: "string",
        control: "textarea",
        placeholder: "Write notes",
      }),
      setting({
        key: "token",
        title: "API token",
        type: "string",
        secret: true,
      }),
      setting({
        key: "threshold",
        title: "Threshold",
        type: "number",
        control: "number",
        placeholder: "0",
        min: 1,
        max: 10,
        step: 0.5,
      }),
      setting({
        key: "retries",
        title: "Retries",
        type: "integer",
        min: 0,
        max: 5,
      }),
      setting({
        key: "mode",
        title: "Mode",
        type: "string",
        enum: ["fast", "slow"],
      }),
      setting({
        key: "enabled",
        title: "Enabled",
        type: "boolean",
        control: "switch",
        group: "General",
      }),
      setting({
        key: "strict",
        title: "Strict",
        type: "boolean",
        control: "checkbox",
      }),
    ];
    const getPluginSettings = vi.fn(
      async (key: string): Promise<PluginSettingsResponse> => ({
        qualified_key: key,
        values: {
          name: "Plugin",
          notes: "Line",
          token: "super-secret-token",
          threshold: 7,
          retries: 3,
          mode: "fast",
          enabled: true,
          strict: false,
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
    const view = render(
      <PluginSettingsForm
        client={{ getPluginSettings, updatePluginSettings }}
        pluginKey="acme.secure"
        settings={settings}
      />,
    );

    const name = await screen.findByRole("textbox", { name: "Name" });
    expect(name).toHaveAttribute("placeholder", "Plugin name");
    expect(name).toHaveValue("Plugin");

    const notes = screen.getByLabelText("Notes");
    expect(notes.tagName).toBe("TEXTAREA");
    expect(notes).toHaveAttribute("placeholder", "Write notes");
    expect(notes).toHaveValue("Line");

    const token = screen.getByLabelText("API token");
    expect(token).toHaveAttribute("type", "password");
    expect(token).toHaveValue("super-secret-token");
    expect(view.container.textContent).not.toContain("super-secret-token");

    const threshold = screen.getByRole("spinbutton", { name: "Threshold" });
    expect(threshold).toHaveAttribute("placeholder", "0");
    expect(threshold).toHaveAttribute("min", "1");
    expect(threshold).toHaveAttribute("max", "10");
    expect(threshold).toHaveAttribute("step", "0.5");

    const retries = screen.getByRole("spinbutton", { name: "Retries" });
    expect(retries).toHaveAttribute("min", "0");
    expect(retries).toHaveAttribute("max", "5");
    expect(retries).toHaveAttribute("step", "1");

    expect(screen.getByRole("combobox", { name: "Mode" })).toHaveValue("fast");
    const enabled = screen.getByRole("switch", { name: "Enabled" });
    expect(enabled).toHaveAttribute("aria-checked", "true");
    await user.click(enabled);
    expect(enabled).toHaveAttribute("aria-checked", "false");
    expect(screen.getByRole("checkbox", { name: "Strict" })).not.toBeChecked();
    expect(
      screen.getByRole("heading", { level: 3, name: "General" }),
    ).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "Save settings" }));
    await waitFor(() =>
      expect(updatePluginSettings).toHaveBeenCalledWith("acme.secure", {
        values: {
          name: "Plugin",
          notes: "Line",
          token: "super-secret-token",
          threshold: 7,
          retries: 3,
          mode: "fast",
          enabled: false,
          strict: false,
        },
      }),
    );
  });

  it("groups fields, honors depends_on visibility and keeps integer truncation", async () => {
    const user = userEvent.setup();
    const settings: PluginSettingContribution[] = [
      setting({
        key: "grouped",
        title: "Grouped field",
        type: "string",
        group: "General",
      }),
      setting({ key: "plain", title: "Plain field", type: "string" }),
      setting({
        key: "advanced",
        title: "Advanced option",
        type: "string",
        group: "Advanced",
        depends_on: { key: "enabled", equals: true },
      }),
      setting({
        key: "enabled",
        title: "Enabled",
        type: "boolean",
        control: "switch",
        group: "General",
      }),
      setting({
        key: "orphan",
        title: "Orphan dependent",
        type: "string",
        depends_on: { key: "missing", equals: true },
      }),
      setting({
        key: "retries",
        title: "Retries",
        type: "integer",
      }),
    ];
    const getPluginSettings = vi.fn(
      async (key: string): Promise<PluginSettingsResponse> => ({
        qualified_key: key,
        values: {
          grouped: "g",
          plain: "p",
          advanced: "hidden",
          enabled: false,
          orphan: "shown",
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
    render(
      <PluginSettingsForm
        client={{ getPluginSettings, updatePluginSettings }}
        pluginKey="acme.grouped"
        settings={settings}
      />,
    );

    await screen.findByLabelText("Grouped field");
    expect(screen.queryByLabelText("Advanced option")).toBeNull();
    expect(screen.getByLabelText("Orphan dependent")).toHaveValue("shown");

    const plain = screen.getByLabelText("Plain field");
    const general = screen.getByRole("heading", {
      level: 3,
      name: "General",
    });
    expect(
      screen.queryByRole("heading", { level: 3, name: "Advanced" }),
    ).toBeNull();
    expect(
      plain.compareDocumentPosition(general) & Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();

    await user.click(screen.getByRole("switch", { name: "Enabled" }));
    const advancedField = await screen.findByLabelText("Advanced option");
    const advanced = screen.getByRole("heading", {
      level: 3,
      name: "Advanced",
    });
    expect(
      general.compareDocumentPosition(advanced) &
        Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
    expect(advancedField).toHaveValue("hidden");
    await user.clear(advancedField);
    await user.type(advancedField, "now");

    const retries = screen.getByRole("spinbutton", { name: "Retries" });
    await user.clear(retries);
    await user.type(retries, "4.9");
    await user.click(screen.getByRole("button", { name: "Save settings" }));

    await waitFor(() =>
      expect(updatePluginSettings).toHaveBeenCalledWith("acme.grouped", {
        values: {
          grouped: "g",
          plain: "p",
          advanced: "now",
          enabled: true,
          orphan: "shown",
          retries: 4,
        },
      }),
    );
  });
});
