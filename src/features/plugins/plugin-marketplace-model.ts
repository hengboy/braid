import type {
  PluginCapability,
  PluginExecutionProfile,
  PluginInstallSource,
  PluginReleaseNote,
  PluginSummary,
} from "@braid/protocol-ts";
import {
  getPluginSettingsCategoryEntries,
  isPluginUpdateAvailable,
  type PluginSettingsNavEntry,
  pluginHasSettingsPage,
} from "./plugin-registry";

/** Where a plugin comes from, as shown in badges and source filters. */
export type PluginOrigin = "official" | "community" | "self-developed";

/** Category buckets the market filter popover groups real category tokens into. */
export type PluginCategoryGroup =
  | "agent-team"
  | "productivity"
  | "workspace"
  | "development"
  | "other";

/** Source filter values offered by the market filter popover. */
export type PluginSourceFilter = "all" | PluginOrigin;

/** State filter values offered in the Installed view. */
export type PluginInstalledFilter =
  | "all"
  | "enabled"
  | "disabled"
  | "updates"
  | "errors";

/** How the Installed view lays out installed plugins. */
export type PluginInstalledMode = "plugin" | "content";

/** Top-level in-page detail sections. */
export type PluginDetailSection =
  | "overview"
  | "contents"
  | "permissions"
  | "changelog";

/** Content group anchors inside the detail Contents section. */
export type PluginContentSection = "commands" | "skills" | "mcp" | "extensions";

/** Any detail anchor a link may scroll to. */
export type PluginDetailAnchor = PluginDetailSection | PluginContentSection;

/** Groups rendered by the Installed "By content" inventory. */
export type PluginContentGroupId = "skills" | "commands" | "agents" | "mcp";

export const ORIGIN_LABEL_KEYS: Record<PluginOrigin, string> = {
  official: "Official",
  community: "Community",
  "self-developed": "Self-developed",
};

export const SOURCE_FILTER_LABEL_KEYS: Record<PluginSourceFilter, string> = {
  all: "All sources",
  official: "Official only",
  community: "Community only",
  "self-developed": "Self-developed only",
};

export const CATEGORY_GROUP_ORDER: readonly PluginCategoryGroup[] = [
  "agent-team",
  "productivity",
  "workspace",
  "development",
  "other",
];

export const CATEGORY_GROUP_LABEL_KEYS: Record<PluginCategoryGroup, string> = {
  "agent-team": "Agent Team",
  productivity: "Productivity",
  workspace: "Workspace",
  development: "Development",
  other: "Other",
};

export const CATEGORY_GROUP_DESCRIPTION_KEYS: Record<
  PluginCategoryGroup,
  string
> = {
  "agent-team":
    "Multi-agent Agent Team, agent orchestration and thread-level automation.",
  productivity: "Faster input, reusable instructions and prompt workflows.",
  workspace: "Bring documents, notes and workspace context into sessions.",
  development: "Connect code hosting, issue tracking and browser verification.",
  other: "Additional plugins that do not fit a fixed category.",
};

export const DETAIL_SECTION_ORDER: readonly PluginDetailSection[] = [
  "overview",
  "contents",
  "permissions",
  "changelog",
];

export const DETAIL_SECTION_LABEL_KEYS: Record<PluginDetailSection, string> = {
  overview: "Overview",
  contents: "Contents",
  permissions: "Permissions & execution",
  changelog: "Changelog",
};

export const CONTENT_GROUPS: readonly {
  id: PluginContentGroupId;
  labelKey: string;
  anchor: PluginContentSection;
}[] = [
  { id: "skills", labelKey: "Skills & rules", anchor: "skills" },
  { id: "commands", labelKey: "Commands & prompts", anchor: "commands" },
  { id: "agents", labelKey: "Custom Agents", anchor: "extensions" },
  { id: "mcp", labelKey: "MCP servers", anchor: "mcp" },
];

const CATEGORY_TOKEN_GROUPS: Record<string, PluginCategoryGroup> = {
  "agent-team": "agent-team",
  agents: "agent-team",
  productivity: "productivity",
  prompts: "productivity",
  notes: "workspace",
  ui: "workspace",
  docs: "workspace",
  knowledge: "workspace",
  developer: "development",
  integration: "development",
  testing: "development",
  review: "development",
};

