import type {
  PluginCommandContribution,
  PluginCommandSurface,
  PluginPanelContribution,
  PluginSettingsScope,
  PluginSettingsSectionContribution,
  PluginSummary,
} from "@braid/protocol-ts";

/** One active plugin panel ready to be mounted in a workbench slot. */
export type ActivePluginPanel = {
  plugin: PluginSummary;
  panel: PluginPanelContribution;
};

/** One active plugin command offered on a host command surface. */
export type ActivePluginCommand = {
  plugin: PluginSummary;
  command: PluginCommandContribution;
};

/** Icon token used by an implicit default settings entry. */
const DEFAULT_SETTINGS_ICON = "blocks";
/** Default sort order shared by implicit entries and manifests without `order`. */
const DEFAULT_SETTINGS_ORDER = 500;
/** Fallback description of an implicit default settings entry. */
export const DEFAULT_PLUGIN_SETTINGS_DESCRIPTION =
  "Declarative plugin settings.";

/** Normalized render mode of one settings section. */
export type PluginSettingsEntryMode = "form" | "panel" | "hybrid";

/** Scopes a settings section accepts after dropping unknown wire values. */
export type PluginSettingsEntryScope = "global" | "project" | "thread";

/** One normalized settings page in the Settings dialog navigation. */
export type PluginSettingsEntry = {
  /** Full category id: `plugin:<qualified_key>` or `plugin:<qualified_key>:<section>`. */
  category: `plugin:${string}`;
  plugin: PluginSummary;
  qualifiedKey: string;
  /** Declared section id; null for an implicit default entry. */
  sectionId: string | null;
  title: string;
  description: string;
  /** Controlled icon token resolved by `plugin-icons` at render time. */
  icon: string;
  order: number;
  /** Declared parent section id, tolerated as null when it cannot be resolved. */
  parentId: string | null;
  /** Category id of the top-level parent section this entry nests under. */
  parentCategory: `plugin:${string}` | null;
  mode: PluginSettingsEntryMode;
  panelId: string | null;
  settingKeys: string[];
  scopes: PluginSettingsEntryScope[];
  keywords: string[];
  official: boolean;
};

/** Top-level settings entry together with its sorted second-level children. */
export type PluginSettingsNavEntry = PluginSettingsEntry & {
  children: PluginSettingsEntry[];
};

function compareStrings(a: string, b: string): number {
  if (a === b) {
    return 0;
  }
  return a < b ? -1 : 1;
}

/** A parent must itself be top-level and different from the child, so orphans,
 * cycles and three-level chains can never attach under another child. */
function resolveParentSectionId(
  section: PluginSettingsSectionContribution,
  unique: readonly PluginSettingsSectionContribution[],
): string | null {
  const parentId = section.parent_id;
  if (!parentId || parentId === section.id) {
    return null;
  }
  const parent = unique.find((candidate) => candidate.id === parentId);
  if (!parent || parent.parent_id) {
    return null;
  }
  return parent.id;
}

/**
 * Deterministic ordering within one navigation level: order ASC, official
 * DESC, qualified key ASC, section id ASC.
 */
export function comparePluginSettingsEntries(
  a: PluginSettingsEntry,
  b: PluginSettingsEntry,
): number {
  if (a.order !== b.order) {
    return a.order - b.order;
  }
  if (a.official !== b.official) {
    return a.official ? -1 : 1;
  }
  const key = compareStrings(a.qualifiedKey, b.qualifiedKey);
  if (key !== 0) {
    return key;
  }
  return compareStrings(a.sectionId ?? "", b.sectionId ?? "");
}

function normalizeMode(
  mode: PluginSettingsSectionContribution["mode"] | undefined,
): PluginSettingsEntryMode {
  return mode === "panel" || mode === "hybrid" ? mode : "form";
}

/** Filters unknown/duplicate scopes and falls back to global-only. */
export function normalizePluginSettingScopes(
  scopes: readonly PluginSettingsScope[] | null | undefined,
): PluginSettingsEntryScope[] {
  const normalized: PluginSettingsEntryScope[] = [];
  for (const scope of scopes ?? []) {
    if (
      (scope === "global" || scope === "project" || scope === "thread") &&
      !normalized.includes(scope)
    ) {
      normalized.push(scope);
    }
  }
  return normalized.length > 0 ? normalized : ["global"];
}

/** Whether a plugin declares a settings page, either via sections or fields. */
export function pluginHasSettingsPage(plugin: PluginSummary): boolean {
  return (
    (plugin.contributes?.settings_sections?.length ?? 0) > 0 ||
    (plugin.contributes?.settings?.length ?? 0) > 0
  );
}

function implicitDefaultEntry(plugin: PluginSummary): PluginSettingsEntry {
  return {
    category: `plugin:${plugin.qualified_key}`,
    plugin,
    qualifiedKey: plugin.qualified_key,
    sectionId: null,
    title: plugin.name || plugin.qualified_key,
    description: plugin.description || DEFAULT_PLUGIN_SETTINGS_DESCRIPTION,
    icon: DEFAULT_SETTINGS_ICON,
    order: DEFAULT_SETTINGS_ORDER,
    parentId: null,
    parentCategory: null,
    mode: "form",
    panelId: null,
    settingKeys: [],
    scopes: ["global"],
    keywords: [],
    official: plugin.official,
  };
}

