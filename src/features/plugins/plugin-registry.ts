import type {
  PluginPanelContribution,
  PluginSummary,
} from "@braid/protocol-ts";

/** Qualified key of the flagship hot-pluggable Collaboration plugin. */
export const COLLAB_PLUGIN_KEY = "braid.collaboration";

/** One active plugin panel ready to be mounted in a workbench slot. */
export type ActivePluginPanel = {
  plugin: PluginSummary;
  panel: PluginPanelContribution;
};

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

/** Whether an installed plugin advertises a newer catalog version. */
export function isPluginUpdateAvailable(summary: PluginSummary): boolean {
  return (
    summary.installed &&
    typeof summary.latest_version === "string" &&
    summary.latest_version.length > 0 &&
    summary.latest_version !== summary.version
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