/** Why a plugin runs the way it does and how much trust it needs. */
export type PluginExecutionMeta = {
  label: string;
  risk: string;
  description: string;
  tone: "neutral" | "info" | "warning";
};

const EXECUTION_METADATA: Record<PluginExecutionProfile, PluginExecutionMeta> =
  {
    data: {
      label: "Data-only",
      risk: "Low risk",
      description: "Reads host data without running executable code.",
      tone: "neutral",
    },
    declarative: {
      label: "Declarative",
      risk: "Low risk",
      description:
        "Contributes commands, settings and prompts without running custom code.",
      tone: "info",
    },
    "sandboxed-ui": {
      label: "Sandboxed UI",
      risk: "Moderate risk",
      description: "Renders a sandboxed UI panel inside the workbench.",
      tone: "info",
    },
    sidecar: {
      label: "Sidecar",
      risk: "Higher risk",
      description:
        "Runs a local sidecar process with the capabilities you approve.",
      tone: "warning",
    },
    unknown: {
      label: "Unknown",
      risk: "Unknown risk",
      description: "This execution profile is not recognized by this host.",
      tone: "neutral",
    },
  };

const CAPABILITY_DESCRIPTIONS: Record<PluginCapability, string> = {
  "thread:read": "Read thread metadata and messages",
  "thread:wakeup": "Wake or continue the lead thread",
  "agent:spawn": "Spawn child agents in threads",
  "agent:orchestrate": "Orchestrate delegated agents",
  "worktree:manage": "Create and manage git worktrees",
  "approval:request": "Request approvals for guarded actions",
  "workspace:read": "Read workspace files",
  "storage:own": "Store plugin-owned data",
  "settings:own": "Read and write its own settings",
  "mcp:register": "Register MCP servers",
  "notifications:show": "Show notifications",
  "providers:read": "Read provider and model metadata",
  unknown: "Unrecognized capability",
};

/** One example chip derived from real contributions only. */
export type PluginExample = {
  id: string;
  kind: "mention" | "command";
  label: string;
  copyValue: string;
};

/** One row in the detail Contents metadata aside. */
export type PluginContentsCounts = {
  commands: number;
  skills: number;
  mcp: number;
  extensions: number;
};

/** One grouped item in the Installed "By content" view. */
export type PluginContentItem = {
  id: string;
  kind: "skill" | "command" | "mention" | "role" | "mcp";
  name: string;
  description: string;
  detail: string;
  owner: PluginSummary;
  anchor: PluginContentSection;
  searchText: string;
};

export type PluginContentGroup = {
  id: PluginContentGroupId;
  labelKey: string;
  anchor: PluginContentSection;
  items: PluginContentItem[];
};

export type PluginGrowthMode = "install" | "update";

/** Minimal summary or synthetic candidate shown by the growth confirmation. */
export type PluginGrowthSubject = {
  name: string;
  version: string;
  latest_version?: string | null;
  execution: PluginExecutionProfile;
  capabilities: PluginCapability[];
  latest_execution?: PluginExecutionProfile | null;
  latest_capabilities: PluginCapability[];
};

export type PluginGrowthDetails = {
  mode: PluginGrowthMode;
  currentExecution: PluginExecutionProfile;
  nextExecution: PluginExecutionProfile;
  executionChanged: boolean;
  previousCapabilityCount: number;
  nextCapabilityCount: number;
  addedCapabilities: PluginCapability[];
};

export type InstalledStateCounts = {
  all: number;
  enabled: number;
  disabled: number;
  updates: number;
  errors: number;
};

/** Mutation callbacks and busy/read-only state shared by the views. */
export type PluginActionHandlers = {
  busy: string | null;
  readOnly: boolean;
  onInstall: (plugin: PluginSummary) => void;
  onUpdate: (plugin: PluginSummary) => void;
  onToggle: (plugin: PluginSummary) => void;
  onRollback: (plugin: PluginSummary) => void;
  onUninstall: (plugin: PluginSummary) => void;
};