function sectionEntry(
  plugin: PluginSummary,
  section: PluginSettingsSectionContribution,
  parentId: string | null,
): PluginSettingsEntry {
  const baseCategory = `plugin:${plugin.qualified_key}` as const;
  const description = section.description?.trim()
    ? section.description
    : plugin.description || DEFAULT_PLUGIN_SETTINGS_DESCRIPTION;
  return {
    category: `${baseCategory}:${section.id}`,
    plugin,
    qualifiedKey: plugin.qualified_key,
    sectionId: section.id,
    title: section.title || plugin.name || section.id,
    description,
    icon: section.icon ?? DEFAULT_SETTINGS_ICON,
    order:
      typeof section.order === "number"
        ? section.order
        : DEFAULT_SETTINGS_ORDER,
    parentId,
    parentCategory:
      parentId === null
        ? null
        : (`${baseCategory}:${parentId}` as `plugin:${string}`),
    mode: normalizeMode(section.mode),
    panelId: section.panel_id ?? null,
    settingKeys: [...(section.setting_keys ?? [])],
    scopes: normalizePluginSettingScopes(section.scopes),
    keywords: [...(section.keywords ?? [])],
    official: plugin.official,
  };
}

/**
 * Parses one plugin's declared settings pages into globally deterministic
 * top-level navigation entries with up to one level of children.
 *
 * - `contributes.settings_sections` wins when non-empty.
 * - Otherwise a non-empty `contributes.settings` list synthesizes one implicit
 *   top-level form entry at `plugin:<qualified_key>`.
 * - A `parent_id` only nests when it names a top-level section of the same
 *   plugin; orphans, cycles and too-deep chains degrade safely to top-level.
 */
export function getPluginSettingsCategoryEntries(
  plugin: PluginSummary,
): PluginSettingsNavEntry[] {
  const sections = plugin.contributes?.settings_sections ?? [];
  if (sections.length === 0) {
    if ((plugin.contributes?.settings?.length ?? 0) === 0) {
      return [];
    }
    return [{ ...implicitDefaultEntry(plugin), children: [] }];
  }

  const seen = new Set<string>();
  const unique: PluginSettingsSectionContribution[] = [];
  for (const section of sections) {
    if (seen.has(section.id)) {
      continue;
    }
    seen.add(section.id);
    unique.push(section);
  }
  const entries: PluginSettingsEntry[] = unique.map((section) =>
    sectionEntry(plugin, section, resolveParentSectionId(section, unique)),
  );
  const topLevel = entries
    .filter((entry) => entry.parentCategory === null)
    .sort(comparePluginSettingsEntries);
  const childrenByParent = new Map<`plugin:${string}`, PluginSettingsEntry[]>();
  for (const entry of entries) {
    if (entry.parentCategory === null) {
      continue;
    }
    const siblings = childrenByParent.get(entry.parentCategory) ?? [];
    siblings.push(entry);
    childrenByParent.set(entry.parentCategory, siblings);
  }
  return topLevel.map((entry) => ({
    ...entry,
    children: (childrenByParent.get(entry.category) ?? []).sort(
      comparePluginSettingsEntries,
    ),
  }));
}

function isPluginActiveSummary(plugin: PluginSummary): boolean {
  return plugin.installed && plugin.enabled;
}

/**
 * Every active plugin's ordered settings navigation entries. Top-level entries
 * of all plugins are sorted together by the deterministic comparator, while
 * each entry keeps its own sorted children.
 */
export function getActivePluginSettingsEntries(
  plugins: readonly PluginSummary[],
): PluginSettingsNavEntry[] {
  const topLevel: PluginSettingsNavEntry[] = [];
  for (const plugin of plugins) {
    if (!isPluginActiveSummary(plugin)) {
      continue;
    }
    topLevel.push(...getPluginSettingsCategoryEntries(plugin));
  }
  return topLevel.sort(comparePluginSettingsEntries);
}

/** Flattens nested navigation entries in visual order with their depth. */
export function flattenPluginSettingsEntries(
  entries: readonly PluginSettingsNavEntry[],
): { entry: PluginSettingsEntry; depth: number }[] {
  const flat: { entry: PluginSettingsEntry; depth: number }[] = [];
  for (const entry of entries) {
    const { children, ...base } = entry;
    flat.push({ entry: base, depth: 0 });
    for (const child of children) {
      flat.push({ entry: child, depth: 1 });
    }
  }
  return flat;
}

/** Category id of a plugin's first top-level settings page, or null. */
export function getPluginPrimarySettingsCategory(
  plugin: PluginSummary,
): `plugin:${string}` | null {
  const entries = getPluginSettingsCategoryEntries(plugin);
  return entries[0]?.category ?? null;
}

