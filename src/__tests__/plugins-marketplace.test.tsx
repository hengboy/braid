import type {
  PluginActionResponse,
  PluginCatalogStatus,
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
import {
  act,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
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
import {
  formatPluginDate,
  installedStateCounts,
  marketCategoryCounts,
  pickRecommendedPlugin,
  pluginCapabilityDescription,
  pluginCategoryGroup,
  pluginContentGroups,
  pluginGrowthDetails,
  pluginOrigin,
  pluginReleaseNotes,
  pluginUpdateEligibility,
  recommendedPluginCycle,
} from "../features/plugins/plugin-marketplace-model";
import { I18nProvider } from "../lib/i18n";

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

function plugin(overrides: Partial<PluginSummary> = {}): PluginSummary {
  const merged: PluginSummary = {
    qualified_key: "braid.agent-team",
    id: "agent-team",
    publisher: "braid",
    name: "Agent Team",
    description: "Multi-agent Agent Team.",
    version: "1.0.0",
    latest_version: null,
    previous_version: null,
    execution: "sidecar",
    status: "active",
    installed: true,
    enabled: true,
    official: true,
    categories: ["agent-team"],
    content_hash: "hash-agent-team",
    latest_content_hash: null,
    access_growth: false,
    capabilities: ["thread:read", "thread:wakeup"],
    contributes: contributions(),
    source: { kind: "catalog", location: "braid.agent-team" },
    readme: null,
    release_notes: [],
    latest_execution: null,
    latest_capabilities: [],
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
      qualified_key: "braid.agent-team",
      contributes: contributions({
        panels: [
          {
            id: "agent-team-overview",
            title: "Agent Team",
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

    expect(isPluginActive(plugins, "braid.agent-team")).toBe(true);
    expect(isPluginActive(plugins, "braid.disabled")).toBe(false);
    expect(isPluginActive(plugins, "braid.available")).toBe(false);
    expect(isPluginActive(plugins, "braid.missing", false)).toBe(true);
    expect(isPluginActive(plugins, "braid.missing", true)).toBe(false);
    expect(getPluginSummary(plugins, "braid.available")?.name).toBe(
      "Available",
    );

    const panels = getActivePluginPanels(plugins);
    expect(panels).toHaveLength(1);
    expect(panels[0]?.plugin.qualified_key).toBe("braid.agent-team");
    expect(panels[0]?.panel.id).toBe("agent-team-overview");
    expect(
      getActiveDeclarativeSettingsPlugins(plugins).map(
        (item) => item.qualified_key,
      ),
    ).toEqual(["braid.agent-team"]);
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

describe("plugin marketplace model helpers", () => {
  it("derives origin, categories, featured pick, release notes and growth details", () => {
    const official = plugin({
      qualified_key: "braid.workspace-notes",
      categories: ["notes", "ui"],
    });
    const local = plugin({
      qualified_key: "me.local",
      official: true,
      source: { kind: "local-path", location: "/tmp/local" },
      categories: ["prompts"],
    });
    const community = plugin({
      qualified_key: "acme.tool",
      official: false,
      source: { kind: "archive", location: "tool.zip" },
      categories: ["mystery"],
    });
    expect(pluginOrigin(official)).toBe("official");
    expect(pluginOrigin(local)).toBe("self-developed");
    expect(pluginOrigin(community)).toBe("community");
    expect(pluginCategoryGroup(official)).toBe("workspace");
    expect(pluginCategoryGroup(local)).toBe("productivity");
    expect(pluginCategoryGroup(community)).toBe("other");
    expect(pluginCategoryGroup(plugin({ categories: [] }))).toBe("other");

    const installedOfficial = plugin({
      qualified_key: "braid.a",
      installed: true,
    });
    const uninstalledOfficial = plugin({
      qualified_key: "braid.b",
      installed: false,
      enabled: false,
      status: "available",
    });
    expect(
      pickRecommendedPlugin([installedOfficial, uninstalledOfficial])
        ?.qualified_key,
    ).toBe("braid.b");
    expect(pickRecommendedPlugin([installedOfficial])?.qualified_key).toBe(
      "braid.a",
    );
    expect(
      pickRecommendedPlugin([community, installedOfficial])?.qualified_key,
    ).toBe("braid.a");
    expect(pickRecommendedPlugin([community])?.qualified_key).toBe("acme.tool");
    expect(pickRecommendedPlugin([])).toBeNull();
    expect(recommendedPluginCycle([])).toEqual([]);
    expect(
      recommendedPluginCycle([
        installedOfficial,
        uninstalledOfficial,
        community,
      ]).map((item) => item.qualified_key),
    ).toEqual(["braid.b", "braid.a", "acme.tool"]);
    expect(
      recommendedPluginCycle(
        Array.from({ length: 8 }, (_, index) =>
          plugin({
            qualified_key: `braid.plugin-${index}`,
            id: `plugin-${index}`,
          }),
        ),
        3,
      ),
    ).toHaveLength(3);

    expect(pluginReleaseNotes(plugin({ changelog: "Fixed things" }))).toEqual([
      { version: "1.0.0", changelog: "Fixed things" },
    ]);
    expect(
      pluginReleaseNotes(
        plugin({
          release_notes: [
            { version: "1.1.0", changelog: "New" },
            { version: "1.0.0", changelog: "Old" },
          ],
        }),
      ),
    ).toHaveLength(2);
    expect(pluginReleaseNotes(plugin())).toEqual([]);

    const growth = plugin({
      execution: "declarative",
      capabilities: ["thread:read"],
      latest_version: "2.0.0",
      latest_execution: "sidecar",
      latest_capabilities: ["thread:read", "agent:spawn"],
      access_growth: true,
    });
    const details = pluginGrowthDetails(growth, "update");
    expect(details.executionChanged).toBe(true);
    expect(details.nextExecution).toBe("sidecar");
    expect(details.addedCapabilities).toEqual(["agent:spawn"]);
    expect(details.previousCapabilityCount).toBe(1);
    expect(details.nextCapabilityCount).toBe(2);
    expect(pluginUpdateEligibility(growth)).toEqual({
      updateAvailable: true,
      requiresGrowthReview: true,
      targetVersion: "2.0.0",
    });
    expect(pluginCapabilityDescription("agent:spawn")).toContain("Spawn");
    expect(pluginCapabilityDescription("bogus")).toBe(
      "Unrecognized capability",
    );
    expect(formatPluginDate(0)).toBeNull();

    expect(marketCategoryCounts([official, local, community])).toEqual({
      "agent-team": 0,
      productivity: 1,
      workspace: 1,
      development: 0,
      other: 1,
    });
    const disabled = plugin({
      qualified_key: "acme.off",
      enabled: false,
      status: "disabled",
    });
    const error = plugin({
      qualified_key: "acme.err",
      status: "error",
      error_message: "boom",
    });
    const updatable = plugin({
      qualified_key: "acme.up",
      latest_version: "1.1.0",
    });
    const available = plugin({
      qualified_key: "acme.avail",
      installed: false,
      enabled: false,
      status: "available",
    });
    expect(
      installedStateCounts([disabled, error, updatable, available]),
    ).toEqual({
      all: 3,
      enabled: 2,
      disabled: 1,
      updates: 1,
      errors: 1,
    });

    const contentPlugin = plugin({
      contributes: contributions({
        skills: [{ name: "/one", description: "Skill one" }],
        commands: [
          {
            id: "cmd.one",
            title: "Command one",
            surfaces: ["palette"],
          },
        ],
        composer_mentions: ["@mention"],
        agents: [
          {
            agent_id: "lead",
            display_name: "Lead",
            can_delegate: true,
            max_child_depth: 1,
          },
        ],
        mcp_servers: [{ name: "server", transport: "host-bridge", args: [] }],
      }),
    });
    const groups = pluginContentGroups([contentPlugin], "");
    expect(groups.map((group) => group.id)).toEqual([
      "skills",
      "commands",
      "agents",
      "mcp",
    ]);
    expect(groups[1]?.items).toHaveLength(2);
    expect(
      pluginContentGroups([contentPlugin], "skill one")[0]?.items,
    ).toHaveLength(1);
  });
});

describe("PluginMarketplacePage", () => {
  it("renders the market filter popover, recommended plugin, origin tags, card actions and detail navigation", async () => {
    const user = userEvent.setup();
    const agent_team = plugin({
      qualified_key: "braid.agent-team",
      id: "agent-team",
      name: "Agent Team",
      description: "Multi-agent Agent Team sessions.",
      categories: ["agent-team"],
      readme: "# Working together\n\nCoordinate agents.",
      release_notes: [{ version: "1.0.0", changelog: "Initial" }],
      source: { kind: "catalog", location: "braid.agent-team" },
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
      source: { kind: "catalog", location: "braid.workspace-notes" },
    });
    const community = plugin({
      qualified_key: "acme.tool",
      id: "tool",
      publisher: "acme",
      name: "Community Tool",
      description: "Community helper.",
      official: false,
      installed: false,
      enabled: false,
      status: "available",
      categories: ["developer"],
      source: { kind: "archive", location: "tool.zip" },
    });
    const local = plugin({
      qualified_key: "local.craft",
      id: "craft",
      publisher: "local",
      name: "Local Craft",
      description: "Self-developed helper.",
      official: true,
      installed: true,
      enabled: true,
      categories: ["ui"],
      source: { kind: "local-path", location: "/Users/me/craft" },
    });
    const installPlugin = vi.fn(async (request: PluginInstallRequest) =>
      actionResponse({
        plugin: {
          ...notes,
          installed: true,
          enabled: true,
          status: "active",
          source: request.source,
        },
        message: "Plugin installed.",
      }),
    );
    const { client } = makeClient({
      listPlugins: vi.fn(
        async (): Promise<PluginListResponse> => ({
          revision: 1,
          plugins: [agent_team, notes, community, local],
          catalog_sources: ["bundled"],
        }),
      ),
      installPlugin,
    });
    const onBack = vi.fn();
    render(<PluginMarketplacePage client={client} onBack={onBack} />);

    await screen.findByRole("heading", { level: 1, name: "Plugins" });
    expect(
      screen.getByText(
        "Changes apply to this host immediately; no restart needed.",
      ),
    ).toBeInTheDocument();
    const search = screen.getByRole("textbox", {
      name: "Search plugins, capabilities, Skills, categories",
    });
    expect(search).toHaveAttribute(
      "placeholder",
      "Search plugins, capabilities, Skills, categories",
    );

    const featured = document.querySelector(
      "[data-featured-plugin]",
    ) as HTMLElement | null;
    expect(featured).not.toBeNull();
    expect(
      within(featured as HTMLElement).getByText("Recommended"),
    ).toBeInTheDocument();
    expect(
      within(featured as HTMLElement).getByRole("heading", {
        name: "Workspace Notes",
      }),
    ).toBeInTheDocument();
    expect(
      within(featured as HTMLElement).getByText("Official"),
    ).toBeInTheDocument();

    expect(
      within(screen.getByRole("article", { name: "Community Tool" })).getByText(
        "Community",
      ),
    ).toBeInTheDocument();
    expect(
      within(screen.getByRole("article", { name: "Local Craft" })).getByText(
        "Self-developed",
      ),
    ).toBeInTheDocument();
    const filterButton = screen.getByRole("button", {
      name: "Filter plugins",
    });
    expect(filterButton).toHaveAttribute("aria-expanded", "false");
    await user.click(filterButton);
    expect(filterButton).toHaveAttribute("aria-expanded", "true");
    expect(
      screen.getByRole("dialog", { name: "Plugin filters" }),
    ).toBeInTheDocument();
    expect(
      screen.getByRole("button", { name: /All plugins/ }),
    ).toHaveTextContent("4");

    await user.click(
      within(screen.getByRole("dialog", { name: "Plugin filters" })).getByRole(
        "button",
        { name: /^Workspace/ },
      ),
    );
    expect(
      screen.queryByRole("article", { name: "Community Tool" }),
    ).toBeNull();
    expect(
      screen.getByRole("article", { name: "Workspace Notes" }),
    ).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: /All plugins/ }));

    await user.click(screen.getByRole("button", { name: "Community only" }));
    expect(
      screen.getByRole("article", { name: "Community Tool" }),
    ).toBeInTheDocument();
    expect(screen.queryByRole("article", { name: "Local Craft" })).toBeNull();
    await user.click(screen.getByRole("button", { name: "All sources" }));
    await user.keyboard("{Escape}");
    expect(screen.queryByRole("dialog", { name: "Plugin filters" })).toBeNull();

    await user.type(search, "workspace");
    expect(
      screen.getByRole("article", { name: "Workspace Notes" }),
    ).toBeInTheDocument();
    expect(screen.queryByRole("article", { name: "Agent Team" })).toBeNull();
    await user.clear(search);

    await user.click(
      within(
        screen.getByRole("article", { name: "Workspace Notes" }),
      ).getByRole("button", { name: "Add" }),
    );
    await waitFor(() =>
      expect(installPlugin).toHaveBeenCalledWith({
        source: { kind: "catalog", location: "braid.workspace-notes" },
        approve_access_growth: false,
      }),
    );
    expect(await screen.findByText("Plugin installed.")).toBeInTheDocument();

    await user.click(screen.getByRole("article", { name: "Agent Team" }));
    expect(
      await screen.findByRole("heading", { level: 1, name: "Agent Team" }),
    ).toBeInTheDocument();
    expect(
      await screen.findByRole("heading", { name: "Working together" }),
    ).toBeInTheDocument();
    expect(screen.getByText("Official")).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "Back to Plugins" }));
    expect(
      await screen.findByRole("heading", { level: 1, name: "Plugins" }),
    ).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Back to workspace" }));
    expect(onBack).toHaveBeenCalledTimes(1);
  });

  it("rotates the recommended banner every five seconds and links icon selection to the detail panel", () => {
    vi.useFakeTimers();
    try {
      const first = plugin({
        qualified_key: "braid.first",
        id: "first",
        name: "First Plugin",
        description: "First description.",
        installed: false,
        enabled: false,
        status: "available",
        source: { kind: "catalog", location: "braid.first" },
      });
      const second = plugin({
        qualified_key: "braid.second",
        id: "second",
        name: "Second Plugin",
        description: "Second description.",
        source: { kind: "catalog", location: "braid.second" },
      });
      const third = plugin({
        qualified_key: "acme.third",
        id: "third",
        publisher: "acme",
        name: "Third Plugin",
        description: "Third description.",
        official: false,
        source: { kind: "catalog", location: "acme.third" },
      });
      const { client } = makeClient();
      render(
        <PluginMarketplacePage
          client={client}
          plugins={[first, second, third]}
          loading={false}
          error={null}
        />,
      );
      const featured = document.querySelector(
        "[data-featured-plugin]",
      ) as HTMLElement | null;
      expect(featured).not.toBeNull();
      const banner = featured as HTMLElement;
      const expectActive = (name: string, description: string) => {
        expect(
          within(banner).getByRole("heading", { name }),
        ).toBeInTheDocument();
        expect(within(banner).getByText(description)).toBeInTheDocument();
        expect(
          within(banner).getByRole("button", { name: `Show ${name}` }),
        ).toHaveAttribute("aria-pressed", "true");
        expect(
          banner.querySelector(".braid-recommended-progress"),
        ).not.toBeNull();
      };
      expectActive("First Plugin", "First description.");

      act(() => {
        vi.advanceTimersByTime(5000);
      });
      expectActive("Second Plugin", "Second description.");

      act(() => {
        vi.advanceTimersByTime(5000);
      });
      expectActive("Third Plugin", "Third description.");

      fireEvent.click(
        within(banner).getByRole("button", { name: "Show First Plugin" }),
      );
      expectActive("First Plugin", "First description.");

      act(() => {
        vi.advanceTimersByTime(5000);
      });
      expectActive("Second Plugin", "Second description.");
    } finally {
      vi.useRealTimers();
    }
  });

  it("renders a documentation-style detail page with anchors, contents, callbacks and actions", async () => {
    const user = userEvent.setup();
    const rich = plugin({
      qualified_key: "braid.agent-team",
      id: "agent-team",
      name: "Agent Team",
      description: "Multi-agent Agent Team sessions.",
      previous_version: "0.9.0",
      readme: "# Working together\n\nCoordinate **agents**.",
      capabilities: [
        "thread:read",
        "thread:wakeup",
        "agent:spawn",
        "agent:orchestrate",
        "workspace:read",
      ],
      release_notes: [
        { version: "1.0.0", changelog: "Initial release." },
        { version: "0.9.0", changelog: "Beta." },
      ],
      contributes: contributions({
        panels: [
          {
            id: "agent-team-overview",
            title: "Agent Team",
            ui: "components",
            entry: "ui/panel.json",
          },
        ],
        settings: [
          setting({
            key: "auto_feedback",
            title: "Auto feedback",
            type: "boolean",
          }),
        ],
        settings_sections: [
          settingsSection({
            id: "agent-team",
            title: "Agent Team",
            description: "Manage agents.",
            order: 10,
            mode: "panel",
            panel_id: "agent-team-overview",
            scopes: ["global"],
          }),
        ],
        composer_mentions: ["@agent", "@scout"],
        commands: [
          {
            id: "agent-team.open_agents",
            title: "Agent Team agents...",
            description: "Open agents.",
            surfaces: ["palette"],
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
        mcp_servers: [
          {
            name: "braid-agent-team",
            transport: "host-bridge",
            command: "node",
            args: ["server.mjs"],
          },
        ],
        skills: [{ name: "/orchestrate", description: "Delegate work." }],
      }),
    });
    const { client } = makeClient(
      {
        listPlugins: vi.fn(
          async (): Promise<PluginListResponse> => ({
            revision: 1,
            plugins: [rich],
            catalog_sources: ["bundled"],
          }),
        ),
      },
      rich,
    );
    const onConfigurePlugin = vi.fn();
    const onOpenPanel = vi.fn();
    render(
      <PluginMarketplacePage
        client={client}
        onConfigurePlugin={onConfigurePlugin}
        onOpenPanel={onOpenPanel}
      />,
    );
    await screen.findByRole("article", { name: "Agent Team" });
    await user.click(screen.getByRole("article", { name: "Agent Team" }));

    expect(
      await screen.findByRole("heading", { level: 1, name: "Agent Team" }),
    ).toBeInTheDocument();
    expect(
      await screen.findByRole("heading", { name: "Working together" }),
    ).toBeInTheDocument();
    expect(screen.getByText("agents")).toBeInTheDocument();
    expect(
      screen.getByText(/braid\.agent-team · braid · Sidecar · v1\.0\.0/),
    ).toBeInTheDocument();

    for (const id of [
      "overview",
      "contents",
      "commands",
      "skills",
      "mcp",
      "extensions",
      "permissions",
      "changelog",
    ]) {
      expect(document.getElementById(`plugin-detail-${id}`)).not.toBeNull();
    }

    const contentsNav = screen.getByRole("button", { name: "Contents" });
    await user.click(contentsNav);
    expect(contentsNav).toHaveAttribute("aria-current", "location");
    expect(
      screen.getByRole("button", { name: "Permissions & execution" }),
    ).toBeInTheDocument();
    expect(
      screen.getByRole("button", { name: "Changelog" }),
    ).toBeInTheDocument();
    await user.click(
      screen.getByRole("button", { name: /Commands & mentions/ }),
    );
    expect(contentsNav).toHaveAttribute("aria-current", "location");

    const commandsSection = document.getElementById(
      "plugin-detail-commands",
    ) as HTMLElement;
    expect(
      within(commandsSection).getByText("Agent Team agents..."),
    ).toBeInTheDocument();
    expect(within(commandsSection).getByText("@scout")).toBeInTheDocument();
    const skillsSection = document.getElementById(
      "plugin-detail-skills",
    ) as HTMLElement;
    expect(within(skillsSection).getByText("/orchestrate")).toBeInTheDocument();
    expect(
      within(skillsSection).getByText("Delegate work."),
    ).toBeInTheDocument();
    expect(
      within(skillsSection).getByRole("button", { name: "Copy /orchestrate" }),
    ).toBeInTheDocument();
    const mcpSection = document.getElementById(
      "plugin-detail-mcp",
    ) as HTMLElement;
    expect(
      within(mcpSection).getByText("braid-agent-team"),
    ).toBeInTheDocument();
    expect(within(mcpSection).getByText("host-bridge")).toBeInTheDocument();
    expect(within(mcpSection).getByText("node server.mjs")).toBeInTheDocument();
    const extensionsSection = document.getElementById(
      "plugin-detail-extensions",
    ) as HTMLElement;
    expect(
      within(extensionsSection).getByText("Orchestrator"),
    ).toBeInTheDocument();
    expect(
      within(extensionsSection).getByText("orchestrator"),
    ).toBeInTheDocument();
    await user.click(
      within(extensionsSection).getByRole("button", { name: "Open panel" }),
    );
    expect(onOpenPanel).toHaveBeenCalledWith(
      expect.objectContaining({ qualified_key: "braid.agent-team" }),
      expect.objectContaining({ id: "agent-team-overview" }),
    );
    await user.click(
      within(extensionsSection).getByRole("button", {
        name: "Configure Agent Team",
      }),
    );
    expect(onConfigurePlugin).toHaveBeenCalledWith(
      expect.objectContaining({ qualified_key: "braid.agent-team" }),
    );
    await user.click(screen.getByRole("button", { name: "Configure" }));
    expect(onConfigurePlugin).toHaveBeenCalledTimes(2);

    const changelogSection = document.getElementById(
      "plugin-detail-changelog",
    ) as HTMLElement;
    expect(
      within(changelogSection).getByText("Initial release."),
    ).toBeInTheDocument();
    expect(within(changelogSection).getByText("Current")).toBeInTheDocument();
    expect(
      within(changelogSection).getByText("braid.agent-team"),
    ).toBeInTheDocument();

    const toggle = screen.getByRole("switch", {
      name: "Toggle Agent Team",
    });
    expect(toggle).toHaveAttribute("aria-checked", "true");
    await user.click(toggle);
    await waitFor(() =>
      expect(client.disablePlugin).toHaveBeenCalledWith("braid.agent-team"),
    );
    await waitFor(() =>
      expect(
        screen.getByRole("switch", { name: "Toggle Agent Team" }),
      ).toHaveAttribute("aria-checked", "false"),
    );
    await user.click(screen.getByRole("switch", { name: "Toggle Agent Team" }));
    await waitFor(() =>
      expect(client.enablePlugin).toHaveBeenCalledWith("braid.agent-team"),
    );

    await user.click(
      screen.getByRole("button", { name: "More actions for Agent Team" }),
    );
    expect(
      screen.getByRole("menuitem", { name: "Rollback" }),
    ).toBeInTheDocument();
    expect(
      screen.getByRole("menuitem", { name: "Uninstall…" }),
    ).toBeInTheDocument();
    await user.click(screen.getByRole("menuitem", { name: "Rollback" }));
    await waitFor(() =>
      expect(client.rollbackPlugin).toHaveBeenCalledWith("braid.agent-team"),
    );
    await waitFor(() =>
      expect(screen.getAllByText("v0.9.0").length).toBeGreaterThan(0),
    );
  });

  it("falls back to the description and a muted note when a plugin has no README", async () => {
    const user = userEvent.setup();
    const bare = plugin({
      qualified_key: "acme.bare",
      id: "bare",
      publisher: "acme",
      name: "Bare Plugin",
      description: "Only a description is available.",
      official: false,
      readme: null,
    });
    const { client } = makeClient(
      {
        listPlugins: vi.fn(
          async (): Promise<PluginListResponse> => ({
            revision: 1,
            plugins: [bare],
            catalog_sources: ["bundled"],
          }),
        ),
      },
      bare,
    );
    render(<PluginMarketplacePage client={client} />);
    await user.click(
      await screen.findByRole("article", { name: "Bare Plugin" }),
    );
    expect(
      await screen.findByRole("heading", { level: 1, name: "Bare Plugin" }),
    ).toBeInTheDocument();
    expect(
      screen.getAllByText("Only a description is available.").length,
    ).toBeGreaterThan(0);
    expect(screen.getByText("No README provided.")).toBeInTheDocument();
    expect(screen.queryByText("Examples")).toBeNull();
  });

  it("constrains the page to its workspace pane so the detail document scrolls", async () => {
    const user = userEvent.setup();
    const scrollable = plugin({
      qualified_key: "acme.scrollable",
      id: "scrollable",
      publisher: "acme",
      name: "Scrollable Plugin",
      description: "A long plugin detail.",
      official: false,
      readme: "# Long readme\n\nMore content below the fold.",
    });
    const { client } = makeClient(
      {
        listPlugins: vi.fn(
          async (): Promise<PluginListResponse> => ({
            revision: 1,
            plugins: [scrollable],
            catalog_sources: ["bundled"],
          }),
        ),
      },
      scrollable,
    );
    render(<PluginMarketplacePage client={client} />);
    await user.click(
      await screen.findByRole("article", { name: "Scrollable Plugin" }),
    );
    await screen.findByRole("heading", { level: 1, name: "Scrollable Plugin" });
    expect(
      screen.getByRole("region", { name: "Plugin marketplace" }),
    ).toHaveClass("h-full");
    const scroller = document.querySelector("[data-plugin-page-scroll]");
    expect(scroller).toHaveClass("min-h-0", "flex-1", "overflow-y-auto");
    expect(scroller).toContainElement(
      document.getElementById("plugin-detail-overview"),
    );
  });

  it("lists installed plugins flat, updates in place, filters, and opens detail from a row", async () => {
    const user = userEvent.setup();
    const active = plugin({
      qualified_key: "acme.active",
      id: "active",
      publisher: "acme",
      name: "Agent Team Active",
      description: "Agent Team workflows.",
      official: false,
      categories: ["agent-team"],
      release_notes: [{ version: "1.0.0", changelog: "Initial" }],
      contributes: contributions({
        skills: [{ name: "/active-skill", description: "Active skill" }],
        commands: [
          {
            id: "active.cmd",
            title: "Active command",
            surfaces: ["palette"],
          },
        ],
      }),
      source: { kind: "catalog", location: "acme.active" },
    });
    const disabled = plugin({
      qualified_key: "acme.disabled",
      id: "disabled",
      publisher: "acme",
      name: "Disabled Tool",
      description: "Turned off.",
      official: false,
      enabled: false,
      status: "disabled",
      categories: ["developer"],
      source: { kind: "catalog", location: "acme.disabled" },
    });
    const updatable = plugin({
      qualified_key: "acme.updatable",
      id: "updatable",
      publisher: "acme",
      name: "Updatable",
      description: "Has a newer version.",
      official: false,
      version: "1.0.0",
      latest_version: "2.0.0",
      categories: ["productivity"],
      source: { kind: "catalog", location: "acme.updatable" },
    });
    const errored = plugin({
      qualified_key: "acme.errored",
      id: "errored",
      publisher: "acme",
      name: "Broken",
      description: "Load error.",
      official: false,
      status: "error",
      error_message: "Load failed badly",
      categories: ["notes"],
      source: { kind: "catalog", location: "acme.errored" },
    });
    const available = plugin({
      qualified_key: "acme.available",
      id: "available",
      publisher: "acme",
      name: "Available Plugin",
      description: "Not installed.",
      official: false,
      installed: false,
      enabled: false,
      status: "available",
      categories: ["productivity"],
    });
    const updatePlugin = vi.fn(async (key: string) =>
      actionResponse({
        plugin: {
          ...updatable,
          qualified_key: key,
          version: "2.0.0",
          latest_version: null,
        },
        message: "Plugin updated.",
      }),
    );
    const { client } = makeClient(
      {
        listPlugins: vi.fn(
          async (): Promise<PluginListResponse> => ({
            revision: 1,
            plugins: [active, disabled, updatable, errored, available],
            catalog_sources: ["bundled"],
          }),
        ),
        updatePlugin,
      },
      updatable,
    );
    render(<PluginMarketplacePage client={client} />);
    await screen.findByRole("article", { name: "Updatable" });
    await user.click(screen.getByRole("tab", { name: "Installed" }));

    const panel = await screen.findByTestId("installed-panel");
    expect(panel).toBeInTheDocument();
    for (const name of [
      "Agent Team Active",
      "Disabled Tool",
      "Updatable",
      "Broken",
    ]) {
      expect(within(panel).getByRole("article", { name })).toBeInTheDocument();
    }
    expect(
      within(panel).queryByRole("article", { name: "Available Plugin" }),
    ).toBeNull();
    expect(screen.getByRole("button", { name: /^All/ })).toHaveTextContent("4");
    expect(screen.getByRole("button", { name: /^Enabled/ })).toHaveTextContent(
      "3",
    );
    expect(screen.getByRole("button", { name: /^Disabled/ })).toHaveTextContent(
      "1",
    );
    expect(screen.getByRole("button", { name: /^Updates/ })).toHaveTextContent(
      "1",
    );
    expect(screen.getByRole("button", { name: /^Errors/ })).toHaveTextContent(
      "1",
    );

    await user.click(screen.getByRole("button", { name: /^Disabled/ }));
    expect(
      within(panel).getByRole("article", { name: "Disabled Tool" }),
    ).toBeInTheDocument();
    expect(
      within(panel).queryByRole("article", { name: "Agent Team Active" }),
    ).toBeNull();
    await user.click(screen.getByRole("button", { name: /^Updates/ }));
    expect(
      within(panel).getByRole("article", { name: "Updatable" }),
    ).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: /^Errors/ }));
    expect(
      within(panel).getByRole("article", { name: "Broken" }),
    ).toBeInTheDocument();
    expect(within(panel).getByText("Load error")).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: /^All/ }));

    const search = screen.getByRole("textbox", {
      name: "Search plugins, capabilities, Skills, categories",
    });
    await user.type(search, "active-skill");
    expect(
      within(panel).getByRole("article", { name: "Agent Team Active" }),
    ).toBeInTheDocument();
    expect(
      within(panel).queryByRole("article", { name: "Disabled Tool" }),
    ).toBeNull();
    await user.clear(search);
    await user.type(search, "missing-z");
    expect(
      await screen.findByText("No installed plugins match your search."),
    ).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Clear filters" }));
    expect(search).toHaveValue("");
    const clearedPanel = await screen.findByTestId("installed-panel");
    expect(
      within(clearedPanel).getByRole("article", { name: "Agent Team Active" }),
    ).toBeInTheDocument();

    const updatableRow = within(clearedPanel).getByRole("article", {
      name: "Updatable",
    });
    await user.click(
      within(updatableRow).getByRole("button", { name: "Update" }),
    );
    await waitFor(() =>
      expect(updatePlugin).toHaveBeenCalledWith("acme.updatable", {
        approve_access_growth: false,
      }),
    );
    expect(await screen.findByText("Plugin updated.")).toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: "Back to Plugins" }),
    ).toBeNull();
    expect(screen.getByTestId("installed-panel")).toBeInTheDocument();
    await waitFor(() =>
      expect(
        within(
          within(screen.getByTestId("installed-panel")).getByRole("article", {
            name: "Updatable",
          }),
        ).queryByRole("button", { name: "Update" }),
      ).toBeNull(),
    );

    await user.click(
      within(screen.getByTestId("installed-panel")).getByRole("button", {
        name: "View details for Agent Team Active",
      }),
    );
    expect(
      await screen.findByRole("heading", {
        level: 1,
        name: "Agent Team Active",
      }),
    ).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Back to Plugins" }));
    expect(
      await screen.findByRole("heading", { level: 1, name: "Plugins" }),
    ).toBeInTheDocument();
    expect(screen.getByRole("tab", { name: "Installed" })).toHaveAttribute(
      "aria-selected",
      "true",
    );
    expect(screen.getByTestId("installed-panel")).toBeInTheDocument();
  });

  it("opens a scrollable versioned changelog popover on hover or click and dismisses with Escape", async () => {
    const user = userEvent.setup();
    const prompts = plugin({
      qualified_key: "braid.quick-prompts",
      id: "quick-prompts",
      name: "Quick Prompts",
      description: "Prompt presets.",
      version: "1.0.0",
      latest_version: "1.1.0",
      release_notes: [
        { version: "1.1.0", changelog: "Adds prompt presets." },
        { version: "1.0.0", changelog: "Initial release." },
      ],
    });
    const { client } = makeClient(
      {
        listPlugins: vi.fn(
          async (): Promise<PluginListResponse> => ({
            revision: 1,
            plugins: [prompts],
            catalog_sources: ["bundled"],
          }),
        ),
      },
      prompts,
    );
    render(<PluginMarketplacePage client={client} />);
    await screen.findByRole("article", { name: "Quick Prompts" });
    await user.click(screen.getByRole("tab", { name: "Installed" }));
    const row = await screen.findByRole("article", { name: "Quick Prompts" });
    const trigger = within(row).getByRole("button", {
      name: "Changelog for Quick Prompts",
    });
    expect(
      screen.queryByRole("dialog", { name: "Changelog for Quick Prompts" }),
    ).toBeNull();

    await user.hover(trigger);
    const hoverDialog = await screen.findByRole("dialog", {
      name: "Changelog for Quick Prompts",
    });
    expect(within(hoverDialog).getByText("v1.1.0")).toBeInTheDocument();
    expect(within(hoverDialog).getByText("v1.0.0")).toBeInTheDocument();
    expect(
      within(hoverDialog).getByText("Adds prompt presets."),
    ).toBeInTheDocument();
    expect(
      within(hoverDialog).getByText("Initial release."),
    ).toBeInTheDocument();
    expect(within(hoverDialog).getByText("Current")).toBeInTheDocument();
    expect(
      within(hoverDialog).getByText("Update available"),
    ).toBeInTheDocument();
    const body = screen.getByTestId("changelog-popover-body");
    expect(body).toHaveClass("overflow-y-auto");
    expect(body).toHaveClass("max-h-60");

    await user.unhover(trigger);
    await waitFor(() =>
      expect(
        screen.queryByRole("dialog", { name: "Changelog for Quick Prompts" }),
      ).toBeNull(),
    );

    await user.click(trigger);
    expect(
      await screen.findByRole("dialog", {
        name: "Changelog for Quick Prompts",
      }),
    ).toBeInTheDocument();
    await user.unhover(trigger);
    expect(
      screen.getByRole("dialog", { name: "Changelog for Quick Prompts" }),
    ).toBeInTheDocument();
    await user.keyboard("{Escape}");
    await waitFor(() =>
      expect(
        screen.queryByRole("dialog", { name: "Changelog for Quick Prompts" }),
      ).toBeNull(),
    );

    await user.click(trigger);
    expect(
      await screen.findByRole("dialog", {
        name: "Changelog for Quick Prompts",
      }),
    ).toBeInTheDocument();
    await user.click(
      screen.getByRole("heading", { level: 1, name: "Plugins" }),
    );
    await waitFor(() =>
      expect(
        screen.queryByRole("dialog", { name: "Changelog for Quick Prompts" }),
      ).toBeNull(),
    );
  });

  it("requires confirmation for access growth before updating from an installed row", async () => {
    const user = userEvent.setup();
    const grown = plugin({
      qualified_key: "braid.quick-prompts",
      id: "quick-prompts",
      name: "Quick Prompts",
      version: "1.0.0",
      latest_version: "1.1.0",
      access_growth: true,
      execution: "declarative",
      latest_execution: "sidecar",
      capabilities: ["thread:read"],
      latest_capabilities: ["thread:read", "agent:spawn"],
    });
    const updatePlugin = vi.fn(async (key: string) =>
      actionResponse({
        plugin: {
          ...grown,
          qualified_key: key,
          version: "1.1.0",
          latest_version: null,
          access_growth: false,
        },
        message: "Plugin updated.",
      }),
    );
    const { client } = makeClient(
      {
        listPlugins: vi.fn(
          async (): Promise<PluginListResponse> => ({
            revision: 1,
            plugins: [grown],
            catalog_sources: ["bundled"],
          }),
        ),
        updatePlugin,
      },
      grown,
    );
    render(<PluginMarketplacePage client={client} />);
    await screen.findByRole("article", { name: "Quick Prompts" });
    await user.click(screen.getByRole("tab", { name: "Installed" }));
    const row = await screen.findByRole("article", { name: "Quick Prompts" });
    await user.click(within(row).getByRole("button", { name: "Update" }));

    expect(updatePlugin).not.toHaveBeenCalled();
    const dialog = await screen.findByRole("dialog", {
      name: "Confirm permission and execution tier changes",
    });
    expect(within(dialog).getByText("v1.0.0 → v1.1.0")).toBeInTheDocument();
    expect(within(dialog).getByText("Declarative")).toBeInTheDocument();
    expect(within(dialog).getByText("Sidecar")).toBeInTheDocument();
    expect(within(dialog).getByText("1 → 2")).toBeInTheDocument();
    expect(
      within(dialog).getByText("Spawn child agents in threads"),
    ).toBeInTheDocument();
    expect(within(dialog).getByText("agent:spawn")).toBeInTheDocument();
    expect(
      within(dialog).getByText(/This update expands access/),
    ).toBeInTheDocument();

    await user.click(within(dialog).getByRole("button", { name: "Cancel" }));
    await waitFor(() =>
      expect(
        screen.queryByRole("dialog", {
          name: "Confirm permission and execution tier changes",
        }),
      ).toBeNull(),
    );
    expect(updatePlugin).not.toHaveBeenCalled();

    await user.click(
      within(screen.getByRole("article", { name: "Quick Prompts" })).getByRole(
        "button",
        { name: "Update" },
      ),
    );
    const confirmDialog = await screen.findByRole("dialog", {
      name: "Confirm permission and execution tier changes",
    });
    await user.click(
      within(confirmDialog).getByRole("button", { name: "Confirm and update" }),
    );
    await waitFor(() =>
      expect(updatePlugin).toHaveBeenCalledWith("braid.quick-prompts", {
        approve_access_growth: true,
      }),
    );
    await waitFor(() =>
      expect(
        screen.queryByRole("dialog", {
          name: "Confirm permission and execution tier changes",
        }),
      ).toBeNull(),
    );
    expect(await screen.findByText("Plugin updated.")).toBeInTheDocument();
  });

  it("confirms again when an update response reports access growth", async () => {
    const user = userEvent.setup();
    const base = plugin({
      qualified_key: "braid.quick-prompts",
      id: "quick-prompts",
      name: "Quick Prompts",
      version: "1.0.0",
      latest_version: "1.1.0",
      access_growth: false,
    });
    const updatePlugin = vi
      .fn()
      .mockResolvedValueOnce(
        actionResponse({
          plugin: { ...base, access_growth: true },
          message: "Permission review required.",
        }),
      )
      .mockResolvedValueOnce(
        actionResponse({
          plugin: {
            ...base,
            version: "1.1.0",
            latest_version: null,
            access_growth: false,
          },
          message: "Plugin updated.",
        }),
      );
    const { client } = makeClient(
      {
        listPlugins: vi.fn(
          async (): Promise<PluginListResponse> => ({
            revision: 1,
            plugins: [base],
            catalog_sources: ["bundled"],
          }),
        ),
        updatePlugin,
      },
      base,
    );
    render(<PluginMarketplacePage client={client} />);
    await screen.findByRole("article", { name: "Quick Prompts" });
    await user.click(screen.getByRole("tab", { name: "Installed" }));
    const row = await screen.findByRole("article", { name: "Quick Prompts" });
    await user.click(within(row).getByRole("button", { name: "Update" }));
    await waitFor(() =>
      expect(updatePlugin).toHaveBeenCalledWith("braid.quick-prompts", {
        approve_access_growth: false,
      }),
    );
    expect(
      await screen.findByText("Permission review required."),
    ).toBeInTheDocument();
    const dialog = await screen.findByRole("dialog", {
      name: "Confirm permission and execution tier changes",
    });
    await user.click(
      within(dialog).getByRole("button", { name: "Confirm and update" }),
    );
    await waitFor(() =>
      expect(updatePlugin).toHaveBeenCalledWith("braid.quick-prompts", {
        approve_access_growth: true,
      }),
    );
    expect(updatePlugin).toHaveBeenCalledTimes(2);
    expect(await screen.findByText("Plugin updated.")).toBeInTheDocument();
  });

  it("validates local packages, blocks invalid installs and opens the installed plugin detail", async () => {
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
    await screen.findByRole("article", { name: "Agent Team" });
    await user.click(screen.getByRole("tab", { name: "Installed" }));
    await user.click(
      await screen.findByRole("button", { name: "Local install" }),
    );
    const dialog = await screen.findByRole("dialog", { name: "Local install" });
    const pathInput = within(dialog).getByLabelText(
      "Local plugin directory path",
    );
    expect(
      within(dialog).getByRole("button", { name: "Validate" }),
    ).toBeDisabled();
    await user.type(pathInput, "/plugins/local");
    await user.click(within(dialog).getByRole("button", { name: "Validate" }));

    expect(await within(dialog).findByText("Invalid")).toBeInTheDocument();
    expect(
      within(dialog).getByText("Fix the failing checks before installing."),
    ).toBeInTheDocument();
    expect(
      within(dialog).getByText("Engine range is incompatible with this host."),
    ).toBeInTheDocument();
    expect(within(dialog).getByLabelText("Passed")).toBeInTheDocument();
    expect(within(dialog).getByLabelText("Failed")).toBeInTheDocument();
    expect(
      within(dialog).getByRole("button", { name: "Install and enable" }),
    ).toBeDisabled();
    expect(client.installPlugin).not.toHaveBeenCalled();

    await user.click(within(dialog).getByRole("button", { name: "Validate" }));
    expect(await within(dialog).findByText("Valid")).toBeInTheDocument();
    const installButton = within(dialog).getByRole("button", {
      name: "Install and enable",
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
      await screen.findByRole("heading", { level: 1, name: "Local Plugin" }),
    ).toBeInTheDocument();
    expect(await screen.findByText("Plugin installed.")).toBeInTheDocument();
    expect(screen.queryByRole("dialog", { name: "Local install" })).toBeNull();
  });

  it("routes a rejected access-growth local install through confirmation and retries with approval", async () => {
    const user = userEvent.setup();
    const installedPlugin = plugin({
      qualified_key: "braid.local",
      id: "local",
      name: "Local Plugin",
      installed: true,
      enabled: true,
      status: "active",
      source: { kind: "local-path", location: "/plugins/local" },
    });
    const installPlugin = vi
      .fn<(request: PluginInstallRequest) => Promise<PluginActionResponse>>()
      .mockRejectedValueOnce(
        new Error("access_growth: added capabilities: agent:spawn"),
      )
      .mockRejectedValueOnce(
        new Error("access_growth: added capabilities: agent:spawn"),
      )
      .mockResolvedValueOnce(
        actionResponse({
          plugin: installedPlugin,
          message: "Plugin installed.",
        }),
      );
    const { client } = makeClient({ installPlugin });
    render(<PluginMarketplacePage client={client} />);
    await screen.findByRole("article", { name: "Agent Team" });
    await user.click(screen.getByRole("tab", { name: "Installed" }));
    await user.click(
      await screen.findByRole("button", { name: "Local install" }),
    );
    const localDialog = await screen.findByRole("dialog", {
      name: "Local install",
    });
    await user.type(
      within(localDialog).getByLabelText("Local plugin directory path"),
      "/plugins/local",
    );
    await user.click(
      within(localDialog).getByRole("button", { name: "Validate" }),
    );
    expect(await within(localDialog).findByText("Valid")).toBeInTheDocument();
    await user.click(
      within(localDialog).getByRole("button", { name: "Install and enable" }),
    );
    await waitFor(() =>
      expect(installPlugin).toHaveBeenCalledWith({
        source: { kind: "local-path", location: "/plugins/local" },
        approve_access_growth: false,
      }),
    );
    const growthDialog = await screen.findByRole("dialog", {
      name: "Confirm permission and execution tier changes",
    });
    expect(within(growthDialog).getByText("braid.local")).toBeInTheDocument();
    expect(within(growthDialog).getByText("v1.0.0")).toBeInTheDocument();
    expect(
      within(growthDialog).getByText(/This plugin requests access/),
    ).toBeInTheDocument();
    expect(
      screen.queryByRole("heading", { level: 1, name: "Local Plugin" }),
    ).toBeNull();
    expect(screen.queryByText("Plugin installed.")).toBeNull();

    await user.click(
      within(growthDialog).getByRole("button", { name: "Cancel" }),
    );
    await waitFor(() =>
      expect(
        screen.queryByRole("dialog", {
          name: "Confirm permission and execution tier changes",
        }),
      ).toBeNull(),
    );
    expect(installPlugin).toHaveBeenCalledTimes(1);
    expect(
      screen.getByRole("dialog", { name: "Local install" }),
    ).toBeInTheDocument();
    expect(
      screen.queryByRole("heading", { level: 1, name: "Local Plugin" }),
    ).toBeNull();

    await user.click(
      within(screen.getByRole("dialog", { name: "Local install" })).getByRole(
        "button",
        { name: "Install and enable" },
      ),
    );
    const retryDialog = await screen.findByRole("dialog", {
      name: "Confirm permission and execution tier changes",
    });
    await user.click(
      within(retryDialog).getByRole("button", { name: "Confirm and install" }),
    );
    await waitFor(() =>
      expect(installPlugin).toHaveBeenLastCalledWith({
        source: { kind: "local-path", location: "/plugins/local" },
        approve_access_growth: true,
      }),
    );
    expect(installPlugin).toHaveBeenCalledTimes(3);
    await waitFor(() =>
      expect(
        screen.queryByRole("dialog", {
          name: "Confirm permission and execution tier changes",
        }),
      ).toBeNull(),
    );
    expect(screen.queryByRole("dialog", { name: "Local install" })).toBeNull();
    expect(
      await screen.findByRole("heading", { level: 1, name: "Local Plugin" }),
    ).toBeInTheDocument();
    expect(await screen.findByText("Plugin installed.")).toBeInTheDocument();
  });

  it("routes a local install response reporting access growth into confirmation", async () => {
    const user = userEvent.setup();
    const localPlugin = plugin({
      qualified_key: "braid.local",
      id: "local",
      name: "Local Plugin",
      installed: true,
      enabled: true,
      status: "active",
      execution: "declarative",
      capabilities: ["thread:read"],
      latest_capabilities: [],
      access_growth: true,
      source: { kind: "local-path", location: "/plugins/local" },
    });
    const installPlugin = vi
      .fn<(request: PluginInstallRequest) => Promise<PluginActionResponse>>()
      .mockResolvedValueOnce(
        actionResponse({
          plugin: localPlugin,
          message: "Permission review required.",
        }),
      )
      .mockResolvedValueOnce(
        actionResponse({
          plugin: { ...localPlugin, access_growth: false },
          message: "Plugin installed.",
        }),
      );
    const { client } = makeClient({ installPlugin });
    render(<PluginMarketplacePage client={client} />);
    await screen.findByRole("article", { name: "Agent Team" });
    await user.click(screen.getByRole("tab", { name: "Installed" }));
    await user.click(
      await screen.findByRole("button", { name: "Local install" }),
    );
    const localDialog = await screen.findByRole("dialog", {
      name: "Local install",
    });
    await user.type(
      within(localDialog).getByLabelText("Local plugin directory path"),
      "/plugins/local",
    );
    await user.click(
      within(localDialog).getByRole("button", { name: "Validate" }),
    );
    expect(await within(localDialog).findByText("Valid")).toBeInTheDocument();
    await user.click(
      within(localDialog).getByRole("button", { name: "Install and enable" }),
    );
    await waitFor(() =>
      expect(installPlugin).toHaveBeenCalledWith({
        source: { kind: "local-path", location: "/plugins/local" },
        approve_access_growth: false,
      }),
    );
    const growthDialog = await screen.findByRole("dialog", {
      name: "Confirm permission and execution tier changes",
    });
    expect(within(growthDialog).getByText("0 → 1")).toBeInTheDocument();
    expect(within(growthDialog).getByText("thread:read")).toBeInTheDocument();
    expect(
      screen.queryByRole("heading", { level: 1, name: "Local Plugin" }),
    ).toBeNull();
    expect(screen.queryByText("Plugin installed.")).toBeNull();

    await user.click(
      within(growthDialog).getByRole("button", { name: "Confirm and install" }),
    );
    await waitFor(() =>
      expect(installPlugin).toHaveBeenLastCalledWith({
        source: { kind: "local-path", location: "/plugins/local" },
        approve_access_growth: true,
      }),
    );
    expect(installPlugin).toHaveBeenCalledTimes(2);
    await waitFor(() =>
      expect(
        screen.queryByRole("dialog", {
          name: "Confirm permission and execution tier changes",
        }),
      ).toBeNull(),
    );
    expect(screen.queryByRole("dialog", { name: "Local install" })).toBeNull();
    expect(
      await screen.findByRole("heading", { level: 1, name: "Local Plugin" }),
    ).toBeInTheDocument();
    expect(await screen.findByText("Plugin installed.")).toBeInTheDocument();
  });

  it("uninstalls through a confirmation dialog with an opt-in local data purge", async () => {
    const user = userEvent.setup();
    const quick = plugin({
      qualified_key: "braid.quick-prompts",
      id: "quick-prompts",
      name: "Quick Prompts",
      description: "Prompt presets.",
    });
    const other = plugin({
      qualified_key: "braid.other",
      id: "other",
      name: "Other Plugin",
      description: "Another plugin.",
      contributes: contributions(),
    });
    const { client } = makeClient({
      listPlugins: vi.fn(
        async (): Promise<PluginListResponse> => ({
          revision: 1,
          plugins: [quick, other],
          catalog_sources: ["bundled"],
        }),
      ),
    });
    render(<PluginMarketplacePage client={client} />);
    await screen.findByRole("article", { name: "Quick Prompts" });
    await user.click(screen.getByRole("tab", { name: "Installed" }));
    await user.click(
      screen.getByRole("button", { name: "View details for Quick Prompts" }),
    );
    await screen.findByRole("heading", { level: 1, name: "Quick Prompts" });
    await user.click(
      screen.getByRole("button", { name: "More actions for Quick Prompts" }),
    );
    await user.click(screen.getByRole("menuitem", { name: "Uninstall…" }));
    const dialog = await screen.findByRole("dialog", {
      name: "Uninstall Quick Prompts?",
    });
    const checkbox = within(dialog).getByRole("checkbox", {
      name: "Also delete this plugin's local data",
    });
    expect(checkbox).not.toBeChecked();
    await user.click(within(dialog).getByRole("button", { name: "Uninstall" }));
    await waitFor(() =>
      expect(client.uninstallPlugin).toHaveBeenCalledWith(
        "braid.quick-prompts",
        { purgeData: false },
      ),
    );
    await waitFor(() =>
      expect(
        screen.queryByRole("dialog", { name: "Uninstall Quick Prompts?" }),
      ).toBeNull(),
    );
    expect(
      await screen.findByRole("heading", { level: 1, name: "Plugins" }),
    ).toBeInTheDocument();

    await user.click(
      screen.getByRole("button", { name: "More actions for Other Plugin" }),
    );
    await user.click(screen.getByRole("menuitem", { name: "Uninstall…" }));
    const purgeDialog = await screen.findByRole("dialog", {
      name: "Uninstall Other Plugin?",
    });
    await user.click(
      within(purgeDialog).getByRole("checkbox", {
        name: "Also delete this plugin's local data",
      }),
    );
    await user.click(
      within(purgeDialog).getByRole("button", { name: "Uninstall" }),
    );
    await waitFor(() =>
      expect(client.uninstallPlugin).toHaveBeenCalledWith("braid.other", {
        purgeData: true,
      }),
    );
  });

  it("shows a grouped, collapsible inventory in By content mode with truncation, search and anchor navigation", async () => {
    const user = userEvent.setup();
    const active = plugin({
      qualified_key: "acme.content-pack",
      id: "content-pack",
      publisher: "acme",
      name: "Content Pack",
      description: "Bundles content.",
      official: false,
      categories: ["productivity"],
      source: { kind: "catalog", location: "acme.content-pack" },
      contributes: contributions({
        skills: Array.from({ length: 7 }, (_, index) => ({
          name: `/skill-${index + 1}`,
          description: `Skill ${index + 1} description`,
        })),
        commands: Array.from({ length: 7 }, (_, index) => ({
          id: `command.${index + 1}`,
          title: `Command ${index + 1}`,
          surfaces: ["palette"] as const,
        })),
        composer_mentions: ["@mention-one", "@mention-two"],
        agents: [
          {
            agent_id: "lead",
            display_name: "Lead",
            can_delegate: true,
            max_child_depth: 1,
          },
        ],
        mcp_servers: [
          { name: "pack-server", transport: "host-bridge", args: [] },
        ],
      }),
    });
    const disabled = plugin({
      qualified_key: "acme.hidden",
      id: "hidden",
      publisher: "acme",
      name: "Hidden Pack",
      description: "Disabled content.",
      official: false,
      enabled: false,
      status: "disabled",
      contributes: contributions({
        skills: [{ name: "/hidden-skill", description: "Hidden" }],
      }),
    });
    const available = plugin({
      qualified_key: "acme.available",
      id: "available",
      publisher: "acme",
      name: "Available Pack",
      description: "Not installed.",
      official: false,
      installed: false,
      enabled: false,
      status: "available",
      contributes: contributions({
        skills: [{ name: "/available-skill", description: "Available" }],
      }),
    });
    const { client } = makeClient({
      listPlugins: vi.fn(
        async (): Promise<PluginListResponse> => ({
          revision: 1,
          plugins: [active, disabled, available],
          catalog_sources: ["bundled"],
        }),
      ),
    });
    render(<PluginMarketplacePage client={client} />);
    await screen.findByRole("article", { name: "Content Pack" });
    await user.click(screen.getByRole("tab", { name: "Installed" }));
    await user.click(screen.getByRole("tab", { name: "By content" }));

    const skillsGroup = await screen.findByTestId("content-group-skills");
    expect(within(skillsGroup).getByText("/skill-1")).toBeInTheDocument();
    expect(within(skillsGroup).getByText("/skill-6")).toBeInTheDocument();
    expect(within(skillsGroup).queryByText("/skill-7")).toBeNull();
    expect(
      within(skillsGroup).getByRole("button", { name: "Show 1 more" }),
    ).toBeInTheDocument();
    expect(screen.queryByText("/hidden-skill")).toBeNull();
    expect(screen.queryByText("/available-skill")).toBeNull();
    await user.click(
      within(skillsGroup).getByRole("button", { name: "Show 1 more" }),
    );
    expect(within(skillsGroup).getByText("/skill-7")).toBeInTheDocument();

    const commandsGroup = screen.getByTestId("content-group-commands");
    expect(within(commandsGroup).getByText("Command 6")).toBeInTheDocument();
    expect(within(commandsGroup).queryByText("Command 7")).toBeNull();
    await user.click(
      within(commandsGroup).getByRole("button", { name: "Show 3 more" }),
    );
    expect(within(commandsGroup).getByText("Command 7")).toBeInTheDocument();
    expect(within(commandsGroup).getByText("@mention-one")).toBeInTheDocument();
    expect(screen.getByTestId("content-group-agents")).toHaveTextContent(
      "Lead",
    );
    expect(screen.getByTestId("content-group-mcp")).toHaveTextContent(
      "pack-server",
    );

    const skillsHeader = within(skillsGroup).getByRole("button", {
      name: /Skills & rules/,
    });
    await user.click(skillsHeader);
    expect(skillsHeader).toHaveAttribute("aria-expanded", "false");
    expect(within(skillsGroup).queryByText("/skill-1")).toBeNull();
    await user.click(skillsHeader);
    expect(skillsHeader).toHaveAttribute("aria-expanded", "true");
    expect(within(skillsGroup).getByText("/skill-1")).toBeInTheDocument();

    const search = screen.getByRole("textbox", {
      name: "Search plugins, capabilities, Skills, categories",
    });
    await user.type(search, "skill-7");
    expect(screen.getByText("/skill-7")).toBeInTheDocument();
    expect(screen.queryByText("/skill-1")).toBeNull();
    expect(screen.queryByText("Command 1")).toBeNull();
    await user.clear(search);
    await user.type(search, "does-not-exist");
    expect(
      await screen.findByText("No content matches your search."),
    ).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Clear search" }));
    expect(search).toHaveValue("");

    const scrollIntoView = vi.fn();
    const original = Element.prototype.scrollIntoView;
    Object.defineProperty(Element.prototype, "scrollIntoView", {
      configurable: true,
      value: scrollIntoView,
    });
    try {
      await user.click(
        within(screen.getByTestId("content-group-skills")).getByRole("button", {
          name: /skill-2/,
        }),
      );
      expect(
        await screen.findByRole("heading", { level: 1, name: "Content Pack" }),
      ).toBeInTheDocument();
      expect(screen.getByRole("button", { name: "Contents" })).toHaveAttribute(
        "aria-current",
        "location",
      );
      expect(document.getElementById("plugin-detail-skills")).not.toBeNull();
      expect(scrollIntoView).toHaveBeenCalled();
    } finally {
      if (original) {
        Object.defineProperty(Element.prototype, "scrollIntoView", {
          configurable: true,
          value: original,
        });
      } else {
        delete (Element.prototype as { scrollIntoView?: unknown })
          .scrollIntoView;
      }
    }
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
    await user.click(screen.getByRole("tab", { name: "Installed" }));
    expect(screen.getByText("No plugins installed yet.")).toBeInTheDocument();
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
      await screen.findByRole("article", { name: "Agent Team" }),
    ).toBeInTheDocument();
    expect(retryClient.listPlugins).toHaveBeenCalledTimes(2);
    errorView.unmount();

    const readOnlyPlugin = plugin({
      qualified_key: "acme.readonly",
      id: "readonly",
      publisher: "acme",
      name: "Read Only Plugin",
      description: "Cannot be changed.",
      official: false,
      latest_version: "1.1.0",
      release_notes: [{ version: "1.0.0", changelog: "Initial" }],
      categories: ["notes"],
      source: { kind: "catalog", location: "acme.readonly" },
    });
    const readOnlyAvailable = plugin({
      qualified_key: "acme.available",
      id: "available",
      publisher: "acme",
      name: "Workspace Notes",
      description: "Available but disabled in read-only.",
      installed: false,
      enabled: false,
      status: "available",
      official: true,
      categories: ["notes"],
      source: { kind: "catalog", location: "acme.available" },
    });
    render(
      <PluginMarketplacePage
        client={client}
        plugins={[readOnlyPlugin, readOnlyAvailable]}
        loading={false}
        error={null}
        readOnly
      />,
    );
    expect(
      screen.getByText(/Read-only: plugin changes are disabled/),
    ).toBeInTheDocument();
    expect(
      within(
        screen.getByRole("article", { name: "Workspace Notes" }),
      ).getByRole("button", { name: "Add" }),
    ).toBeDisabled();
    await user.click(screen.getByRole("tab", { name: "Installed" }));
    expect(
      screen.getByRole("button", { name: "Local install" }),
    ).toBeDisabled();
    const row = await screen.findByRole("article", {
      name: "Read Only Plugin",
    });
    expect(
      within(row).getByRole("switch", { name: "Toggle Read Only Plugin" }),
    ).toBeDisabled();
    expect(within(row).getByRole("button", { name: "Update" })).toBeDisabled();
    const changelogButton = within(row).getByRole("button", {
      name: "Changelog for Read Only Plugin",
    });
    await user.hover(changelogButton);
    expect(
      await screen.findByRole("dialog", {
        name: "Changelog for Read Only Plugin",
      }),
    ).toBeInTheDocument();
    await user.keyboard("{Escape}");
    await waitFor(() =>
      expect(
        screen.queryByRole("dialog", {
          name: "Changelog for Read Only Plugin",
        }),
      ).toBeNull(),
    );
    await user.click(
      within(row).getByRole("button", {
        name: "View details for Read Only Plugin",
      }),
    );
    expect(
      await screen.findByRole("heading", {
        level: 1,
        name: "Read Only Plugin",
      }),
    ).toBeInTheDocument();
    expect(
      screen.getByRole("button", { name: "Update to v1.1.0" }),
    ).toBeDisabled();
    expect(
      screen.getByRole("switch", { name: "Toggle Read Only Plugin" }),
    ).toBeDisabled();
    await user.click(screen.getByRole("button", { name: "Back to Plugins" }));
    expect(
      await screen.findByRole("heading", { level: 1, name: "Plugins" }),
    ).toBeInTheDocument();
  });

  it("renders key Chinese labels under the zh catalog", async () => {
    const user = userEvent.setup();
    const zh = plugin({
      qualified_key: "braid.agent-team",
      id: "agent-team",
      name: "Agent Team",
      description: "Multi-agent Agent Team.",
      latest_version: "1.1.0",
      categories: ["agent-team"],
      release_notes: [{ version: "1.0.0", changelog: "Initial" }],
      contributes: contributions({
        skills: [{ name: "/orchestrate", description: "Delegate." }],
      }),
    });
    const { client } = makeClient(
      {
        listPlugins: vi.fn(
          async (): Promise<PluginListResponse> => ({
            revision: 1,
            plugins: [zh],
            catalog_sources: ["bundled"],
          }),
        ),
      },
      zh,
    );
    render(
      <I18nProvider language="zh">
        <PluginMarketplacePage client={client} />
      </I18nProvider>,
    );
    expect(
      await screen.findByRole("heading", { level: 1, name: "插件" }),
    ).toBeInTheDocument();
    expect(screen.getByRole("tab", { name: "市场" })).toBeInTheDocument();
    expect(screen.getByRole("tab", { name: "已安装" })).toBeInTheDocument();
    expect(
      screen.getByRole("textbox", {
        name: "搜索插件、能力、Skills、分类",
      }),
    ).toBeInTheDocument();
    expect(
      screen.getByText("更改会立即应用到当前主机，无需重启。"),
    ).toBeInTheDocument();
    expect(
      within(screen.getByRole("article", { name: "Agent Team" })).getByText(
        "官方",
      ),
    ).toBeInTheDocument();

    await user.click(screen.getByRole("tab", { name: "已安装" }));
    expect(
      await screen.findByRole("button", { name: "本地安装" }),
    ).toBeInTheDocument();
    expect(screen.getByRole("tab", { name: "按插件" })).toBeInTheDocument();
    expect(screen.getByRole("tab", { name: "按内容" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: /^全部/ })).toBeInTheDocument();

    await user.click(screen.getByRole("tab", { name: "市场" }));
    await user.click(screen.getByRole("article", { name: "Agent Team" }));
    expect(
      await screen.findByRole("button", { name: "概览" }),
    ).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "内容" })).toBeInTheDocument();
    expect(
      screen.getByRole("button", { name: "权限与执行" }),
    ).toBeInTheDocument();
    expect(
      screen.getByRole("button", { name: "更新日志" }),
    ).toBeInTheDocument();
    expect(
      screen.getByRole("button", { name: "更新到 v1.1.0" }),
    ).toBeInTheDocument();
    await user.click(
      screen.getByRole("button", { name: "Agent Team 的更多操作" }),
    );
    await user.click(screen.getByRole("menuitem", { name: "卸载…" }));
    expect(
      await screen.findByRole("dialog", { name: "卸载 Agent Team？" }),
    ).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "取消" }));
  });

  it("shows Permission review required only for updates with access growth and confirms install growth", async () => {
    const user = userEvent.setup();
    const growthUpdate = plugin({
      qualified_key: "acme.updating",
      id: "updating",
      publisher: "acme",
      name: "Growth Update",
      official: false,
      latest_version: "1.1.0",
      access_growth: true,
      source: { kind: "catalog", location: "acme.updating" },
    });
    const plainUpdate = plugin({
      qualified_key: "acme.plain",
      id: "plain",
      publisher: "acme",
      name: "Plain Update",
      official: false,
      latest_version: "1.1.0",
      access_growth: false,
      source: { kind: "catalog", location: "acme.plain" },
    });
    const growthInstall = plugin({
      qualified_key: "acme.installing",
      id: "installing",
      publisher: "acme",
      name: "Growth Install",
      official: false,
      installed: false,
      enabled: false,
      status: "available",
      access_growth: true,
      capabilities: ["thread:read"],
      latest_capabilities: ["thread:read"],
      source: { kind: "catalog", location: "acme.installing" },
    });
    const installPlugin = vi.fn(async (request: PluginInstallRequest) =>
      actionResponse({
        plugin: {
          ...growthInstall,
          installed: true,
          enabled: true,
          status: "active",
          source: request.source,
        },
        message: "Plugin installed.",
      }),
    );
    const { client } = makeClient({
      listPlugins: vi.fn(
        async (): Promise<PluginListResponse> => ({
          revision: 1,
          plugins: [growthUpdate, plainUpdate, growthInstall],
          catalog_sources: ["bundled"],
        }),
      ),
      installPlugin,
    });
    render(<PluginMarketplacePage client={client} />);
    await screen.findByRole("article", { name: "Growth Install" });

    const growthUpdateCard = screen.getByRole("article", {
      name: "Growth Update",
    });
    expect(
      within(growthUpdateCard).getByText("Permission review required"),
    ).toBeInTheDocument();
    expect(
      within(screen.getByRole("article", { name: "Plain Update" })).queryByText(
        "Permission review required",
      ),
    ).toBeNull();
    const installCard = screen.getByRole("article", {
      name: "Growth Install",
    });
    expect(
      within(installCard).queryByText("Permission review required"),
    ).toBeNull();
    await user.click(within(installCard).getByRole("button", { name: "Add" }));

    const dialog = await screen.findByRole("dialog", {
      name: "Confirm permission and execution tier changes",
    });
    expect(within(dialog).getByText("0 → 1")).toBeInTheDocument();
    expect(
      within(dialog).getByText("Read thread metadata and messages"),
    ).toBeInTheDocument();
    expect(within(dialog).getByText("thread:read")).toBeInTheDocument();
    await user.click(
      within(dialog).getByRole("button", { name: "Confirm and install" }),
    );
    await waitFor(() =>
      expect(installPlugin).toHaveBeenCalledWith({
        source: { kind: "catalog", location: "acme.installing" },
        approve_access_growth: true,
      }),
    );
    expect(await screen.findByText("Plugin installed.")).toBeInTheDocument();
  });

  it("refreshes the catalog from the toolbar button and adopts the returned snapshot", async () => {
    const user = userEvent.setup();
    const initial = plugin({
      qualified_key: "acme.refresh",
      id: "refresh",
      publisher: "acme",
      name: "Before Refresh",
      installed: false,
      enabled: false,
      status: "available",
      source: { kind: "catalog", location: "acme.refresh" },
    });
    const refreshedPlugin = plugin({
      qualified_key: "acme.refresh",
      id: "refresh",
      publisher: "acme",
      name: "After Refresh",
      installed: false,
      enabled: false,
      status: "available",
      source: { kind: "catalog", location: "acme.refresh" },
    });
    const catalogStatus: PluginCatalogStatus = {
      url: "https://github.com/hengboy/braid-plugins.git",
      git_ref: "main",
      commit: "abc123",
      fetched_at: 20,
      cached: true,
      error: null,
    };
    const refreshed: PluginListResponse = {
      revision: 4,
      plugins: [refreshedPlugin],
      catalog_sources: [catalogStatus.url],
      catalog_status: catalogStatus,
    };
    let resolveRefresh: ((value: PluginListResponse) => void) | undefined;
    const refreshPlugins = vi.fn(
      () =>
        new Promise<PluginListResponse>((resolve) => {
          resolveRefresh = resolve;
        }),
    );
    const onPluginsChanged = vi.fn();
    const { client } = makeClient({
      listPlugins: vi.fn(
        async (): Promise<PluginListResponse> => ({
          revision: 1,
          plugins: [initial],
          catalog_sources: ["bundled"],
        }),
      ),
      refreshPlugins,
    });
    render(
      <PluginMarketplacePage
        client={client}
        onPluginsChanged={onPluginsChanged}
      />,
    );
    await screen.findByRole("article", { name: "Before Refresh" });
    const refreshButton = screen.getByRole("button", {
      name: "Refresh plugins",
    });
    expect(refreshButton).toBeEnabled();
    await user.click(refreshButton);
    await waitFor(() => expect(refreshPlugins).toHaveBeenCalledTimes(1));
    expect(refreshButton).toBeDisabled();
    expect(refreshButton).toHaveAttribute("aria-busy", "true");
    await act(async () => {
      resolveRefresh?.(refreshed);
    });
    expect(
      await screen.findByRole("article", { name: "After Refresh" }),
    ).toBeInTheDocument();
    expect(onPluginsChanged).toHaveBeenLastCalledWith(refreshed);
    await waitFor(() => expect(refreshButton).toBeEnabled());
  });

  it("reports a controlled refresh to onReload and onPluginsChanged", async () => {
    const user = userEvent.setup();
    const onReload = vi.fn();
    const onPluginsChanged = vi.fn();
    const refreshed: PluginListResponse = {
      revision: 5,
      plugins: [plugin({ name: "Refreshed Controlled" })],
      catalog_sources: ["https://github.com/hengboy/braid-plugins.git"],
      catalog_status: {
        url: "https://github.com/hengboy/braid-plugins.git",
        git_ref: "main",
        commit: "def456",
        fetched_at: 30,
        cached: true,
        error: null,
      },
    };
    const refreshPlugins = vi.fn(async () => refreshed);
    const { client } = makeClient({ refreshPlugins });
    render(
      <PluginMarketplacePage
        client={client}
        plugins={[plugin()]}
        loading={false}
        error={null}
        catalogStatus={null}
        onReload={onReload}
        onPluginsChanged={onPluginsChanged}
      />,
    );
    await user.click(screen.getByRole("button", { name: "Refresh plugins" }));
    await waitFor(() => expect(refreshPlugins).toHaveBeenCalledTimes(1));
    expect(onReload).toHaveBeenCalledTimes(1);
    expect(onPluginsChanged).toHaveBeenCalledWith(refreshed);
  });

  it("shows a catalog error banner while cached plugins still render", async () => {
    const user = userEvent.setup();
    const catalogStatus: PluginCatalogStatus = {
      url: "https://github.com/hengboy/braid-plugins.git",
      git_ref: "main",
      commit: "abc123",
      fetched_at: 10,
      cached: true,
      error: "fatal: could not read from remote repository",
    };
    const cached = plugin();
    const refreshed: PluginListResponse = {
      revision: 2,
      plugins: [cached],
      catalog_sources: [catalogStatus.url],
      catalog_status: { ...catalogStatus, error: null, fetched_at: 20 },
    };
    const refreshPlugins = vi.fn(async () => refreshed);
    const { client } = makeClient({
      listPlugins: vi.fn(
        async (): Promise<PluginListResponse> => ({
          revision: 1,
          plugins: [cached],
          catalog_sources: [catalogStatus.url],
          catalog_status: catalogStatus,
        }),
      ),
      refreshPlugins,
    });
    render(<PluginMarketplacePage client={client} />);
    expect(
      await screen.findByRole("article", { name: "Agent Team" }),
    ).toBeInTheDocument();
    const alert = screen.getByRole("alert");
    expect(
      within(alert).getByText("Catalog refresh failed"),
    ).toBeInTheDocument();
    expect(
      within(alert).getByText("fatal: could not read from remote repository"),
    ).toBeInTheDocument();
    await user.click(within(alert).getByRole("button", { name: "Refresh" }));
    await waitFor(() => expect(refreshPlugins).toHaveBeenCalledTimes(1));
    await waitFor(() => expect(screen.queryByRole("alert")).toBeNull());
    expect(
      screen.getByRole("article", { name: "Agent Team" }),
    ).toBeInTheDocument();

    await user.click(screen.getByRole("tab", { name: "Installed" }));
    expect(
      await screen.findByRole("article", { name: "Agent Team" }),
    ).toBeInTheDocument();
  });

  it("renders license, repository and homepage metadata in plugin details", async () => {
    const user = userEvent.setup();
    const metadataPlugin = plugin({
      qualified_key: "acme.metadata",
      id: "metadata",
      publisher: "acme",
      name: "Metadata Plugin",
      official: false,
      license: "MIT",
      repository: "https://github.com/hengboy/braid-plugins",
      homepage: "https://example.com/metadata",
      source: { kind: "catalog", location: "acme.metadata" },
    });
    const { client } = makeClient(
      {
        listPlugins: vi.fn(
          async (): Promise<PluginListResponse> => ({
            revision: 1,
            plugins: [metadataPlugin],
            catalog_sources: ["bundled"],
          }),
        ),
      },
      metadataPlugin,
    );
    render(<PluginMarketplacePage client={client} />);
    await user.click(
      await screen.findByRole("article", { name: "Metadata Plugin" }),
    );
    expect(
      await screen.findByRole("heading", {
        level: 1,
        name: "Metadata Plugin",
      }),
    ).toBeInTheDocument();
    expect(screen.getByText("License")).toBeInTheDocument();
    expect(screen.getByText("MIT")).toBeInTheDocument();
    const repositoryLink = screen.getByRole("link", {
      name: "https://github.com/hengboy/braid-plugins",
    });
    expect(repositoryLink).toHaveAttribute(
      "href",
      "https://github.com/hengboy/braid-plugins",
    );
    expect(repositoryLink).toHaveAttribute("target", "_blank");
    expect(repositoryLink).toHaveAttribute("rel", "noopener noreferrer");
    const homepageLink = screen.getByRole("link", {
      name: "https://example.com/metadata",
    });
    expect(homepageLink).toHaveAttribute(
      "href",
      "https://example.com/metadata",
    );
    expect(homepageLink).toHaveAttribute("target", "_blank");
    expect(homepageLink).toHaveAttribute("rel", "noopener noreferrer");
  });

  it("renders unsafe repository values as plain text instead of links", async () => {
    const user = userEvent.setup();
    const unsafePlugin = plugin({
      qualified_key: "acme.unsafe-meta",
      id: "unsafe-meta",
      publisher: "acme",
      name: "Unsafe Metadata",
      official: false,
      repository: "javascript:alert(1)",
      source: { kind: "catalog", location: "acme.unsafe-meta" },
    });
    const { client } = makeClient(
      {
        listPlugins: vi.fn(
          async (): Promise<PluginListResponse> => ({
            revision: 1,
            plugins: [unsafePlugin],
            catalog_sources: ["bundled"],
          }),
        ),
      },
      unsafePlugin,
    );
    render(<PluginMarketplacePage client={client} />);
    await user.click(
      await screen.findByRole("article", { name: "Unsafe Metadata" }),
    );
    expect(await screen.findByText("javascript:alert(1)")).toBeInTheDocument();
    expect(
      screen.queryByRole("link", { name: "javascript:alert(1)" }),
    ).toBeNull();
  });

  it("sends expected_catalog_commit on catalog install and update", async () => {
    const user = userEvent.setup();
    const installable = plugin({
      qualified_key: "acme.installable",
      id: "installable",
      publisher: "acme",
      name: "Installable",
      installed: false,
      enabled: false,
      status: "available",
      catalog_commit: "deadbeef",
      source: { kind: "catalog", location: "acme.installable" },
    });
    const updatable = plugin({
      qualified_key: "acme.updatable",
      id: "updatable",
      publisher: "acme",
      name: "Updatable",
      latest_version: "1.1.0",
      catalog_commit: "cafebabe",
      source: { kind: "catalog", location: "acme.updatable" },
    });
    const installPlugin = vi.fn(async (request: PluginInstallRequest) =>
      actionResponse({
        plugin: {
          ...installable,
          installed: true,
          enabled: true,
          status: "active",
          source: request.source,
        },
        message: "Plugin installed.",
      }),
    );
    const updatePlugin = vi.fn(
      async (key: string, _request?: PluginUpdateRequest) =>
        actionResponse({
          plugin: {
            ...updatable,
            qualified_key: key,
            version: "1.1.0",
            latest_version: null,
            access_growth: false,
          },
          message: "Plugin updated.",
        }),
    );
    const { client } = makeClient({
      listPlugins: vi.fn(
        async (): Promise<PluginListResponse> => ({
          revision: 1,
          plugins: [installable, updatable],
          catalog_sources: ["bundled"],
        }),
      ),
      installPlugin,
      updatePlugin,
    });
    render(<PluginMarketplacePage client={client} />);
    const installCard = await screen.findByRole("article", {
      name: "Installable",
    });
    await user.click(within(installCard).getByRole("button", { name: "Add" }));
    await waitFor(() =>
      expect(installPlugin).toHaveBeenCalledWith({
        source: { kind: "catalog", location: "acme.installable" },
        approve_access_growth: false,
        expected_catalog_commit: "deadbeef",
      }),
    );
    const updateCard = screen.getByRole("article", { name: "Updatable" });
    await user.click(
      within(updateCard).getByRole("button", { name: "Update" }),
    );
    await waitFor(() =>
      expect(updatePlugin).toHaveBeenCalledWith("acme.updatable", {
        approve_access_growth: false,
        expected_catalog_commit: "cafebabe",
      }),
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
      source: { kind: "catalog", location: "acme.notes" },
    });
    const bare = plugin({
      qualified_key: "acme.bare",
      id: "bare",
      publisher: "acme",
      name: "Bare",
      official: false,
      source: { kind: "catalog", location: "acme.bare" },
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
      source: { kind: "catalog", location: "acme.off" },
    });
    const sectioned = plugin({
      qualified_key: "braid.agent-team",
      id: "agent-team",
      publisher: "braid",
      name: "Agent Team",
      official: true,
      contributes: contributions({
        settings_sections: [
          settingsSection({
            id: "agent-team",
            title: "Agent Team",
            order: 10,
            mode: "panel",
            panel_id: "agent-team-settings",
            scopes: ["global", "project", "thread"],
          }),
        ],
      }),
      source: { kind: "catalog", location: "braid.agent-team" },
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

    await user.click(screen.getByRole("article", { name: "Notes" }));
    expect(
      await screen.findByRole("heading", { level: 1, name: "Notes" }),
    ).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Configure" }));
    expect(onConfigurePlugin).toHaveBeenCalledWith(
      expect.objectContaining({ qualified_key: "acme.notes" }),
    );

    await user.click(screen.getByRole("button", { name: "Back to Plugins" }));
    await user.click(screen.getByRole("article", { name: "Bare" }));
    expect(
      await screen.findByRole("heading", { level: 1, name: "Bare" }),
    ).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Configure" })).toBeNull();

    await user.click(screen.getByRole("button", { name: "Back to Plugins" }));
    await user.click(screen.getByRole("article", { name: "Off" }));
    expect(
      await screen.findByRole("heading", { level: 1, name: "Off" }),
    ).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Configure" })).toBeNull();

    await user.click(screen.getByRole("button", { name: "Back to Plugins" }));
    await user.click(screen.getByRole("article", { name: "Agent Team" }));
    expect(
      await screen.findByRole("heading", {
        level: 1,
        name: "Agent Team",
      }),
    ).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Configure" }));
    expect(onConfigurePlugin).toHaveBeenCalledWith(
      expect.objectContaining({ qualified_key: "braid.agent-team" }),
    );
  });

  it("keeps Configure disabled without an onConfigurePlugin callback", async () => {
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
      source: { kind: "catalog", location: "acme.notes" },
    });
    const { client } = makeClient({
      listPlugins: vi.fn(
        async (): Promise<PluginListResponse> => ({
          revision: 1,
          plugins: [configurable],
          catalog_sources: ["bundled"],
        }),
      ),
    });
    render(<PluginMarketplacePage client={client} />);
    await user.click(await screen.findByRole("article", { name: "Notes" }));
    expect(
      await screen.findByRole("heading", { level: 1, name: "Notes" }),
    ).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Configure" })).toBeDisabled();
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
        title: "Agent Team",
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
        pluginKey="braid.agent-team"
        panelId="agent-team-overview"
      />,
    );

    expect(await screen.findByText("Panel body")).toBeInTheDocument();
    expect(renderPluginPanel).toHaveBeenCalledWith(
      "braid.agent-team",
      "agent-team-overview",
      {
        thread_id: null,
        project_id: null,
        surface: null,
        scope: null,
        locale: "en",
        tab: null,
      },
    );
    await user.click(screen.getByRole("button", { name: "Ping" }));
    await waitFor(() =>
      expect(invokePluginPanelAction).toHaveBeenCalledWith(
        "braid.agent-team",
        "agent-team-overview",
        {
          action_id: "ping",
          payload: {},
          thread_id: null,
          project_id: null,
          surface: null,
          scope: null,
          locale: "en",
          tab: null,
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
          title: "Agent Team",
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
          title: "Agent Team",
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
        pluginKey="braid.agent-team"
        panelId="agent-team-overview"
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
        pluginKey="braid.agent-team"
        panelId="agent-team-overview"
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
        pluginKey="braid.agent-team"
        panelId="agent-team-overview"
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
        pluginKey="braid.agent-team"
        panelId="agent-team-overview"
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
        pluginKey="braid.agent-team"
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
      expect(updatePluginSettings).toHaveBeenCalledWith("braid.agent-team", {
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
        locale: "en",
        tab: null,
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
          locale: "en",
          tab: null,
        },
      ),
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