/** Origin rule: local-path wins over `official`; otherwise official or community. */
export function pluginOrigin(plugin: PluginSummary): PluginOrigin {
  if (plugin.source?.kind === "local-path") {
    return "self-developed";
  }
  return plugin.official ? "official" : "community";
}

/** Maps real category tokens onto one stable category bucket. */
export function pluginCategoryGroup(
  plugin: PluginSummary,
): PluginCategoryGroup {
  for (const raw of plugin.categories ?? []) {
    const token = raw.trim().toLowerCase();
    if (token.length === 0) {
      continue;
    }
    if (Object.hasOwn(CATEGORY_TOKEN_GROUPS, token)) {
      return CATEGORY_TOKEN_GROUPS[token] ?? "other";
    }
  }
  return "other";
}

/**
 * Deterministic featured pick: first official uninstalled plugin, else first
 * official plugin, else first plugin.
 */
export function pickRecommendedPlugin(
  plugins: readonly PluginSummary[],
): PluginSummary | null {
  if (plugins.length === 0) {
    return null;
  }
  const officialUninstalled = plugins.find(
    (plugin) => plugin.official && !plugin.installed,
  );
  if (officialUninstalled) {
    return officialUninstalled;
  }
  const official = plugins.find((plugin) => plugin.official);
  return official ?? plugins[0] ?? null;
}

/** Maximum plugin icons the rotating recommended banner cycles through. */
export const RECOMMENDED_PLUGIN_LIMIT = 6;

/**
 * Deterministic featured list: the recommended plugin first, followed by the
 * remaining plugins in list order for the banner's automatic rotation.
 */
export function recommendedPluginCycle(
  plugins: readonly PluginSummary[],
  limit = RECOMMENDED_PLUGIN_LIMIT,
): PluginSummary[] {
  const primary = pickRecommendedPlugin(plugins);
  if (!primary) {
    return [];
  }
  const remaining = plugins.filter(
    (plugin) => plugin.qualified_key !== primary.qualified_key,
  );
  return [primary, ...remaining].slice(0, Math.max(1, limit));
}

/** Catalog fallback source used when a summary carries no explicit source. */
export function pluginInstallSource(
  plugin: PluginSummary,
): PluginInstallSource {
  return plugin.source ?? { kind: "catalog", location: plugin.qualified_key };
}

/** Release history with a single-entry fallback built from `changelog`. */
export function pluginReleaseNotes(plugin: PluginSummary): PluginReleaseNote[] {
  const notes = (plugin.release_notes ?? []).filter(
    (note) =>
      note.version.trim().length > 0 || note.changelog.trim().length > 0,
  );
  if (notes.length > 0) {
    return notes;
  }
  const changelog = plugin.changelog?.trim();
  if (!changelog) {
    return [];
  }
  const version = plugin.installed
    ? plugin.version
    : (plugin.latest_version ?? plugin.version);
  return [{ version, changelog }];
}

/** Bounded README text, or null when absent/blank. */
export function pluginReadme(plugin: PluginSummary): string | null {
  const readme = plugin.readme;
  return typeof readme === "string" && readme.trim().length > 0 ? readme : null;
}

/** Counts of plugins per market category bucket. */
export function marketCategoryCounts(
  plugins: readonly PluginSummary[],
): Record<PluginCategoryGroup, number> {
  const counts: Record<PluginCategoryGroup, number> = {
    "agent-team": 0,
    productivity: 0,
    workspace: 0,
    development: 0,
    other: 0,
  };
  for (const plugin of plugins) {
    counts[pluginCategoryGroup(plugin)] += 1;
  }
  return counts;
}

/** Whether an installed plugin is reporting a load error. */
export function pluginHasLoadError(plugin: PluginSummary): boolean {
  return (
    plugin.status === "error" ||
    (typeof plugin.error_message === "string" &&
      plugin.error_message.trim().length > 0)
  );
}

/** Counts for the Installed state filter chips. */
export function installedStateCounts(
  plugins: readonly PluginSummary[],
): InstalledStateCounts {
  const installed = plugins.filter((plugin) => plugin.installed);
  return {
    all: installed.length,
    enabled: installed.filter((plugin) => plugin.enabled).length,
    disabled: installed.filter((plugin) => !plugin.enabled).length,
    updates: installed.filter(isPluginUpdateAvailable).length,
    errors: installed.filter(pluginHasLoadError).length,
  };
}