/** Finds one plugin summary by its qualified `<publisher>.<id>` key. */
export function getPluginSummary(
  plugins: readonly PluginSummary[],
  key: string,
): PluginSummary | undefined {
  return plugins.find((plugin) => plugin.qualified_key === key);
}

/**
 * Whether a plugin is active on this host.
 *
 * Once the host supports plugins and its plugin list has loaded, activity is
 * strictly `installed && enabled`. A caller that runs against a host without
 * `supports_plugins`, or before the first list load completes, can pass
 * `loaded = false` to keep the baseline feature posture until state arrives.
 */
export function isPluginActive(
  plugins: readonly PluginSummary[],
  key: string,
  loaded = true,
): boolean {
  const summary = getPluginSummary(plugins, key);
  if (!summary) {
    return loaded === false;
  }
  return summary.installed && summary.enabled;
}

function nonEmptyPluginString(value: string | null | undefined): string | null {
  return typeof value === "string" && value.length > 0 ? value : null;
}

/**
 * Whether an installed plugin advertises an update: a newer catalog version, or
 * an unchanged version whose published content hash drifted from the install.
 */
export function isPluginUpdateAvailable(summary: PluginSummary): boolean {
  if (!summary.installed) {
    return false;
  }
  const latestVersion = nonEmptyPluginString(summary.latest_version);
  if (latestVersion !== null && latestVersion !== summary.version) {
    return true;
  }
  const currentHash = nonEmptyPluginString(summary.content_hash);
  const latestHash = nonEmptyPluginString(summary.latest_content_hash);
  return (
    currentHash !== null && latestHash !== null && currentHash !== latestHash
  );
}

/** Every panel declared by an installed and enabled plugin. */
export function getActivePluginPanels(
  plugins: readonly PluginSummary[],
): ActivePluginPanel[] {
  const active: ActivePluginPanel[] = [];
  for (const plugin of plugins) {
    if (!plugin.installed || !plugin.enabled) {
      continue;
    }
    for (const panel of plugin.contributes?.panels ?? []) {
      active.push({ plugin, panel });
    }
  }
  return active;
}

/**
 * Active plugin commands declared for one host surface, in plugin and manifest
 * order. Unknown surfaces never match, so an unrecognized wire value can never
 * leak a command into a concrete slot.
 */
export function getActivePluginCommands(
  plugins: readonly PluginSummary[],
  surface: PluginCommandSurface,
): ActivePluginCommand[] {
  if (surface === "unknown") {
    return [];
  }
  const active: ActivePluginCommand[] = [];
  for (const plugin of plugins) {
    if (!plugin.installed || !plugin.enabled) {
      continue;
    }
    for (const command of plugin.contributes?.commands ?? []) {
      if (!command.surfaces?.includes(surface)) {
        continue;
      }
      active.push({ plugin, command });
    }
  }
  return active;
}

/**
 * Composer `@` mention tokens contributed by active plugins, deduplicated in
 * contribution order.
 */
export function getActiveComposerMentions(
  plugins: readonly PluginSummary[],
): string[] {
  const mentions: string[] = [];
  const seen = new Set<string>();
  for (const plugin of plugins) {
    if (!plugin.installed || !plugin.enabled) {
      continue;
    }
    for (const raw of plugin.contributes?.composer_mentions ?? []) {
      const mention = raw.trim();
      if (mention.length === 0 || seen.has(mention)) {
        continue;
      }
      seen.add(mention);
      mentions.push(mention);
    }
  }
  return mentions;
}

/** Display title of one contributed panel, resolved from plugin summaries. */
export function getActivePluginPanelTitle(
  plugins: readonly PluginSummary[],
  pluginKey: string,
  panelId: string,
): string | null {
  const plugin = plugins.find(
    (candidate) =>
      candidate.qualified_key === pluginKey &&
      candidate.installed &&
      candidate.enabled,
  );
  if (!plugin) {
    return null;
  }
  const panel = plugin.contributes?.panels?.find(
    (candidate) => candidate.id === panelId,
  );
  const title = panel?.title?.trim();
  if (title) {
    return title;
  }
  const pluginName = plugin.name?.trim();
  return pluginName || null;
}

/** Active plugins that contribute declarative settings fields. */
export function getActiveDeclarativeSettingsPlugins(
  plugins: readonly PluginSummary[],
): PluginSummary[] {
  return plugins.filter(
    (plugin) =>
      plugin.installed &&
      plugin.enabled &&
      (plugin.contributes?.settings?.length ?? 0) > 0,
  );
}

/** Counts installed plugins that advertise an available update. */
export function countAvailablePluginUpdates(
  plugins: readonly PluginSummary[],
): number {
  return plugins.filter(isPluginUpdateAvailable).length;
}

/** Counts plugins installed on the host, whether enabled or disabled. */
export function countInstalledPlugins(
  plugins: readonly PluginSummary[],
): number {
  return plugins.filter((plugin) => plugin.installed).length;
}