/** Whether one installed plugin matches one Installed state chip. */
export function pluginMatchesInstalledFilter(
  plugin: PluginSummary,
  filter: PluginInstalledFilter,
): boolean {
  if (!plugin.installed) {
    return false;
  }
  switch (filter) {
    case "enabled":
      return plugin.enabled;
    case "disabled":
      return !plugin.enabled;
    case "updates":
      return isPluginUpdateAvailable(plugin);
    case "errors":
      return pluginHasLoadError(plugin);
    default:
      return true;
  }
}

/** Metadata for an execution profile, tolerant of unknown wire values. */
export function pluginExecutionMetadata(
  execution: PluginExecutionProfile | null | undefined,
): PluginExecutionMeta {
  const profile: PluginExecutionProfile =
    execution && Object.hasOwn(EXECUTION_METADATA, execution)
      ? execution
      : "unknown";
  return EXECUTION_METADATA[profile] ?? EXECUTION_METADATA.unknown;
}

/** Human-readable description for one host capability token. */
export function pluginCapabilityDescription(capability: string): string {
  if (Object.hasOwn(CAPABILITY_DESCRIPTIONS, capability)) {
    return (
      CAPABILITY_DESCRIPTIONS[capability as PluginCapability] ??
      CAPABILITY_DESCRIPTIONS.unknown
    );
  }
  return CAPABILITY_DESCRIPTIONS.unknown;
}

/** Version and execution/capability delta shown by the growth confirmation. */
export function pluginGrowthDetails(
  plugin: PluginGrowthSubject,
  mode: PluginGrowthMode,
): PluginGrowthDetails {
  const latestCapabilities =
    (plugin.latest_capabilities?.length ?? 0) > 0
      ? plugin.latest_capabilities
      : plugin.capabilities;
  const currentCapabilities =
    mode === "install" ? [] : [...(plugin.capabilities ?? [])];
  const nextCapabilities = [...(latestCapabilities ?? [])];
  const addedCapabilities: PluginCapability[] = [];
  for (const capability of nextCapabilities) {
    if (
      !currentCapabilities.includes(capability) &&
      !addedCapabilities.includes(capability)
    ) {
      addedCapabilities.push(capability);
    }
  }
  const nextExecution = plugin.latest_execution ?? plugin.execution;
  return {
    mode,
    currentExecution: plugin.execution,
    nextExecution,
    executionChanged: nextExecution !== plugin.execution,
    previousCapabilityCount: currentCapabilities.length,
    nextCapabilityCount: nextCapabilities.length,
    addedCapabilities,
  };
}

/** Update eligibility and the candidate version for one plugin summary. */
export type PluginUpdateEligibility = {
  updateAvailable: boolean;
  requiresGrowthReview: boolean;
  targetVersion: string;
};

export function pluginUpdateEligibility(
  plugin: PluginSummary,
): PluginUpdateEligibility {
  const updateAvailable = plugin.installed && isPluginUpdateAvailable(plugin);
  return {
    updateAvailable,
    requiresGrowthReview: updateAvailable && plugin.access_growth,
    targetVersion: plugin.latest_version ?? plugin.version,
  };
}

/** Number of panels, settings pages and Team Agents a plugin contributes. */
export function pluginExtensionCount(plugin: PluginSummary): number {
  const contributions = plugin.contributes;
  const settingsPages = getPluginSettingsCategoryEntries(plugin).length;
  return (
    (contributions?.panels?.length ?? 0) +
    (contributions?.agents?.length ?? 0) +
    settingsPages
  );
}

/** Counts shown for the detail Contents aside anchors. */
export function pluginContentsCounts(
  plugin: PluginSummary,
): PluginContentsCounts {
  const contributions = plugin.contributes;
  return {
    commands:
      (contributions?.commands?.length ?? 0) +
      (contributions?.composer_mentions?.length ?? 0),
    skills: contributions?.skills?.length ?? 0,
    mcp: contributions?.mcp_servers?.length ?? 0,
    extensions: pluginExtensionCount(plugin),
  };
}

/** Clickable copyable example chips built from real mentions and commands. */
export function pluginExamples(plugin: PluginSummary): PluginExample[] {
  const contributions = plugin.contributes;
  const examples: PluginExample[] = [];
  const seen = new Set<string>();
  for (const raw of contributions?.composer_mentions ?? []) {
    const mention = raw.trim();
    if (mention.length === 0) {
      continue;
    }
    const key = `mention:${mention}`;
    if (seen.has(key)) {
      continue;
    }
    seen.add(key);
    examples.push({
      id: key,
      kind: "mention",
      label: mention,
      copyValue: mention,
    });
  }
  for (const command of contributions?.commands ?? []) {
    const label = (command.title || command.id).trim();
    if (label.length === 0) {
      continue;
    }
    const key = `command:${command.id || label}`;
    if (seen.has(key)) {
      continue;
    }
    seen.add(key);
    examples.push({
      id: key,
      kind: "command",
      label,
      copyValue: label,
    });
  }
  return examples;
}

/** Text used to search plugin identity, capabilities and contributions. */
function pluginSearchText(
  plugin: PluginSummary,
  includeContent: boolean,
): string {
  const contributions = plugin.contributes;
  const parts: string[] = [
    plugin.name,
    plugin.qualified_key,
    plugin.description,
    plugin.publisher,
    ...(plugin.categories ?? []),
    ...(plugin.capabilities ?? []),
    ...(plugin.capabilities ?? []).map(pluginCapabilityDescription),
  ];
  if (includeContent) {
    for (const skill of contributions?.skills ?? []) {
      parts.push(skill.name, skill.description);
    }
    for (const command of contributions?.commands ?? []) {
      parts.push(command.id, command.title, command.description ?? "");
    }
    for (const mention of contributions?.composer_mentions ?? []) {
      parts.push(mention);
    }
    for (const agent of contributions?.agents ?? []) {
      parts.push(agent.agent_id, agent.display_name);
    }
    for (const server of contributions?.mcp_servers ?? []) {
      parts.push(
        server.name,
        server.transport,
        server.command ?? "",
        ...(server.args ?? []),
      );
    }
  }
  return parts.join(" ").toLowerCase();
}

/** Whether a plugin matches the shared header search box. */
export function pluginMatchesQuery(
  plugin: PluginSummary,
  query: string,
): boolean {
  const needle = query.trim().toLowerCase();
  if (needle.length === 0) {
    return true;
  }
  return pluginSearchText(plugin, true).includes(needle);
}

function ownerMatchesQuery(plugin: PluginSummary, needle: string): boolean {
  if (needle.length === 0) {
    return true;
  }
  return pluginSearchText(plugin, false).includes(needle);
}

function itemMatches(
  owner: PluginSummary,
  needle: string,
  text: string,
): boolean {
  if (needle.length === 0) {
    return true;
  }
  return ownerMatchesQuery(owner, needle) || text.includes(needle);
}

/** Flat grouped inventory of active plugin content for the By content view. */
export function pluginContentGroups(
  plugins: readonly PluginSummary[],
  query: string,
): PluginContentGroup[] {
  const needle = query.trim().toLowerCase();
  const active = plugins.filter((plugin) => plugin.installed && plugin.enabled);
  const groups: Record<PluginContentGroupId, PluginContentItem[]> = {
    skills: [],
    commands: [],
    agents: [],
    mcp: [],
  };
  for (const owner of active) {
    const contributions = owner.contributes;
    for (const skill of contributions?.skills ?? []) {
      const searchText =
        `${skill.name} ${skill.description} ${owner.name}`.toLowerCase();
      if (!itemMatches(owner, needle, searchText)) {
        continue;
      }
      groups.skills.push({
        id: `${owner.qualified_key}:skill:${skill.name}`,
        kind: "skill",
        name: skill.name,
        description: skill.description,
        detail: "",
        owner,
        anchor: "skills",
        searchText,
      });
    }
    for (const command of contributions?.commands ?? []) {
      const name = command.title || command.id;
      const description = command.description ?? "";
      const searchText =
        `${name} ${command.id} ${description} ${owner.name}`.toLowerCase();
      if (!itemMatches(owner, needle, searchText)) {
        continue;
      }
      groups.commands.push({
        id: `${owner.qualified_key}:command:${command.id}`,
        kind: "command",
        name,
        description,
        detail: command.id,
        owner,
        anchor: "commands",
        searchText,
      });
    }
    for (const rawMention of contributions?.composer_mentions ?? []) {
      const mention = rawMention.trim();
      if (mention.length === 0) {
        continue;
      }
      const searchText = `${mention} ${owner.name}`.toLowerCase();
      if (!itemMatches(owner, needle, searchText)) {
        continue;
      }
      groups.commands.push({
        id: `${owner.qualified_key}:mention:${mention}`,
        kind: "mention",
        name: mention,
        description: "",
        detail: "",
        owner,
        anchor: "commands",
        searchText,
      });
    }
    for (const agent of contributions?.agents ?? []) {
      const name = agent.display_name || agent.agent_id;
      const description = agent.system_prompt ?? "";
      const searchText =
        `${name} ${agent.agent_id} ${description} ${owner.name}`.toLowerCase();
      if (!itemMatches(owner, needle, searchText)) {
        continue;
      }
      groups.agents.push({
        id: `${owner.qualified_key}:agent:${agent.agent_id}`,
        kind: "role",
        name,
        description,
        detail: agent.agent_id,
        owner,
        anchor: "extensions",
        searchText,
      });
    }
    for (const server of contributions?.mcp_servers ?? []) {
      const detail = [server.command ?? "", ...(server.args ?? [])]
        .filter((part) => part.length > 0)
        .join(" ");
      const searchText =
        `${server.name} ${server.transport} ${detail} ${owner.name}`.toLowerCase();
      if (!itemMatches(owner, needle, searchText)) {
        continue;
      }
      groups.mcp.push({
        id: `${owner.qualified_key}:mcp:${server.name}`,
        kind: "mcp",
        name: server.name,
        description: server.transport,
        detail,
        owner,
        anchor: "mcp",
        searchText,
      });
    }
  }
  return CONTENT_GROUPS.map((group) => ({
    id: group.id,
    labelKey: group.labelKey,
    anchor: group.anchor,
    items: groups[group.id],
  }));
}

/** Resolved detail nav section for any scroll anchor. */
export function detailSectionForAnchor(
  anchor: PluginDetailAnchor,
): PluginDetailSection {
  switch (anchor) {
    case "commands":
    case "skills":
    case "mcp":
    case "extensions":
      return "contents";
    default:
      return anchor;
  }
}

/** DOM id of one detail anchor target. */
export function detailAnchorId(anchor: PluginDetailAnchor): string {
  return `plugin-detail-${anchor}`;
}

/** Deterministic source display, or null when the summary names no source. */
export function pluginSourceText(plugin: PluginSummary): string | null {
  if (!plugin.source) {
    return null;
  }
  return `${plugin.source.kind}: ${plugin.source.location}`;
}

/** Formats a millisecond timestamp as a stable YYYY-MM-DD date. */
export function formatPluginDate(
  value: number | null | undefined,
): string | null {
  if (typeof value !== "number" || !Number.isFinite(value) || value <= 0) {
    return null;
  }
  const date = new Date(value);
  if (Number.isNaN(date.getTime())) {
    return null;
  }
  const year = date.getFullYear();
  const month = String(date.getMonth() + 1).padStart(2, "0");
  const day = String(date.getDate()).padStart(2, "0");
  return `${year}-${month}-${day}`;
}

/** Whether Configure may be offered for this plugin (callback checked by UI). */
export function isPluginConfigurable(plugin: PluginSummary): boolean {
  return plugin.installed && plugin.enabled && pluginHasSettingsPage(plugin);
}

/** Settings pages declared by a plugin, including the implicit default page. */
export function pluginSettingsPages(
  plugin: PluginSummary,
): PluginSettingsNavEntry[] {
  return getPluginSettingsCategoryEntries(plugin);
}
